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

use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

use allocative::Allocative;
use bsmr_build_api::interpreter::rule_defs::context::init_action_has_content_based_path_default;
use bsmr_build_api::interpreter::rule_defs::context::init_declare_output_has_content_based_path_default;
use bsmr_build_api::spawner::BsmrSpawner;
use bsmr_cli_proto::ConfigOverride;
use bsmr_cli_proto::unstable_dice_dump_request::DiceDumpFormat;
use bsmr_common::cas_digest::DigestAlgorithm;
use bsmr_common::cas_digest::DigestAlgorithmFamily;
use bsmr_common::config::cells::BsmrConfigBasedCells;
use bsmr_common::config::key::BsmrconfigKeyRef;
use bsmr_common::config::parse_bsmrconfig_metadata;
use bsmr_common::ignores::ignore_set::IgnoreSet;
use bsmr_common::init::DaemonStartupConfig;
use bsmr_common::init::RE_CLIENT_SECTION;
use bsmr_common::init::SystemWarningConfig;
use bsmr_common::init::Timeout;
use bsmr_common::invocation_paths::InvocationPaths;
use bsmr_common::io::IoProvider;
use bsmr_common::sqlite::sqlite_db::SqliteDb;
use bsmr_common::sqlite::sqlite_db::SqliteIdentity;
use bsmr_core::bsmr_env;
use bsmr_core::cells::name::CellName;
use bsmr_core::fs::project::ProjectRoot;
use bsmr_core::fs::project_rel_path::ProjectRelativePathBuf;
use bsmr_core::rollout_percentage::RolloutPercentage;
use bsmr_core::tag_result;
use bsmr_error::BsmrErrorContext;
use bsmr_error::ErrorTag;
use bsmr_error::bsmr_error;
use bsmr_events::daemon_id::DaemonId;
use bsmr_events::dispatch::EventDispatcher;
use bsmr_events::source::ChannelEventSource;
use bsmr_execute::digest_config::DigestConfig;
use bsmr_execute::execute::blocking::BlockingExecutor;
use bsmr_execute::execute::blocking::BsmrBlockingExecutor;
use bsmr_execute::execute::blocking::DirectIoExecutor;
use bsmr_execute::execute::local_cache::LocalActionCache;
use bsmr_execute::materialize::materializer::MaterializationMethod;
use bsmr_execute::materialize::materializer::Materializer;
use bsmr_execute::re::manager::ReConnectionManager;
use bsmr_execute_impl::executors::local::ForkserverAccess;
use bsmr_execute_impl::executors::namespace::NamespaceCache;
use bsmr_execute_impl::executors::seatbelt::SeatbeltCache;
use bsmr_execute_impl::materializers::deferred::AccessTimesUpdates;
use bsmr_execute_impl::materializers::deferred::DeferredMaterializer;
use bsmr_execute_impl::materializers::deferred::DeferredMaterializerConfigs;
use bsmr_execute_impl::materializers::deferred::TtlRefreshConfiguration;
use bsmr_execute_impl::materializers::deferred::clean_stale::CleanStaleConfig;
use bsmr_execute_impl::re::paranoid_download::ParanoidDownloader;
use bsmr_execute_impl::sqlite::incremental_state_db::IncrementalDbState;
use bsmr_execute_impl::sqlite::materializer_db::MaterializerState;
use bsmr_execute_impl::sqlite::materializer_db::MaterializerStateSqliteDb;
use bsmr_file_watcher::file_watcher::FileWatcher;
use bsmr_fs::cwd::WorkingDirectory;
use bsmr_hash::StdBsmrHashMap;
use bsmr_http::HttpClient;
use bsmr_http::HttpClientBuilder;
use bsmr_re_configuration::RemoteExecutionStaticMetadata;
use bsmr_re_configuration::RemoteExecutionStaticMetadataImpl;
use bsmr_resource_control::cgroup_tree::BsmrCgroupTree;
use bsmr_resource_control::memory_tracker;
use bsmr_resource_control::memory_tracker::MemoryTrackerHandle;
use bsmr_server_ctx::concurrency::ConcurrencyHandler;
use bsmr_server_ctx::ctx::LockedPreviousCommandData;
use bsmr_wrapper_common::invocation_id::TraceId;
use dupe::Dupe;
use futures::FutureExt;
use futures::future::BoxFuture;
use futures::future::Shared;
use gazebo::prelude::*;
use gazebo::variants::VariantName;
use host_sharing::NamedSemaphores;
use tokio::runtime::Handle;
use tokio::sync::Mutex;
use tracing::Instrument;

