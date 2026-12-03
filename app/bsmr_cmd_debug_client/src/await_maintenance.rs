//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Waits for the running daemon's startup maintenance to finish.

use async_trait::async_trait;
use bsmr_cli_proto::AwaitMaintenanceRequest;
use bsmr_client_ctx::client_ctx::ClientCommandContext;
use bsmr_client_ctx::common::BsmrArgMatches;
use bsmr_client_ctx::common::CommonBuildConfigurationOptions;
use bsmr_client_ctx::common::CommonEventLogOptions;
use bsmr_client_ctx::common::CommonStarlarkOptions;
use bsmr_client_ctx::common::ui::CommonConsoleOptions;
use bsmr_client_ctx::daemon::client::BsmrdClientConnector;
use bsmr_client_ctx::events_ctx::EventsCtx;
use bsmr_client_ctx::exit_result::ExitResult;
use bsmr_client_ctx::streaming::StreamingCommand;

/// Returns once the daemon's background cache and state-root maintenance has finished, and
/// fails with its error when it failed.
#[derive(Debug, clap::Parser)]
pub struct AwaitMaintenanceCommand {}

#[async_trait(?Send)]
impl StreamingCommand for AwaitMaintenanceCommand {
    const COMMAND_NAME: &'static str = "AwaitMaintenance";

    fn existing_only() -> bool {
        true
    }

    async fn exec_impl(
        self,
        bsmrd: &mut BsmrdClientConnector,
        _matches: BsmrArgMatches<'_>,
        _ctx: &mut ClientCommandContext<'_>,
        events_ctx: &mut EventsCtx,
    ) -> ExitResult {
        bsmrd
            .with_flushing()
            .await_maintenance(AwaitMaintenanceRequest {}, events_ctx)
            .await??;
        ExitResult::success()
    }

    fn console_opts(&self) -> &CommonConsoleOptions {
        CommonConsoleOptions::simple_ref()
    }

    fn event_log_opts(&self) -> &CommonEventLogOptions {
        CommonEventLogOptions::default_ref()
    }

    fn build_config_opts(&self) -> &CommonBuildConfigurationOptions {
        CommonBuildConfigurationOptions::default_ref()
    }

    fn starlark_opts(&self) -> &CommonStarlarkOptions {
        CommonStarlarkOptions::default_ref()
    }
}
