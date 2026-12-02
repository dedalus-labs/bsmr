//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Downloads one platform of a digest-pinned OCI image into an image layout directory.

use std::borrow::Cow;
use std::sync::Arc;

use allocative::Allocative;
use async_trait::async_trait;
use bsmr_artifact::artifact::build_artifact::BuildArtifact;
use bsmr_build_api::actions::Action;
use bsmr_build_api::actions::ActionExecutionCtx;
use bsmr_build_api::actions::UnregisteredAction;
use bsmr_build_api::actions::execute::action_executor::ActionExecutionKind;
use bsmr_build_api::actions::execute::action_executor::ActionExecutionMetadata;
use bsmr_build_api::actions::execute::action_executor::ActionOutputs;
use bsmr_build_api::actions::execute::error::ExecuteError;
use bsmr_build_api::artifact_groups::ArtifactGroup;
use bsmr_build_signals::env::WaitingData;
use bsmr_common::dependency_set::download_image;
use bsmr_common::file_ops::metadata::FileDigestConfig;
use bsmr_core::category::CategoryRef;
use bsmr_error::BsmrErrorContext;
use bsmr_error::conversion::from_any_with_tag;
use bsmr_execute::artifact_value::ArtifactValue;
use bsmr_execute::directory::INTERNER;
use bsmr_execute::entry::build_entry_from_disk;
use bsmr_execute::execute::command_executor::ActionExecutionTimingData;
use bsmr_execute::materialize::materializer::DeclareArtifactPayload;
use bsmr_hash::BsmrIndexSet;
use dupe::Dupe;
use pagable::Pagable;
use pagable::pagable_typetag;
use starlark::values::OwnedFrozenValue;

#[derive(Debug, bsmr_error::Error)]
#[bsmr(tag = Input)]
enum DownloadImageActionError {
    #[error("An image download writes exactly one layout directory, got {0} outputs")]
    WrongNumberOfOutputs(usize),
    #[error("The image layout for `{0}` is missing after its download")]
    MissingLayout(String),
}

/// An image reference, `<registry>/<path>@sha256:<digest>`, and the platform to keep.
#[derive(Debug, Allocative, Pagable)]
pub(crate) struct UnregisteredDownloadImageAction {
    reference: Arc<str>,
    platform: Arc<str>,
}

impl UnregisteredDownloadImageAction {
    pub(crate) fn new(reference: Arc<str>, platform: Arc<str>) -> Self {
        Self {
            reference,
            platform,
        }
    }
}

impl UnregisteredAction for UnregisteredDownloadImageAction {
    fn register(
        self: Box<Self>,
        outputs: BsmrIndexSet<BuildArtifact>,
        _starlark_data: Option<OwnedFrozenValue>,
        _error_handler: Option<OwnedFrozenValue>,
    ) -> bsmr_error::Result<Box<dyn Action>> {
        if outputs.len() != 1 {
            return Err(DownloadImageActionError::WrongNumberOfOutputs(outputs.len()).into());
        }
        Ok(Box::new(DownloadImageAction {
            outputs: outputs.into_iter().collect(),
            inner: *self,
        }))
    }
}

#[derive(Debug, Allocative, Pagable)]
struct DownloadImageAction {
    outputs: Box<[BuildArtifact]>,
    inner: UnregisteredDownloadImageAction,
}

#[pagable_typetag]
#[async_trait]
impl Action for DownloadImageAction {
    fn kind(&self) -> bsmr_data::ActionKind {
        bsmr_data::ActionKind::DownloadFile
    }

    fn inputs(&self) -> bsmr_error::Result<Cow<'_, [ArtifactGroup]>> {
        Ok(Cow::Borrowed(&[]))
    }

    fn outputs(&self) -> Cow<'_, [BuildArtifact]> {
        Cow::Borrowed(&self.outputs)
    }

    fn first_output(&self) -> &BuildArtifact {
        &self.outputs[0]
    }

    fn category(&self) -> CategoryRef<'_> {
        CategoryRef::unchecked_new("download_image")
    }

    fn identifier(&self) -> Option<&str> {
        Some(&self.inner.reference)
    }

    async fn execute(
        &self,
        ctx: &mut dyn ActionExecutionCtx,
        waiting_data: WaitingData,
    ) -> Result<(ActionOutputs, ActionExecutionMetadata), ExecuteError> {
        ctx.cleanup_outputs().await?;
        let output = self.first_output();
        let artifact_fs = ctx.fs();
        let project_fs = artifact_fs.fs();
        let rel_path = artifact_fs.resolve_build(output.get_path(), None)?;
        let layout = project_fs.resolve(&rel_path);
        download_image(
            &self.inner.reference,
            &self.inner.platform,
            layout.as_path(),
        )
        .await
        .map_err(|err| from_any_with_tag(err, bsmr_error::ErrorTag::Http))
        .with_bsmr_error_context(|| format!("Downloading `{}`", self.inner.reference))?;
        let (entry, _hashing_time) = build_entry_from_disk(
            layout,
            FileDigestConfig::build(ctx.digest_config().cas_digest_config()),
            ctx.blocking_executor(),
            project_fs.root(),
        )
        .await?;
        let entry = entry
            .ok_or_else(|| {
                DownloadImageActionError::MissingLayout(self.inner.reference.to_string())
            })?
            .map_dir(|dir| {
                dir.fingerprint(ctx.digest_config().as_directory_serializer())
                    .shared(&*INTERNER)
            });
        let value = ArtifactValue::new(entry, None);
        ctx.materializer()
            .declare_existing(vec![DeclareArtifactPayload {
                path: rel_path,
                artifact: value.dupe(),
                configuration_path: None,
            }])
            .await?;
        Ok((
            ActionOutputs::from_single(output.get_path().dupe(), value),
            ActionExecutionMetadata {
                execution_kind: ActionExecutionKind::Simple,
                timing: ActionExecutionTimingData::default(),
                input_files_bytes: None,
                waiting_data,
            },
        ))
    }
}
