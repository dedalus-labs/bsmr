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
use std::time::Duration;

use allocative::Allocative;
use bsmr_core::execution_types::executor_config::CacheUploadBehavior;
use bsmr_core::execution_types::executor_config::CommandExecutorConfig;
use bsmr_core::execution_types::executor_config::CommandGenerationOptions;
use bsmr_core::execution_types::executor_config::Executor;
use bsmr_core::execution_types::executor_config::ExecutorNetworkAccess;
use bsmr_core::execution_types::executor_config::HybridExecutionLevel;
use bsmr_core::execution_types::executor_config::LocalExecutorOptions;
use bsmr_core::execution_types::executor_config::MetaInternalExtraParams;
use bsmr_core::execution_types::executor_config::PathSeparatorKind;
use bsmr_core::execution_types::executor_config::ReGangWorker;
use bsmr_core::execution_types::executor_config::RePlatformFields;
use bsmr_core::execution_types::executor_config::RemoteEnabledExecutor;
use bsmr_core::execution_types::executor_config::RemoteEnabledExecutorOptions;
use bsmr_core::execution_types::executor_config::RemoteExecutionPolicy;
use bsmr_core::execution_types::executor_config::RemoteExecutorDependency;
use bsmr_core::execution_types::executor_config::RemoteExecutorOptions;
use bsmr_core::execution_types::executor_config::RemoteExecutorUseCase;
use bsmr_core::execution_types::executor_config::parse_network_access;
use bsmr_error::BsmrErrorContext;
use bsmr_error::internal_error;
use derive_more::Display;
use starlark::any::ProvidesStaticType;
use starlark::collections::SmallMap;
use starlark::environment::GlobalsBuilder;
use starlark::values::NoSerialize;
use starlark::values::StarlarkPagable;
use starlark::values::StarlarkValue;
use starlark::values::Value;
use starlark::values::ValueLike;
use starlark::values::dict::DictRef;
use starlark::values::list::UnpackList;
use starlark::values::none::NoneOr;
use starlark::values::none::NoneType;
use starlark::values::starlark_value;

#[derive(Debug, bsmr_error::Error)]
#[bsmr(tag = Input)]
enum CommandExecutorConfigErrors {
    #[error("expected a dict, got `{0}` (type `{1}`)")]
    RePropertiesNotADict(String, String),
    #[error("expected `{0}` to be set")]
    MissingField(&'static str),
    #[error("expected a dict, got `{0}` (type `{1}`)")]
    RePolicyNotADict(String, String),
}

#[derive(
    Debug,
    Display,
    NoSerialize,
    ProvidesStaticType,
    Allocative,
    StarlarkPagable
)]
#[display("{:?}", _0)]
pub struct StarlarkCommandExecutorConfig(
    #[starlark_pagable(pagable)] pub Arc<CommandExecutorConfig>,
);

starlark_simple_value!(StarlarkCommandExecutorConfig);

#[starlark_value(type = "CommandExecutorConfig")]
impl<'v> StarlarkValue<'v> for StarlarkCommandExecutorConfig {}

