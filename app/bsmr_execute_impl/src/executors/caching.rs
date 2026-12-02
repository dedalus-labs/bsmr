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

use std::fmt::Debug;
use std::sync::Arc;
use std::time::SystemTime;

use async_trait::async_trait;
use bsmr_action_metadata_proto::REMOTE_DEP_FILE_KEY;
use bsmr_common::file_ops::metadata::TrackedFileDigest;
use bsmr_core::bsmr_env;
use bsmr_core::content_hash::ContentBasedPathHash;
use bsmr_core::execution_types::executor_config::RePlatformFields;
use bsmr_core::fs::artifact_path_resolver::ArtifactFs;
use bsmr_directory::directory::entry::DirectoryEntry;
use bsmr_error::BsmrErrorContext;
use bsmr_events::dispatch::span_async;
use bsmr_execute::digest::CasDigestToReExt;
use bsmr_execute::digest_config::DigestConfig;
use bsmr_execute::directory::ActionDirectoryMember;
use bsmr_execute::directory::directory_to_re_tree;
use bsmr_execute::execute::action_digest_and_blobs::ActionDigestAndBlobs;
use bsmr_execute::execute::blobs::ActionBlobs;
use bsmr_execute::execute::cache_uploader::CacheUploadInfo;
use bsmr_execute::execute::cache_uploader::CacheUploadOutcome;
use bsmr_execute::execute::cache_uploader::CacheUploadResults;
use bsmr_execute::execute::cache_uploader::DepFileCacheUploadOutcome;
use bsmr_execute::execute::cache_uploader::IntoRemoteDepFile;
use bsmr_execute::execute::cache_uploader::UploadCache;
use bsmr_execute::execute::result::CommandExecutionResult;
use bsmr_execute::materialize::materializer::CasDownloadInfo;
use bsmr_execute::materialize::materializer::DeclareArtifactPayload;
use bsmr_execute::materialize::materializer::Materializer;
use bsmr_execute::re::client::ActionCacheWriteType;
use bsmr_execute::re::manager::ManagedRemoteExecutionClient;
use dupe::Dupe;
use futures::future;
use futures::future::FutureExt;
use gazebo::prelude::VecExt;
use prost::Message;
use remote_execution::DigestWithStatus;
use remote_execution::NamedDigest;
use remote_execution::TActionResult2;
use remote_execution::TAny;
use remote_execution::TCode;
use remote_execution::TDirectory2;
use remote_execution::TExecutedActionMetadata;
use remote_execution::TFile;
use remote_execution::TStatus;
use remote_execution::TTimestamp;

use crate::executors::action_cache_upload_permission_checker::ActionCacheUploadPermissionChecker;
use crate::executors::to_re_platform::RePlatformFieldsToRePlatform;

// Whether to throw errors when cache uploads fail (primarily for tests).
fn error_on_cache_upload() -> bsmr_error::Result<bool> {
    bsmr_env!(
        "BSMR_TEST_ERROR_ON_CACHE_UPLOAD",
        bool,
        applicability = testing
    )
}

/// A PreparedCommandExecutor that will write to cache after invoking the inner executor
pub struct CacheUploader {
    artifact_fs: ArtifactFs,
    materializer: Arc<dyn Materializer>,
    re_client: ManagedRemoteExecutionClient,
    platform: RePlatformFields,
    max_bytes: Option<u64>,
    cache_upload_permission_checker: Arc<ActionCacheUploadPermissionChecker>,
    deduplicate_get_digests_ttl_calls: bool,
}

impl CacheUploader {
    pub fn new(
        artifact_fs: ArtifactFs,
        materializer: Arc<dyn Materializer>,
        re_client: ManagedRemoteExecutionClient,
        platform: RePlatformFields,
        max_bytes: Option<u64>,
        cache_upload_permission_checker: Arc<ActionCacheUploadPermissionChecker>,
        deduplicate_get_digests_ttl_calls: bool,
    ) -> CacheUploader {
        CacheUploader {
            artifact_fs,
            materializer,
            re_client,
            platform,
            max_bytes,
            cache_upload_permission_checker,
            deduplicate_get_digests_ttl_calls,
        }
    }