use crate::active_commands::ActiveCommandDropGuard;
use crate::ctx::BaseServerCommandContext;
use crate::daemon::check_working_dir;
use crate::daemon::disk_state::DiskStateOptions;
use crate::daemon::disk_state::delete_unknown_disk_state;
use crate::daemon::disk_state::maybe_initialize_incremental_sqlite_db;
use crate::daemon::disk_state::maybe_initialize_materializer_sqlite_db;
use crate::daemon::forkserver::maybe_launch_forkserver;
use crate::daemon::io_provider::create_io_provider;
use crate::daemon::server::BsmrdServerInitPreferences;
use crate::daemon::tenting_provider::create_tenting_acl_provider;

/// For a bsmrd process there is a single DaemonState created at startup and never destroyed.
#[derive(Allocative)]
pub struct DaemonState {
    pub paths: InvocationPaths,

    /// This holds the main data shared across different commands.
    pub(crate) data: Arc<DaemonStateData>,

    /// Our working directory.
    working_directory: WorkingDirectory,
}

/// DaemonStateData is the main shared data across all commands. It's lazily initialized on
/// the first command that requires it.
#[derive(Allocative)]
pub struct DaemonStateData {
    /// The Dice computation graph. Generally, we shouldn't add things to the DaemonStateData
    /// (or DaemonState) itself and instead they should be represented on the computation graph.
    ///
    /// The DICE graph is held by the concurrency handler to manage locking for concurrent commands
    pub(crate) dice_manager: Arc<ConcurrencyHandler>,

    /// Synced every time we run a command.
    pub(crate) file_watcher: Arc<dyn FileWatcher>,

    /// Settled every time we run a command.
    pub io: Arc<dyn IoProvider>,

    /// The RE connection, managed such that all build commands that are concurrently active uses
    /// the same connection. Once there are no active build commands, the connection will be
    /// terminated
    pub re_client_manager: Arc<ReConnectionManager>,

    /// Executor responsible for coordinating and rate limiting I/O.
    pub blocking_executor: Arc<dyn BlockingExecutor>,

    /// Most materializations go through the materializer, providing a single point
    /// where the most expensive network and fs IO operations are performed. It
    /// needs access to the `ReConnectionManager` to download from RE. It must
    /// live for the entire lifetime of the daemon, in order to allow deferred
    /// materializations to work properly between distinct build commands.
    pub(crate) materializer: Arc<dyn Materializer>,

    pub(crate) forkserver: ForkserverAccess,

    /// Retains one private namespace runtime across commands without trusting source paths.
    #[allocative(skip)]
    pub(crate) namespace_cache: Arc<NamespaceCache>,

    /// Retains one verified macOS Seatbelt probe across commands.
    #[allocative(skip)]
    pub(crate) seatbelt_cache: Arc<SeatbeltCache>,

    /// Whether to consult the offline-cache bsmr-out dir for network action
    /// outputs prior to running them. If no cached output exists, the action
    /// (download_file, cas_artifact) will execute normally.
    ///
    /// This supports fully-offline builds, where network actions like
    /// download_file have an execution component that is inherently non-local (
    /// e.g. making a HEAD request against the remote artifact to determine if
    /// it needs to be downloaded again).
    pub use_network_action_output_cache: bool,

    /// What bsmr state to store on disk, ex. materializer state on sqlite
    pub disk_state_options: DiskStateOptions,

    pub start_time: Instant,

    #[allocative(skip)]
    pub create_unhashed_outputs_lock: Arc<Mutex<()>>,

    /// A unique identifier for the materializer state.
    pub materializer_state_identity: Option<SqliteIdentity>,

    /// Whether to enable the restarter. This controls whether the client will attempt to restart
    /// the daemon when we hit an error.
    pub enable_restarter: bool,

    /// Http client used for materializer and RunAction implementations.
    pub http_client: HttpClient,

    /// If enabled, paranoid RE downloads.
    pub paranoid: Option<ParanoidDownloader>,

    /// Spawner
    pub spawner: Arc<BsmrSpawner>,

    /// Tags to be logged per command.
    pub tags: Vec<String>,

    /// Config used to display system warnings
    pub system_warning_config: SystemWarningConfig,

    /// Tracks memory usage. Used to make scheduling decisions.
    #[allocative(skip)]
    pub memory_tracker: Option<MemoryTrackerHandle>,

    /// Tracks data about previous command (e.g. configs)
    pub previous_command_data: Arc<LockedPreviousCommandData>,

    /// State of the Incremental Action DB for content-based hash paths
    #[allocative(skip)]
    pub incremental_db_state: Arc<IncrementalDbState>,

    /// A unique identifier for this instance of the daemon
    pub daemon_id: DaemonId,

    /// Cgroup path of the process that launched this daemon before Bsmr moved the daemon into its
    /// managed cgroup.
    pub daemon_originating_cgroup: Option<String>,

    /// Semaphores for running actions locally. These need to be shared across commands.
    #[allocative(skip)]
    pub named_semaphores_for_run_actions: Arc<NamedSemaphores>,

    /// Machine-wide local action cache shared across commands in this daemon.
    pub local_action_cache: Arc<LocalActionCache>,

