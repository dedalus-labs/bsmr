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
use std::sync::OnceLock;

use bsmr_build_api::actions::execute::dice_data::CommandExecutorResponse;
use bsmr_build_api::actions::execute::dice_data::HasCommandExecutor;
use bsmr_cli_proto::client_context::HostPlatformOverride;
use bsmr_cli_proto::common_build_options::ExecutionStrategy;
use bsmr_core::bsmr_env;
use bsmr_core::execution_types::executor_config::CacheUploadBehavior;
use bsmr_core::execution_types::executor_config::CommandExecutorConfig;
use bsmr_core::execution_types::executor_config::CommandGenerationOptions;
use bsmr_core::execution_types::executor_config::Executor;
use bsmr_core::execution_types::executor_config::HybridExecutionLevel;
use bsmr_core::execution_types::executor_config::LocalExecutorOptions;
use bsmr_core::execution_types::executor_config::MetaInternalExtraParams;
use bsmr_core::execution_types::executor_config::PathSeparatorKind;
use bsmr_core::execution_types::executor_config::ReGangWorker;
use bsmr_core::execution_types::executor_config::RePlatformFields;
use bsmr_core::execution_types::executor_config::RemoteEnabledExecutor;
use bsmr_core::execution_types::executor_config::RemoteEnabledExecutorOptions;
use bsmr_core::execution_types::executor_config::RemoteExecutorDependency;
use bsmr_core::execution_types::executor_config::RemoteExecutorOptions;
use bsmr_core::execution_types::executor_config::RemoteExecutorUseCase;
use bsmr_core::fs::artifact_path_resolver::ArtifactFs;
use bsmr_core::fs::project::ProjectRoot;
use bsmr_events::daemon_id::DaemonId;
use bsmr_execute::execute::blocking::BlockingExecutor;
use bsmr_execute::execute::cache_uploader::NoOpCacheUploader;
use bsmr_execute::execute::cache_uploader::force_cache_upload;
use bsmr_execute::execute::local_cache::LocalActionCache;
use bsmr_execute::execute::prepared::NoOpCommandOptionalExecutor;
use bsmr_execute::execute::prepared::PreparedCommandExecutor;
use bsmr_execute::execute::prepared::PreparedCommandOptionalExecutor;
use bsmr_execute::execute::request::ExecutorPreference;
use bsmr_execute::knobs::ExecutorGlobalKnobs;
use bsmr_execute::materialize::materializer::Materializer;
use bsmr_execute::re::manager::ManagedRemoteExecutionClient;
use bsmr_execute::re::manager::ReConnectionHandle;
use bsmr_execute::re::output_trees_download_config::OutputTreesDownloadConfig;
use bsmr_execute_impl::executors::action_cache::ActionCacheChecker;
use bsmr_execute_impl::executors::action_cache::RemoteDepFileCacheChecker;
use bsmr_execute_impl::executors::action_cache_upload_permission_checker::ActionCacheUploadPermissionChecker;
use bsmr_execute_impl::executors::caching::CacheUploader;
use bsmr_execute_impl::executors::hybrid::FallbackTracker;
use bsmr_execute_impl::executors::hybrid::HybridExecutor;
use bsmr_execute_impl::executors::local::ForkserverAccess;
use bsmr_execute_impl::executors::local::LocalExecutionBackend;
use bsmr_execute_impl::executors::local::LocalExecutor;
use bsmr_execute_impl::executors::local_cache::LocalActionCacheChecker;
use bsmr_execute_impl::executors::local_cache::LocalActionCacheUploader;
use bsmr_execute_impl::executors::re::ReExecutor;
use bsmr_execute_impl::executors::stacked::StackedExecutor;
use bsmr_execute_impl::executors::to_re_platform::RePlatformFieldsToRePlatform;
use bsmr_execute_impl::executors::worker::WorkerPool;
use bsmr_execute_impl::low_pass_filter::LowPassFilter;
use bsmr_execute_impl::re::paranoid_download::ParanoidDownloader;
use bsmr_execute_impl::sqlite::incremental_state_db::IncrementalDbState;
use bsmr_resource_control::memory_tracker::MemoryTrackerHandle;
use dupe::Dupe;
use host_sharing::HostSharingBroker;