#[starlark_module]
pub fn register_command_executor_config(builder: &mut GlobalsBuilder) {
    /// Contains configurations for how actions should be executed
    ///
    /// * `local_enabled` : Whether to use local execution for this execution platform.
    /// If both remote_enabled and local_enabled are `True`, we will use the hybrid executor
    /// * `remote_enabled`: Whether to use remote execution for this execution platform
    /// * `remote_cache_enabled`: Whether to query RE caches
    /// * `remote_execution_properties`: Properties for remote execution for this platform
    /// * `remote_execution_action_key`: A component to inject into the action key
    /// This should typically used to inject variability into the action key so that
    /// it's different across e.g. build modes (RE uses the action key for things like expected memory utilization)
    /// * `remote_execution_max_input_files_mebibytes`: The maximum input file size (in bytes) that remote execution can support
    /// * `remote_execution_queue_time_threshold_s`: The maximum time in seconds we are willing to wait
    /// in the RE queue for remote execution to start running our action
    /// * `remote_execution_use_case`: The use case to use when communicating with RE
    /// * `use_limited_hybrid`: Whether to use the limited hybrid executor
    /// * `allow_limited_hybrid_fallbacks`: Whether to allow fallbacks
    /// * `allow_hybrid_fallbacks_on_failure`: Whether to allow fallbacks when the result is failure (i.e. the command failed on the primary, but the infra worked)
    /// * `use_windows_path_separators`: Whether to use Windows path separators in command line arguments
    /// * `use_persistent workers`: Whether to use persistent workers for local execution if they are available
    /// * `use_bazel_protocol_remote_persistent_workers`: Whether to use persistent workers for remote execution via the Bazel remote persistent worker protocol if they are available
    /// * `allow_cache_uploads`: Whether to upload local actions to the RE cache
    /// * `max_cache_upload_mebibytes`: Maximum size to upload in cache uploads
    /// * `experimental_low_pass_filter`: Whether to use the experimental low pass filter
    /// * `remote_output_paths`: How to express output paths to RE
    /// * `network_access`: Network access policy for commands using this executor. Supports `all`, `none`, `loopback`, `strict`, and `private`.
    /// * `remote_execution_resource_units`: The resources (eg. GPUs) to use for remote execution
    /// * `remote_execution_dependencies`: Dependencies for remote execution for this platform
    /// * `remote_execution_gang_workers`: Gang workers for gang scheduling in remote execution (enumerated gang spec)
    /// * `meta_internal_extra_params`: Json dict of extra params to pass to RE related to Meta internal infra.
    ///   Supports the following keys:
    ///   - `remote_execution_policy`: Policy settings for remote execution
    /// * `priority`: The priority for remote execution requests. The exact interpretation is up
    ///   to the RE server. See the Bazel Remote Execution API for recommended interpretation:
    ///   https://github.com/bazelbuild/remote-apis/blob/main/build/bazel/remote/execution/v2/remote_execution.proto#L1499
    #[starlark(as_type = StarlarkCommandExecutorConfig)]
    fn CommandExecutorConfig<'v>(
        #[starlark(require = named)] local_enabled: bool,
        #[starlark(require = named)] remote_enabled: bool,
        #[starlark(default = NoneOr::None, require = named)] remote_cache_enabled: NoneOr<bool>,
        #[starlark(default = false, require = named)] remote_dep_file_cache_enabled: bool,
        #[starlark(default = NoneType, require = named)] remote_execution_properties: Value<'v>,
        #[starlark(default = NoneType, require = named)] remote_execution_action_key: Value<'v>,
        #[starlark(default = NoneOr::None, require = named)]
        remote_execution_max_input_files_mebibytes: NoneOr<i32>,
        #[starlark(default = NoneOr::None, require = named)]
        remote_execution_queue_time_threshold_s: NoneOr<u64>,
        #[starlark(default = NoneType, require = named)] remote_execution_use_case: Value<'v>,
        #[starlark(default = false, require = named)] use_limited_hybrid: bool,
        #[starlark(default = false, require = named)] allow_limited_hybrid_fallbacks: bool,
        #[starlark(default = false, require = named)] allow_hybrid_fallbacks_on_failure: bool,
        #[starlark(default = false, require = named)] use_windows_path_separators: bool,
        #[starlark(default = false, require = named)] use_persistent_workers: bool,
        #[starlark(default = false, require = named)] use_bazel_protocol_remote_persistent_workers: bool,
        #[starlark(default = false, require = named)] allow_cache_uploads: bool,
        #[starlark(default = NoneOr::None, require = named)] max_cache_upload_mebibytes: NoneOr<
            i32,
        >,
        #[starlark(default = false, require = named)] experimental_low_pass_filter: bool,
        #[starlark(default = NoneOr::None, require = named)] remote_output_paths: NoneOr<&str>,
        #[starlark(default = NoneOr::None, require = named)] network_access: NoneOr<&str>,
        #[starlark(default = NoneOr::None, require = named)]
        remote_execution_resource_units: NoneOr<i64>,
        #[starlark(default=UnpackList::default(), require = named)]
        remote_execution_dependencies: UnpackList<SmallMap<&'v str, &'v str>>,
        #[starlark(default=UnpackList::default(), require = named)]
        remote_execution_gang_workers: UnpackList<SmallMap<&'v str, &'v str>>,
        #[starlark(default = NoneOr::None, require = named)] meta_internal_extra_params: NoneOr<
            DictRef<'v>,
        >,
        #[starlark(default = NoneOr::None, require = named)] priority: NoneOr<i32>,
    ) -> starlark::Result<StarlarkCommandExecutorConfig> {
        let command_executor_config = {
            let remote_execution_max_input_files_mebibytes: Option<i32> =
                remote_execution_max_input_files_mebibytes.into_option();

            let remote_execution_queue_time_threshold_s =
                remote_execution_queue_time_threshold_s.into_option();

            let re_resource_units = remote_execution_resource_units.into_option();

            let max_cache_upload_mebibytes = max_cache_upload_mebibytes.into_option();

            let re_properties = if remote_execution_properties.is_none() {
                None
            } else {
                let re_properties = DictRef::from_value(remote_execution_properties.to_value())
                    .ok_or_else(|| {
                        bsmr_error::Error::from(CommandExecutorConfigErrors::RePropertiesNotADict(
                            remote_execution_properties.to_value().to_repr(),
                            remote_execution_properties.to_value().get_type().to_owned(),
                        ))
                    })?;

                Some(RePlatformFields {
                    properties: Arc::new(
                        re_properties
                            .iter()
                            .map(|(k, v)| (k.to_str(), v.to_str()))
                            .collect(),
                    ),
                })
            };

            let re_dependencies = remote_execution_dependencies
                .into_iter()
                .map(RemoteExecutorDependency::parse)
                .collect::<bsmr_error::Result<Vec<RemoteExecutorDependency>>>()?;

            let re_gang_workers = remote_execution_gang_workers
                .into_iter()
                .map(ReGangWorker::parse)
                .collect::<bsmr_error::Result<Vec<ReGangWorker>>>()?;

            let extra_params =
                parse_meta_internal_extra_params(meta_internal_extra_params.into_option())?;

            let priority = priority.into_option();

            let re_use_case = if remote_execution_use_case.is_none() {
                None
            } else {
                let re_use_case = remote_execution_use_case
                    .unpack_str()
                    .ok_or_else(|| internal_error!("remote_execution_use_case is not a string"))?;
                Some(RemoteExecutorUseCase::new(re_use_case.to_owned()))
            };

            let re_action_key = if remote_execution_action_key.is_none() {
                None
            } else {
                let re_action_key = remote_execution_action_key.unpack_str().ok_or_else(|| {
                    internal_error!("remote_execution_action_key is not a string")
                })?;
                Some(re_action_key.to_owned())
            };

            let local_options = if local_enabled {
                Some(LocalExecutorOptions {
                    use_persistent_workers,
                })
            } else {
                None
            };
            let remote_options = if remote_enabled {
                let re_max_input_files_bytes = remote_execution_max_input_files_mebibytes
                    .map(u64::try_from)
                    .transpose()
                    .bsmr_error_context("remote_execution_max_input_files_mebibytes is negative")?
                    .map(|b| b * 1024 * 1024);

                let re_max_queue_time = bsmr_common::self_test_timeout::maybe_cap_timeout(
                    remote_execution_queue_time_threshold_s.map(Duration::from_secs),
                );

                Some(RemoteExecutorOptions {
                    re_max_input_files_bytes,
                    re_max_queue_time,
                    re_resource_units,
                })
            } else {
                None
            };

            let fallback_on_failure = allow_hybrid_fallbacks_on_failure;

            let hybrid_level = match (use_limited_hybrid, allow_limited_hybrid_fallbacks) {
                (true, true) => HybridExecutionLevel::Fallback {
                    fallback_on_failure,
                },
                (true, false) => HybridExecutionLevel::Limited,
                (false, _) => HybridExecutionLevel::Full {
                    fallback_on_failure,
                    low_pass_filter: experimental_low_pass_filter,
                },
            };

            let max_cache_upload_bytes = max_cache_upload_mebibytes
                .map(u64::try_from)
                .transpose()
                .bsmr_error_context("max_cache_upload_mebibytes is negative")?
                .map(|b| b * 1024 * 1024);

            let cache_upload_behavior = if allow_cache_uploads {
                CacheUploadBehavior::Enabled {
                    max_bytes: max_cache_upload_bytes,
                }
            } else {
                CacheUploadBehavior::Disabled
            };

            // FIXME: This should probably default to `remote_enabled` and not `true`, but
            // historically this has been `true`, so we should probably migrate our defs to set
            // `remote_cache_enabled = True` explicitly first.
            let remote_cache_default = if bsmr_core::is_open_source() {
                remote_enabled
            } else {
                true
            };
            let remote_cache_enabled = remote_cache_enabled
                .into_option()
                .unwrap_or(remote_cache_default);

            let executor = match (local_options, remote_options, remote_cache_enabled) {
                (local, Some(remote), remote_cache_enabled) => {
                    let executor = match local {
                        Some(local) => RemoteEnabledExecutor::Hybrid {
                            local,
                            remote,
                            level: hybrid_level,
                        },
                        None => RemoteEnabledExecutor::Remote(remote),
                    };

                    Executor::RemoteEnabled(RemoteEnabledExecutorOptions {
                        executor,
                        re_properties: re_properties.ok_or(bsmr_error::Error::from(
                            CommandExecutorConfigErrors::MissingField(
                                "remote_execution_properties",
                            ),
                        ))?,
                        re_use_case: re_use_case.ok_or(bsmr_error::Error::from(
                            CommandExecutorConfigErrors::MissingField("re_use_case"),
                        ))?,
                        re_action_key,
                        cache_upload_behavior,
                        remote_cache_enabled,
                        remote_dep_file_cache_enabled,
                        dependencies: re_dependencies,
                        gang_workers: re_gang_workers,
                        meta_internal_extra_params: extra_params,
                        priority,
                    })
                }
                (Some(local), None, true) => {
                    Executor::RemoteEnabled(RemoteEnabledExecutorOptions {
                        executor: RemoteEnabledExecutor::Local(local),
                        // FIXME: We need a migration flip the default for remote_cache_enabled to
                        // remote_enabled first.
                        re_properties: re_properties.unwrap_or_default(),
                        re_use_case: re_use_case
                            .unwrap_or_else(RemoteExecutorUseCase::bsmr_default),
                        re_action_key,
                        cache_upload_behavior,
                        remote_cache_enabled: true,
                        remote_dep_file_cache_enabled,
                        dependencies: re_dependencies,
                        gang_workers: re_gang_workers,
                        meta_internal_extra_params: extra_params,
                        priority,
                    })
                }
                // If remote cache is disabled, also disable the remote dep file cache as well
                (Some(local), None, false) => Executor::Local(local),
                (None, None, _) => Executor::None,
            };

            let output_paths_behavior = remote_output_paths
                .into_option()
                .map(|s| s.parse())
                .transpose()
                .bsmr_error_context("Invalid remote_output_paths")?
                .unwrap_or_default();

            let network_access = network_access
                .into_option()
                .map(parse_network_access)
                .transpose()
                .bsmr_error_context("Invalid network_access")?
                .map(ExecutorNetworkAccess::from);

            CommandExecutorConfig {
                executor,
                options: CommandGenerationOptions {
                    path_separator: if use_windows_path_separators {
                        PathSeparatorKind::Windows
                    } else {
                        PathSeparatorKind::Unix
                    },
                    output_paths_behavior,
                    use_bazel_protocol_remote_persistent_workers,
                    network_access,
                },
            }
        };

        Ok(StarlarkCommandExecutorConfig(Arc::new(
            command_executor_config,
        )))
    }
}

