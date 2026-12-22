//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Emits immutable `bsmr.receipt` files directly from build results.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use bsmr_artifact::artifact::artifact_dump::ArtifactInfo;
use bsmr_cli_proto::BuildReceiptOptions;
use bsmr_common::cas_digest::RawDigest;
use bsmr_common::dependency_set::BuilderProvenance;
use bsmr_common::dependency_set::Component;
use bsmr_common::dependency_set::Receipt;
use bsmr_common::dependency_set::ReceiptArtifact;
use bsmr_common::dependency_set::Resolution;
use bsmr_common::dependency_set::validate_sha256_digest;
use bsmr_core::cells::CellResolver;
use bsmr_core::fs::project::ProjectRoot;
use bsmr_core::fs::project_rel_path::ProjectRelativePath;
use bsmr_core::target::label::label::TargetLabel;
use serde::Deserialize;

use super::BuildOutcome;
use super::BuildReport;
use super::EntryLabel;

/// Upper bound on OCI descriptor metadata read from disk when inspecting a target output.
const MAX_DESCRIPTOR_BYTES: u64 = 1024 * 1024;

/// Optional OCI annotation key carrying a runtime task-definition identifier.
const TASK_DEFINITION_ANNOTATION: &str = "bsmr.task_definition";

/// Extracted identity and runtime metadata for one built target output.
#[derive(Debug, Eq, PartialEq)]
struct OutputMetadata {
    digest: String,
    image: Option<String>,
    task_definition: Option<String>,
}

/// Subset of an OCI descriptor JSON object inspected for image digest and task definition.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OciDescriptor {
    media_type: String,
    digest: String,
    #[allow(dead_code)]
    size: u64,
    #[serde(default)]
    image: Option<String>,
    #[serde(default, rename = "task_definition")]
    task_definition: Option<String>,
    #[serde(default)]
    annotations: BTreeMap<String, String>,
}

/// Pre-verified dependency resolution and provenance inputs for emitting a build receipt.
pub struct ReceiptContext<'a> {
    /// Client-provided output path and builder metadata.
    pub options: &'a BuildReceiptOptions,
    /// Verified manifest, dependency lock, and component contracts from before the build.
    pub resolution: &'a Resolution,
    /// Full 40-character lowercase Git commit SHA of `HEAD`.
    pub source_commit: &'a str,
}

/// Writes an immutable `bsmr.receipt` JSON file for successful build targets.
pub(super) fn write(
    report: &BuildReport,
    cell_resolver: &CellResolver,
    root: &ProjectRoot,
    cwd: &ProjectRelativePath,
    ctx: &ReceiptContext<'_>,
) -> bsmr_error::Result<()> {
    if ctx.options.output_filename.trim().is_empty() {
        return Err(bsmr_error::bsmr_error!(
            bsmr_error::ErrorTag::Input,
            "receipt output path must not be empty"
        ));
    }
    if !report.success || report.results.is_empty() {
        return Err(bsmr_error::bsmr_error!(
            bsmr_error::ErrorTag::Input,
            "receipt requires successful, nonempty build results"
        ));
    }

    let builder = BuilderProvenance {
        identity: ctx.options.builder_identity.clone(),
        workflow: ctx.options.workflow.clone(),
        run_attempt: ctx.options.run_attempt,
        source_commit: ctx.source_commit.to_owned(),
        build_url: ctx.options.build_url.clone(),
    };

    let artifacts = collect_artifacts(report, cell_resolver, &ctx.resolution.components)?;
    let receipt = Receipt::create(ctx.resolution, artifacts, builder)?;

    let path = root
        .resolve(cwd)
        .as_path()
        .join(&ctx.options.output_filename);
    receipt.write_noclobber(&path)?;
    Ok(())
}

/// Converts every built target in `report` into a [`ReceiptArtifact`].
fn collect_artifacts(
    report: &BuildReport,
    cell_resolver: &CellResolver,
    components: &BTreeMap<String, Component>,
) -> bsmr_error::Result<Vec<ReceiptArtifact>> {
    let mut artifacts = Vec::with_capacity(report.results.len());
    for (entry_label, entry) in &report.results {
        let EntryLabel::Target(target_with_modifiers) = entry_label else {
            return Err(bsmr_error::bsmr_error!(
                bsmr_error::ErrorTag::Input,
                "receipt requires build targets"
            ));
        };
        let label = &target_with_modifiers.target_label;
        if !entry.errors.is_empty() || entry.configured.is_empty() {
            return Err(bsmr_error::bsmr_error!(
                bsmr_error::ErrorTag::Input,
                "receipt contains failed or skipped target {label}"
            ));
        }
        if entry.configured.len() != 1 {
            return Err(bsmr_error::bsmr_error!(
                bsmr_error::ErrorTag::Input,
                "receipt requires one configuration per target, but {label} built {}",
                entry.configured.len()
            ));
        }
        let configured = entry.configured.values().next().expect("checked len == 1");
        if !matches!(configured.inner.success, BuildOutcome::SUCCESS)
            || !configured.errors.is_empty()
            || configured.artifact_info_by_path.len() != 1
        {
            return Err(bsmr_error::bsmr_error!(
                bsmr_error::ErrorTag::Input,
                "receipt requires one successful default file output for {label}"
            ));
        }

        let (output_path, artifact_info) = configured
            .artifact_info_by_path
            .iter()
            .next()
            .expect("checked len == 1");
        let ArtifactInfo::File(file) = artifact_info else {
            return Err(bsmr_error::bsmr_error!(
                bsmr_error::ErrorTag::Input,
                "receipt only supports file outputs: {output_path}"
            ));
        };
        if !matches!(file.digest.raw_digest(), RawDigest::Sha256(_)) {
            return Err(bsmr_error::bsmr_error!(
                bsmr_error::ErrorTag::Input,
                "receipt requires SHA-256 artifacts for {label}"
            ));
        }

        let output_meta = if configured.is_oci_image {
            read_oci_descriptor(output_path.as_path())?
        } else {
            OutputMetadata {
                digest: format!("sha256:{}", file.digest.raw_digest()),
                image: None,
                task_definition: None,
            }
        };
        let action_digest = configured
            .artifact_action_digests
            .get(output_path)
            .map(|raw| normalize_action_digest(raw))
            .transpose()?;

        let canonical_target = canonical_target_label(label, cell_resolver);
        let full_target = label.to_string();
        let matched_component = find_component(components, &canonical_target, &full_target);

        artifacts.push(ReceiptArtifact {
            target: canonical_target,
            component: matched_component.map(str::to_owned),
            digest: output_meta.digest,
            image: output_meta.image,
            task_definition: output_meta.task_definition,
            action_digest,
            provides: BTreeMap::new(),
            requires: BTreeMap::new(),
        });
    }
    Ok(artifacts)
}