    /// Retains a CAS recipe for outputs after their successful cache upload.
    async fn declare_uploaded_outputs(
        &self,
        result: &CommandExecutionResult,
    ) -> bsmr_error::Result<()> {
        let artifacts = result
            .outputs
            .iter()
            .map(|(output, artifact)| {
                let content_hash = output
                    .has_content_based_path()
                    .then(|| artifact.content_based_path_hash());
                Ok(DeclareArtifactPayload {
                    path: output
                        .as_ref()
                        .resolve(&self.artifact_fs, content_hash.as_ref())?
                        .into_path(),
                    artifact: artifact.dupe(),
                    configuration_path: None,
                })
            })
            .collect::<bsmr_error::Result<Vec<_>>>()?;
        self.materializer
            .declare_cas_many(
                Arc::new(CasDownloadInfo::new_declared(self.re_client.use_case)),
                artifacts,
            )
            .await
    }

    /// Upload an action result to the RE action cache, assuming conditions for the upload are met:
    /// the action must have been successful and must have run locally (not much point in caching
    /// something that ran on RE and is already cached), and cache uploads must be enabled for this particular action.
    /// The CacheUploader should only be used if cache uploads are enabled.
    async fn upload_local_outputs(
        &self,
        info: &CacheUploadInfo<'_>,
        result: &CommandExecutionResult,
        action_digest_and_blobs: &ActionDigestAndBlobs,
        error_on_cache_upload: bool,
        has_depfile_entry: bool,
    ) -> bsmr_error::Result<(CacheUploadOutcome, Option<TActionResult2>)> {
        let digest = action_digest_and_blobs.action;
        let digest_str = digest.to_string();
        let output_bytes = result.calc_output_size_bytes();

        let (outcome, action_result_for_dep_file) = span_async(
            bsmr_data::CacheUploadStart {
                key: Some(info.target.as_proto_action_key()),
                name: Some(info.target.as_proto_action_name()),
                action_digest: digest_str.clone(),
            },
            async {
                let mut file_digests = Vec::new();
                let mut tree_digests = Vec::new();

                let (outcome, action_result_for_dep_file) = async {
                    if let Some(max_bytes) = self.max_bytes {
                        if output_bytes > max_bytes {
                            return (
                                CacheUploadOutcome::RejectedOutputExceedsLimit { max_bytes },
                                None,
                            );
                        }
                    }

                    if let Err(outcome) = self
                        .check_upload_permission(info)
                        .await
                        .unwrap_or_else(|error| Err(CacheUploadOutcome::FailedOther { error }))
                    {
                        return (outcome, None);
                    }

                    // upload Action to CAS.
                    // This is necessary when writing to the ActionCache through CAS, since CAS needs to inspect the Action related to the ActionResult.
                    // Without storing the Action itself to CAS, ActionCache writes would fail.
                    if let Err(error) = self
                        .re_client
                        .upload_files_and_directories(
                            vec![],
                            vec![],
                            action_digest_and_blobs.blobs.to_inlined_blobs(),
                        )
                        .await
                    {
                        return (
                            CacheUploadOutcome::FailedUploadActionBlobs {
                                error: error.into(),
                            },
                            None,
                        );
                    }

                    // upload ActionResult to ActionCache
                    let action_result: TActionResult2 = match self
                        .upload_files_and_directories(
                            result,
                            &mut file_digests,
                            &mut tree_digests,
                            info.digest_config,
                        )
                        .await
                    {
                        Ok(Ok(result)) => result,
                        Ok(Err(outcome)) => return (outcome, None),
                        Err(error) => {
                            return (CacheUploadOutcome::FailedUploadOutputs { error }, None);
                        }
                    };
                    // Skip expensive clone if it's not needed
                    let result_for_dep_file = has_depfile_entry.then(|| action_result.clone());

                    if let Err(error) = self
                        .re_client
                        .write_action_result(
                            digest,
                            action_result,
                            &self.platform.to_re_platform(),
                            ActionCacheWriteType::LocalCacheUpload,
                        )
                        .await
                    {
                        return (
                            CacheUploadOutcome::FailedWriteActionResult {
                                error: error.into(),
                            },
                            None,
                        );
                    }

                    if let Err(error) = self.declare_uploaded_outputs(result).await {
                        return (CacheUploadOutcome::FailedOther { error }, None);
                    }

                    (CacheUploadOutcome::Success, result_for_dep_file)
                }
                .await;

                let cache_upload_end_event = bsmr_data::CacheUploadEnd {
                    key: Some(info.target.as_proto_action_key()),
                    name: Some(info.target.as_proto_action_name()),
                    action_digest: digest_str.clone(),
                    success: outcome.uploaded(),
                    error: outcome.error(),
                    re_error_code: outcome.re_error_code(),
                    file_digests: file_digests.into_map(|d| d.to_string()),
                    tree_digests: tree_digests.into_map(|d| d.to_string()),
                    output_bytes: Some(output_bytes),
                };
                (
                    (
                        outcome.log_and_create_result(&digest_str, error_on_cache_upload),
                        action_result_for_dep_file,
                    ),
                    Box::new(cache_upload_end_event),
                )
            },
        )
        .await;
        Ok((outcome?, action_result_for_dep_file))
    }

