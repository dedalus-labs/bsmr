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

// https://github.com/rust-lang/rust-clippy/issues/12806
#![allow(clippy::unnecessary_to_owned)]

//! Implementation of the `TestOrchestrator` from `bsmr_test_api`.

use std::borrow::Cow;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fmt::Display;
use std::hash::Hash;
use std::hash::Hasher;
use std::ops::ControlFlow;
use std::ops::DerefMut;
use std::sync::Arc;
use std::time::Duration;

use allocative::Allocative;
use async_trait::async_trait;
use bsmr_build_api::actions::artifact::get_artifact_fs::GetArtifactFs;
use bsmr_build_api::actions::execute::dice_data::CommandExecutorResponse;
use bsmr_build_api::actions::execute::dice_data::DiceHasCommandExecutor;
use bsmr_build_api::actions::execute::dice_data::GetReClient;
use bsmr_build_api::actions::impls::run_action_knobs::HasRunActionKnobs;
use bsmr_build_api::analysis::calculation::RuleAnalysisCalculation;
use bsmr_build_api::artifact_groups::ArtifactGroup;
use bsmr_build_api::artifact_groups::ArtifactGroupValues;
use bsmr_build_api::artifact_groups::calculation::ArtifactGroupCalculation;
use bsmr_build_api::build_signals::HasBuildSignals;
use bsmr_build_api::context::HasBuildContextData;
use bsmr_build_api::interpreter::rule_defs::cmd_args::ArtifactPathMapperImpl;
use bsmr_build_api::interpreter::rule_defs::cmd_args::CommandLineArgLike;
use bsmr_build_api::interpreter::rule_defs::cmd_args::CommandLineArtifactVisitor;
use bsmr_build_api::interpreter::rule_defs::cmd_args::CommandLineBuilder;
use bsmr_build_api::interpreter::rule_defs::cmd_args::SimpleCommandLineArtifactVisitor;
use bsmr_build_api::interpreter::rule_defs::cmd_args::SingletonCommandLineSink;
use bsmr_build_api::interpreter::rule_defs::command_executor_config::StarlarkCommandExecutorConfig;
use bsmr_build_api::interpreter::rule_defs::provider::builtin::external_runner_test_info::FrozenExternalRunnerTestInfo;
use bsmr_build_api::interpreter::rule_defs::provider::builtin::external_runner_test_info::TestCommandMember;
use bsmr_build_api::interpreter::rule_defs::provider::builtin::internal_runner_test_info::FrozenInternalRunnerTestInfo;
use bsmr_build_api::interpreter::rule_defs::provider::builtin::local_resource_info::FrozenLocalResourceInfo;
use bsmr_build_api::interpreter::rule_defs::provider::builtin::worker_info::WorkerInfo;
use bsmr_build_api::interpreter::rule_defs::required_test_local_resource::StarlarkRequiredTestLocalResource;
use bsmr_build_api::keep_going::KeepGoing;
use bsmr_build_signals::env::NodeDuration;
use bsmr_build_signals::env::WaitingData;
use bsmr_common::config::dice::HasConfigs;
use bsmr_common::config::key::BsmrconfigKeyRef;
use bsmr_common::dice::cells::HasCellResolver;
use bsmr_common::events::HasEvents;
use bsmr_common::liveliness_observer::LivelinessObserver;
use bsmr_common::local_resource_state::LocalResourceState;
use bsmr_core::cells::cell_root_path::CellRootPathBuf;
use bsmr_core::execution_types::executor_config::CommandExecutorConfig;
use bsmr_core::execution_types::executor_config::Executor;
use bsmr_core::execution_types::executor_config::MetaInternalExtraParams;
use bsmr_core::fs::artifact_path_resolver::ArtifactFs;
use bsmr_core::fs::output_path::TestOutputPath;
use bsmr_core::fs::project_rel_path::ProjectRelativePathBuf;
use bsmr_core::provider::label::ConfiguredProvidersLabel;
use bsmr_core::target::configured_target_label::ConfiguredTargetLabel;
use bsmr_data::EndOfTestResults;
use bsmr_data::SetupLocalResourcesEnd;
use bsmr_data::SetupLocalResourcesStart;
use bsmr_data::TestDiscovery;
use bsmr_data::TestDiscoveryEnd;
use bsmr_data::TestDiscoveryStart;
use bsmr_data::TestRunEnd;
use bsmr_data::TestRunStart;
use bsmr_data::TestSessionInfo;
use bsmr_data::TestSuite;
use bsmr_data::ToProtoMessage;
use bsmr_error::BsmrErrorContext;
use bsmr_error::ErrorTag;
use bsmr_error::conversion::from_any_with_tag;
use bsmr_error::internal_error;
use bsmr_events::dispatch::EventDispatcher;
use bsmr_execute::artifact::fs::ExecutorFs;
use bsmr_execute::artifact_value::ArtifactValue;
use bsmr_execute::digest_config::DigestConfig;
use bsmr_execute::digest_config::HasDigestConfig;
use bsmr_execute::execute::blocking::HasBlockingExecutor;
use bsmr_execute::execute::cache_uploader::CacheUploadDestinations;
use bsmr_execute::execute::cache_uploader::CacheUploadInfo;
use bsmr_execute::execute::cache_uploader::NoOpCacheUploader;
use bsmr_execute::execute::claim::MutexClaimManager;
use bsmr_execute::execute::command_executor::CommandExecutor;
use bsmr_execute::execute::environment_inheritance::EnvironmentInheritance;
use bsmr_execute::execute::kind::CommandExecutionKind;
use bsmr_execute::execute::manager::CommandExecutionManager;
use bsmr_execute::execute::prepared::NoOpCommandOptionalExecutor;
use bsmr_execute::execute::prepared::PreparedCommand;
use bsmr_execute::execute::request::CommandExecutionInput;
use bsmr_execute::execute::request::CommandExecutionOutput;
use bsmr_execute::execute::request::CommandExecutionPaths;
use bsmr_execute::execute::request::CommandExecutionRequest;
use bsmr_execute::execute::request::ExecutorPreference;
use bsmr_execute::execute::request::OutputCreationBehavior;
use bsmr_execute::execute::request::WorkerId;
use bsmr_execute::execute::request::WorkerSpec;
use bsmr_execute::execute::result::CommandCancellationReason;
use bsmr_execute::execute::result::CommandExecutionMetadata;
use bsmr_execute::execute::result::CommandExecutionReport;
use bsmr_execute::execute::result::CommandExecutionResult;
use bsmr_execute::execute::result::CommandExecutionStatus;
use bsmr_execute::execute::target::CommandExecutionTarget;
use bsmr_execute::materialize::materializer::HasMaterializer;
use bsmr_execute_impl::executors::local::EnvironmentBuilder;
use bsmr_execute_impl::executors::local::apply_local_execution_environment;
use bsmr_execute_impl::executors::local::create_output_dirs;
use bsmr_execute_impl::executors::local::materialize_inputs;
use bsmr_execute_impl::executors::local::prep_scratch_path;
use bsmr_fs::paths::forward_rel_path::ForwardRelativePath;
use bsmr_fs::paths::forward_rel_path::ForwardRelativePathBuf;
use bsmr_hash::BsmrDefaultHasher;
use bsmr_hash::BsmrHashMap;
use bsmr_hash::BsmrIndexMap;
use bsmr_hash::BsmrIndexSet;
use bsmr_hash::StdBsmrHashMap;
use bsmr_hash::StdBsmrHashSet;
use bsmr_hash::bsmr_indexset;
use bsmr_node::nodes::configured::ConfiguredTargetNode;
use bsmr_node::nodes::configured_frontend::ConfiguredTargetNodeCalculation;
use bsmr_resource_control::HasResourceControl;
use bsmr_test_api::data::ArgValue;
use bsmr_test_api::data::ArgValueContent;
use bsmr_test_api::data::CasDigest;
use bsmr_test_api::data::ConfiguredTargetHandle;
use bsmr_test_api::data::DeclaredOutput;
use bsmr_test_api::data::ExecuteResponse;
use bsmr_test_api::data::ExecutionDetails;
use bsmr_test_api::data::ExecutionResult2;
use bsmr_test_api::data::ExecutionStatus;
use bsmr_test_api::data::ExecutionStream;
use bsmr_test_api::data::ExecutorConfigOverride;
use bsmr_test_api::data::ExternalRunnerSpecValue;
use bsmr_test_api::data::LocalExecutionCommand;
use bsmr_test_api::data::Output;
use bsmr_test_api::data::PrepareForLocalExecutionResult;
use bsmr_test_api::data::RequiredLocalResources;
use bsmr_test_api::data::TestResult;
use bsmr_test_api::data::TestStage;
use bsmr_test_api::data::convert::host_sharing_requirements_to_grpc;
use bsmr_test_api::protocol::TestOrchestrator;
use derive_more::From;
use dice::DiceComputations;
use dice::DiceTransaction;
use dice::Key;
use dice::NoValueSerialize;
use dice::ValueSerialize;
use dice_futures::cancellation::CancellationContext;
use display_container::fmt_container;
use display_container::fmt_keyed_container;
use dupe::Dupe;
use futures::FutureExt;
use futures::channel::mpsc::UnboundedSender;
use futures::stream::FuturesUnordered;
use futures::stream::StreamExt;
use host_sharing::HostSharingRequirements;
use itertools::Itertools;
use pagable::Pagable;
use pagable::pagable_typetag;
use sorted_vector_map::SortedVectorMap;
use starlark::values::OwnedFrozenValueTyped;

use crate::command::InternalRunnerConfig;
use crate::local_resource_api::LocalResourcesSetupResult;
use crate::local_resource_registry::HasLocalResourceRegistry;
use crate::local_resource_setup::TestStageSimple;
use crate::local_resource_setup::required_providers;
use crate::remote_storage;
use crate::session::TestSession;
use crate::session::TestSessionOptions;
use crate::translations;

const MAX_SUFFIX_LEN: usize = 1024;

/// Test info wrapper that works with both `ExternalRunnerTestInfo` and
/// `InternalRunnerTestInfo`. Provider selection is gated on
/// `[test].use_internal_runner` to stay consistent with
/// `command.rs::test_target()`.
pub(crate) enum OwnedTestInfo {
    External(OwnedFrozenValueTyped<FrozenExternalRunnerTestInfo>),
    Internal {
        info: OwnedFrozenValueTyped<FrozenInternalRunnerTestInfo>,
        supports_test_execution_caching: bool,
    },
}

impl OwnedTestInfo {
    fn supports_test_execution_caching(&self) -> bool {
        match self {
            Self::External(info) => info.supports_test_execution_caching(),
            Self::Internal {
                supports_test_execution_caching,
                ..
            } => *supports_test_execution_caching,
        }
    }