    /// Configured byte budget for the machine-wide local action cache.
    pub local_action_cache_max_bytes: u64,

    /// The last background maintenance failure, reported on the next command's console.
    #[allocative(skip)]
    pub maintenance_failure: Arc<std::sync::Mutex<Option<bsmr_error::Error>>>,

    /// Completes when the background maintenance started with the daemon has finished.
    #[allocative(skip)]
    pub maintenance: Shared<BoxFuture<'static, ()>>,

    /// Active digest configuration used when collecting local cache closures.
    #[allocative(skip)]
    pub digest_config: DigestConfig,

    pub bsmrconfig_metadata: StdBsmrHashMap<String, String>,
}

impl DaemonStateData {
    pub async fn spawn_dice_dump(
        &self,
        path: &Path,
        format: DiceDumpFormat,
    ) -> bsmr_error::Result<()> {
        crate::daemon::dice_dump::dice_dump_spawn(self.dice_manager.unsafe_dice(), path, format)
            .await
    }
}

impl DaemonState {
    pub(crate) async fn new(
        paths: InvocationPaths,
        init_ctx: BsmrdServerInitPreferences,
        rt: &Handle,
        materializations: MaterializationMethod,
        working_directory: WorkingDirectory,
        cgroup_tree: Option<BsmrCgroupTree>,
        daemon_id: DaemonId,
    ) -> Result<Self, bsmr_error::Error> {
        let data = Self::init_data(
            paths.clone(),
            init_ctx,
            rt,
            materializations,
            cgroup_tree,
            daemon_id,
        )
        .await
        .map_err(|e| {
            e.context("Error initializing DaemonStateData")
                .tag([ErrorTag::DaemonStateInitFailed])
        })?;

        tracing::info!("Daemon state is ready.");

        let state = DaemonState {
            paths,
            data,
            working_directory,
        };
        Ok(state)
    }

