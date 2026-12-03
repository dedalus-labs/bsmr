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

use std::ops::ControlFlow;
use std::sync::Arc;

use async_trait::async_trait;
use bsmr_action_metadata_proto::REMOTE_DEP_FILE_KEY;
use bsmr_action_metadata_proto::RemoteDepFile;
use bsmr_core::fs::artifact_path_resolver::ArtifactFs;
use bsmr_core::fs::project_rel_path::ProjectRelativePath;
use bsmr_execute::execute::action_digest::ActionDigest;
use bsmr_execute::execute::action_digest::ActionDigestKind;
use bsmr_execute::execute::dep_file_digest::DepFileDigest;
use bsmr_execute::execute::executor_stage_async;
use bsmr_execute::execute::kind::CommandExecutionKind;
use bsmr_execute::execute::kind::RemoteCommandExecutionDetails;
use bsmr_execute::execute::manager::CommandExecutionManager;
use bsmr_execute::execute::manager::CommandExecutionManagerExt;
use bsmr_execute::execute::prepared::PreparedCommand;
use bsmr_execute::execute::prepared::PreparedCommandOptionalExecutor;
use bsmr_execute::execute::result::CommandExecutionResult;
use bsmr_execute::knobs::ExecutorGlobalKnobs;
use bsmr_execute::materialize::materializer::Materializer;
use bsmr_execute::re::action_identity::ReActionIdentity;
use bsmr_execute::re::manager::ManagedRemoteExecutionClient;
use bsmr_execute::re::output_trees_download_config::OutputTreesDownloadConfig;
use bsmr_execute::re::remote_action_result::ActionCacheResult;
use bsmr_util::time_span::TimeSpan;
use dice_futures::cancellation::CancellationContext;
use dupe::Dupe;
use prost::Message;
use remote_execution::TActionResult2;
use remote_execution::TDigest;

use crate::incremental_actions_helper::save_content_based_incremental_state;
use crate::re::download::DownloadResult;
use crate::re::download::download_action_results;
use crate::re::paranoid_download::ParanoidDownloader;
use crate::sqlite::incremental_state_db::IncrementalDbState;

pub struct ActionCacheChecker {
    pub artifact_fs: ArtifactFs,
    pub materializer: Arc<dyn Materializer>,
    pub incremental_db_state: Arc<IncrementalDbState>,
    pub re_client: ManagedRemoteExecutionClient,
    pub re_action_key: Option<String>,
    pub upload_all_actions: bool,
    pub knobs: ExecutorGlobalKnobs,
    pub paranoid: Option<ParanoidDownloader>,
    pub deduplicate_get_digests_ttl_calls: bool,
    pub output_trees_download_config: OutputTreesDownloadConfig,
}

enum CacheType {
    ActionCache,
    RemoteDepFileCache(DepFileDigest),
}

impl CacheType {
    fn to_proto(&self) -> bsmr_data::CacheType {
        match self {
            CacheType::ActionCache => bsmr_data::CacheType::ActionCache,
            CacheType::RemoteDepFileCache(_) => bsmr_data::CacheType::RemoteDepFileCache,
        }
    }
}