    fn cli_args_for_stage<'v>(&self, stage: &TestStage) -> Vec<&'v dyn CommandLineArgLike<'v>> {
        let filter = |c: TestCommandMember<'v>| -> Option<&'v dyn CommandLineArgLike<'v>> {
            match c {
                TestCommandMember::Literal(..) => None,
                TestCommandMember::Arglike(a) => Some(a),
            }
        };
        match (self, stage) {
            (Self::Internal { info, .. }, TestStage::Listing { .. }) => {
                info.listing_command().filter_map(filter).collect()
            }
            (Self::External(info), _) => info.command().filter_map(filter).collect(),
            (Self::Internal { info, .. }, _) => info.command().filter_map(filter).collect(),
        }
    }

    fn env_args<'v>(&self) -> StdBsmrHashMap<&'v str, &'v dyn CommandLineArgLike<'v>> {
        match self {
            Self::External(info) => info.env().collect(),
            Self::Internal { info, .. } => info.env().collect(),
        }
    }

    fn local_resources(&self) -> BsmrIndexMap<&str, Option<&ConfiguredProvidersLabel>> {
        match self {
            Self::External(info) => info.local_resources(),
            Self::Internal { info, .. } => info.local_resources(),
        }
    }

    fn required_local_resource_names_for_stage(&self, stage: &TestStageSimple) -> Vec<&str> {
        let filter = |r: &StarlarkRequiredTestLocalResource| match stage {
            TestStageSimple::Listing => r.listing,
            TestStageSimple::Testing => r.execution,
        };
        match self {
            Self::External(info) => info
                .required_local_resources()
                .filter(|r| filter(r))
                .map(|r| r.name.as_str())
                .collect(),
            Self::Internal { info, .. } => info
                .required_local_resources()
                .filter(|r| filter(r))
                .map(|r| r.name.as_str())
                .collect(),
        }
    }

    fn execution_required_local_resource_names(&self) -> Vec<&str> {
        self.required_local_resource_names_for_stage(&TestStageSimple::Testing)
    }

    fn executor_override(&self, key: &str) -> Option<&StarlarkCommandExecutorConfig> {
        match self {
            Self::External(info) => info.executor_override(key),
            Self::Internal { info, .. } => info.executor_override(key),
        }
    }

    fn has_executor_overrides(&self) -> bool {
        match self {
            Self::External(info) => info.has_executor_overrides(),
            Self::Internal { info, .. } => info.has_executor_overrides(),
        }
    }

    fn default_executor(&self) -> Option<&StarlarkCommandExecutorConfig> {
        match self {
            Self::External(info) => info.default_executor(),
            Self::Internal { info, .. } => info.default_executor(),
        }
    }

    fn run_from_project_root(&self) -> bool {
        match self {
            Self::External(info) => info.run_from_project_root(),
            Self::Internal { info, .. } => info.run_from_project_root(),
        }
    }

    fn use_project_relative_paths(&self) -> bool {
        match self {
            Self::External(info) => info.use_project_relative_paths(),
            Self::Internal { info, .. } => info.use_project_relative_paths(),
        }
    }

    fn worker(&self) -> Option<&WorkerInfo<'_>> {
        match self {
            Self::External(info) => info.worker(),
            Self::Internal { info, .. } => info.worker(),
        }
    }

    fn has_static_listing_label(&self) -> bool {
        match self {
            Self::External(info) => info.labels().any(|l| l == "static-listing"),
            Self::Internal { info, .. } => info.labels().any(|l| l == "static-listing"),
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum ExecutorMessage {
    TestResult(TestResult),
    ExitCode(i32),
    InfoMessage(String),
}

pub struct BsmrTestOrchestrator<'a: 'static> {
    dice: DiceTransaction,
    session: Arc<TestSession>,
    results_channel: UnboundedSender<bsmr_error::Result<ExecutorMessage>>,
    events: EventDispatcher,
    liveliness_observer: Arc<dyn LivelinessObserver>,
    cancellations: &'a CancellationContext,
    re_client: Arc<remote_storage::ReClientWithCache>,
    internal_runner_config: InternalRunnerConfig,
    /// When false, dropping this orchestrator does not send an incomplete-stream
    /// error on `results_channel` because another orchestrator owns `end_of_test_results`.
    notify_incomplete_on_drop: bool,
}

impl<'a> BsmrTestOrchestrator<'a> {
    pub(crate) async fn new(
        dice: DiceTransaction,
        session: Arc<TestSession>,
        liveliness_observer: Arc<dyn LivelinessObserver>,
        results_channel: UnboundedSender<bsmr_error::Result<ExecutorMessage>>,
        cancellations: &'a CancellationContext,
        internal_runner_config: InternalRunnerConfig,
    ) -> bsmr_error::Result<BsmrTestOrchestrator<'a>> {
        let events = dice.per_transaction_data().get_dispatcher().dupe();
        let re_client = Arc::new(remote_storage::ReClientWithCache::new(
            dice.per_transaction_data().get_re_client(),
        ));
        Ok(Self::from_parts(
            dice,
            session,
            liveliness_observer,
            results_channel,
            events,
            cancellations,
            re_client,
            internal_runner_config,
        ))
    }

    fn from_parts(
        dice: DiceTransaction,
        session: Arc<TestSession>,
        liveliness_observer: Arc<dyn LivelinessObserver>,
        results_channel: UnboundedSender<bsmr_error::Result<ExecutorMessage>>,
        events: EventDispatcher,
        cancellations: &'a CancellationContext,
        re_client: Arc<remote_storage::ReClientWithCache>,
        internal_runner_config: InternalRunnerConfig,
    ) -> BsmrTestOrchestrator<'a> {
        Self {
            dice,
            session,
            results_channel,
            events,
            liveliness_observer,
            cancellations,
            re_client,
            internal_runner_config,
            notify_incomplete_on_drop: true,
        }
    }

    /// Disables the incomplete-stream drop notification for an internal-runner
    /// orchestrator sharing a results channel with the primary test orchestrator.
    pub(crate) fn without_incomplete_drop_notification(mut self) -> Self {
        self.notify_incomplete_on_drop = false;
        self
    }

    async fn require_alive(
        liveliness_observer: Arc<dyn LivelinessObserver>,
    ) -> Result<(), Cancelled> {
        if !liveliness_observer.is_alive().await {
            return Err(Cancelled {
                ..Default::default()
            });
        }

        Ok(())
    }

    /// Whether to exempt this action from network isolation when it runs locally.
    ///
    /// Static listing's enumeration tool (gtest-list-tests, coral, ...) is a DotSlash
    /// stub that needs the network to resolve. On RE it can still resolve, because RE
    /// has a DotSlash that works under the allowed isolation modes, so the listing
    /// action inherits the normal executor policy and needs no override. Locally the
    /// forkserver would put a restricted policy in a network namespace where the stub
    /// can't resolve, so the local listing action must run without isolation. Has no
    /// effect on remote execution.
    fn disable_local_network_isolation(stage: &TestStage, test_info: &OwnedTestInfo) -> bool {
        matches!(stage, TestStage::Listing { .. }) && test_info.has_static_listing_label()
    }

    async fn execute2(
        &self,
        stage: TestStage,
        test_target: ConfiguredTargetHandle,
        cmd: Vec<ArgValue>,
        env: SortedVectorMap<String, ArgValue>,
        timeout: Duration,
        host_sharing_requirements: HostSharingRequirements,
        pre_create_dirs: Vec<DeclaredOutput>,
        executor_override: Option<ExecutorConfigOverride>,
        required_local_resources: RequiredLocalResources,
        disable_test_execution_caching: bool,
    ) -> Result<ExecutionResult2, ExecuteError> {
        Self::require_alive(self.liveliness_observer.dupe()).await?;

        let test_target = self.session.get(test_target)?;

        let fs = self.dice.clone().get_artifact_fs().await?;
        let pre_create_dirs = Arc::new(pre_create_dirs);

        let ExecuteData {
            stdout,
            stderr,
            status,
            timing,
            execution_kind,
            outputs,
            command_execution,
        } = prepare_and_execute(
            self.dice.dupe().deref_mut(),
            self.cancellations,
            TestExecutionKey {
                test_target,
                cmd: Arc::new(cmd),
                env: Arc::new(env),
                executor_override: executor_override.map(Arc::new),
                required_local_resources: Arc::new(required_local_resources),
                pre_create_dirs: pre_create_dirs.dupe(),
                stage: Arc::new(stage),
                options: self.session.options(),
                timeout,
                host_sharing_requirements: host_sharing_requirements.into(),
                disable_test_execution_caching,
            },
            self.liveliness_observer.dupe(),
            &self.internal_runner_config,
        )
        .await?;

        Self::require_alive(self.liveliness_observer.dupe()).await?;

        let mut output_map = StdBsmrHashMap::default();
        let mut paths_to_materialize = vec![];

        let remote_storage_config_update_futures = FuturesUnordered::new();

        for (test_path, artifact) in outputs {
            let project_relative_path = fs.output_path_resolver().resolve_test(&test_path);
            let output_name = test_path.into_path().into();
            // It's OK to search iteratively here because there will be few entries in `pre_create_dirs`
            let remote_storage_config = pre_create_dirs
                .iter()
                .find(|&x| x.name == output_name)
                .map_or_else(Default::default, |x| x.remote_storage_config.dupe());
            match (
                remote_storage_config.supports_remote,
                execution_kind.as_ref(),
                translations::convert_artifact(output_name.clone().into_string(), &artifact),
            ) {
                // This condition checks that a downstream consumer supports
                // remote outputs AND the output is actually in CAS.
                //
                // TODO(arr): is there a better way to check that the output is
                // in CAS other than checking that the command was executed on
                // RE? Alternatively, when we make bsmr upload local testing
                // artifacts to CAS, we can remove this condition altogether.
                (true, Some(CommandExecutionKind::Remote { .. }), Some(remote_object)) => {
                    let re_client = self.re_client.clone();
                    let future = async move {
                        drop(
                            re_client
                                .apply_config(&artifact, &remote_storage_config)
                                .await,
                        );
                        (output_name, remote_object)
                    };
                    remote_storage_config_update_futures.push(future);
                }
                _ => {
                    paths_to_materialize.push(project_relative_path.clone());
                    let abs_path = fs.fs().resolve(&project_relative_path);
                    output_map.insert(output_name, Output::LocalPath(abs_path));
                }
            };
        }
        let results: Vec<_> = remote_storage_config_update_futures.collect().await;
        for result in results {
            output_map.insert(result.0, Output::RemoteObject(result.1));
        }

        // Request materialization in case this ran on RE. Eventually Tpx should be able to
        // understand remote outputs but currently we don't have this.
        self.dice
            .per_transaction_data()
            .get_materializer()
            .ensure_materialized(paths_to_materialize)
            .await
            .bsmr_error_context("Error materializing test outputs")?;

        Ok(ExecutionResult2 {
            status,
            stdout,
            stderr,
            outputs: output_map,
            start_time: timing.start_time,
            execution_time: timing.execution_time,
            execution_details: ExecutionDetails {
                execution_kind: execution_kind.map(|k| k.to_proto(false)),
            },
            max_memory_used_bytes: timing.execution_stats.and_then(|s| s.memory_peak),
            command_execution,
        })
    }

    async fn prepare_and_execute_no_dice(
        dice: &mut DiceComputations<'_>,
        key: TestExecutionKey,
        liveliness_observer: Arc<dyn LivelinessObserver>,
        cancellation: &CancellationContext,
        internal_runner_config: &InternalRunnerConfig,
    ) -> Result<ExecuteData, ExecuteError> {
        let TestExecutionKey {
            test_target,
            cmd,
            env,
            executor_override,
            required_local_resources,
            pre_create_dirs,
            stage,
            options,
            timeout,
            host_sharing_requirements,
            disable_test_execution_caching,
        } = key;
        let fs = dice.get_artifact_fs().await?;
        let test_info = Self::get_test_info(dice, &test_target, internal_runner_config).await?;
        let effective_test_execution_caching =
            test_info.supports_test_execution_caching() && !disable_test_execution_caching;
        let disable_local_network_isolation =
            Self::disable_local_network_isolation(stage.as_ref(), &test_info);
        let test_executor = Self::get_test_executor(
            dice,
            &test_target,
            &test_info,
            executor_override,
            &fs,
            &stage,
            effective_test_execution_caching,
        )
        .await?;
        let test_executable_expanded = Self::expand_test_executable(
            dice,
            &test_target,
            &test_info,
            Cow::Borrowed(&cmd),
            Cow::Borrowed(&env),
            Cow::Borrowed(&pre_create_dirs),
            &test_executor.executor().executor_fs(),
            &stage,
            options,
        )
        .boxed()
        .await?;
        let ExpandedTestExecutable {
            cwd,
            cmd: expanded_cmd,
            env: expanded_env,
            ensured_inputs,
            supports_re,
            declared_outputs,
            worker,
        } = test_executable_expanded;

        let input_deps_action_keys: Vec<_> = ensured_inputs
            .iter()
            .flat_map(|(_, agv)| {
                agv.iter()
                    .filter_map(|(artifact, _)| artifact.action_key().map(|k| k.dupe()))
            })
            .collect::<StdBsmrHashSet<_>>() // dedupe
            .into_iter()
            .collect();

        let executor_preference = Self::executor_preference(options, supports_re)?;
        let required_resources = if test_executor
            .executor()
            .is_local_execution_possible(executor_preference)
        {
            let setup_local_resources_executor = Self::get_local_executor(dice, &fs).await?;
            let simple_stage = stage.as_ref().into();

            let available_resources: HashMap<_, _> =
                test_info.local_resources().into_iter().collect();
            let rule_required_names =
                test_info.required_local_resource_names_for_stage(&simple_stage);
            let required_providers = {
                required_providers(
                    dice,
                    available_resources,
                    rule_required_names,
                    &required_local_resources,
                )
                .await?
            };
            // If some timeout is neeeded, use the same value as for the test itself which is better than nothing.
            Self::setup_local_resources(
                dice,
                cancellation,
                required_providers,
                setup_local_resources_executor,
                timeout,
                liveliness_observer.dupe(),
            )
            .await?
        } else {
            vec![]
        };
        let execution_request = Self::create_command_execution_request(
            dice,
            cwd,
            expanded_cmd,
            expanded_env,
            ensured_inputs,
            declared_outputs,
            &fs,
            Some(timeout),
            Some(host_sharing_requirements),
            Some(executor_preference),
            required_resources,
            worker,
            test_executor.meta_internal_extra_params(),
            disable_local_network_isolation,
        )
        .boxed()
        .await?;
        let result = Self::execute_request(
            dice,
            cancellation,
            &test_target,
            &stage,
            test_executor.executor(),
            execution_request,
            liveliness_observer.dupe(),
            test_executor.re_cache_enabled(),
            effective_test_execution_caching,
        )
        .boxed()
        .await?;

        if let Some(signals) = dice.per_transaction_data().get_build_signals() {
            let duration = NodeDuration {
                user: result.timing.execution_time,
                total: result.timing.time_span,
                queue: result.timing.queue_duration,
            };

            match stage.as_ref() {
                TestStage::Listing { suite, .. } => {
                    signals.test_listing(
                        test_target.target().dupe(),
                        suite.to_owned(),
                        duration.to_owned(),
                        &input_deps_action_keys,
                    );
                }
                TestStage::Testing {
                    suite,
                    testcases,
                    variant,
                    ..
                } => {
                    signals.test_execution(
                        test_target.target().dupe(),
                        suite.to_owned(),
                        testcases,
                        variant.to_owned(),
                        duration,
                        &input_deps_action_keys,
                    );
                }
            }
        }

        Ok(result)
    }
}

