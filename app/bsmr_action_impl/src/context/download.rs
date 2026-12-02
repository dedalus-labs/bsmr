//===----------------------------------------------------------------------===//
// Upstream-Source: facebook/buck2@1560aca2002865cd73d7cafb22c705cfb640b2bc
// Modifications Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is dual-licensed under either the MIT license found in the
 * LICENSE-MIT file in the root directory of this source tree or the Apache
 * License, Version 2.0 found in the LICENSE-APACHE file in the root directory
 * of this source tree. You may select, at your option, one of the
 * above-listed licenses.
 */

use std::sync::Arc;

use bsmr_build_api::interpreter::rule_defs::artifact::associated::AssociatedArtifacts;
use bsmr_build_api::interpreter::rule_defs::artifact::output_artifact_like::OutputArtifactArg;
use bsmr_build_api::interpreter::rule_defs::artifact::starlark_declared_artifact::StarlarkDeclaredArtifact;
use bsmr_build_api::interpreter::rule_defs::context::AnalysisActions;
use bsmr_common::cas_digest::CasDigest;
use bsmr_common::http::checksum::Checksum;
use bsmr_core::execution_types::executor_config::RemoteExecutorUseCase;
use bsmr_error::BsmrErrorContext;
use bsmr_execute::execute::request::OutputType;
use bsmr_hash::bsmr_indexset;
use chrono::TimeZone;
use chrono::Utc;
use starlark::environment::MethodsBuilder;
use starlark::eval::Evaluator;
use starlark::starlark_module;
use starlark::values::ValueTyped;
use starlark::values::none::NoneOr;

use crate::actions::impls::cas_artifact::ArtifactKind;
use crate::actions::impls::cas_artifact::DirectoryKind;
use crate::actions::impls::cas_artifact::UnregisteredCasArtifactAction;
use crate::actions::impls::download_file::UnregisteredDownloadFileAction;
use crate::actions::impls::download_image::UnregisteredDownloadImageAction;

#[derive(bsmr_error::Error, Debug)]
#[bsmr(tag = Tier0)]
enum CasArtifactError {
    #[error("is_tree and is_directory are mutually exclusive")]
    TreeAndDirectory,
}