async fn query_action_cache_and_download_result(
    // Differentiate between regular action cache look up and remote dep file based look up
    cache_type: CacheType,
    artifact_fs: &ArtifactFs,
    materializer: &Arc<dyn Materializer>,
    incremental_db_state: &Arc<IncrementalDbState>,
    re_client: &ManagedRemoteExecutionClient,
    re_action_key: &Option<String>,
    paranoid: &Option<ParanoidDownloader>,
    action_digest: &ActionDigest,
    command: &PreparedCommand<'_, '_>,
    manager: CommandExecutionManager,
    cancellations: &CancellationContext,
    upload_all_actions: bool,
    log_action_keys: bool,
    details: RemoteCommandExecutionDetails,
    deduplicate_get_digests_ttl_calls: bool,
    output_trees_download_config: &OutputTreesDownloadConfig,
) -> ControlFlow<CommandExecutionResult, CommandExecutionManager> {
    let request = command.request;
    let action_blobs = &command.prepared_action.action_and_blobs.blobs;
    let digest_config = command.digest_config;

    let digest = match &cache_type {
        CacheType::RemoteDepFileCache(key) => key.dupe().coerce::<ActionDigestKind>(),
        CacheType::ActionCache => action_digest.dupe(),
    };

    let action_cache_response = executor_stage_async(
        bsmr_data::CacheQuery {
            action_digest: digest.to_string(),
            cache_type: cache_type.to_proto().into(),
        },
        re_client.action_cache(digest.dupe(), &command.prepared_action.platform),
    )
    .await;

    let identity = None; // TODO(#503): implement this
    if upload_all_actions {
        if let Err(e) = re_client
            .upload(
                artifact_fs.fs(),
                materializer,
                action_blobs,
                ProjectRelativePath::empty(),
                request.paths().input_directory(),
                identity,
                digest_config,
                deduplicate_get_digests_ttl_calls,
            )
            .await
        {
            return ControlFlow::Break(manager.error("upload", e));
        }
    }

    let response = match action_cache_response {
        Err(e) => {
            return ControlFlow::Break(manager.error("remote_action_cache", e));
        }
        Ok(Some(response)) => response,
        Ok(None) => return ControlFlow::Continue(manager),
    };

    let action_exit_code = response.action_result.exit_code;

    let dep_file_metadata: Option<RemoteDepFile> = match &cache_type {
        CacheType::ActionCache => None,
        CacheType::RemoteDepFileCache(_) => {
            let metadata = response
                .action_result
                .execution_metadata
                .auxiliary_metadata
                .iter()
                .find(|k| k.type_url == REMOTE_DEP_FILE_KEY);

            if metadata.is_none() {
                // No entry found
                return ControlFlow::Continue(manager);
            }
            let dep_file_entry = match RemoteDepFile::decode(metadata.unwrap().value.as_slice()) {
                Ok(entry) => entry,
                Err(e) => {
                    return ControlFlow::Break(manager.error("remote_dep_file", e));
                }
            };
            Some(dep_file_entry)
        }
    };

    match outputs_in_cas(re_client, &response.action_result).await {
        Ok(true) => {}
        Ok(false) => {
            tracing::info!(
                "Action cache entry {} names outputs the CAS no longer holds; running the action",
                digest,
            );
            return ControlFlow::Continue(manager);
        }
        Err(e) => return ControlFlow::Break(manager.error("remote_action_cache_outputs", e)),
    }

    let identity = ReActionIdentity::new(
        command.target,
        re_action_key.as_deref(),
        command.request.paths(),
    );

    let response = ActionCacheResult(response, cache_type.to_proto());
    let res = download_action_results(
        request,
        TimeSpan::start_now(),
        materializer.as_ref(),
        re_client,
        digest_config,
        manager,
        &identity,
        bsmr_data::CacheHit {
            action_digest: digest.to_string(),
            action_key: if log_action_keys {
                Some(identity.action_key.clone())
            } else {
                None
            },
            cache_type: cache_type.to_proto().into(),
        }
        .into(),
        request.paths(),
        request.outputs(),
        details,
        &response,
        paranoid.as_ref(),
        cancellations,
        action_exit_code,
        artifact_fs,
        false,
        false,
        None,
        output_trees_download_config,
    )
    .await;

    let DownloadResult::Result(mut res) = res;
    match &cache_type {
        CacheType::RemoteDepFileCache(key) => {
            tracing::trace!(
                "Found an action result for remote dep file key`{}`, moving onto dep file verification",
                key,
            );
            res.dep_file_metadata = dep_file_metadata;
        }
        CacheType::ActionCache => {
            tracing::info!(
                "Action result is cached, skipping execution of:\n```\n$ {}\n```\n for action `{}`",
                command.request.all_args_str(),
                action_digest,
            );
            res.action_result = Some(response.0.action_result);
        }
    }

    if let Some(run_action_key) = request.run_action_key()
        && !request.outputs_cleanup
    {
        save_content_based_incremental_state(
            run_action_key.clone(),
            incremental_db_state,
            artifact_fs,
            &res,
        );
    }

    ControlFlow::Break(res)
}

/// Reports whether the CAS still holds every output file and tree an action result names.
///
/// An action cache entry outlives the blobs it names when the CAS evicts them. Such an entry is a
/// miss: serving it would fail later, when an output is materialized.
async fn outputs_in_cas(
    re_client: &ManagedRemoteExecutionClient,
    result: &TActionResult2,
) -> bsmr_error::Result<bool> {
    let digests: Vec<TDigest> = result
        .output_files
        .iter()
        .map(|file| file.digest.digest.clone())
        .chain(
            result
                .output_directories
                .iter()
                .map(|directory| directory.tree_digest.clone()),
        )
        .filter(|digest| digest.size_in_bytes > 0)
        .collect();
    if digests.is_empty() {
        return Ok(true);
    }
    let ttls = re_client.get_digests_ttl(digests).await?;
    Ok(ttls.digests_with_ttl.iter().all(|digest| digest.ttl > 0))
}