    /// Upload an action result with additional information about dep files to the RE action cache.
    /// The conditions for the upload are: the action must have been successful and produced a depfile
    /// and cache uploads must have been enabled for this action.
    async fn upload_dep_file(
        &self,
        info: &CacheUploadInfo<'_>,
        result: &CommandExecutionResult,
        action_result: Option<TActionResult2>,
        dep_file_bundle: &mut dyn IntoRemoteDepFile,
        remote_dep_file_action: &ActionDigestAndBlobs,
        error_on_cache_upload: bool,
    ) -> bsmr_error::Result<CacheUploadOutcome> {
        let remote_dep_file_key = remote_dep_file_action.action.to_string();
        span_async(
            bsmr_data::DepFileUploadStart {
                key: Some(info.target.as_proto_action_key()),
                name: Some(info.target.as_proto_action_name()),
                remote_dep_file_key: remote_dep_file_key.clone(),
            },
            async {
                let outcome = async {
                    let mut action_result = action_result.ok_or(
                        DepFileReActionResultMissingError(remote_dep_file_key.clone()),
                    )?;

                    if let Err(rejected) = self.check_upload_permission(info).await? {
                        return Ok(rejected);
                    }
                    let remote_dep_file = dep_file_bundle
                        .make_remote_dep_file(
                            info.digest_config,
                            &self.artifact_fs,
                            self.materializer.as_ref(),
                            result,
                        )
                        .await?
                        .ok_or_else(|| {
                            DepFileUploadNoDeclaredDepFiles(remote_dep_file_key.clone())
                        })?;

                    let digest = remote_dep_file_action.action;
                    let dep_file_tany = TAny {
                        type_url: REMOTE_DEP_FILE_KEY.to_owned(),
                        value: remote_dep_file.encode_to_vec(),
                        ..Default::default()
                    };
                    action_result.execution_metadata.auxiliary_metadata = vec![dep_file_tany];

                    // upload Action to CAS.
                    // This is necessary when writing to the ActionCache through CAS, since CAS needs to inspect the Action related to the ActionResult.
                    // Without storing the Action itself to CAS, ActionCache writes would fail.
                    self.re_client
                        .upload_files_and_directories(
                            vec![],
                            vec![],
                            remote_dep_file_action.blobs.to_inlined_blobs(),
                        )
                        .await?;

                    // upload ActionResult to ActionCache
                    self.re_client
                        .write_action_result(
                            digest,
                            action_result,
                            &self.platform.to_re_platform(),
                            ActionCacheWriteType::RemoteDepFile,
                        )
                        .await?;

                    Ok(CacheUploadOutcome::Success)
                }
                .await
                .unwrap_or_else(|error| CacheUploadOutcome::FailedOther { error });

                let end_event = bsmr_data::DepFileUploadEnd {
                    key: Some(info.target.as_proto_action_key()),
                    name: Some(info.target.as_proto_action_name()),
                    remote_dep_file_key: remote_dep_file_key.clone(),
                    success: outcome.uploaded(),
                    error: outcome.error(),
                    re_error_code: outcome.re_error_code(),
                };
                (
                    outcome.log_and_create_result(&remote_dep_file_key, error_on_cache_upload),
                    end_event,
                )
            },
        )
        .await
    }