#[derive(Clone, Dupe, Debug, Eq, Hash, PartialEq, Allocative, Pagable)]
#[pagable_typetag(dice::DiceKeyDyn)]
struct TestExecutionKey {
    test_target: ConfiguredProvidersLabel,
    cmd: Arc<Vec<ArgValue>>,
    env: Arc<SortedVectorMap<String, ArgValue>>,
    executor_override: Option<Arc<ExecutorConfigOverride>>,
    required_local_resources: Arc<RequiredLocalResources>,
    pre_create_dirs: Arc<Vec<DeclaredOutput>>,
    stage: Arc<TestStage>,
    options: TestSessionOptions,
    timeout: Duration,
    host_sharing_requirements: Arc<HostSharingRequirements>,
    disable_test_execution_caching: bool,
}

#[async_trait]
impl Key for TestExecutionKey {
    type Value = Result<Arc<ExecuteData>, ExecuteError>;

    async fn compute(
        &self,
        ctx: &mut DiceComputations,
        cancellations: &CancellationContext,
    ) -> Self::Value {
        let cell_resolver = ctx.get_cell_resolver().await.map_err(ExecuteError::Error)?;
        let config = InternalRunnerConfig::parse(
            ctx.get_config_property(
                cell_resolver.root_cell(),
                BsmrconfigKeyRef {
                    section: "test",
                    property: "use_internal_runner",
                },
            )
            .await
            .map_err(ExecuteError::Error)?
            .as_deref(),
        );
        cancellations
            .with_structured_cancellation(|observer| {
                async move {
                    BsmrTestOrchestrator::prepare_and_execute_no_dice(
                        ctx,
                        self.dupe(),
                        Arc::new(observer),
                        cancellations,
                        &config,
                    )
                    .await
                }
                .boxed()
            })
            .await
            .map(Arc::new)
    }

    fn equality(_x: &Self::Value, _y: &Self::Value) -> bool {
        false
    }

    fn validity(x: &Self::Value) -> bool {
        // We don't want to cache any failed listings
        x.as_ref()
            .is_ok_and(|f| f.status == ExecutionStatus::Finished { exitcode: 0 })
    }

    fn value_serialize() -> impl ValueSerialize<Value = Self::Value> {
        NoValueSerialize::<Self::Value>::new()
    }
}

async fn prepare_and_execute(
    ctx: &mut DiceComputations<'static>,
    cancellation: &CancellationContext,
    key: TestExecutionKey,
    liveliness_observer: Arc<dyn LivelinessObserver>,
    internal_runner_config: &InternalRunnerConfig,
) -> Result<ExecuteData, ExecuteError> {
    let execute_on_dice = match key.stage.as_ref() {
        TestStage::Listing { cacheable, .. } => *cacheable,
        TestStage::Testing { .. } => false,
    };
    if execute_on_dice {
        let result = tokio::select! {
            _ = liveliness_observer.while_alive() => {
                Err(ExecuteError::Cancelled(Cancelled{..Default::default()}))
            }
            result = prepare_and_execute_dice(ctx, &key) => {
                result
            }
        }?;
        Ok((*result).clone())
    } else {
        Ok(BsmrTestOrchestrator::prepare_and_execute_no_dice(
            ctx,
            key,
            liveliness_observer,
            cancellation,
            internal_runner_config,
        )
        .await?)
    }
}

async fn prepare_and_execute_dice(
    ctx: &mut DiceComputations<'_>,
    key: &TestExecutionKey,
) -> Result<Arc<ExecuteData>, ExecuteError> {
    ctx.compute(key).await.map_err(bsmr_error::Error::from)?
}

impl Display for TestExecutionKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "test_target = {}, ", self.test_target)?;
        fmt_container(f, "cmd = [", "], ", self.cmd.as_ref())?;
        fmt_keyed_container(f, "env = {", "}, ", ",", self.env.as_ref())?;
        fmt_container(
            f,
            "executor_override = [",
            "], ",
            self.executor_override.iter(),
        )?;
        write!(
            f,
            "required_local_resources = {}, ",
            self.required_local_resources.as_ref(),
        )?;
        fmt_container(f, "pre_create_dirs = [", "], ", self.pre_create_dirs.iter())?;
        write!(
            f,
            "stage = {}, options = {}, timeout = {}, host_sharing_requirements = {}",
            self.stage,
            self.options,
            self.timeout.as_millis(),
            self.host_sharing_requirements
        )
    }
}

struct PreparedLocalResourceSetupContext {
    pub target: ConfiguredTargetLabel,
    pub execution_request: CommandExecutionRequest,
    pub env_var_mapping: BsmrIndexMap<String, String>,
}

#[derive(Clone, Dupe, Allocative)]
enum CancellationReason {
    NotSpecified,
    ReQueueTimeout,
}

#[derive(Default, Clone, Dupe, Allocative)]
struct Cancelled {
    reason: Option<CancellationReason>,
}

// NOTE: This doesn't implement Error so that we can't accidentally lose the Cancelled variant.
#[derive(From, Clone, Dupe, Allocative)]
enum ExecuteError {
    Error(bsmr_error::Error),
    Cancelled(Cancelled),
}