fn parse_remote_execution_policy(
    policy: Option<Value>,
) -> bsmr_error::Result<RemoteExecutionPolicy> {
    match policy {
        None => Ok(RemoteExecutionPolicy::default()),
        Some(policy) => {
            let re_policy_dict = DictRef::from_value(policy.to_value()).ok_or_else(|| {
                bsmr_error::Error::from(CommandExecutorConfigErrors::RePolicyNotADict(
                    policy.to_value().to_repr(),
                    policy.to_value().get_type().to_owned(),
                ))
            })?;

            Ok(RemoteExecutionPolicy {
                setup_preference_key: re_policy_dict
                    .get_str("setup_preference_key")
                    .and_then(|v| v.unpack_str())
                    .map(|s| s.to_owned()),
                region_preference: re_policy_dict
                    .get_str("region_preference")
                    .and_then(|v| v.unpack_str())
                    .map(|s| s.to_owned()),
                priority: re_policy_dict
                    .get_str("priority")
                    .and_then(|v| v.unpack_i32())
                    .map(|i| i.to_owned()),
            })
        }
    }
}

pub fn parse_meta_internal_extra_params<'v>(
    params: Option<DictRef<'v>>,
) -> bsmr_error::Result<Arc<MetaInternalExtraParams>> {
    let Some(params) = params else {
        return Ok(MetaInternalExtraParams::default_arc());
    };

    let result = MetaInternalExtraParams {
        remote_execution_policy: parse_remote_execution_policy(
            params.get_str("remote_execution_policy"),
        )?,
    };

    if result == MetaInternalExtraParams::default() {
        Ok(MetaInternalExtraParams::default_arc())
    } else {
        Ok(Arc::new(result))
    }
}