/// For each bsmr invocations, we'll have a single CommandExecutorFactory. This contains shared
/// state used by all command executor strategies.
pub struct CommandExecutorFactory {
    re_connection: Arc<ReConnectionHandle>,
    // TODO(cjhopman): This should probably be a global limit, otherwise simultaneous commands may
    // use more resources than intended (this might no longer be accurate since only instances
    // sharing the same DICE context should be allowed to proceed concurrently, and we only have
    // one CommandExecutorFactory per DICE context).
    host_sharing_broker: Arc<HostSharingBroker>,
    low_pass_filter: Arc<LowPassFilter>,
    materializer: Arc<dyn Materializer>,
    blocking_executor: Arc<dyn BlockingExecutor>,
    strategy: ExecutionStrategy,
    executor_global_knobs: ExecutorGlobalKnobs,
    upload_all_actions: bool,
    forkserver: ForkserverAccess,
    skip_cache_read: bool,
    skip_cache_write: bool,
    project_root: ProjectRoot,
    worker_pool: Arc<WorkerPool>,
    paranoid: Option<ParanoidDownloader>,
    materialize_failed_inputs: bool,
    materialize_failed_outputs: bool,
    /// Cache permission checks per command.
    cache_upload_permission_checker: Arc<ActionCacheUploadPermissionChecker>,
    fallback_tracker: Arc<FallbackTracker>,
    re_use_case_override: Option<RemoteExecutorUseCase>,
    memory_tracker: Option<MemoryTrackerHandle>,
    incremental_db_state: Arc<IncrementalDbState>,
    deduplicate_get_digests_ttl_calls: bool,
    output_trees_download_config: OutputTreesDownloadConfig,
    daemon_id: DaemonId,
    backend: LocalExecutionBackend,
    declared_inputs: Result<LocalExecutionBackend, String>,
}

impl CommandExecutorFactory {
    pub fn new(
        re_connection: Arc<ReConnectionHandle>,
        host_sharing_broker: HostSharingBroker,
        low_pass_filter: LowPassFilter,
        materializer: Arc<dyn Materializer>,
        blocking_executor: Arc<dyn BlockingExecutor>,
        strategy: ExecutionStrategy,
        executor_global_knobs: ExecutorGlobalKnobs,
        upload_all_actions: bool,
        forkserver: ForkserverAccess,
        skip_cache_read: bool,
        skip_cache_write: bool,
        project_root: ProjectRoot,
        worker_pool: Arc<WorkerPool>,
        paranoid: Option<ParanoidDownloader>,
        materialize_failed_inputs: bool,
        materialize_failed_outputs: bool,
        re_use_case_override: Option<RemoteExecutorUseCase>,
        memory_tracker: Option<MemoryTrackerHandle>,
        incremental_db_state: Arc<IncrementalDbState>,
        deduplicate_get_digests_ttl_calls: bool,
        output_trees_download_config: OutputTreesDownloadConfig,
        daemon_id: DaemonId,
        backend: LocalExecutionBackend,
        declared_inputs: Result<LocalExecutionBackend, String>,
    ) -> Self {
        let cache_upload_permission_checker = Arc::new(ActionCacheUploadPermissionChecker::new());

        Self {
            re_connection,
            host_sharing_broker: Arc::new(host_sharing_broker),
            low_pass_filter: Arc::new(low_pass_filter),
            materializer,
            blocking_executor,
            strategy,
            executor_global_knobs,
            upload_all_actions,
            forkserver,
            skip_cache_read,
            skip_cache_write,
            project_root,
            worker_pool,
            paranoid,
            materialize_failed_inputs,
            materialize_failed_outputs,
            cache_upload_permission_checker,
            fallback_tracker: Arc::new(FallbackTracker::new()),
            re_use_case_override,
            memory_tracker,
            incremental_db_state,
            deduplicate_get_digests_ttl_calls,
            output_trees_download_config,
            daemon_id,
            backend,
            declared_inputs,
        }
    }

    fn get_prepared_re_client(
        &self,
        use_case: RemoteExecutorUseCase,
    ) -> ManagedRemoteExecutionClient {
        let use_case = self.re_use_case_override.unwrap_or(use_case);
        self.re_connection.get_client().with_use_case(use_case)
    }
}