#[async_trait]
impl TestOrchestrator for BsmrTestOrchestrator<'_> {
    async fn execute2(
        &self,
        stage: TestStage,
        test_target: ConfiguredTargetHandle,
        cmd: Vec<ArgValue>,
        env: SortedVectorMap<String, ArgValue>,
        timeout: Duration,
        host_sharing_requirements: HostSharingRequirements,
        pre_create_dirs: Vec<DeclaredOutput>,
        executor_override: Option<ExecutorConfigOverride>,
        required_local_resources: RequiredLocalResources,
        disable_test_execution_caching: bool,
    ) -> bsmr_error::Result<ExecuteResponse> {
        let res = BsmrTestOrchestrator::execute2(
            self,
            stage,
            test_target,
            cmd,
            env,
            timeout,
            host_sharing_requirements,
            pre_create_dirs,
            executor_override,
            required_local_resources,
            disable_test_execution_caching,
        )
        .await;

        match res {
            Ok(r) => Ok(ExecuteResponse::Result(r)),
            Err(ExecuteError::Cancelled(cancelled)) => {
                Ok(ExecuteResponse::Cancelled(match cancelled.reason {
                    Some(CancellationReason::NotSpecified) => {
                        Some(bsmr_test_api::data::CancellationReason::NotSpecified)
                    }
                    Some(CancellationReason::ReQueueTimeout) => {
                        Some(bsmr_test_api::data::CancellationReason::ReQueueTimeout)
                    }
                    None => None,
                }))
            }
            Err(ExecuteError::Error(e)) => Err(e),
        }
    }

    async fn report_test_result(&self, r: TestResult) -> bsmr_error::Result<()> {
        let event = bsmr_data::instant_event::Data::TestResult(translations::convert_test_result(
            r.clone(),
            &self.session,
        )?);
        self.events.instant_event(event);
        self.results_channel
            .unbounded_send(Ok(ExecutorMessage::TestResult(r)))
            .map_err(|_| {
                bsmr_error::internal_error!("Test result was received after end-of-tests")
            })?;
        Ok(())
    }

    async fn report_tests_discovered(
        &self,
        test_target: ConfiguredTargetHandle,
        suite: String,
        names: Vec<String>,
    ) -> bsmr_error::Result<()> {
        let test_target = self.session.get(test_target)?;

        self.events.instant_event(TestDiscovery {
            data: Some(bsmr_data::test_discovery::Data::Tests(TestSuite {
                suite_name: suite,
                test_names: names,
                target_label: Some(test_target.target().as_proto()),
            })),
        });

        Ok(())
    }

    async fn report_test_session(
        &self,
        session_info: String,
        test_session_id: Option<String>,
    ) -> bsmr_error::Result<()> {
        self.events.instant_event(TestDiscovery {
            data: Some(bsmr_data::test_discovery::Data::Session(TestSessionInfo {
                info: session_info,
                test_session_id,
            })),
        });

        Ok(())
    }

    async fn end_of_test_results(&self, exit_code: i32) -> bsmr_error::Result<()> {
        self.events.instant_event(EndOfTestResults { exit_code });
        self.results_channel
            .unbounded_send(Ok(ExecutorMessage::ExitCode(exit_code)))
            .map_err(|_| bsmr_error::internal_error!("end_of_tests was received twice"))?;
        self.results_channel.close_channel();
        Ok(())
    }

    async fn prepare_for_local_execution(
        &self,
        stage: TestStage,
        test_target: ConfiguredTargetHandle,
        cmd: Vec<ArgValue>,
        env: SortedVectorMap<String, ArgValue>,
        pre_create_dirs: Vec<DeclaredOutput>,
        required_local_resources: RequiredLocalResources,
    ) -> bsmr_error::Result<PrepareForLocalExecutionResult> {
        let test_target = self.session.get(test_target)?;

        let fs = self.dice.clone().get_artifact_fs().await?;

        let test_info = Self::get_test_info(
            self.dice.dupe().deref_mut(),
            &test_target,
            &self.internal_runner_config,
        )
        .await?;
        let disable_local_network_isolation =
            Self::disable_local_network_isolation(&stage, &test_info);

        // In contrast from actual test execution we do not check if local execution is possible.
        // We leave that decision to actual local execution runner that requests local execution preparation.
        let setup_local_resources_executor =
            Self::get_local_executor(self.dice.dupe().deref_mut(), &fs).await?;
        let available_resources: HashMap<_, _> = test_info.local_resources().into_iter().collect();
        let rule_required_names = test_info.execution_required_local_resource_names();
        let providers = {
            required_providers(
                self.dice.dupe().deref_mut(),
                available_resources,
                rule_required_names,
                &required_local_resources,
            )
            .await?
        };
        let setup_commands: Vec<PreparedLocalResourceSetupContext> = self
            .dice
            .dupe()
            .deref_mut()
            .try_compute_join(providers, |dice, provider| {
                let fs = fs.clone();
                let executor_fs = setup_local_resources_executor.executor_fs();
                async move {
                    Self::prepare_local_resource(
                        dice,
                        provider,
                        &fs,
                        &executor_fs,
                        Duration::default(),
                    )
                    .await
                }
                .boxed()
            })
            .await?;

        // Tests are not run, so there is no executor override.
        let test_executor = Self::get_test_executor(
            self.dice.dupe().deref_mut(),
            &test_target,
            &test_info,
            None,
            &fs,
            &stage,
            false,
        )
        .await?;
        let test_executable_expanded = Self::expand_test_executable(
            self.dice.dupe().deref_mut(),
            &test_target,
            &test_info,
            Cow::Owned(cmd),
            Cow::Owned(env),
            Cow::Owned(pre_create_dirs),
            &test_executor.executor().executor_fs(),
            &stage,
            self.session.options(),
        )
        .await?;

        let ExpandedTestExecutable {
            cwd,
            cmd: expanded_cmd,
            env: expanded_env,
            ensured_inputs,
            supports_re: _,
            declared_outputs,
            worker,
        } = test_executable_expanded;

        let execution_request = Self::create_command_execution_request(
            self.dice.dupe().deref_mut(),
            cwd,
            expanded_cmd,
            expanded_env,
            ensured_inputs,
            declared_outputs,
            &fs,
            None,
            None,
            None,
            vec![],
            worker,
            test_executor.meta_internal_extra_params(),
            disable_local_network_isolation,
        )
        .await?;

        let materializer = self.dice.per_transaction_data().get_materializer();
        let blocking_executor = self.dice.get_blocking_executor();

        let materialized_inputs = materialize_inputs(
            &fs,
            materializer.as_ref(),
            &execution_request,
            self.dice.global_data().get_digest_config(),
        )
        .await?;

        prep_scratch_path(&materialized_inputs.scratch, &fs).await?;

        create_output_dirs(
            &fs,
            &execution_request,
            materializer.dupe(),
            blocking_executor,
            self.cancellations,
        )
        .await?;

        for local_resource_setup_command in setup_commands.iter() {
            let materialized_inputs = materialize_inputs(
                &fs,
                materializer.as_ref(),
                &local_resource_setup_command.execution_request,
                self.dice.global_data().get_digest_config(),
            )
            .await?;
            let blocking_executor = self.dice.get_blocking_executor();

            prep_scratch_path(&materialized_inputs.scratch, &fs).await?;

            create_output_dirs(
                &fs,
                &local_resource_setup_command.execution_request,
                materializer.dupe(),
                blocking_executor,
                self.cancellations,
            )
            .await?;
        }

        Ok(create_prepare_for_local_execution_result(
            &fs,
            execution_request,
            setup_commands,
        ))
    }

    async fn attach_info_message(&self, message: String) -> bsmr_error::Result<()> {
        self.results_channel
            .unbounded_send(Ok(ExecutorMessage::InfoMessage(message)))
            .map_err(|_| bsmr_error::internal_error!("Message received after end-of-tests"))?;
        Ok(())
    }

    async fn upload_to_cas(
        &self,
        local_path: String,
        ttl_seconds: i64,
        use_case: String,
    ) -> bsmr_error::Result<CasDigest> {
        let digest_config = self.dice.global_data().get_digest_config();
        let re_digest = self
            .re_client
            .upload_local_file(&local_path, digest_config, ttl_seconds, &use_case)
            .await?;
        Ok(CasDigest {
            hash: re_digest.hash,
            size_bytes: re_digest.size_in_bytes,
        })
    }
}
#[derive(Allocative, Clone)]
struct ExecuteData {
    pub stdout: ExecutionStream,
    pub stderr: ExecutionStream,
    pub status: ExecutionStatus,
    pub timing: CommandExecutionMetadata,
    pub execution_kind: Option<CommandExecutionKind>,
    pub outputs: Vec<(TestOutputPath, ArtifactValue)>,
    pub command_execution: Option<bsmr_data::CommandExecution>,
}