    async fn check_upload_permission(
        &self,
        info: &CacheUploadInfo<'_>,
    ) -> bsmr_error::Result<Result<(), CacheUploadOutcome>> {
        let outcome = if let Err(reason) = self
            .cache_upload_permission_checker
            .has_permission_to_upload_to_cache(&self.re_client, &self.platform, info.digest_config)
            .await?
        {
            Err(CacheUploadOutcome::RejectedPermissionDenied { reason })
        } else {
            Ok(())
        };
        Ok(outcome)
    }

    async fn upload_files_and_directories(
        &self,
        result: &CommandExecutionResult,
        file_digests: &mut Vec<TrackedFileDigest>,
        tree_digests: &mut Vec<TrackedFileDigest>,
        digest_config: DigestConfig,
    ) -> bsmr_error::Result<Result<TActionResult2, CacheUploadOutcome>> {
        let mut upload_futs = vec![];
        let mut output_files: Vec<TFile> = Vec::new();
        let mut output_directories: Vec<TDirectory2> = Vec::new();

        for (requested, value) in &result.outputs {
            let output = requested.as_ref().resolve(
                &self.artifact_fs,
                requested
                    .has_content_based_path()
                    .then_some(ContentBasedPathHash::OutputArtifact)
                    .as_ref(),
            )?;
            // A content-based output's placeholder path is reused by the next action that writes
            // it, so the bytes are read from the action's own read-only content-hash path.
            let source = requested.as_ref().resolve(
                &self.artifact_fs,
                requested
                    .has_content_based_path()
                    .then(|| value.content_based_path_hash())
                    .as_ref(),
            )?;
            match value.entry().as_ref() {
                DirectoryEntry::Leaf(ActionDirectoryMember::File(f)) => {
                    output_files.push(TFile {
                        digest: DigestWithStatus {
                            digest: f.digest.to_re(),
                            status: TStatus {
                                code: TCode::OK,
                                message: String::new(),
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                        name: output.path().to_string(),
                        executable: f.is_executable,
                        ..Default::default()
                    });

                    let fut = async move {
                        let name = self
                            .artifact_fs
                            .fs()
                            .resolve(source.path())
                            .as_maybe_relativized_str()?
                            .to_owned();

                        self.re_client
                            .upload_files_and_directories(
                                vec![NamedDigest {
                                    name,
                                    digest: f.digest.to_re(),
                                    ..Default::default()
                                }],
                                vec![],
                                vec![],
                            )
                            .await
                    };

                    file_digests.push(f.digest.dupe());
                    upload_futs.push(fut.boxed());
                }
                DirectoryEntry::Dir(d) => {
                    let tree = directory_to_re_tree(d);
                    let mut action_blobs = ActionBlobs::new(digest_config);
                    let tree_digest = action_blobs.add_protobuf_message(&tree, digest_config);

                    output_directories.push(TDirectory2 {
                        path: output.path().to_string(),
                        tree_digest: tree_digest.to_re(),
                        root_directory_digest: d.fingerprint().to_re(),
                        ..Default::default()
                    });

                    let identity = None; // TODO(#503): implement this
                    let fut = async move {
                        self.re_client
                            .upload(
                                self.artifact_fs.fs(),
                                &self.materializer,
                                &action_blobs,
                                source.path(),
                                &d.dupe().as_immutable(),
                                identity,
                                digest_config,
                                self.deduplicate_get_digests_ttl_calls,
                            )
                            .await
                            .map(|_| ())
                    };

                    upload_futs.push(fut.boxed());
                    tree_digests.push(tree_digest);
                }
                DirectoryEntry::Leaf(
                    ActionDirectoryMember::Symlink(..) | ActionDirectoryMember::ExternalSymlink(..),
                ) => {
                    // Bail, there is something that is not a file here and we don't handle this.
                    // This will happen if the value is a symlink. The primary output of a command
                    // being a symlink is probably unlikely. Unfortunately, we can't represent this
                    // in RE's action output, so we either have to lie about the output and pretend
                    // it's a file, or bail.
                    return Ok(Err(CacheUploadOutcome::RejectedSymlinkOutput));
                }
            }
        }

        let uploads = async {
            bsmr_util::future::try_join_all(upload_futs)
                .await
                .bsmr_error_context("Error uploading outputs")?;

            Ok(())
        };

        let std_streams = async {
            result
                .report
                .std_streams
                .clone()
                .into_re(&self.re_client, digest_config)
                .await
                .bsmr_error_context("Error accessing std_streams")
        };

        let ((), std_streams) = future::try_join(uploads, std_streams).await?;

        let worker = "".to_owned();

        let (stdout_raw, stdout_digest) = std_streams.stdout.into_raw_or_digest();
        let (stderr_raw, stderr_digest) = std_streams.stderr.into_raw_or_digest();

        let result = TActionResult2 {
            output_files,
            output_directories,
            exit_code: 0,
            stdout_raw,
            stdout_digest,
            stderr_raw,
            stderr_digest,
            execution_metadata: TExecutedActionMetadata {
                worker,
                execution_dir: "".to_owned(),
                execution_start_timestamp: systemtime_to_ttimestamp(
                    result.report.timing.start_time,
                )?,
                execution_completed_timestamp: systemtime_to_ttimestamp(
                    result.report.timing.end_time(),
                )?,
                execution_attempts: 1,
                ..Default::default()
            },
            ..Default::default()
        };

        Ok(Ok(result))
    }
}

#[derive(Debug, bsmr_error::Error)]
#[error("Missing action result for dep file key `{0}`")]
#[bsmr(tag = Tier0)]
struct DepFileReActionResultMissingError(String);

#[derive(Debug, bsmr_error::Error)]
#[error("No dep files were declared, nothing to upload for dep file key `{0}`")]
#[bsmr(tag = Input)]
struct DepFileUploadNoDeclaredDepFiles(String);

#[async_trait]
impl UploadCache for CacheUploader {
    async fn upload(
        &self,
        info: &CacheUploadInfo<'_>,
        res: &CommandExecutionResult,
        re_result: Option<TActionResult2>,
        dep_file_bundle: Option<&mut dyn IntoRemoteDepFile>,
        action_digest_and_blobs: &ActionDigestAndBlobs,
    ) -> bsmr_error::Result<CacheUploadResults> {
        let error_on_cache_upload = error_on_cache_upload().bsmr_error_context("cache_upload")?;

        let (cache_upload_outcome, action_result) = if res.was_locally_executed() {
            tracing::debug!(
                "Uploading action result for `{}`",
                action_digest_and_blobs.action
            );
            // TODO(bobyf, torozco) should these be critical sections?
            self.upload_local_outputs(
                info,
                res,
                action_digest_and_blobs,
                error_on_cache_upload,
                dep_file_bundle.is_some(),
            )
            .await?
        } else if dep_file_bundle.is_some() {
            (CacheUploadOutcome::HadDepFileBundle, re_result)
        } else {
            tracing::info!(
                "Cache upload for `{}` not attempted",
                action_digest_and_blobs.action
            );
            (CacheUploadOutcome::NonLocalExecution, None)
        };

        let should_upload_dep_file =
            res.was_locally_executed() || res.was_remotely_executed() || res.was_action_cache_hit();

        let (dep_file_cache_upload_outcome, dep_file_cache_upload_key) = match dep_file_bundle {
            Some(dep_file_bundle) if should_upload_dep_file => {
                let remote_dep_file_action = dep_file_bundle.remote_dep_file_action(
                    info.digest_config,
                    info.mergebase,
                    info.re_platform,
                );
                (
                    DepFileCacheUploadOutcome::attempted(
                        self.upload_dep_file(
                            info,
                            res,
                            action_result,
                            dep_file_bundle,
                            &remote_dep_file_action,
                            error_on_cache_upload,
                        )
                        .await?,
                    ),
                    Some(remote_dep_file_action.action.coerce()),
                )
            }
            Some(..) => {
                tracing::info!(
                    "Dep file cache upload for `{}` not attempted: unsupported execution kind",
                    action_digest_and_blobs.action
                );
                (DepFileCacheUploadOutcome::UnsupportedExecutionKind, None)
            }
            None => {
                tracing::info!(
                    "Dep file cache upload for `{}` not attempted: no dep file bundle",
                    action_digest_and_blobs.action
                );
                (DepFileCacheUploadOutcome::NoDepFileBundle, None)
            }
        };

        Ok(CacheUploadResults {
            cache_upload_outcome,
            dep_file_cache_upload_outcome,
            dep_file_cache_upload_key,
        })
    }
}

fn systemtime_to_ttimestamp(time: SystemTime) -> bsmr_error::Result<TTimestamp> {
    let duration = time.duration_since(SystemTime::UNIX_EPOCH)?;
    Ok(TTimestamp {
        seconds: duration
            .as_secs()
            .try_into()
            .bsmr_error_context("Invalid duration")?,
        // Max 1B so it won't wrap around.
        nanos: duration.subsec_nanos() as _,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cache_upload_result_maps_rejections() {
        assert_eq!(
            bsmr_data::UploadResult::RejectedOutputExceedsLimit,
            CacheUploadOutcome::RejectedOutputExceedsLimit { max_bytes: 1 }.to_proto(),
        );
        assert_eq!(
            bsmr_data::UploadResult::RejectedPermissionDenied,
            CacheUploadOutcome::RejectedPermissionDenied {
                reason: "denied".to_owned(),
            }
            .to_proto(),
        );
        assert_eq!(
            bsmr_data::UploadResult::RejectedSymlinkOutput,
            CacheUploadOutcome::RejectedSymlinkOutput.to_proto(),
        );
    }

    #[test]
    fn test_cache_upload_result_maps_failures() {
        let mk_error = || bsmr_error::bsmr_error!(bsmr_error::ErrorTag::Tier0, "boom");

        assert_eq!(
            bsmr_data::UploadResult::FailedUploadActionBlobs,
            CacheUploadOutcome::FailedUploadActionBlobs { error: mk_error() }.to_proto(),
        );
        assert_eq!(
            bsmr_data::UploadResult::FailedUploadOutputs,
            CacheUploadOutcome::FailedUploadOutputs { error: mk_error() }.to_proto(),
        );
        assert_eq!(
            bsmr_data::UploadResult::FailedWriteActionResult,
            CacheUploadOutcome::FailedWriteActionResult { error: mk_error() }.to_proto(),
        );
        assert_eq!(
            bsmr_data::UploadResult::FailedOther,
            CacheUploadOutcome::FailedOther { error: mk_error() }.to_proto(),
        );
    }

    #[test]
    fn test_dep_file_cache_upload_not_attempted_reasons_map_to_not_attempted() {
        assert_eq!(
            bsmr_data::UploadResult::NotAttempted,
            DepFileCacheUploadOutcome::NoDepFileBundle.to_proto(),
        );
        assert_eq!(
            bsmr_data::UploadResult::NotAttempted,
            DepFileCacheUploadOutcome::UnsupportedExecutionKind.to_proto(),
        );
    }
}