#[allow(clippy::large_enum_variant)]
#[derive(bsmr_error::Error, Debug)]
#[bsmr(input)]
enum ExecutorCompatibilityError {
    #[error("The desired execution strategy (`{0:?}`) is incompatible with the local executor")]
    LocalIncompatible(ExecutionStrategy),
    #[error(
        "The desired execution strategy (`{0:?}`) is incompatible with the executor config that was selected: {1:?}"
    )]
    SelectedConfig(ExecutionStrategy, CommandExecutorConfig),
    #[error(
        "`[bsmr_re_client]` configures a remote endpoint, but the selected execution platform disables remote execution and remote caching. Use `prelude//platforms:default`, set `remote_cache_enabled = True` or `remote_enabled = True` on the platform's `CommandExecutorConfig`, or remove `[bsmr_re_client]` from `.bsmr`."
    )]
    RemoteClientUnusedByPlatform,
}

impl CommandExecutorFactory {
    /// Builds a command executor and optionally rejects local-only platforms when `[bsmr_re_client]` is configured.
    fn get_command_executor_inner(
        &self,
        artifact_fs: &ArtifactFs,
        executor_config: &CommandExecutorConfig,
        enforce_remote_client_compatibility: bool,
    ) -> bsmr_error::Result<CommandExecutorResponse> {
        // 30GB is the max RE can currently support.
        const DEFAULT_RE_MAX_INPUT_FILE_BYTES: u64 = 30 * 1024 * 1024 * 1024;

        let local_executor_new = |options: &LocalExecutorOptions| {
            let worker_pool = if options.use_persistent_workers {
                Some(self.worker_pool.dupe())
            } else {
                None
            };
            LocalExecutor::new(
                artifact_fs.clone(),
                self.materializer.dupe(),
                self.incremental_db_state.dupe(),
                self.blocking_executor.dupe(),
                self.host_sharing_broker.dupe(),
                self.project_root.root().to_owned(),
                self.forkserver.dupe(),
                self.executor_global_knobs.dupe(),
                worker_pool,
                self.memory_tracker.dupe(),
                self.daemon_id.dupe(),
            )
            .with_declared_inputs(Some(self.declared_inputs.clone()))
        };

        let declared_inputs_platform = Some(
            self.declared_inputs
                .as_ref()
                .map(LocalExecutionBackend::platform)
                .map_err(Clone::clone),
        );

        let local_cache_new = || -> bsmr_error::Result<(
            Arc<dyn PreparedCommandOptionalExecutor>,
            Arc<dyn bsmr_execute::execute::cache_uploader::UploadCache>,
        )> {
            let cache = Arc::new(LocalActionCache::open()?);
            let checker: Arc<dyn PreparedCommandOptionalExecutor> = if self.skip_cache_read {
                Arc::new(NoOpCommandOptionalExecutor {})
            } else {
                Arc::new(LocalActionCacheChecker {
                    artifact_fs: artifact_fs.clone(),
                    materializer: self.materializer.dupe(),
                    incremental_db_state: self.incremental_db_state.dupe(),
                    blocking_executor: self.blocking_executor.dupe(),
                    cache: cache.dupe(),
                })
            };
            let uploader: Arc<dyn bsmr_execute::execute::cache_uploader::UploadCache> =
                if self.skip_cache_write {
                    Arc::new(NoOpCacheUploader {})
                } else {
                    Arc::new(LocalActionCacheUploader {
                        artifact_fs: artifact_fs.clone(),
                        blocking_executor: self.blocking_executor.dupe(),
                        cache,
                    })
            };
            Ok((checker, uploader))
        };

        if !matches!(self.backend, LocalExecutionBackend::Host) {
            if self.strategy.ban_local() {
                return Err(ExecutorCompatibilityError::LocalIncompatible(self.strategy).into());
            }
            let (action_cache_checker, cache_uploader) = match &self.backend {
                LocalExecutionBackend::Namespace(_) | LocalExecutionBackend::Seatbelt(_) => {
                    local_cache_new()?
                }
                LocalExecutionBackend::Firecracker(_) => (
                    Arc::new(NoOpCommandOptionalExecutor {})
                        as Arc<dyn PreparedCommandOptionalExecutor>,
                    Arc::new(NoOpCacheUploader {})
                        as Arc<dyn bsmr_execute::execute::cache_uploader::UploadCache>,
                ),
                LocalExecutionBackend::Host => unreachable!("host executor handled below"),
            };
            return Ok(CommandExecutorResponse {
                executor: Arc::new(
                    local_executor_new(&LocalExecutorOptions {
                        use_persistent_workers: false,
                    })
                    .with_backend(self.backend.clone()),
                ),
                platform: self.backend.platform(),
                declared_inputs_platform: None,
                action_cache_checker,
                remote_dep_file_cache_checker: Arc::new(NoOpCommandOptionalExecutor {}),
                cache_uploader,
                output_trees_download_config: self.output_trees_download_config.dupe(),
            });
        }

        if !bsmr_core::is_open_source() && !cfg!(fbcode_build) {
            static WARN: OnceLock<()> = OnceLock::new();
            WARN.get_or_init(|| {
                tracing::warn!("Cargo build detected: disabling remote execution and caching!")
            });

            if self.strategy.ban_local() {
                return Err(ExecutorCompatibilityError::LocalIncompatible(self.strategy).into());
            }

            let (action_cache_checker, cache_uploader) = local_cache_new()?;
            return Ok(CommandExecutorResponse {
                executor: Arc::new(local_executor_new(&LocalExecutorOptions::default())),
                platform: Default::default(),
                declared_inputs_platform,
                action_cache_checker,
                remote_dep_file_cache_checker: Arc::new(NoOpCommandOptionalExecutor {}),
                cache_uploader,
                output_trees_download_config: self.output_trees_download_config.dupe(),
            });
        }

        let remote_executor_new = |options: &RemoteExecutorOptions,
                                   re_use_case: &RemoteExecutorUseCase,
                                   re_action_key: &Option<String>,
                                   remote_cache_enabled: bool,
                                   dependencies: &[RemoteExecutorDependency],
                                   gang_workers: &[ReGangWorker],
                                   priority: Option<i32>| {
            ReExecutor {
                artifact_fs: artifact_fs.clone(),
                project_fs: self.project_root.clone(),
                materializer: self.materializer.dupe(),
                incremental_db_state: self.incremental_db_state.dupe(),
                re_client: self.get_prepared_re_client(*re_use_case),
                re_action_key: re_action_key.clone(),
                re_max_queue_time: options.re_max_queue_time,
                re_resource_units: options.re_resource_units,
                knobs: self.executor_global_knobs.dupe(),
                skip_cache_read: self.skip_cache_read || !remote_cache_enabled,
                skip_cache_write: self.skip_cache_write || !remote_cache_enabled,
                paranoid: self.paranoid.dupe(),
                materialize_failed_inputs: self.materialize_failed_inputs,
                materialize_failed_outputs: self.materialize_failed_outputs,
                dependencies: dependencies.to_vec(),
                gang_workers: gang_workers.to_vec(),
                deduplicate_get_digests_ttl_calls: self.deduplicate_get_digests_ttl_calls,
                output_trees_download_config: self.output_trees_download_config.dupe(),
                priority,
            }
        };

        let response = match &executor_config.executor {
            Executor::None => None,
            Executor::Local(local) => {
                if enforce_remote_client_compatibility
                    && bsmr_core::is_open_source()
                    && self.re_connection.has_remote_address()
                    && !(self.skip_cache_read && self.skip_cache_write)
                {
                    return Err(ExecutorCompatibilityError::RemoteClientUnusedByPlatform.into());
                }
                if self.strategy.ban_local() {
                    None
                } else {
                    let (action_cache_checker, cache_uploader) = local_cache_new()?;
                    Some(CommandExecutorResponse {
                        executor: Arc::new(local_executor_new(local)),
                        platform: Default::default(),
                        declared_inputs_platform,
                        action_cache_checker,
                        remote_dep_file_cache_checker: Arc::new(NoOpCommandOptionalExecutor {}),
                        cache_uploader,
                        output_trees_download_config: self.output_trees_download_config.dupe(),
                    })
                }
            }
            Executor::RemoteEnabled(remote_options) => {
                // NOTE: While we now have a legit flag for this, we keep the env var. This has been used
                // in remediating prod incidents in the past, and this is the kind of thing that can easily
                // become tribal knowledge. Keeping this does not hurt us.
                let disable_caching =
                    bsmr_env!("BSMR_TEST_DISABLE_CACHING", type=bool, applicability=testing)?
                        .unwrap_or(self.skip_cache_read);

                let disable_caching = disable_caching
                    || (!remote_options.remote_cache_enabled
                        && !remote_options.remote_dep_file_cache_enabled);

                // This is for test only as in real life, it would be silly to only use the remote dep file cache and not the regular cache
                // This will only do anything if cache is not disabled and remote dep file cache is enabled
                let only_remote_dep_file_cache = bsmr_env!(
                    "BSMR_TEST_ONLY_REMOTE_DEP_FILE_CACHE",
                    bool,
                    applicability = testing
                )?;

                let cache_checker_new = || -> (Arc<dyn PreparedCommandOptionalExecutor>, Arc<dyn PreparedCommandOptionalExecutor>) {
                    if disable_caching {
                        return (
                            Arc::new(NoOpCommandOptionalExecutor {}) as _,
                            Arc::new(NoOpCommandOptionalExecutor {}) as _,
                        );
                    }

                    let remote_dep_file_cache_checker: Arc<dyn PreparedCommandOptionalExecutor> =
                        if remote_options.remote_dep_file_cache_enabled {
                            Arc::new(RemoteDepFileCacheChecker {
                                artifact_fs: artifact_fs.clone(),
                                materializer: self.materializer.dupe(),
                                incremental_db_state: self.incremental_db_state.dupe(),
                                re_client: self.get_prepared_re_client(remote_options.re_use_case),
                                re_action_key: remote_options.re_action_key.clone(),
                                upload_all_actions: self.upload_all_actions,
                                knobs: self.executor_global_knobs.dupe(),
                                paranoid: self.paranoid.dupe(),
                                deduplicate_get_digests_ttl_calls: self.deduplicate_get_digests_ttl_calls,
                                output_trees_download_config: self.output_trees_download_config.dupe(),
                            }) as _
                        } else {
                            Arc::new(NoOpCommandOptionalExecutor {}) as _
                        };

                    let action_cache_checker: Arc<dyn PreparedCommandOptionalExecutor> =
                        if only_remote_dep_file_cache {
                            Arc::new(NoOpCommandOptionalExecutor {}) as _
                        } else {
                            Arc::new(ActionCacheChecker {
                                artifact_fs: artifact_fs.clone(),
                                materializer: self.materializer.dupe(),
                                incremental_db_state: self.incremental_db_state.dupe(),
                                re_client: self.get_prepared_re_client(remote_options.re_use_case),
                                re_action_key: remote_options.re_action_key.clone(),
                                upload_all_actions: self.upload_all_actions,
                                knobs: self.executor_global_knobs.dupe(),
                                paranoid: self.paranoid.dupe(),
                                deduplicate_get_digests_ttl_calls: self.deduplicate_get_digests_ttl_calls,
                                output_trees_download_config: self.output_trees_download_config.dupe(),
                            }) as _
                        };

                    (action_cache_checker, remote_dep_file_cache_checker)
                };

                let executor: Option<Arc<dyn PreparedCommandExecutor>> =
                    match &remote_options.executor {
                        RemoteEnabledExecutor::Local(local) if !self.strategy.ban_local() => {
                            Some(Arc::new(local_executor_new(local)))
                        }
                        RemoteEnabledExecutor::Remote(remote) if !self.strategy.ban_remote() => {
                            Some(Arc::new(remote_executor_new(
                                remote,
                                &remote_options.re_use_case,
                                &remote_options.re_action_key,
                                remote_options.remote_cache_enabled,
                                &remote_options.dependencies,
                                &remote_options.gang_workers,
                                remote_options.priority,
                            )))
                        }
                        RemoteEnabledExecutor::Hybrid {
                            local,
                            remote,
                            level,
                        } if !self.strategy.ban_hybrid() => {
                            let re_max_input_files_bytes = remote
                                .re_max_input_files_bytes
                                .unwrap_or(DEFAULT_RE_MAX_INPUT_FILE_BYTES);
                            let local = local_executor_new(local);
                            let remote = remote_executor_new(
                                remote,
                                &remote_options.re_use_case,
                                &remote_options.re_action_key,
                                remote_options.remote_cache_enabled,
                                &remote_options.dependencies,
                                &remote_options.gang_workers,
                                remote_options.priority,
                            );
                            let executor_preference = self.strategy.hybrid_preference();
                            let low_pass_filter = self.low_pass_filter.dupe();
                            let fallback_tracker = self.fallback_tracker.dupe();

                            if self.paranoid.is_some() {
                                let executor_preference = executor_preference
                                    .and(ExecutorPreference::DefaultErasePreferences)?;

                                let (action_cache_checker, remote_dep_file_cache_checker) =
                                    cache_checker_new();
                                Some(Arc::new(HybridExecutor {
                                    local,
                                    remote: StackedExecutor {
                                        optional1: action_cache_checker,
                                        optional2: remote_dep_file_cache_checker,
                                        fallback: remote,
                                    },
                                    level: HybridExecutionLevel::Full {
                                        fallback_on_failure: true,
                                        low_pass_filter: false,
                                    },
                                    executor_preference,
                                    re_max_input_files_bytes,
                                    low_pass_filter,
                                    fallback_tracker,
                                }))
                            } else {
                                Some(Arc::new(HybridExecutor {
                                    local,
                                    remote,
                                    level: *level,
                                    executor_preference,
                                    re_max_input_files_bytes,
                                    low_pass_filter,
                                    fallback_tracker,
                                }))
                            }
                        }
                        _ => None,
                    };

                let (action_cache_checker, remote_dep_file_cache_checker) =
                    if self.paranoid.is_some() {
                        (
                            Arc::new(NoOpCommandOptionalExecutor {}) as _,
                            Arc::new(NoOpCommandOptionalExecutor {}) as _,
                        )
                    } else {
                        cache_checker_new()
                    };

                let cache_uploader = if force_cache_upload()? {
                    Arc::new(CacheUploader::new(
                        artifact_fs.clone(),
                        self.materializer.dupe(),
                        self.get_prepared_re_client(remote_options.re_use_case),
                        remote_options.re_properties.clone(),
                        None,
                        self.cache_upload_permission_checker.dupe(),
                        self.deduplicate_get_digests_ttl_calls,
                    )) as _
                } else if disable_caching {
                    Arc::new(NoOpCacheUploader {}) as _
                } else if let CacheUploadBehavior::Enabled { max_bytes } =
                    remote_options.cache_upload_behavior
                {
                    Arc::new(CacheUploader::new(
                        artifact_fs.clone(),
                        self.materializer.dupe(),
                        self.get_prepared_re_client(remote_options.re_use_case),
                        remote_options.re_properties.clone(),
                        max_bytes,
                        self.cache_upload_permission_checker.dupe(),
                        self.deduplicate_get_digests_ttl_calls,
                    )) as _
                } else {
                    Arc::new(NoOpCacheUploader {}) as _
                };

                executor.map(|executor| CommandExecutorResponse {
                    executor,
                    platform: remote_options.re_properties.to_re_platform(),
                    declared_inputs_platform,
                    action_cache_checker,
                    remote_dep_file_cache_checker,
                    cache_uploader,
                    output_trees_download_config: self.output_trees_download_config.dupe(),
                })
            }
        };

        let response = response.ok_or_else(|| {
            ExecutorCompatibilityError::SelectedConfig(self.strategy, executor_config.clone())
        })?;
        Ok(response)
    }
}