impl BsmrTestOrchestrator<'_> {
    fn executor_preference(
        opts: TestSessionOptions,
        test_supports_re: bool,
    ) -> bsmr_error::Result<ExecutorPreference> {
        let mut executor_preference = ExecutorPreference::Default;

        if !opts.allow_re {
            // We don't ban RE (we only prefer not to use it) if the session doesn't allow it, so
            // that executor overrides or default executor can still route executions to RE.
            executor_preference = executor_preference.and(ExecutorPreference::LocalPreferred)?;
        }

        if !test_supports_re {
            // But if the test doesn't support RE at all, then we ban it.
            executor_preference = executor_preference.and(ExecutorPreference::LocalRequired)?;
        }

        Ok(executor_preference)
    }

    /// Core request execution logic.
    async fn execute_request(
        dice: &mut DiceComputations<'_>,
        cancellation: &CancellationContext,
        test_target_label: &ConfiguredProvidersLabel,
        stage: &TestStage,
        executor: &CommandExecutor,
        request: CommandExecutionRequest,
        liveliness_observer: Arc<dyn LivelinessObserver>,
        re_cache_enabled: bool,
        supports_test_execution_caching: bool,
    ) -> Result<ExecuteData, ExecuteError> {
        let events = dice.per_transaction_data().get_dispatcher().dupe();
        let manager = CommandExecutionManager::new(
            Box::new(MutexClaimManager::new()),
            events.dupe(),
            liveliness_observer.dupe(),
            WaitingData::new(),
        );
        let digest_config = dice.global_data().get_digest_config();

        let test_target = TestTarget {
            target: test_target_label.target(),
            action_key_suffix: create_action_key_suffix(stage),
        };

        let prepared_action = match executor.prepare_action(&request, digest_config) {
            Ok(prepared_action) => prepared_action,
            Err(e) => return Err(ExecuteError::Error(e)),
        };
        let prepared_command = PreparedCommand {
            target: &test_target as _,
            request: &request,
            prepared_action: &prepared_action,
            digest_config,
        };

        // instrument execution with a span.
        // TODO(brasselsprouts): migrate this into the executor to get better accuracy.
        let command_exec_result = match stage {
            TestStage::Listing { suite, cacheable } => {
                let start = TestDiscoveryStart {
                    target_label: Some(test_target.target.as_proto()),
                    suite_name: suite.clone(),
                };
                let (result, cached) = events
                    .span_async(start, async move {
                        let (result, cached) = if *cacheable {
                            match executor
                                .action_cache(manager, &prepared_command, cancellation)
                                .await
                            {
                                ControlFlow::Continue(manager) => {
                                    let result = executor
                                        .exec_cmd(manager, &prepared_command, cancellation)
                                        .await;
                                    (result, false)
                                }
                                ControlFlow::Break(result) => (result, true),
                            }
                        } else {
                            let result = executor
                                .exec_cmd(manager, &prepared_command, cancellation)
                                .await;
                            (result, false)
                        };
                        let end = TestDiscoveryEnd {
                            suite_name: suite.clone(),
                            target_label: Some(test_target.target.as_proto()),
                            command_report: Some(
                                result
                                    .report
                                    .to_command_execution_proto(true, true, false)
                                    .await,
                            ),
                            command_host_sharing_requirements: host_sharing_requirements_to_grpc(
                                prepared_command.request.host_sharing_requirements().clone(),
                            )
                            .ok(),
                            re_cache_enabled: *cacheable && re_cache_enabled,
                        };
                        ((result, cached), end)
                    })
                    .await;
                if !cached && *cacheable {
                    let info = CacheUploadInfo {
                        target: &test_target as _,
                        digest_config,
                        mergebase: &None,
                        re_platform: executor.re_platform(),
                        destinations: CacheUploadDestinations {
                            local: true,
                            remote: true,
                        },
                    };
                    let _result = match executor
                        .cache_upload(
                            &info,
                            &result,
                            None,
                            None,
                            &prepared_action.action_and_blobs,
                        )
                        .await
                    {
                        Ok(result) => result,
                        Err(e) => return Err(ExecuteError::Error(e)),
                    };
                }
                result
            }
            TestStage::Testing {
                suite, testcases, ..
            } => {
                let test_suite = Some(TestSuite {
                    suite_name: suite.clone(),
                    test_names: testcases.clone(),
                    target_label: Some(test_target.target.as_proto()),
                });
                let start = TestRunStart {
                    suite: test_suite.clone(),
                };
                let (result, upload) = events
                    .span_async(start, async move {
                        let (result, cached) = if supports_test_execution_caching {
                            match executor
                                .action_cache(manager, &prepared_command, cancellation)
                                .await
                            {
                                ControlFlow::Continue(manager) => (
                                    executor
                                        .exec_cmd(manager, &prepared_command, cancellation)
                                        .await,
                                    false,
                                ),
                                ControlFlow::Break(result) => (result, true),
                            }
                        } else {
                            (
                                executor
                                    .exec_cmd(manager, &prepared_command, cancellation)
                                    .await,
                                false,
                            )
                        };
                        let upload =
                            if supports_test_execution_caching && !cached && result.was_success() {
                                let info = CacheUploadInfo {
                                    target: prepared_command.target,
                                    digest_config,
                                    mergebase: &None,
                                    re_platform: executor.re_platform(),
                                    // Test runs were never written to the remote action cache.
                                    destinations: CacheUploadDestinations {
                                        local: true,
                                        remote: false,
                                    },
                                };
                                executor
                                    .cache_upload(
                                        &info,
                                        &result,
                                        None,
                                        None,
                                        &prepared_command.prepared_action.action_and_blobs,
                                    )
                                    .await
                                    .map(|_| ())
                            } else {
                                Ok(())
                            };
                        let end = TestRunEnd {
                            suite: test_suite,
                            command_report: Some(
                                result
                                    .report
                                    .to_command_execution_proto(true, true, false)
                                    .await,
                            ),
                            command_host_sharing_requirements: host_sharing_requirements_to_grpc(
                                prepared_command.request.host_sharing_requirements().clone(),
                            )
                            .ok(),
                        };
                        ((result, upload), end)
                    })
                    .await;
                upload.map_err(ExecuteError::Error)?;
                result
            }
        };
        let command_execution = Some(
            command_exec_result
                .report
                .to_command_execution_proto(false, false, false)
                .await,
        );

        let CommandExecutionResult {
            outputs,
            report:
                CommandExecutionReport {
                    std_streams,
                    exit_code,
                    status,
                    timing,
                    ..
                },
            ..
        } = command_exec_result;

        let outputs = outputs
            .into_iter()
            .filter_map(|(output, artifact)| Some((output.into_test_path()?.0, artifact)))
            .collect();

        let std_streams = std_streams
            .into_bytes()
            .await
            .bsmr_error_context("Error accessing test output")?;
        let stdout = ExecutionStream::Inline(std_streams.stdout);
        let stderr = ExecutionStream::Inline(std_streams.stderr);

        // If we are shutting down, we may have terminated executions and caused
        // the outcomes we are reporting (typically w/ a worker failure).
        Self::require_alive(liveliness_observer.dupe()).await?;

        Ok(match status {
            CommandExecutionStatus::Success { execution_kind } => ExecuteData {
                stdout,
                stderr,
                status: ExecutionStatus::Finished {
                    exitcode: exit_code.unwrap_or(0),
                },
                timing,
                execution_kind: Some(execution_kind),
                outputs,
                command_execution,
            },
            CommandExecutionStatus::Failure { execution_kind }
            | CommandExecutionStatus::WorkerFailure { execution_kind } => ExecuteData {
                stdout,
                stderr,
                status: ExecutionStatus::Finished {
                    exitcode: exit_code.unwrap_or(1),
                },
                timing,
                execution_kind: Some(execution_kind),
                outputs,
                command_execution,
            },
            CommandExecutionStatus::TimedOut {
                duration,
                execution_kind,
            } => ExecuteData {
                stdout,
                stderr,
                status: ExecutionStatus::TimedOut { duration },
                timing,
                execution_kind: Some(execution_kind),
                outputs,
                command_execution,
            },
            CommandExecutionStatus::Error {
                error,
                execution_kind,
                ..
            } => ExecuteData {
                stdout: ExecutionStream::Inline(Default::default()),
                stderr: ExecutionStream::Inline(format!("{error:?}").into_bytes()),
                status: ExecutionStatus::Finished {
                    exitcode: exit_code.unwrap_or(1),
                },
                timing,
                execution_kind,
                outputs,
                command_execution,
            },
            CommandExecutionStatus::Cancelled {
                execution_kind: _,
                reason,
            } => {
                let reason = reason.map(|reason| match reason {
                    CommandCancellationReason::NotSpecified => CancellationReason::NotSpecified,
                    CommandCancellationReason::ReQueueTimeout => CancellationReason::ReQueueTimeout,
                });
                return Err(ExecuteError::Cancelled(Cancelled { reason }));
            }
        })
    }

    fn executor_config_with_remote_cache_override<'a>(
        test_target_node: &'a ConfiguredTargetNode,
        executor_override: Option<&'a CommandExecutorConfig>,
        stage: &TestStage,
        supports_test_execution_caching: bool,
    ) -> bsmr_error::Result<Cow<'a, CommandExecutorConfig>> {
        let executor_config = match executor_override {
            Some(o) => o,
            None => test_target_node
                .execution_platform_resolution()
                .executor_config()
                .bsmr_error_context("Error accessing executor config")?,
        };

        if let TestStage::Listing { .. } = &stage {
            return Ok(Cow::Borrowed(executor_config));
        }

        if supports_test_execution_caching {
            return Ok(Cow::Borrowed(executor_config));
        }

        match &executor_config.executor {
            Executor::RemoteEnabled(options) if options.remote_cache_enabled => {
                let mut exec_options = options.clone();
                exec_options.remote_cache_enabled = false;
                let executor_config = CommandExecutorConfig {
                    executor: Executor::RemoteEnabled(exec_options),
                    options: executor_config.options.dupe(),
                };
                Ok(Cow::Owned(executor_config))
            }
            Executor::Local(_) | Executor::RemoteEnabled(_) | Executor::None => {
                Ok(Cow::Borrowed(executor_config))
            }
        }
    }

    async fn get_command_executor(
        dice: &mut DiceComputations<'_>,
        fs: &ArtifactFs,
        executor_config: &CommandExecutorConfig,
        stage: &TestStage,
        supports_test_execution_caching: bool,
    ) -> bsmr_error::Result<CommandExecutor> {
        let CommandExecutorResponse {
            executor,
            platform,
            declared_inputs_platform: _,
            action_cache_checker,
            remote_dep_file_cache_checker: _,
            cache_uploader,
            output_trees_download_config: _,
        } = dice.get_command_executor_from_dice(executor_config).await?;

        let (cache_uploader, action_cache_checker) = match stage {
            TestStage::Listing { .. } => (cache_uploader, action_cache_checker),
            TestStage::Testing { .. } => {
                let cache_uploader =
                    if supports_test_execution_caching && cache_uploader.is_local_action_cache() {
                        cache_uploader
                    } else {
                        Arc::new(NoOpCacheUploader {}) as _
                    };
                (
                    cache_uploader,
                    if supports_test_execution_caching {
                        action_cache_checker
                    } else {
                        Arc::new(NoOpCommandOptionalExecutor {}) as _
                    },
                )
            }
        };

        let executor = CommandExecutor::new(
            executor,
            action_cache_checker,
            Arc::new(NoOpCommandOptionalExecutor {}),
            cache_uploader,
            fs.clone(),
            executor_config.options,
            platform,
        );
        Ok(executor)
    }

    async fn get_local_executor(
        dice: &mut DiceComputations<'_>,
        fs: &ArtifactFs,
    ) -> bsmr_error::Result<CommandExecutor> {
        let executor_config = CommandExecutorConfig::local_default();
        let CommandExecutorResponse {
            executor,
            platform,
            declared_inputs_platform: _,
            action_cache_checker: _,
            remote_dep_file_cache_checker: _,
            cache_uploader: _,
            output_trees_download_config: _,
        } = dice
            .get_command_executor_from_dice(&executor_config)
            .await?;
        let executor = CommandExecutor::new(
            executor,
            Arc::new(NoOpCommandOptionalExecutor {}),
            Arc::new(NoOpCommandOptionalExecutor {}),
            Arc::new(NoOpCacheUploader {}),
            fs.clone(),
            executor_config.options,
            platform,
        );
        Ok(executor)
    }

    async fn get_test_info(
        dice: &mut DiceComputations<'_>,
        test_target: &ConfiguredProvidersLabel,
        internal_runner_config: &InternalRunnerConfig,
    ) -> bsmr_error::Result<OwnedTestInfo> {
        let providers = dice
            .get_providers(test_target)
            .await?
            .require_compatible()?;

        // Gate on [test].use_internal_runner, matching the runner
        // selection in command.rs::test_target(). Without this check
        // the orchestrator could resolve fields from the Internal
        // provider while TPX was set up with the External one.
        let external_supports_caching = providers
            .value
            .as_ref()
            .builtin_provider::<FrozenExternalRunnerTestInfo>()
            .is_some_and(|e| e.supports_test_execution_caching());

        if let Some(internal) = providers.value.maybe_map(|c| {
            c.as_ref()
                .builtin_provider_value::<FrozenInternalRunnerTestInfo>()
        }) {
            if internal_runner_config.should_use(internal.test_type()) {
                return Ok(OwnedTestInfo::Internal {
                    info: internal,
                    supports_test_execution_caching: external_supports_caching,
                });
            }
        }

        if let Some(external) = providers.value.maybe_map(|c| {
            c.as_ref()
                .builtin_provider_value::<FrozenExternalRunnerTestInfo>()
        }) {
            return Ok(OwnedTestInfo::External(external));
        }

        Err(internal_error!(
            "Test executable requires ExternalRunnerTestInfo or InternalRunnerTestInfo"
        ))
    }

    async fn get_test_executor(
        dice: &mut DiceComputations<'_>,
        test_target: &ConfiguredProvidersLabel,
        test_info: &OwnedTestInfo,
        executor_override: Option<Arc<ExecutorConfigOverride>>,
        fs: &ArtifactFs,
        stage: &TestStage,
        supports_test_execution_caching: bool,
    ) -> bsmr_error::Result<TestExecutor> {
        // NOTE: get_providers() implicitly calls this already but it's not the end of the world
        // since this will get cached in DICE.
        let node = dice
            .get_configured_target_node(test_target.target())
            .await
            .require_compatible()?;

        let resolved_executor_override = match executor_override {
            Some(executor_override) => Some(
                &test_info
                    .executor_override(&executor_override.name)
                    .ok_or_else(|| {
                        internal_error!("The `executor_override` provided does not exist")
                    })
                    .with_bsmr_error_context(|| {
                        format!(
                            "Error processing `executor_override`: `{}`",
                            executor_override.name
                        )
                    })?
                    .0,
            ),
            None => match stage {
                TestStage::Listing { .. } if test_info.has_executor_overrides() => test_info
                    .executor_override("listing")
                    .or(test_info.default_executor())
                    .map(|o| &o.0),
                _ => test_info.default_executor().map(|o| &o.0),
            },
        };

        let executor_config = Self::executor_config_with_remote_cache_override(
            &node,
            resolved_executor_override.as_ref().map(|a| &***a),
            stage,
            supports_test_execution_caching,
        )?;

        let executor = Self::get_command_executor(
            dice,
            fs,
            &executor_config,
            stage,
            supports_test_execution_caching,
        )
        .await
        .bsmr_error_context("Error constructing CommandExecutor")?;

        Ok(TestExecutor {
            test_executor: executor,
            executor_config: executor_config.into_owned(),
        })
    }

    async fn expand_test_executable<'a>(
        dice: &mut DiceComputations<'_>,
        test_target: &ConfiguredProvidersLabel,
        test_info: &OwnedTestInfo,
        cmd: Cow<'a, [ArgValue]>,
        env: Cow<'a, SortedVectorMap<String, ArgValue>>,
        pre_create_dirs: Cow<'a, [DeclaredOutput]>,
        executor_fs: &ExecutorFs<'_>,
        stage: &TestStage,
        opts: TestSessionOptions,
    ) -> bsmr_error::Result<ExpandedTestExecutable> {
        let output_root = resolve_output_root(dice, test_target, stage).await?;

        let mut declared_outputs = BsmrIndexMap::<TestOutputPath, OutputCreationBehavior>::new();

        let mut supports_re = true;

        let cwd;
        let (expanded_cmd, expanded_env, ensured_inputs, expanded_worker) = {
            cwd = if test_info.run_from_project_root() || opts.force_run_from_project_root {
                CellRootPathBuf::new(ProjectRelativePathBuf::unchecked_new("".to_owned()))
            } else {
                supports_re = false;
                // For compatibility with v1,
                let cell_resolver = dice.get_cell_resolver().await?;
                let cell = cell_resolver.get(test_target.target().pkg().cell_name())?;
                cell.path().to_buf()
            };

            let expander = Execute2RequestExpander {
                test_info,
                stage,
                output_root: &output_root,
                declared_outputs: &mut declared_outputs,
                fs: executor_fs,
                cmd,
                env,
                digest_config: dice.global_data().get_digest_config(),
            };

            let inputs = expander.get_inputs()?;
            // We already built these before reaching out to tpx, so these should already be ready.
            let ensured_inputs = KeepGoing::try_compute_join_all(dice, inputs, |dice, input| {
                async move {
                    let artifact_group_value = dice.ensure_artifact_group(&input).await?;
                    bsmr_error::Ok((input, artifact_group_value))
                }
                .boxed()
            })
            .await?;

            let (expanded_cmd, expanded_env, expanded_worker) = if test_info
                .use_project_relative_paths()
                || opts.force_use_project_relative_paths
            {
                expander.expand(&ensured_inputs, false)
            } else {
                supports_re = false;
                expander.expand(&ensured_inputs, true)
            }?;
            (expanded_cmd, expanded_env, ensured_inputs, expanded_worker)
        };

        for output in pre_create_dirs.into_owned() {
            let test_path = TestOutputPath::new(output_root.clone(), output.name.into());
            declared_outputs.insert(test_path, OutputCreationBehavior::Create);
        }

        Ok(ExpandedTestExecutable {
            cwd: cwd.as_project_relative_path().to_buf(),
            cmd: expanded_cmd,
            env: expanded_env,
            ensured_inputs,
            declared_outputs,
            supports_re,
            worker: expanded_worker,
        })
    }

    async fn create_command_execution_request(
        dice: &mut DiceComputations<'_>,
        cwd: ProjectRelativePathBuf,
        cmd: Vec<String>,
        env: SortedVectorMap<String, String>,
        ensured_inputs: Vec<(ArtifactGroup, ArtifactGroupValues)>,
        declared_outputs: BsmrIndexMap<TestOutputPath, OutputCreationBehavior>,
        fs: &ArtifactFs,
        timeout: Option<Duration>,
        host_sharing_requirements: Option<Arc<HostSharingRequirements>>,
        executor_preference: Option<ExecutorPreference>,
        required_local_resources: Vec<LocalResourceState>,
        worker: Option<WorkerSpec>,
        meta_internal_extra_params: Arc<MetaInternalExtraParams>,
        disable_local_network_isolation: bool,
    ) -> bsmr_error::Result<CommandExecutionRequest> {
        let inputs = ensured_inputs
            .into_iter()
            .map(|(_, v)| CommandExecutionInput::Artifact(Box::new(v)))
            .collect_vec();

        // NOTE: This looks a bit awkward, that's because fbcode's rustfmt and ours slightly
        // disagree about format here...
        let outputs = declared_outputs
            .into_iter()
            .map(|(path, create)| CommandExecutionOutput::TestPath { path, create })
            .collect();
        let digest_config = dice.global_data().get_digest_config();
        let mut request = CommandExecutionRequest::new(
            vec![],
            cmd,
            CommandExecutionPaths::new(
                inputs,
                outputs,
                fs,
                digest_config,
                dice.per_transaction_data()
                    .get_run_action_knobs()
                    .action_paths_interner
                    .as_ref(),
            )?,
            env,
        );
        let has_resource_control = dice
            .per_transaction_data()
            .data
            .get::<HasResourceControl>()
            .unwrap()
            .0;
        request = request
            .with_working_directory(cwd)
            .with_disable_miniperf(!has_resource_control)
            .with_worker(worker)
            .with_meta_internal_extra_params(meta_internal_extra_params)
            .with_required_local_resources(required_local_resources)?
            .with_disable_local_network_isolation(disable_local_network_isolation)
            .with_is_test();
        if !dice.per_transaction_data().get_run_action_knobs().sandboxed {
            request = request
                .with_local_environment_inheritance(EnvironmentInheritance::test_allowlist());
        }
        if let Some(timeout) = timeout {
            request = request.with_timeout(timeout)
        }
        if let Some(host_sharing_requirements) = host_sharing_requirements {
            request = request.with_host_sharing_requirements(host_sharing_requirements.dupe());
        }
        if let Some(executor_preference) = executor_preference {
            request = request.with_executor_preference(executor_preference);
        }
        Ok(request)
    }

    async fn setup_local_resources(
        dice: &mut DiceComputations<'_>,
        cancellation: &CancellationContext,
        required_providers: Vec<(
            &'_ ConfiguredTargetLabel,
            OwnedFrozenValueTyped<FrozenLocalResourceInfo>,
        )>,
        executor: CommandExecutor,
        default_timeout: Duration,
        liveliness_observer: Arc<dyn LivelinessObserver>,
    ) -> Result<Vec<LocalResourceState>, ExecuteError> {
        if required_providers.is_empty() {
            return Ok(vec![]);
        }
        let setup_commands = dice
            .try_compute_join(required_providers, |dice, provider| {
                let fs = executor.fs();
                let executor_fs = executor.executor_fs();
                async move {
                    Self::prepare_local_resource(dice, provider, fs, &executor_fs, default_timeout)
                        .await
                }
                .boxed()
            })
            .await?;

        Self::require_alive(liveliness_observer.dupe()).await?;
        let events = dice.per_transaction_data().get_dispatcher().dupe();
        let digest_config = dice.global_data().get_digest_config();

        // TODO(romanp): The code below is not optimal. We are locking the entire registry here, but we could have better concurrency.
        // For example, if different suites require different local resources and can execute in parallel, this code runs sequentially but should run in parallel.
        // An easy fix would be to introduce an RwLock instead of a mutex. In this case, suites that have the necessary resources and do not require write access
        // can be executed in parallel.
        let local_resource_state_registry = dice.get_local_resource_registry()?;
        let required_targets = setup_commands
            .iter()
            .map(|ctx| ctx.target.dupe())
            .collect::<Vec<_>>();
        let mut lock = local_resource_state_registry.0.lock().await;

        let resource_futs = setup_commands
            .into_iter()
            .filter(|ctx| !lock.contains_key(&ctx.target))
            .map(|ctx| {
                let missing_target = ctx.target.dupe();
                let setup = Self::start_local_resource(
                    events.dupe(),
                    liveliness_observer.dupe(),
                    digest_config.dupe(),
                    executor.dupe(),
                    ctx,
                    cancellation,
                );
                async move {
                    (
                        missing_target.dupe(),
                        setup.await.with_bsmr_error_context(|| {
                            format!(
                                "Error setting up local resource declared in `{missing_target}`"
                            )
                        }),
                    )
                }
            });
        for (target, result) in futures::future::join_all(resource_futs).await {
            lock.insert(target, result);
        }

        let result: bsmr_error::Result<Vec<_>> = required_targets
            .iter()
            .map(|t| lock.get(t).unwrap().clone())
            .collect();
        Ok(result?)
    }

    async fn prepare_local_resource(
        dice: &mut DiceComputations<'_>,
        provider: (
            &ConfiguredTargetLabel,
            OwnedFrozenValueTyped<FrozenLocalResourceInfo>,
        ),
        fs: &ArtifactFs,
        executor_fs: &ExecutorFs<'_>,
        default_timeout: Duration,
    ) -> bsmr_error::Result<PreparedLocalResourceSetupContext> {
        let digest_config = dice.global_data().get_digest_config();

        let (target, provider) = provider;
        let visited_inputs = {
            let setup_command_line = provider.setup_command_line();
            let mut artifact_visitor = SimpleCommandLineArtifactVisitor::new();
            setup_command_line.visit_artifacts(&mut artifact_visitor)?;
            artifact_visitor.inputs
        };

        let inputs = dice
            .try_compute_join(visited_inputs, |dice, group| {
                async move { dice.ensure_artifact_group(&group).await }.boxed()
            })
            .await?;

        let artifact_path_mapping: BsmrHashMap<_, _> = inputs
            .iter()
            .flat_map(|v| v.iter())
            .map(|(a, v)| (a, v.content_based_path_hash()))
            .collect();
        let mut cmd: Vec<String> = vec![];
        provider
            .setup_command_line()
            .add_to_command_line(&mut CommandLineBuilder::new(
                &mut cmd,
                &artifact_path_mapping,
                executor_fs,
            ))?;

        let inputs = inputs
            .into_iter()
            .map(|group_values| CommandExecutionInput::Artifact(Box::new(group_values)))
            .collect();
        let paths = CommandExecutionPaths::new(
            inputs,
            bsmr_indexset![],
            fs,
            digest_config,
            dice.per_transaction_data()
                .get_run_action_knobs()
                .action_paths_interner
                .as_ref(),
        )?;
        let mut execution_request =
            CommandExecutionRequest::new(vec![], cmd, paths, Default::default());
        execution_request =
            execution_request.with_timeout(provider.setup_timeout().unwrap_or(default_timeout));
        execution_request = execution_request.with_skip_resource_control();
        Ok(PreparedLocalResourceSetupContext {
            target: target.dupe(),
            execution_request,
            env_var_mapping: provider.env_var_mapping(),
        })
    }

    async fn start_local_resource(
        events: EventDispatcher,
        liveliness_observer: Arc<dyn LivelinessObserver>,
        digest_config: DigestConfig,
        executor: CommandExecutor,
        context: PreparedLocalResourceSetupContext,
        cancellation: &CancellationContext,
    ) -> bsmr_error::Result<LocalResourceState> {
        let manager = CommandExecutionManager::new(
            Box::new(MutexClaimManager::new()),
            events.dupe(),
            liveliness_observer,
            WaitingData::new(),
        );

        let local_resource_target = LocalResourceTarget {
            target: &context.target,
        };
        let prepared_action = executor.prepare_action(&context.execution_request, digest_config)?;
        let prepared_command = PreparedCommand {
            target: &local_resource_target as _,
            request: &context.execution_request,
            prepared_action: &prepared_action,
            digest_config,
        };
        let command = executor.exec_cmd(manager, &prepared_command, cancellation);

        let start = SetupLocalResourcesStart {
            target_label: Some(context.target.as_proto()),
        };
        let end = SetupLocalResourcesEnd {};
        let execution_result = events
            .span_async(start, async move { (command.await, end) })
            .await;

        let CommandExecutionResult {
            outputs: _,
            report:
                CommandExecutionReport {
                    std_streams,
                    exit_code,
                    status,
                    timing: _,
                    ..
                },
            ..
        } = execution_result;

        let std_streams = std_streams
            .into_bytes()
            .await
            .bsmr_error_context("Error accessing setup local resource output")?;

        match status {
            CommandExecutionStatus::Success { .. } => {}
            CommandExecutionStatus::Failure { .. }
            | CommandExecutionStatus::WorkerFailure { .. } => {
                return Err(bsmr_error::bsmr_error!(
                    ErrorTag::LocalResourceSetup,
                    "Local resource setup command failed with `{}` exit code, stdout:\n{}\nstderr:\n{}\n",
                    exit_code.unwrap_or(1),
                    String::from_utf8_lossy(&std_streams.stdout),
                    String::from_utf8_lossy(&std_streams.stderr),
                ));
            }
            CommandExecutionStatus::TimedOut { duration, .. } => {
                return Err(bsmr_error::bsmr_error!(
                    ErrorTag::LocalResourceSetup,
                    "Local resource setup command timed out after `{}s`, stdout:\n{}\nstderr:\n{}\n",
                    duration.as_secs(),
                    String::from_utf8_lossy(&std_streams.stdout),
                    String::from_utf8_lossy(&std_streams.stderr),
                ));
            }
            CommandExecutionStatus::Error { error, .. } => {
                return Err(error);
            }
            CommandExecutionStatus::Cancelled { .. } => {
                return Err(bsmr_error::bsmr_error!(
                    ErrorTag::LocalResourceSetup,
                    "Local resource setup command cancelled"
                ));
            }
        };

        let string_content = String::from_utf8_lossy(&std_streams.stdout);
        let data: LocalResourcesSetupResult = serde_json::from_str(&string_content)
            // .bsmr_error_context("Error parsing local resource setup command output")
            .map_err(|e| from_any_with_tag(e, ErrorTag::LocalResourceSetup))?;
        let state = data.into_state(context.target.clone(), &context.env_var_mapping)?;

        Ok(state)
    }
}