#[starlark_module]
pub(crate) fn analysis_actions_methods_download(methods: &mut MethodsBuilder) {
    /// Downloads a URL to an output (filename as string or output artifact). The file at the URL
    /// must have the given sha1 or the command will fail. The optional parameter is_executable
    /// indicates whether the resulting file should be marked with executable permissions.
    fn download_file<'v>(
        this: &AnalysisActions<'v>,
        #[starlark(require = pos)] output: OutputArtifactArg<'v>,
        #[starlark(require = pos)] url: &str,
        #[starlark(require = named, default = NoneOr::None)] sha1: NoneOr<&str>,
        #[starlark(require = named, default = NoneOr::None)] sha256: NoneOr<&str>,
        #[starlark(require = named, default = NoneOr::None)] go_h1: NoneOr<&str>,
        #[starlark(require = named, default = NoneOr::None)] extract_zip_prefix: NoneOr<&str>,
        #[starlark(require = named, default = NoneOr::None)] size_bytes: NoneOr<u64>,
        #[starlark(require = named, default = false)] is_executable: bool,
        #[starlark(require = named, default = NoneOr::None)] has_content_based_path: NoneOr<bool>,
        eval: &mut Evaluator<'v, '_, '_>,
    ) -> starlark::Result<ValueTyped<'v, StarlarkDeclaredArtifact<'v>>> {
        let mut this = this.state()?;
        let extract_zip_prefix = extract_zip_prefix.into_option().map(Arc::<str>::from);
        let output_type = if extract_zip_prefix.is_some() {
            OutputType::Directory
        } else {
            OutputType::File
        };
        let (declaration, output_artifact) = this.get_or_declare_output(
            eval,
            output,
            output_type,
            has_content_based_path.into_option(),
        )?;

        let checksum = Checksum::from_options(
            sha1.into_option(),
            sha256.into_option(),
            go_h1.into_option(),
        )?;

        this.register_action(
            bsmr_indexset![output_artifact],
            UnregisteredDownloadFileAction::new(
                checksum,
                size_bytes.into_option(),
                Arc::from(url),
                is_executable,
                extract_zip_prefix,
            ),
            None,
            None,
        )?;

        Ok(declaration.into_declared_artifact(AssociatedArtifacts::new()))
    }

    /// Downloads one platform of an OCI image as an image layout directory.
    ///
    /// `reference` is `<registry>/<path>@sha256:<digest>`, as `bsmr.lock` records it, and
    /// `platform` is `<os>/<architecture>`. Every byte is checked against the digest that names
    /// it, and the layout's `index.json` names the platform's manifest.
    fn download_image<'v>(
        this: &AnalysisActions<'v>,
        #[starlark(require = pos)] output: OutputArtifactArg<'v>,
        #[starlark(require = named)] reference: &str,
        #[starlark(require = named)] platform: &str,
        eval: &mut Evaluator<'v, '_, '_>,
    ) -> starlark::Result<ValueTyped<'v, StarlarkDeclaredArtifact<'v>>> {
        let mut this = this.state()?;
        let (declaration, output_artifact) =
            this.get_or_declare_output(eval, output, OutputType::Directory, None)?;
        this.register_action(
            bsmr_indexset![output_artifact],
            UnregisteredDownloadImageAction::new(Arc::from(reference), Arc::from(platform)),
            None,
            None,
        )?;
        Ok(declaration.into_declared_artifact(AssociatedArtifacts::new()))
    }

    /// Downloads a CAS artifact to an output
    ///
    /// * `digest`: must look like `SHA1:SIZE`
    /// * `use_case`: your RE use case
    /// * `expires_after_timestamp`: must be a UNIX timestamp. Your digest's TTL must exceed this
    ///   timestamp. Your build will break once the digest expires, so make sure the expiry is long
    ///   enough (preferably, in years).
    /// * `is_executable`: indicates the resulting file should be marked with executable
    ///   permissions
    /// * `is_tree`: digest must point to a blob of type
    ///   RE.Tree
    /// * `is_directory`: digest must point to a blob of type
    ///   RE.Directory
    fn cas_artifact<'v>(
        this: &AnalysisActions<'v>,
        #[starlark(require = pos)] output: OutputArtifactArg<'v>,
        #[starlark(require = pos)] digest: &str,
        #[starlark(require = pos)] use_case: &str,
        #[starlark(require = named)] expires_after_timestamp: i64,
        #[starlark(require = named, default = false)] is_executable: bool,
        #[starlark(require = named, default = false)] is_tree: bool,
        #[starlark(require = named, default = false)] is_directory: bool,
        #[starlark(require = named, default = NoneOr::Other(true))] has_content_based_path: NoneOr<
            bool,
        >,
        eval: &mut Evaluator<'v, '_, '_>,
    ) -> starlark::Result<ValueTyped<'v, StarlarkDeclaredArtifact<'v>>> {
        let mut registry = this.state()?;

        let digest = CasDigest::parse_digest(digest, this.digest_config.cas_digest_config())
            .with_bsmr_error_context(|| format!("Not a valid RE digest: `{}`", digest))?
            .0;

        let use_case = RemoteExecutorUseCase::new(use_case.to_owned());

        let expires_after_timestamp = Utc.timestamp_opt(expires_after_timestamp, 0).unwrap();

        let kind = match (is_tree, is_directory) {
            (true, true) => {
                return Err(bsmr_error::Error::from(CasArtifactError::TreeAndDirectory).into());
            }
            (false, true) => ArtifactKind::Directory(DirectoryKind::Directory),
            (true, false) => ArtifactKind::Directory(DirectoryKind::Tree),
            (false, false) => ArtifactKind::File,
        };

        let output_type = match kind {
            ArtifactKind::Directory(_) => OutputType::Directory,
            ArtifactKind::File => OutputType::File,
        };
        let (output_value, output_artifact) = registry.get_or_declare_output(
            eval,
            output,
            output_type,
            has_content_based_path.into_option(),
        )?;

        registry.register_action(
            bsmr_indexset![output_artifact],
            UnregisteredCasArtifactAction {
                digest,
                re_use_case: use_case,
                expires_after: expires_after_timestamp,
                executable: is_executable,
                kind,
            },
            None,
            None,
        )?;

        Ok(output_value.into_declared_artifact(AssociatedArtifacts::new()))
    }
}