impl HasCommandExecutor for CommandExecutorFactory {
    /// Bind the selected backend and its cache policy to one executor.
    fn get_command_executor(
        &self,
        artifact_fs: &ArtifactFs,
        executor_config: &CommandExecutorConfig,
    ) -> bsmr_error::Result<CommandExecutorResponse> {
        self.get_command_executor_inner(artifact_fs, executor_config, true)
    }

    /// Construct a local executor for internal test-setup helpers without platform RE checks.
    fn get_local_command_executor(
        &self,
        artifact_fs: &ArtifactFs,
        options: &LocalExecutorOptions,
    ) -> bsmr_error::Result<CommandExecutorResponse> {
        let executor_config = CommandExecutorConfig {
            executor: Executor::Local(options.dupe()),
            options: CommandGenerationOptions {
                path_separator: PathSeparatorKind::system_default(),
                output_paths_behavior: Default::default(),
                use_bazel_protocol_remote_persistent_workers: false,
                network_access: None,
            },
        };
        self.get_command_executor_inner(artifact_fs, &executor_config, false)
    }
}

trait ExecutionStrategyExt {
    fn ban_local(&self) -> bool;
    fn ban_remote(&self) -> bool;
    fn ban_hybrid(&self) -> bool;
    fn hybrid_preference(&self) -> ExecutorPreference;
}