impl Drop for BsmrTestOrchestrator<'_> {
    fn drop(&mut self) {
        if !self.notify_incomplete_on_drop {
            return;
        }
        // If we didn't close the sender yet, then notify the receiver that our stream is
        // incomplete.
        drop(
            self.results_channel
                .unbounded_send(Err(bsmr_error::internal_error!(
                    "BsmrTestOrchestrator exited before end-of-tests was received",
                ))),
        );
    }
}

struct Execute2RequestExpander<'a> {
    test_info: &'a OwnedTestInfo,
    stage: &'a TestStage,
    output_root: &'a ForwardRelativePath,
    declared_outputs: &'a mut BsmrIndexMap<TestOutputPath, OutputCreationBehavior>,
    fs: &'a ExecutorFs<'a>,
    cmd: Cow<'a, [ArgValue]>,
    env: Cow<'a, SortedVectorMap<String, ArgValue>>,
    digest_config: DigestConfig,
}

fn make_visit_arg_artifacts<'v>(
    cli_args_for_interpolation: Vec<&'v dyn CommandLineArgLike<'v>>,
    env_for_interpolation: StdBsmrHashMap<&'v str, &'v dyn CommandLineArgLike<'v>>,
) -> impl for<'a> Fn(&'a mut dyn CommandLineArtifactVisitor<'v>, &'a ArgValue) -> bsmr_error::Result<()>
{
    move |artifact_visitor: &mut dyn CommandLineArtifactVisitor<'_>, value: &ArgValue| {
        match &value.content {
            ArgValueContent::ExternalRunnerSpecValue(ExternalRunnerSpecValue::ArgHandle(h)) => {
                let arg = cli_args_for_interpolation
                    .get(h.0)
                    .ok_or_else(|| internal_error!("Invalid ArgHandle: {h:?}"))?;
                arg.visit_artifacts(artifact_visitor)?;
            }
            ArgValueContent::ExternalRunnerSpecValue(ExternalRunnerSpecValue::EnvHandle(h)) => {
                let arg = env_for_interpolation
                    .get(h.0.as_str())
                    .ok_or_else(|| internal_error!("Invalid EnvHandle: {h:?}"))?;
                arg.visit_artifacts(artifact_visitor)?;
            }
            ArgValueContent::DeclaredOutput(_) | ArgValueContent::ExternalRunnerSpecValue(_) => {}
        };

        bsmr_error::Ok(())
    }
}