/// Formats root-cell labels as `//pkg:name` and non-root labels as `cell//pkg:name`.
fn canonical_target_label(label: &TargetLabel, cell_resolver: &CellResolver) -> String {
    if label.pkg().cell_name() == cell_resolver.root_cell() {
        format!("//{}:{}", label.pkg().cell_relative_path(), label.name())
    } else {
        label.to_string()
    }
}

/// Finds the component in `bsmr.toml` whose declared `target` matches this built label.
fn find_component<'a>(
    components: &'a BTreeMap<String, Component>,
    canonical_target: &str,
    full_target: &str,
) -> Option<&'a str> {
    components
        .iter()
        .find(|(_, component)| {
            component
                .target
                .as_deref()
                .is_some_and(|target| target == canonical_target || target == full_target)
        })
        .map(|(name, _)| name.as_str())
}

/// Reads and validates an OCI descriptor emitted by an `OciImageInfo` target.
///
/// Fails closed if the file is missing, oversized, invalid JSON, missing
/// `mediaType`, or carries an invalid `sha256:` digest.
fn read_oci_descriptor(path: &Path) -> bsmr_error::Result<OutputMetadata> {
    let meta = fs::metadata(path).map_err(|err| {
        bsmr_error::bsmr_error!(
            bsmr_error::ErrorTag::Input,
            "receipt requires materialized OCI descriptor `{}`: {err}",
            path.display()
        )
    })?;
    if meta.len() > MAX_DESCRIPTOR_BYTES {
        return Err(bsmr_error::bsmr_error!(
            bsmr_error::ErrorTag::Input,
            "OCI descriptor `{}` exceeds maximum size of {MAX_DESCRIPTOR_BYTES} bytes",
            path.display()
        ));
    }
    let bytes = fs::read(path).map_err(|err| {
        bsmr_error::bsmr_error!(
            bsmr_error::ErrorTag::Input,
            "read OCI descriptor `{}` for receipt: {err}",
            path.display()
        )
    })?;
    let descriptor: OciDescriptor = serde_json::from_slice(&bytes).map_err(|err| {
        bsmr_error::bsmr_error!(
            bsmr_error::ErrorTag::Input,
            "invalid OCI descriptor `{}`: {err}",
            path.display()
        )
    })?;
    if descriptor.media_type.trim().is_empty() {
        return Err(bsmr_error::bsmr_error!(
            bsmr_error::ErrorTag::Input,
            "OCI descriptor `{}` must declare a non-empty `mediaType`",
            path.display()
        ));
    }
    validate_sha256_digest("artifact.digest", &descriptor.digest)?;
    let annotated_td = descriptor
        .annotations
        .get(TASK_DEFINITION_ANNOTATION)
        .filter(|value| !value.trim().is_empty())
        .cloned();
    let field_td = descriptor
        .task_definition
        .filter(|value| !value.trim().is_empty());
    let task_definition = match (field_td, annotated_td) {
        (Some(field), Some(annotated)) if field != annotated => {
            return Err(bsmr_error::bsmr_error!(
                bsmr_error::ErrorTag::Input,
                "descriptor task_definition `{field}` disagrees with annotation `{annotated}`"
            ));
        }
        (Some(field), _) => Some(field),
        (None, annotated) => annotated,
    };
    Ok(OutputMetadata {
        digest: descriptor.digest,
        image: descriptor.image.filter(|value| !value.trim().is_empty()),
        task_definition,
    })
}

/// Normalizes a REAPI action digest (`<64hex>:<size>` or `sha256:<64hex>`) into `sha256:<64hex>`.
fn normalize_action_digest(raw: &str) -> bsmr_error::Result<String> {
    let normalized = if raw.starts_with("sha256:") {
        raw.to_owned()
    } else if let Some((hex, _size)) = raw.split_once(':') {
        format!("sha256:{hex}")
    } else {
        format!("sha256:{raw}")
    };
    validate_sha256_digest("artifact.action_digest", &normalized)?;
    Ok(normalized)
}
