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

//! Attaching command execution related data to Dice

use std::sync::Arc;

use async_trait::async_trait;
use bsmr_common::execution::DeclaredInputsPlatformKey;
use bsmr_common::execution::ExecutionPlatformKey;
use bsmr_core::execution_types::executor_config::CommandExecutorConfig;
use bsmr_core::execution_types::executor_config::CommandGenerationOptions;
use bsmr_core::execution_types::executor_config::Executor;
use bsmr_core::execution_types::executor_config::LocalExecutorOptions;
use bsmr_core::execution_types::executor_config::PathSeparatorKind;
use bsmr_core::fs::artifact_path_resolver::ArtifactFs;
use bsmr_error::BsmrErrorContext;
use bsmr_error::conversion::from_any_with_tag;
use bsmr_execute::execute::cache_uploader::UploadCache;
use bsmr_execute::execute::prepared::PreparedCommandExecutor;
use bsmr_execute::execute::prepared::PreparedCommandOptionalExecutor;
use bsmr_execute::re::manager::UnconfiguredRemoteExecutionClient;
use bsmr_execute::re::output_trees_download_config::OutputTreesDownloadConfig;
use dice::DiceComputations;
use dice::DiceData;
use dice::DiceDataBuilder;
use dice::UserComputationData;
use dupe::Dupe;
use remote_execution as RE;

use crate::actions::artifact::get_artifact_fs::GetArtifactFs;

pub struct CommandExecutorResponse {
    pub executor: Arc<dyn PreparedCommandExecutor>,
    pub platform: RE::Platform,
    pub declared_inputs_platform: Option<Result<RE::Platform, String>>,
    pub action_cache_checker: Arc<dyn PreparedCommandOptionalExecutor>,
    pub remote_dep_file_cache_checker: Arc<dyn PreparedCommandOptionalExecutor>,
    pub cache_uploader: Arc<dyn UploadCache>,
    pub output_trees_download_config: OutputTreesDownloadConfig,
}

pub trait SetCommandExecutor {
    fn set_command_executor(&mut self, init: Box<dyn HasCommandExecutor + Send + Sync + 'static>);
}

pub trait HasCommandExecutor {
    fn get_command_executor(
        &self,
        artifact_fs: &ArtifactFs,
        config: &CommandExecutorConfig,
    ) -> bsmr_error::Result<CommandExecutorResponse>;

    /// Constructs a local executor for internal test-setup helpers without applying
    /// platform-level remote-cache compatibility checks.
    fn get_local_command_executor(
        &self,
        artifact_fs: &ArtifactFs,
        options: &LocalExecutorOptions,
    ) -> bsmr_error::Result<CommandExecutorResponse> {
        let config = CommandExecutorConfig {
            executor: Executor::Local(options.dupe()),
            options: CommandGenerationOptions {
                path_separator: PathSeparatorKind::system_default(),
                output_paths_behavior: Default::default(),
                use_bazel_protocol_remote_persistent_workers: false,
                network_access: None,
            },
        };
        self.get_command_executor(artifact_fs, &config)
    }
}

impl SetCommandExecutor for UserComputationData {
    fn set_command_executor(
        &mut self,
        delegate: Box<dyn HasCommandExecutor + Send + Sync + 'static>,
    ) {
        self.data.set(HasCommandExecutorHolder { delegate })
    }
}

#[async_trait]
pub trait DiceHasCommandExecutor {
    async fn get_command_executor_from_dice(
        &mut self,
        config: &CommandExecutorConfig,
    ) -> bsmr_error::Result<CommandExecutorResponse>;