    // Creates the initial DaemonStateData.
    // Starts up the watchman query.
    async fn init_data(
        paths: InvocationPaths,
        init_ctx: BsmrdServerInitPreferences,
        rt: &Handle,
        materializations: MaterializationMethod,
        cgroup_tree: Option<BsmrCgroupTree>,
        daemon_id: DaemonId,
    ) -> bsmr_error::Result<Arc<DaemonStateData>> {
        if bsmr_env!("BSMR_TEST_INIT_DAEMON_ERROR", bool, applicability = testing)? {
            // TODO(minglunli): Errors here don't actually make it to invocation records which should be fixed
            return Err(bsmr_error::bsmr_error!(
                ErrorTag::TestOnly,
                "Injected init daemon error"
            ));
        }

        let daemon_state_data_rt = rt.clone();
        let init_fut = async move {
            let fs = paths.project_root().clone();

            tracing::info!("Reading config...");
            // The client resolved `[bsmr_re_client]` with the command's `--config` and
            // `--config-file`, and the daemon's one RE connection must use exactly those values.
            let re_client_args: Vec<ConfigOverride> = init_ctx
                .daemon_startup_config
                .re_client
                .iter()
                .map(|(key, value)| {
                    ConfigOverride::flag_no_cell(&format!("{RE_CLIENT_SECTION}.{key}={value}"))
                })
                .collect();
            let legacy_cells =
                BsmrConfigBasedCells::parse_with_config_args(&fs, &re_client_args).await?;

            tracing::info!("Starting...");

            let cells = &legacy_cells.cell_resolver;
            let root_config = &legacy_cells
                .parse_single_cell(cells.root_cell(), &fs)
                .await?;

            let default_digest_algorithm =
                bsmr_env!("BSMR_DEFAULT_DIGEST_ALGORITHM", type=DigestAlgorithmFamily)?;

            let default_digest_algorithm =
                default_digest_algorithm.unwrap_or(DigestAlgorithmFamily::Sha256);

            let digest_algorithms = init_ctx
                .daemon_startup_config
                .digest_algorithms
                .as_ref()
                .map(|algos| {
                    algos
                        .split(',')
                        .map(DigestAlgorithmFamily::from_str)
                        .collect::<Result<_, _>>()
                })
                .transpose()
                .bsmr_error_context("Invalid digest_algorithms")?
                .unwrap_or_else(|| vec![default_digest_algorithm])
                .into_try_map(convert_algorithm_kind)?;

            let preferred_source_algorithm = init_ctx
                .daemon_startup_config
                .source_digest_algorithm
                .as_deref()
                .map(|a| convert_algorithm_kind(a.parse()?))
                .transpose()
                .bsmr_error_context("Invalid source_digest_algorithm")?;

            let digest_config =
                DigestConfig::leak_new(digest_algorithms, preferred_source_algorithm)
                    .bsmr_error_context("Error initializing DigestConfig")?;

            // TODO(rafaelc): merge configs from all cells once they are consistent
            let static_metadata = Arc::new(RemoteExecutionStaticMetadata::from_bsmr_config(
                root_config,
            )?);

            let mut ignore_specs: StdBsmrHashMap<CellName, IgnoreSet> = StdBsmrHashMap::default();
            for (cell, _) in cells.cells() {
                let config = legacy_cells.parse_single_cell(cell, &fs).await?;
                ignore_specs.insert(
                    cell,
                    IgnoreSet::from_ignore_spec(
                        config
                            .get(BsmrconfigKeyRef {
                                section: "project",
                                property: "ignore",
                            })
                            .unwrap_or(""),
                        cells.is_root_cell(cell),
                    )?,
                );
            }

            let disk_state_options = DiskStateOptions::new(root_config, materializations.dupe())?;

            let blocking_executor: Arc<dyn BlockingExecutor> =
                if cfg!(any(target_os = "macos", target_os = "windows")) {
                    Arc::new(DirectIoExecutor::new(fs.dupe())?)
                } else {
                    Arc::new(BsmrBlockingExecutor::default_concurrency(fs.dupe())?)
                };

            let (local_action_cache, local_cache_placement) =
                LocalActionCache::open(paths.output_path().as_path())?;
            tracing::info!("Restoring local cache hits by {local_cache_placement}");
            let local_action_cache = Arc::new(local_action_cache);
            let local_action_cache_max_bytes = local_action_cache.policy()?.max_bytes;

            let cache_dir_path = paths.cache_dir_path();
            let valid_cache_dirs = paths.valid_cache_dirs();
            let tmp_dir_path = paths.tmp_dir();

            let deferred_materializer_configs = {
                let defer_write_actions = root_config
                    .parse::<RolloutPercentage>(BsmrconfigKeyRef {
                        section: "bsmr",
                        property: "defer_write_actions",
                    })?
                    .unwrap_or_else(RolloutPercentage::never)
                    .roll();

                // RE will refresh any TTL < 1 hour, so we check twice an hour and refresh any TTL
                // < 1 hour.
                let ttl_refresh_frequency = root_config
                    .parse(BsmrconfigKeyRef {
                        section: "bsmr",
                        property: "ttl_refresh_frequency_seconds",
                    })?
                    .unwrap_or(1800);

                let ttl_refresh_min_ttl = root_config
                    .parse(BsmrconfigKeyRef {
                        section: "bsmr",
                        property: "ttl_refresh_min_ttl_seconds",
                    })?
                    .unwrap_or(3600);

                let ttl_refresh_enabled = root_config
                    .parse::<RolloutPercentage>(BsmrconfigKeyRef {
                        section: "bsmr",
                        property: "ttl_refresh_enabled",
                    })?
                    .unwrap_or_else(RolloutPercentage::never)
                    .roll();

                let update_access_times = AccessTimesUpdates::try_new_from_config_value(
                    root_config.get(BsmrconfigKeyRef {
                        section: "bsmr",
                        property: "update_access_times",
                    }),
                )?;

                let verbose_materializer_log = root_config
                    .parse(BsmrconfigKeyRef {
                        section: "bsmr",
                        property: "verbose_materializer_event_log",
                    })?
                    .unwrap_or(false);

                let clean_stale_config = CleanStaleConfig::from_bsmr_config(root_config)?;

                let disable_eager_write_dispatch = root_config
                    .parse::<RolloutPercentage>(BsmrconfigKeyRef {
                        section: "bsmr",
                        property: "disable_eager_write_dispatch",
                    })?
                    .unwrap_or_else(RolloutPercentage::never)
                    .roll();

                let eager_materialization_enabled = root_config
                    .parse::<RolloutPercentage>(BsmrconfigKeyRef {
                        section: "bsmr",
                        property: "eager_materialization_enabled",
                    })?
                    .unwrap_or_else(RolloutPercentage::never)
                    .roll();

                DeferredMaterializerConfigs {
                    materialize_final_artifacts: matches!(
                        materializations,
                        MaterializationMethod::Deferred
                    ),
                    defer_write_actions,
                    ttl_refresh: TtlRefreshConfiguration {
                        frequency: std::time::Duration::from_secs(ttl_refresh_frequency),
                        min_ttl: chrono::Duration::seconds(ttl_refresh_min_ttl),
                        enabled: ttl_refresh_enabled,
                    },
                    update_access_times,
                    verbose_materializer_log,
                    clean_stale_config,
                    disable_eager_write_dispatch,
                    eager_materialization_enabled,
                }
            };
            let disable_eager_write_dispatch =
                deferred_materializer_configs.disable_eager_write_dispatch;
            let eager_materialization_enabled =
                deferred_materializer_configs.eager_materialization_enabled;

            tracing::info!("Creating materializer...");
            let (io, _, (materializer_db, materializer_state), incremental_db_state) =
                futures::future::try_join4(
                    create_io_provider(
                        fs.dupe(),
                        digest_config.cas_digest_config(),
                        init_ctx.enable_trace_io,
                    ),
                    (blocking_executor.dupe() as Arc<dyn BlockingExecutor>).execute_io_inline(
                        || {
                            // Only this daemon's own state is prepared here. Collection walks
                            // every checkout and the shared caches, so it runs after startup.
                            delete_unknown_disk_state(&cache_dir_path, &valid_cache_dirs)?;
                            let report = bsmr_common::state_gc::prepare_state_root(
                                fs.root(),
                                &tmp_dir_path,
                            )?;
                            tracing::info!(
                                removed_tmp_entries = report.removed_tmp_entries,
                                reclaimed_bytes = report.reclaimed_bytes,
                                "prepared user state root"
                            );
                            Ok(())
                        },
                    ),
                    maybe_initialize_materializer_sqlite_db(
                        &disk_state_options,
                        paths.clone(),
                        blocking_executor.dupe() as Arc<dyn BlockingExecutor>,
                        root_config,
                        &deferred_materializer_configs,
                        digest_config,
                        &init_ctx,
                        &daemon_id,
                    ),
                    maybe_initialize_incremental_sqlite_db(
                        paths.clone(),
                        blocking_executor.dupe() as Arc<dyn BlockingExecutor>,
                        root_config,
                        &daemon_id,
                    ),
                )
                .await?;

            let http_client = http_client_from_startup_config(&init_ctx.daemon_startup_config)
                .await
                .bsmr_error_context("Error creating HTTP client")?
                .build();

            let incremental_db_state = Arc::new(incremental_db_state);

            let materializer_state_identity =
                materializer_db.as_ref().map(|d| d.identity().clone());

            let re_client_manager = Arc::new(ReConnectionManager::new(
                false,
                10,
                static_metadata.dupe(),
                Some(paths.re_logs_dir()),
                paths.output_path(),
                init_ctx.daemon_startup_config.paranoid,
                digest_config,
            ));
            let daemon_dispatcher = EventDispatcher::null();
            let materializer = Self::create_materializer(
                io.project_root().dupe(),
                digest_config,
                paths.output_dir(),
                re_client_manager.dupe(),
                blocking_executor.dupe(),
                materializations,
                deferred_materializer_configs,
                materializer_db,
                materializer_state,
                http_client.dupe(),
                daemon_dispatcher.dupe(),
                local_action_cache.dupe(),
            )?;

            tracing::info!("Creating memory tracker...");
            let memory_tracker = memory_tracker::create_memory_tracker(
                cgroup_tree,
                &init_ctx.daemon_startup_config.resource_control,
                &daemon_id,
            )
            .await?;

            // Create this after the materializer because it'll want to write to bsmr-out, and an Eden
            // materializer would create bsmr-out now.
            tracing::info!("Launching forkserver...");
            let forkserver = maybe_launch_forkserver(
                root_config,
                &paths.forkserver_state_dir(),
                memory_tracker.as_ref().map(|m| &m.cgroup_tree),
            )
            .await?;

            tracing::info!("Creating tenting ACL provider...");
            let tenting_acl_provider = create_tenting_acl_provider(paths.project_root());

            tracing::info!("Constructing DICE...");
            let dice = init_ctx
                .construct_dice(io.dupe(), digest_config, root_config, tenting_acl_provider)
                .await?;

            tracing::info!("Creating file watcher...");
            let file_watcher = <dyn FileWatcher>::new(
                paths.project_root(),
                root_config,
                cells.dupe(),
                ignore_specs,
            )
            .with_bsmr_error_context(|| {
                format!(
                    "Error creating a FileWatcher for project root `{}`",
                    paths.project_root()
                )
            })?;

            let use_network_action_output_cache = root_config
                .parse(BsmrconfigKeyRef {
                    section: "bsmr",
                    property: "use_network_action_output_cache",
                })?
                .unwrap_or(false);

            let create_unhashed_outputs_lock = Arc::new(Mutex::new(()));

            let enable_restarter = root_config
                .parse::<RolloutPercentage>(BsmrconfigKeyRef {
                    section: "bsmr",
                    property: "restarter",
                })?
                .unwrap_or_else(RolloutPercentage::never)
                .roll();

            let paranoid = if init_ctx.daemon_startup_config.paranoid {
                Some(ParanoidDownloader::new(
                    fs.clone(),
                    blocking_executor.dupe(),
                    re_client_manager.dupe(),
                    paths.paranoid_cache_dir(),
                ))
            } else {
                None
            };

            let remote_dep_files_enabled = root_config
                .parse(BsmrconfigKeyRef {
                    section: "build",
                    property: "remote_dep_file_cache_enabled",
                })?
                .unwrap_or(false);

            let action_freezing_enabled = init_ctx
                .daemon_startup_config
                .resource_control
                .enable_suspension;

            let tags = vec![
                format!("dice-detect-cycles:{}", dice.detect_cycles().variant_name()),
                // TODO(scottcao): Delete this tag since now hash all commands is always enabled.
                "hash-all-commands:true".to_owned(),
                format!(
                    "sqlite-materializer-state:{}",
                    disk_state_options.sqlite_materializer_state
                ),
                format!("paranoid:{}", paranoid.is_some()),
                format!("remote-dep-files:{}", remote_dep_files_enabled),
                format!(
                    "disable-eager-write-dispatch-v2:{}",
                    disable_eager_write_dispatch,
                ),
                format!("memory_tracker-enabled:{}", memory_tracker.is_some()),
                format!("action-freezing-enabled:{}", action_freezing_enabled),
                format!("has-cgroup:{}", memory_tracker.is_some()),
                format!("eager-materialization:{}", eager_materialization_enabled,),
            ];
            let system_warning_config = SystemWarningConfig::from_config(root_config)?;

            let declare_output_has_content_based_path_default =
                root_config.parse(BsmrconfigKeyRef {
                    section: "bsmr",
                    property: "declare_output_has_content_based_path_default",
                })?;
            init_declare_output_has_content_based_path_default(
                declare_output_has_content_based_path_default,
            )?;

            let action_has_content_based_path_default = root_config.parse(BsmrconfigKeyRef {
                section: "bsmr",
                property: "action_has_content_based_path_default",
            })?;
            init_action_has_content_based_path_default(action_has_content_based_path_default)?;

            // Kick off an initial sync eagerly. This gets Watchamn to start watching the path we care
            // about (potentially kicking off an initial crawl).
            // disable the eager spawn for watchman until we fix dice commit to avoid a panic TODO(bobyf)
            // tokio::task::spawn(watchman_query.sync());
            let maintenance_failure = Arc::new(std::sync::Mutex::new(None));
            let maintenance = collect_state_in_background(
                maintenance_failure.dupe(),
                fs.dupe(),
                blocking_executor.dupe(),
                local_action_cache.dupe(),
                local_action_cache_max_bytes,
                digest_config,
            );

            Ok(Arc::new(DaemonStateData {
                dice_manager: ConcurrencyHandler::new(dice),
                file_watcher,
                io,
                re_client_manager,
                blocking_executor,
                materializer,
                forkserver,
                namespace_cache: Arc::new(NamespaceCache::default()),
                seatbelt_cache: Arc::new(SeatbeltCache::default()),
                use_network_action_output_cache,
                disk_state_options,
                start_time: std::time::Instant::now(),
                create_unhashed_outputs_lock,
                materializer_state_identity,
                enable_restarter,
                http_client,
                paranoid,
                spawner: Arc::new(BsmrSpawner::new(daemon_state_data_rt)),
                tags,
                system_warning_config,
                memory_tracker,
                previous_command_data: LockedPreviousCommandData::new(),
                incremental_db_state,
                daemon_id: daemon_id.dupe(),
                daemon_originating_cgroup: init_ctx.daemon_originating_cgroup,
                named_semaphores_for_run_actions: Arc::new(NamedSemaphores::new()),
                local_action_cache,
                local_action_cache_max_bytes,
                maintenance_failure,
                maintenance,
                digest_config,
                bsmrconfig_metadata: parse_bsmrconfig_metadata(root_config),
            }))
        };
        let daemon_listener_span = tracing::Span::current();
        rt.spawn(init_fut.instrument(daemon_listener_span)).await?
    }