impl<'a> Execute2RequestExpander<'a> {
    fn get_inputs(&self) -> bsmr_error::Result<BsmrIndexSet<ArtifactGroup>> {
        let Execute2RequestExpander {
            test_info,
            stage,
            cmd,
            env,
            ..
        } = self;
        let cli_args_for_interpolation = test_info.cli_args_for_stage(stage);
        let env_for_interpolation = test_info.env_args();

        let visit_arg_artifacts =
            make_visit_arg_artifacts(cli_args_for_interpolation, env_for_interpolation);

        let mut artifact_visitor = SimpleCommandLineArtifactVisitor::new();
        for var in cmd.iter() {
            visit_arg_artifacts(&mut artifact_visitor, var)?;
        }

        for (_, var) in env.iter() {
            visit_arg_artifacts(&mut artifact_visitor, var)?;
        }
        let worker_exe = test_info.worker().map(|worker| worker.exe_command_line());
        if let Some(worker_exe) = worker_exe {
            worker_exe.visit_artifacts(&mut artifact_visitor)?;
        }

        Ok(artifact_visitor.inputs)
    }

    fn expand_arg_value<'v>(
        fmt: &mut CommandLineBuilder<'v, '_>,
        declared_outputs: &mut BsmrIndexMap<TestOutputPath, OutputCreationBehavior>,
        value: &'v ArgValue,
        cli_args_for_interpolation: &[&dyn CommandLineArgLike<'v>],
        env_for_interpolation: &StdBsmrHashMap<&str, &dyn CommandLineArgLike<'v>>,
        output_root: &ForwardRelativePath,
        fs: &ExecutorFs<'_>,
    ) -> bsmr_error::Result<()> {
        let ArgValue { content, format } = value;

        if let Some(format) = format {
            fmt.push_scope_format(format);
        }

        match content {
            ArgValueContent::ExternalRunnerSpecValue(ExternalRunnerSpecValue::Verbatim(v)) => {
                v.as_str().add_to_command_line(fmt)?;
            }
            ArgValueContent::ExternalRunnerSpecValue(ExternalRunnerSpecValue::ArgHandle(h)) => {
                let arg = cli_args_for_interpolation
                    .get(h.0)
                    .ok_or_else(|| internal_error!("Invalid ArgHandle: {h:?}"))?;
                arg.add_to_command_line(fmt)?;
            }
            ArgValueContent::ExternalRunnerSpecValue(ExternalRunnerSpecValue::EnvHandle(h)) => {
                let arg = env_for_interpolation
                    .get(h.0.as_str())
                    .ok_or_else(|| internal_error!("Invalid EnvHandle: {h:?}"))?;
                arg.add_to_command_line(fmt)?;
            }
            ArgValueContent::DeclaredOutput(output) => {
                let test_path = TestOutputPath::new(output_root.to_owned(), output.name.clone());
                let path = fs.fs().output_path_resolver().resolve_test(&test_path);
                fmt.push_project_path(path)?;
                declared_outputs.insert(test_path, OutputCreationBehavior::Parent);
            }
        };

        if format.is_some() {
            fmt.pop_scope();
        }

        bsmr_error::Ok(())
    }

    /// Expand a command and env.
    fn expand(
        self,
        ensured_inputs: &Vec<(ArtifactGroup, ArtifactGroupValues)>,
        absolute: bool,
    ) -> bsmr_error::Result<(
        Vec<String>,
        SortedVectorMap<String, String>,
        Option<WorkerSpec>,
    )> {
        let Execute2RequestExpander {
            test_info,
            stage,
            output_root,
            declared_outputs,
            fs,
            cmd,
            env,
            digest_config,
        } = self;
        let cli_args_for_interpolation = test_info.cli_args_for_stage(stage);
        let env_for_interpolation = test_info.env_args();

        let artifact_path_mapping = ArtifactPathMapperImpl::from(ensured_inputs);

        let mut expanded_cmd = Vec::<String>::new();
        let mut cmd_fmt = CommandLineBuilder::new_with_options(
            &mut expanded_cmd,
            &artifact_path_mapping,
            self.fs,
            absolute,
            None,
        );
        for var in cmd.as_ref() {
            Self::expand_arg_value(
                &mut cmd_fmt,
                declared_outputs,
                var,
                &cli_args_for_interpolation,
                &env_for_interpolation,
                output_root,
                fs,
            )?;
        }

        let expanded_env = env
            .as_ref()
            .into_iter()
            .map(|(k, v)| {
                let mut curr_env = SingletonCommandLineSink::new();
                let mut fmt = CommandLineBuilder::new_with_options(
                    &mut curr_env,
                    &artifact_path_mapping,
                    self.fs,
                    absolute,
                    None,
                );
                fmt.push_scope_delimiter(" ");
                Self::expand_arg_value(
                    &mut fmt,
                    declared_outputs,
                    &v,
                    &cli_args_for_interpolation,
                    &env_for_interpolation,
                    output_root,
                    fs,
                )?;
                fmt.pop_scope();
                bsmr_error::Ok((k.to_owned(), curr_env.finalize()?))
            })
            .collect::<Result<SortedVectorMap<_, _>, _>>()?;

        let expanded_worker = match test_info.worker() {
            Some(worker) => {
                let mut worker_rendered = Vec::<String>::new();
                let worker_exe = worker.exe_command_line();
                let mut fmt =
                    CommandLineBuilder::new(&mut worker_rendered, &artifact_path_mapping, self.fs);
                worker_exe.add_to_command_line(&mut fmt)?;
                let worker_env: bsmr_error::Result<SortedVectorMap<_, _>> = worker
                    .env()
                    .into_iter()
                    .map(|(k, v)| {
                        let mut env = SingletonCommandLineSink::new();
                        let mut fmt =
                            CommandLineBuilder::new(&mut env, &artifact_path_mapping, self.fs);
                        fmt.push_scope_delimiter(" ");
                        v.add_to_command_line(&mut fmt)?;
                        fmt.pop_scope();
                        Ok((k.to_owned(), env.finalize()?))
                    })
                    .collect();

                Some(WorkerSpec {
                    exe: worker_rendered,
                    id: WorkerId(worker.id),
                    env: worker_env?,
                    concurrency: worker.concurrency(),
                    streaming: worker.streaming(),
                    remote_key: None,
                    // TODO(ianc): Support input_paths on test workers
                    input_paths: CommandExecutionPaths::new(
                        vec![],
                        bsmr_indexset![],
                        fs.fs(),
                        digest_config,
                        None,
                    )?,
                })
            }
            _ => None,
        };

        Ok((expanded_cmd, expanded_env, expanded_worker))
    }
}

async fn resolve_output_root(
    dice: &mut DiceComputations<'_>,
    test_target: &ConfiguredProvidersLabel,
    stage: &TestStage,
) -> Result<ForwardRelativePathBuf, bsmr_error::Error> {
    let resolver = dice.get_output_path().await?;

    let output_root = match stage {
        TestStage::Listing { .. } => resolver
            .resolve_test_discovery(test_target)?
            .into_forward_relative_path_buf(),
        TestStage::Testing {
            testcases,
            variant,
            repeat_count,
            ..
        } => {
            let mut hasher = BsmrDefaultHasher::new();
            variant.hash(&mut hasher);
            repeat_count.hash(&mut hasher);
            testcases.hash(&mut hasher);
            let extra_info_hashed = format!("{:016x}", hasher.finish());

            resolver
                .resolve_test_execution(
                    test_target,
                    ForwardRelativePath::unchecked_new(&extra_info_hashed),
                )?
                .into_forward_relative_path_buf()
        }
    };
    Ok(output_root)
}

struct ExpandedTestExecutable {
    cwd: ProjectRelativePathBuf,
    cmd: Vec<String>,
    env: SortedVectorMap<String, String>,
    ensured_inputs: Vec<(ArtifactGroup, ArtifactGroupValues)>,
    supports_re: bool,
    declared_outputs: BsmrIndexMap<TestOutputPath, OutputCreationBehavior>,
    worker: Option<WorkerSpec>,
}

fn create_prepare_for_local_execution_result(
    fs: &ArtifactFs,
    request: CommandExecutionRequest,
    local_resource_setup_commands: Vec<PreparedLocalResourceSetupContext>,
) -> PrepareForLocalExecutionResult {
    let relative_cwd = request.working_directory();
    let cwd = fs.fs().resolve(relative_cwd);
    let cmd = request.all_args_vec();

    let mut env = LossyEnvironment::new();
    apply_local_execution_environment(
        &mut env,
        &cwd,
        request.env(),
        request.local_environment_inheritance(),
    );

    let local_resource_setup_commands = local_resource_setup_commands
        .into_iter()
        .map(|r| local_resource_setup_command_prepared_for_local_execution(fs, r))
        .collect::<Vec<_>>();

    PrepareForLocalExecutionResult {
        command: LocalExecutionCommand {
            cmd,
            env: env.into_inner(),
            cwd,
        },
        local_resource_setup_commands,
    }
}

fn local_resource_setup_command_prepared_for_local_execution(
    fs: &ArtifactFs,
    resource_setup_command: PreparedLocalResourceSetupContext,
) -> LocalExecutionCommand {
    let relative_cwd = resource_setup_command.execution_request.working_directory();
    let cwd = fs.fs().resolve(relative_cwd);
    let cmd = resource_setup_command.execution_request.all_args_vec();

    let mut env = LossyEnvironment::new();
    apply_local_execution_environment(
        &mut env,
        &cwd,
        resource_setup_command.execution_request.env(),
        resource_setup_command
            .execution_request
            .local_environment_inheritance(),
    );

    LocalExecutionCommand {
        cmd,
        env: env.into_inner(),
        cwd,
    }
}

struct LossyEnvironment {
    inner: SortedVectorMap<String, String>,
}

impl LossyEnvironment {
    fn new() -> Self {
        Self {
            inner: SortedVectorMap::new(),
        }
    }

    fn into_inner(self) -> SortedVectorMap<String, String> {
        self.inner
    }
}

impl EnvironmentBuilder for LossyEnvironment {
    fn clear(&mut self) {
        self.inner.clear();
    }