#[async_trait]
impl PreparedCommandOptionalExecutor for ActionCacheChecker {
    async fn maybe_execute(
        &self,
        command: &PreparedCommand<'_, '_>,
        manager: CommandExecutionManager,
        cancellations: &CancellationContext,
    ) -> ControlFlow<CommandExecutionResult, CommandExecutionManager> {
        let action_digest = &command.prepared_action.action_and_blobs.action;
        let details = RemoteCommandExecutionDetails::new(
            action_digest.dupe(),
            *command.request.remote_dep_file_key(),
            self.re_client.get_session_id().await.ok(),
            self.re_client.use_case,
            &command.prepared_action.platform,
            false,
        );
        let cache_type = CacheType::ActionCache;
        let manager = manager.with_execution_kind(command_execution_kind_for_cache_type(
            &cache_type,
            details.clone(),
        ));
        query_action_cache_and_download_result(
            cache_type,
            &self.artifact_fs,
            &self.materializer,
            &self.incremental_db_state,
            &self.re_client,
            &self.re_action_key,
            &self.paranoid,
            action_digest,
            command,
            manager,
            cancellations,
            self.upload_all_actions,
            self.knobs.log_action_keys,
            details,
            self.deduplicate_get_digests_ttl_calls,
            &self.output_trees_download_config,
        )
        .await
    }
}

pub struct RemoteDepFileCacheChecker {
    pub artifact_fs: ArtifactFs,
    pub materializer: Arc<dyn Materializer>,
    pub incremental_db_state: Arc<IncrementalDbState>,
    pub re_client: ManagedRemoteExecutionClient,
    pub re_action_key: Option<String>,
    pub upload_all_actions: bool,
    pub knobs: ExecutorGlobalKnobs,
    pub paranoid: Option<ParanoidDownloader>,
    pub deduplicate_get_digests_ttl_calls: bool,
    pub output_trees_download_config: OutputTreesDownloadConfig,
}

#[async_trait]
impl PreparedCommandOptionalExecutor for RemoteDepFileCacheChecker {
    async fn maybe_execute(
        &self,
        command: &PreparedCommand<'_, '_>,
        manager: CommandExecutionManager,
        cancellations: &CancellationContext,
    ) -> ControlFlow<CommandExecutionResult, CommandExecutionManager> {
        // If the remote dep file key is not set, just fallback to the next execution method
        let remote_dep_file_key = match command.request.remote_dep_file_key() {
            None => {
                return ControlFlow::Continue(manager);
            }
            Some(key) => key.dupe(),
        };

        let cache_type = CacheType::RemoteDepFileCache(remote_dep_file_key);
        let action_digest = remote_dep_file_key.dupe().coerce::<ActionDigestKind>();
        let details = RemoteCommandExecutionDetails::new(
            action_digest.dupe(),
            Some(remote_dep_file_key.dupe()),
            self.re_client.get_session_id().await.ok(),
            self.re_client.use_case,
            &command.prepared_action.platform,
            false,
        );
        let manager = manager.with_execution_kind(command_execution_kind_for_cache_type(
            &cache_type,
            details.clone(),
        ));

        query_action_cache_and_download_result(
            cache_type,
            &self.artifact_fs,
            &self.materializer,
            &self.incremental_db_state,
            &self.re_client,
            &self.re_action_key,
            &self.paranoid,
            &action_digest,
            command,
            manager,
            cancellations,
            self.upload_all_actions,
            self.knobs.log_action_keys,
            details,
            self.deduplicate_get_digests_ttl_calls,
            &self.output_trees_download_config,
        )
        .await
    }
}

fn command_execution_kind_for_cache_type(
    cache_type: &CacheType,
    details: RemoteCommandExecutionDetails,
) -> CommandExecutionKind {
    match cache_type {
        CacheType::ActionCache => CommandExecutionKind::ActionCache { details },
        CacheType::RemoteDepFileCache(_) => CommandExecutionKind::RemoteDepFileCache { details },
    }
}