    fn create_materializer(
        fs: ProjectRoot,
        digest_config: DigestConfig,
        output_path: ProjectRelativePathBuf,
        re_client_manager: Arc<ReConnectionManager>,
        blocking_executor: Arc<dyn BlockingExecutor>,
        materializations: MaterializationMethod,
        deferred_materializer_configs: DeferredMaterializerConfigs,
        materializer_db: Option<MaterializerStateSqliteDb>,
        materializer_state: Option<MaterializerState>,
        http_client: HttpClient,
        daemon_dispatcher: EventDispatcher,
        local_action_cache: Arc<LocalActionCache>,
    ) -> bsmr_error::Result<Arc<dyn Materializer>> {
        match materializations {
            MaterializationMethod::Deferred | MaterializationMethod::DeferredSkipFinalArtifacts => {
                Ok(Arc::new(DeferredMaterializer::new(
                    fs,
                    digest_config,
                    output_path,
                    re_client_manager,
                    blocking_executor,
                    deferred_materializer_configs,
                    materializer_db,
                    materializer_state,
                    http_client,
                    daemon_dispatcher,
                    local_action_cache,
                )?))
            }
        }
    }

    /// Prepares an event stream for a request.
    pub async fn prepare_events(
        &self,
        trace_id: TraceId,
    ) -> bsmr_error::Result<(ChannelEventSource, EventDispatcher)> {
        let (events, sink) = bsmr_events::create_source_sink_pair();
        let dispatcher = EventDispatcher::new(trace_id, self.data.daemon_id.dupe(), sink);
        Ok((events, dispatcher))
    }