impl ExecutionStrategyExt for ExecutionStrategy {
    fn ban_local(&self) -> bool {
        matches!(self, Self::RemoteOnly | Self::NoExecution)
    }

    fn ban_remote(&self) -> bool {
        matches!(self, Self::LocalOnly | Self::NoExecution)
    }

    fn ban_hybrid(&self) -> bool {
        matches!(self, Self::NoExecution)
    }

    fn hybrid_preference(&self) -> ExecutorPreference {
        match self {
            Self::HybridPreferLocal => ExecutorPreference::LocalPreferred,
            Self::HybridPreferRemote => ExecutorPreference::RemotePreferred,
            Self::LocalOnly => ExecutorPreference::LocalRequired,
            Self::RemoteOnly => ExecutorPreference::RemoteRequired,
            _ => ExecutorPreference::Default,
        }
    }
}

/// Returns the fallback executor configuration used when `build.execution_platforms` is unset.
pub fn get_default_executor_config(
    host_platform: HostPlatformOverride,
    remote_cache_enabled: bool,
) -> CommandExecutorConfig {
    let executor = if bsmr_core::is_open_source() {
        if remote_cache_enabled {
            Executor::RemoteEnabled(RemoteEnabledExecutorOptions {
                executor: RemoteEnabledExecutor::Local(LocalExecutorOptions::default()),
                re_properties: RePlatformFields::default(),
                re_use_case: RemoteExecutorUseCase::bsmr_default(),
                re_action_key: None,
                cache_upload_behavior: CacheUploadBehavior::Enabled { max_bytes: None },
                remote_cache_enabled: true,
                remote_dep_file_cache_enabled: false,
                dependencies: vec![],
                gang_workers: vec![],
                custom_image: None,
                meta_internal_extra_params: MetaInternalExtraParams::default_arc(),
                priority: None,
            })
        } else {
            Executor::Local(LocalExecutorOptions::default())
        }
    } else {
        Executor::RemoteEnabled(RemoteEnabledExecutorOptions {
            executor: RemoteEnabledExecutor::Hybrid {
                local: LocalExecutorOptions::default(),
                remote: RemoteExecutorOptions::default(),
                level: HybridExecutionLevel::Limited,
            },
            re_properties: get_default_re_properties(host_platform),
            re_use_case: RemoteExecutorUseCase::bsmr_default(),
            re_action_key: None,
            cache_upload_behavior: CacheUploadBehavior::Disabled,
            remote_cache_enabled: true,
            remote_dep_file_cache_enabled: false,
            dependencies: vec![],
            gang_workers: vec![],
            custom_image: None,
            meta_internal_extra_params: MetaInternalExtraParams::default_arc(),
            priority: None,
        })
    };

    CommandExecutorConfig {
        executor,
        options: CommandGenerationOptions {
            path_separator: get_default_path_separator(host_platform),
            output_paths_behavior: Default::default(),
            use_bazel_protocol_remote_persistent_workers: false,
            network_access: None,
        },
    }
}