    /// Resolves a local executor for internal test-setup helpers.
    async fn get_local_command_executor_from_dice(
        &mut self,
        options: &LocalExecutorOptions,
    ) -> bsmr_error::Result<CommandExecutorResponse>;
}

#[async_trait]
impl DiceHasCommandExecutor for DiceComputations<'_> {
    /// Track execution identity before reading the per-command executor factory.
    async fn get_command_executor_from_dice(
        &mut self,
        config: &CommandExecutorConfig,
    ) -> bsmr_error::Result<CommandExecutorResponse> {
        drop(self.compute(&ExecutionPlatformKey).await?);
        drop(self.compute(&DeclaredInputsPlatformKey).await?);
        let artifact_fs = self.get_artifact_fs().await?;
        let holder = self
            .per_transaction_data()
            .data
            .get::<HasCommandExecutorHolder>()
            .map_err(|e| from_any_with_tag(e, bsmr_error::ErrorTag::Tier0))
            .bsmr_error_context("CommandExecutorDelegate should be set")?;
        holder.delegate.get_command_executor(&artifact_fs, config)
    }

    async fn get_local_command_executor_from_dice(
        &mut self,
        options: &LocalExecutorOptions,
    ) -> bsmr_error::Result<CommandExecutorResponse> {
        drop(self.compute(&ExecutionPlatformKey).await?);
        drop(self.compute(&DeclaredInputsPlatformKey).await?);
        let artifact_fs = self.get_artifact_fs().await?;
        let holder = self
            .per_transaction_data()
            .data
            .get::<HasCommandExecutorHolder>()
            .map_err(|e| from_any_with_tag(e, bsmr_error::ErrorTag::Tier0))
            .bsmr_error_context("CommandExecutorDelegate should be set")?;
        holder
            .delegate
            .get_local_command_executor(&artifact_fs, options)
    }
}

struct HasCommandExecutorHolder {
    delegate: Box<dyn HasCommandExecutor + Send + Sync + 'static>,
}

pub trait HasFallbackExecutorConfig {
    fn get_fallback_executor_config(&self) -> &Arc<CommandExecutorConfig>;
}

impl HasFallbackExecutorConfig for DiceComputations<'_> {
    fn get_fallback_executor_config(&self) -> &Arc<CommandExecutorConfig> {
        self.per_transaction_data()
            .data
            .get::<Arc<CommandExecutorConfig>>()
            .expect("CommandExecutorConfig should be set")
    }
}

pub fn set_fallback_executor_config(data: &mut DiceData, config: Arc<CommandExecutorConfig>) {
    data.set(config)
}

pub trait SetReClient {
    fn set_re_client(&mut self, re_client: UnconfiguredRemoteExecutionClient);
}

pub trait GetReClient {
    fn get_re_client(&self) -> UnconfiguredRemoteExecutionClient;
}

impl SetReClient for UserComputationData {
    fn set_re_client(&mut self, re_client: UnconfiguredRemoteExecutionClient) {
        self.data.set(re_client);
    }
}

impl GetReClient for UserComputationData {
    fn get_re_client(&self) -> UnconfiguredRemoteExecutionClient {
        self.data
            .get::<UnconfiguredRemoteExecutionClient>()
            .expect("Materializer should be set")
            .dupe()
    }
}

#[derive(Debug, Clone, Copy, Dupe)]
pub struct InvalidationTrackingConfig {
    pub enabled: bool,
}

pub trait SetInvalidationTrackingConfig {
    fn set_invalidation_tracking_config(&mut self, enabled: bool);
}

pub trait GetInvalidationTrackingConfig {
    fn get_invalidation_tracking_config(&self) -> InvalidationTrackingConfig;
}

impl SetInvalidationTrackingConfig for DiceDataBuilder {
    fn set_invalidation_tracking_config(&mut self, enabled: bool) {
        self.set(InvalidationTrackingConfig { enabled });
    }
}

impl GetInvalidationTrackingConfig for DiceComputations<'_> {
    fn get_invalidation_tracking_config(&self) -> InvalidationTrackingConfig {
        *self
            .global_data()
            .get::<InvalidationTrackingConfig>()
            .expect("InvalidationTrackingConfig should be set")
    }
}