    /// Prepares a ServerCommandContext for processing a complex command (that accesses the dice computation graph, for example).
    ///
    /// This initializes (if necessary) the shared daemon state and syncs the watchman query (to flush any recent filesystem events).
    pub async fn prepare_command(
        &self,
        dispatcher: EventDispatcher,
        drop_guard: ActiveCommandDropGuard,
    ) -> bsmr_error::Result<BaseServerCommandContext> {
        let data = self.data();

        dispatcher.instant_event(bsmr_data::RestartConfiguration {
            enable_restarter: data.enable_restarter,
        });

        tag_result!(
            "eden_not_connected",
            check_working_dir::check_working_dir(),
            quiet: true,
            daemon_in_memory_state_is_corrupted: true,
            task: false
        )?;

        self.validate_cwd()
            .bsmr_error_context("Error validating working directory")?;

        self.validate_output_mount()
            .bsmr_error_context("Error validating bsmr-out mount")?;

        dispatcher.instant_event(bsmr_data::TagEvent {
            tags: data.tags.clone(),
        });

        // Sync any FS changes and invalidate DICE state if necessary.  Get the Eden
        // version of the underlying system in parallel if available.
        let (_, eden_version) =
            futures::future::try_join(data.io.settle(), data.io.eden_version()).await?;

        dispatcher.instant_event(bsmr_data::IoProviderInfo { eden_version });

        Ok(BaseServerCommandContext {
            project_root: self.paths.project_root().clone(),
            events: dispatcher,
            daemon: data.dupe(), // FIXME: Remove the duplicative fields.
            _drop_guard: drop_guard,
            spawner: data.spawner.dupe(),
        })
    }