fn get_default_re_properties(host_platform: HostPlatformOverride) -> RePlatformFields {
    let linux = &[("platform", "linux-remote-execution")];
    let macos = &[("platform", "mac"), ("subplatform", "any")];
    let windows = &[("platform", "windows")];

    let props = match host_platform {
        HostPlatformOverride::Linux => linux.as_slice(),
        HostPlatformOverride::MacOs => macos.as_slice(),
        HostPlatformOverride::Windows => windows.as_slice(),
        HostPlatformOverride::DefaultPlatform => match std::env::consts::OS {
            "linux" => linux.as_slice(),
            "macos" => macos.as_slice(),
            "windows" => windows.as_slice(),
            v => unimplemented!("no support yet for operating system `{}`", v),
        },
    };

    RePlatformFields {
        properties: Arc::new(
            props
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
        ),
    }
}

fn get_default_path_separator(host_platform: HostPlatformOverride) -> PathSeparatorKind {
    match host_platform {
        HostPlatformOverride::Linux => PathSeparatorKind::Unix,
        HostPlatformOverride::MacOs => PathSeparatorKind::Unix,
        HostPlatformOverride::Windows => PathSeparatorKind::Windows,
        HostPlatformOverride::DefaultPlatform => PathSeparatorKind::system_default(),
    }
}