    fn set<K, V>(&mut self, key: K, val: V)
    where
        K: AsRef<OsStr>,
        V: AsRef<OsStr>,
    {
        self.inner.insert(
            key.as_ref().to_string_lossy().into_owned(),
            val.as_ref().to_string_lossy().into_owned(),
        );
    }

    fn remove<K>(&mut self, key: K)
    where
        K: AsRef<OsStr>,
    {
        self.inner.remove(&*key.as_ref().to_string_lossy());
    }
}

#[derive(Debug)]
struct TestTarget<'a> {
    target: &'a ConfiguredTargetLabel,
    action_key_suffix: String,
}

impl CommandExecutionTarget for TestTarget<'_> {
    fn re_action_key(&self) -> String {
        format!("{} test {}", self.target, self.action_key_suffix)
    }

    fn re_affinity_key(&self) -> String {
        self.target.to_string()
    }

    fn as_proto_action_key(&self) -> bsmr_data::ActionKey {
        bsmr_data::ActionKey {
            id: Default::default(),
            owner: Some(bsmr_data::action_key::Owner::TestTargetLabel(
                self.target.as_proto(),
            )),
            key: Default::default(),
        }
    }

    fn as_proto_action_name(&self) -> bsmr_data::ActionName {
        bsmr_data::ActionName {
            category: "test".to_owned(),
            identifier: "".to_owned(),
        }
    }
}

fn create_action_key_suffix(stage: &TestStage) -> String {
    let mut action_key_suffix = match &stage {
        TestStage::Listing { .. } => "listing".to_owned(),
        TestStage::Testing {
            testcases, variant, ..
        } => {
            if let Some(variant) = variant {
                format!("{} {}", variant, testcases.join(" "),)
            } else {
                testcases.join(" ")
            }
        }
    };
    if action_key_suffix.len() > MAX_SUFFIX_LEN {
        let truncated = "(truncated)";
        let max_len = MAX_SUFFIX_LEN - truncated.len();
        let truncate_at = action_key_suffix.floor_char_boundary(max_len);
        action_key_suffix.truncate(truncate_at);
        action_key_suffix += truncated;
    }
    action_key_suffix
}

#[derive(Debug)]
struct LocalResourceTarget<'a> {
    target: &'a ConfiguredTargetLabel,
}

impl CommandExecutionTarget for LocalResourceTarget<'_> {
    fn re_action_key(&self) -> String {
        String::new()
    }

    fn re_affinity_key(&self) -> String {
        String::new()
    }

    fn as_proto_action_key(&self) -> bsmr_data::ActionKey {
        bsmr_data::ActionKey {
            id: Default::default(),
            owner: Some(bsmr_data::action_key::Owner::LocalResourceSetup(
                self.target.as_proto(),
            )),
            key: Default::default(),
        }
    }

    fn as_proto_action_name(&self) -> bsmr_data::ActionName {
        bsmr_data::ActionName {
            category: "setup_local_resource".to_owned(),
            identifier: "".to_owned(),
        }
    }
}

struct TestExecutor {
    test_executor: CommandExecutor,
    executor_config: CommandExecutorConfig,
}

impl TestExecutor {
    pub fn re_cache_enabled(&self) -> bool {
        self.executor_config.re_cache_enabled()
    }

    pub fn executor(&self) -> &CommandExecutor {
        &self.test_executor
    }

    pub fn meta_internal_extra_params(&self) -> Arc<MetaInternalExtraParams> {
        if let Executor::RemoteEnabled(options) = &self.executor_config.executor {
            options.meta_internal_extra_params.clone()
        } else {
            MetaInternalExtraParams::default_arc()
        }
    }
}

#[cfg(test)]
mod tests {
    use bsmr_build_api::context::SetBuildContextData;
    use bsmr_common::dice::cells::SetCellResolver;
    use bsmr_common::dice::data::testing::SetTestingIoProvider;
    use bsmr_common::liveliness_observer::NoopLivelinessObserver;
    use bsmr_core::cells::CellResolver;
    use bsmr_core::cells::name::CellName;
    use bsmr_core::configuration::data::ConfigurationData;
    use bsmr_core::fs::project::ProjectRootTemp;
    use bsmr_execute::re::manager::UnconfiguredRemoteExecutionClient;
    use bsmr_test_api::data::TestStage;
    use bsmr_test_api::data::TestStatus;
    use dice::UserComputationData;
    use dice::testing::DiceBuilder;
    use futures::channel::mpsc;
    use futures::channel::mpsc::UnboundedReceiver;
    use futures::future;
    use futures::stream::TryStreamExt;

    use super::*;

    async fn make() -> bsmr_error::Result<(
        BsmrTestOrchestrator<'static>,
        UnboundedReceiver<bsmr_error::Result<ExecutorMessage>>,
    )> {
        let fs = ProjectRootTemp::new().unwrap();

        let cell_resolver = CellResolver::testing_with_name_and_path(
            CellName::testing_new("cell"),
            CellRootPathBuf::new(ProjectRelativePathBuf::unchecked_new("cell".to_owned())),
        );
        let output_path = ProjectRelativePathBuf::unchecked_new("output/v2".into());
        let mut dice = DiceBuilder::new()
            .set_data(|d| d.set_testing_io_provider(&fs))
            .build(UserComputationData::new())
            .unwrap();
        dice.set_output_path(Some(output_path))?;
        dice.set_cell_resolver(cell_resolver)?;

        let dice = dice.commit().await;

        let (sender, receiver) = mpsc::unbounded();

        let re_client = Arc::new(remote_storage::ReClientWithCache::new(
            UnconfiguredRemoteExecutionClient::testing_new_dummy(),
        ));

        Ok((
            BsmrTestOrchestrator::from_parts(
                dice,
                Arc::new(TestSession::new(Default::default())),
                NoopLivelinessObserver::create(),
                sender,
                EventDispatcher::null(),
                CancellationContext::testing(),
                re_client,
                InternalRunnerConfig::parse(None),
            ),
            receiver,
        ))
    }

    #[tokio::test]
    async fn orchestrator_results() -> bsmr_error::Result<()> {
        let (orchestrator, channel) = make().await?;

        let target =
            ConfiguredTargetLabel::testing_parse("cell//pkg:foo", ConfigurationData::testing_new());

        let target = ConfiguredProvidersLabel::new(target, Default::default());
        let target = orchestrator.session.register(target);

        let jobs = async {
            orchestrator
                .report_test_result(TestResult {
                    target,
                    status: TestStatus::PASS,
                    msg: None,
                    name: "First - test".to_owned(),
                    duration: Some(Duration::from_micros(1)),
                    details: "1".to_owned(),
                    max_memory_used_bytes: None,
                    attempt: None,
                })
                .await?;

            orchestrator
                .report_test_result(TestResult {
                    target,
                    status: TestStatus::FAIL,
                    msg: None,
                    name: "Second - test".to_owned(),
                    duration: Some(Duration::from_micros(2)),
                    details: "2".to_owned(),
                    max_memory_used_bytes: None,
                    attempt: None,
                })
                .await?;

            orchestrator.end_of_test_results(0).await?;

            bsmr_error::Ok(())
        };

        let ((), results) = future::try_join(jobs, channel.try_collect::<Vec<_>>()).await?;

        assert_eq!(
            results,
            vec![
                ExecutorMessage::TestResult(TestResult {
                    target,

                    status: TestStatus::PASS,
                    msg: None,
                    name: "First - test".to_owned(),
                    duration: Some(Duration::from_micros(1)),
                    details: "1".to_owned(),
                    max_memory_used_bytes: None,
                    attempt: None,
                }),
                ExecutorMessage::TestResult(TestResult {
                    target,

                    status: TestStatus::FAIL,
                    msg: None,
                    name: "Second - test".to_owned(),
                    duration: Some(Duration::from_micros(2)),
                    details: "2".to_owned(),
                    max_memory_used_bytes: None,
                    attempt: None,
                }),
                ExecutorMessage::ExitCode(0),
            ]
        );

        Ok(())
    }

    #[tokio::test]
    async fn orchestrator_attach_info_messages() -> bsmr_error::Result<()> {
        let (orchestrator, channel) = make().await?;

        let jobs = async {
            orchestrator.attach_info_message("yolo".to_owned()).await?;

            orchestrator.end_of_test_results(0).await?;

            bsmr_error::Ok(())
        };

        let ((), results) = future::try_join(jobs, channel.try_collect::<Vec<_>>()).await?;

        assert_eq!(
            results,
            vec![
                ExecutorMessage::InfoMessage("yolo".to_owned(),),
                ExecutorMessage::ExitCode(0),
            ]
        );

        Ok(())
    }

    #[tokio::test]
    async fn test_orchestrator_channel_drop() -> bsmr_error::Result<()> {
        let (orchestrator, channel) = make().await?;
        drop(orchestrator);

        let res = channel.try_collect::<Vec<_>>().await;
        assert!(res.is_err());

        Ok(())
    }

    #[tokio::test]
    async fn test_internal_orchestrator_drop_does_not_fail_shared_channel() -> bsmr_error::Result<()>
    {
        let (orchestrator, channel) = make().await?;
        let internal = orchestrator.without_incomplete_drop_notification();
        drop(internal);

        let results = channel.try_collect::<Vec<_>>().await?;
        assert!(results.is_empty());

        Ok(())
    }

    #[tokio::test]
    async fn test_orchestrator_closes_channel() -> bsmr_error::Result<()> {
        let (orchestrator, channel) = make().await?;
        let sender = orchestrator.results_channel.clone();
        orchestrator.end_of_test_results(1).await?;

        assert!(sender.is_closed());
        drop(channel);

        Ok(())
    }

    #[test]
    fn test_create_action_key_suffix_listing() {
        let stage = TestStage::Listing {
            suite: "test_suite".to_owned(),
            cacheable: true,
        };
        assert_eq!(create_action_key_suffix(&stage), "listing");
    }

    #[test]
    fn test_create_action_key_suffix_testing_no_variant() {
        let stage = TestStage::Testing {
            suite: "test_suite".to_owned(),
            testcases: vec!["test1".to_owned(), "test2".to_owned()],
            variant: None,
            repeat_count: None,
        };
        assert_eq!(create_action_key_suffix(&stage), "test1 test2");
    }

    #[test]
    fn test_create_action_key_suffix_testing_with_variant() {
        let stage = TestStage::Testing {
            suite: "test_suite".to_owned(),
            testcases: vec!["test1".to_owned(), "test2".to_owned()],
            variant: Some("variant1".to_owned()),
            repeat_count: None,
        };
        assert_eq!(create_action_key_suffix(&stage), "variant1 test1 test2");
    }

    #[test]
    fn test_create_action_key_suffix_truncation() {
        let long_testcase = "a".repeat(MAX_SUFFIX_LEN + 100);
        let stage = TestStage::Testing {
            suite: "test_suite".to_owned(),
            testcases: vec![long_testcase],
            variant: None,
            repeat_count: None,
        };
        let result = create_action_key_suffix(&stage);
        assert_eq!(result.len(), MAX_SUFFIX_LEN);
        assert!(result.ends_with("(truncated)"));
    }

    #[test]
    fn test_create_action_key_suffix_truncation_multibyte_utf8() {
        // 3-byte char (中 = 0xE4 0xB8 0xAD); byte 1013 lands mid-character.
        let long_testcase = "中".repeat(MAX_SUFFIX_LEN);
        let stage = TestStage::Testing {
            suite: "test_suite".to_owned(),
            testcases: vec![long_testcase],
            variant: None,
            repeat_count: None,
        };
        let result = create_action_key_suffix(&stage);
        assert!(result.len() <= MAX_SUFFIX_LEN);
        assert!(result.ends_with("(truncated)"));
    }
}