    pub fn data(&self) -> Arc<DaemonStateData> {
        self.data.dupe()
    }

    pub fn validate_cwd(&self) -> bsmr_error::Result<()> {
        let res = self.working_directory.is_stale().and_then(|stale| {
            if stale {
                Err(bsmr_error!(
                    bsmr_error::ErrorTag::Environment,
                    "Bsmr appears to be running in a stale working directory. \
                     This will likely lead to failed or slow builds. \
                     To remediate, restart Bessemer."
                ))
            } else {
                Ok(())
            }
        });

        tag_result!(
            "stale_cwd",
            res,
            quiet: true,
            daemon_in_memory_state_is_corrupted: true,
            task: false
        )?;

        Ok(())
    }

    pub fn validate_output_mount(&self) -> bsmr_error::Result<()> {
        Ok(())
    }
}

fn convert_algorithm_kind(kind: DigestAlgorithmFamily) -> bsmr_error::Result<DigestAlgorithm> {
    bsmr_error::Ok(match kind {
        DigestAlgorithmFamily::Sha1 => DigestAlgorithm::Sha1,
        DigestAlgorithmFamily::Sha256 => DigestAlgorithm::Sha256,
        DigestAlgorithmFamily::Blake3 => DigestAlgorithm::Blake3,
    })
}

/// Sensible defaults for http client when building from a DaemonStartupConfig.
const DEFAULT_MAX_REDIRECTS: usize = 10;
const DEFAULT_CONNECT_TIMEOUT_MS: u64 = 5000;
const DEFAULT_READ_TIMEOUT_MS: u64 = 10000;

/// Customize an http client based on http.* legacy bsmrconfigs.
async fn http_client_from_startup_config(
    config: &DaemonStartupConfig,
) -> bsmr_error::Result<HttpClientBuilder> {
    let mut builder = HttpClientBuilder::oss().await?;
    builder.with_max_redirects(config.http.max_redirects.unwrap_or(DEFAULT_MAX_REDIRECTS));
    builder.with_http2(config.http.http2);
    builder.with_max_concurrent_requests(config.http.max_concurrent_requests);

    match config.http.connect_timeout() {
        Timeout::Value(d) => {
            builder.with_connect_timeout(Some(d));
        }
        Timeout::Default => {
            builder.with_connect_timeout(Some(Duration::from_millis(DEFAULT_CONNECT_TIMEOUT_MS)));
        }
        _ => {}
    }
    match config.http.read_timeout() {
        Timeout::Value(d) => {
            builder.with_read_timeout(Some(d));
        }
        Timeout::Default => {
            builder.with_read_timeout(Some(Duration::from_millis(DEFAULT_READ_TIMEOUT_MS)));
        }
        _ => {}
    }
    match config.http.write_timeout() {
        Timeout::Value(d) => {
            builder.with_write_timeout(Some(d));
        }
        Timeout::Default | Timeout::NoTimeout => {}
    }

    Ok(builder)
}

/// Collects the shared state root and the local action cache once the daemon is serving.
///
/// A failure does not fail startup, since collection only reclaims space. It is kept in
/// `failure` and reported on the next command's console. The returned future completes when
/// the work has finished, which `bsmr debug await-maintenance` waits on.
fn collect_state_in_background(
    failure: Arc<std::sync::Mutex<Option<bsmr_error::Error>>>,
    fs: ProjectRoot,
    blocking_executor: Arc<dyn BlockingExecutor>,
    local_action_cache: Arc<LocalActionCache>,
    max_bytes: u64,
    digest_config: DigestConfig,
) -> Shared<BoxFuture<'static, ()>> {
    let span = tracing::Span::current();
    let task = tokio::spawn(
        async move {
            let collected = blocking_executor
                .execute_io_inline(|| {
                    if let Some(collection) = local_action_cache
                        .collect_if_recorded_over_budget(max_bytes, digest_config)?
                    {
                        tracing::info!(
                            removed_action_results = collection.removed_action_results,
                            removed_blobs = collection.removed_blobs,
                            removed_bytes = collection.removed_bytes,
                            remaining_bytes = collection.remaining_bytes,
                            "collected local action cache"
                        );
                    } else {
                        tracing::info!("local action cache is within its budget");
                        let removed = local_action_cache.remove_interrupted_writes()?;
                        tracing::info!(
                            removed_interrupted_writes = removed,
                            "swept local action cache"
                        );
                    }
                    let report = bsmr_common::state_gc::collect_state_root(fs.root())?;
                    tracing::info!(
                        removed_checkouts = report.removed_checkouts,
                        removed_http_blobs = report.removed_http_blobs,
                        reclaimed_bytes = report.reclaimed_bytes,
                        "collected user state root"
                    );
                    Ok(())
                })
                .await;
            if let Err(error) = collected {
                tracing::error!("Background state collection failed: {error:#}");
                *failure
                    .lock()
                    .expect("maintenance failure lock is never poisoned") = Some(error);
            }
        }
        .instrument(span),
    );
    async move {
        if let Err(error) = task.await {
            tracing::error!("Background state collection task ended abnormally: {error}");
        }
    }
    .boxed()
    .shared()
}

#[cfg(test)]
mod tests {

    use bsmr_common::config::configs::testing::parse;
    use indoc::indoc;

    use super::*;

    #[tokio::test]
    async fn test_from_startup_config_defaults_internal() -> bsmr_error::Result<()> {
        bsmr_certs::certs::maybe_setup_cryptography();
        let builder =
            http_client_from_startup_config(&DaemonStartupConfig::testing_empty()).await?;
        assert_eq!(DEFAULT_MAX_REDIRECTS, builder.max_redirects().unwrap());
        assert_eq!(
            Some(Duration::from_millis(DEFAULT_CONNECT_TIMEOUT_MS)),
            builder.connect_timeout()
        );
        assert_eq!(
            Some(Duration::from_millis(DEFAULT_READ_TIMEOUT_MS)),
            builder.read_timeout()
        );
        assert_eq!(None, builder.write_timeout());

        Ok(())
    }

    #[tokio::test]
    async fn test_from_startup_config_overrides() -> bsmr_error::Result<()> {
        bsmr_certs::certs::maybe_setup_cryptography();
        let config = parse(
            &[(
                "config",
                indoc!(
                    r#"
                    [http]
                    max_redirects = 5
                    connect_timeout_ms = 10
                    write_timeout_ms = 5
                    "#
                ),
            )],
            "config",
        )?;
        let startup_config = DaemonStartupConfig::new(&config)?;
        let builder = http_client_from_startup_config(&startup_config).await?;
        assert_eq!(5, builder.max_redirects().unwrap());
        assert_eq!(Some(Duration::from_millis(10)), builder.connect_timeout());
        assert_eq!(
            Some(Duration::from_millis(DEFAULT_READ_TIMEOUT_MS)),
            builder.read_timeout()
        );
        assert_eq!(Some(Duration::from_millis(5)), builder.write_timeout());

        Ok(())
    }

    #[tokio::test]
    async fn test_from_startup_config_zero_for_unset() -> bsmr_error::Result<()> {
        bsmr_certs::certs::maybe_setup_cryptography();
        let config = parse(
            &[(
                "config",
                indoc!(
                    r#"
                    [http]
                    connect_timeout_ms = 0
                    "#,
                ),
            )],
            "config",
        )?;
        let startup_config = DaemonStartupConfig::new(&config)?;
        let builder = http_client_from_startup_config(&startup_config).await?;
        assert_eq!(None, builder.connect_timeout());
        assert_eq!(
            Some(Duration::from_millis(DEFAULT_READ_TIMEOUT_MS)),
            builder.read_timeout()
        );
        assert_eq!(None, builder.write_timeout());

        Ok(())
    }
}
