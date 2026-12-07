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

use std::io::Write;

use async_trait::async_trait;
use bsmr_cli_proto::BuildReceiptOptions;
use bsmr_cli_proto::BuildRequest;
use bsmr_cli_proto::BuildTarget;
use bsmr_cli_proto::build_request::BuildProviders;
use bsmr_cli_proto::build_request::ResponseOptions;
use bsmr_cli_proto::build_request::build_providers;
use bsmr_client_ctx::client_ctx::ClientCommandContext;
use bsmr_client_ctx::command_outcome::CommandOutcome;
use bsmr_client_ctx::common::BsmrArgMatches;
use bsmr_client_ctx::common::CommonBuildConfigurationOptions;
use bsmr_client_ctx::common::CommonCommandOptions;
use bsmr_client_ctx::common::CommonEventLogOptions;
use bsmr_client_ctx::common::CommonStarlarkOptions;
use bsmr_client_ctx::common::PrintOutputsFormat;
use bsmr_client_ctx::common::build::CommonBuildOptions;
use bsmr_client_ctx::common::build::CommonOutputOptions;
use bsmr_client_ctx::common::target_cfg::TargetCfgWithUniverseOptions;
use bsmr_client_ctx::common::timeout::CommonTimeoutOptions;
use bsmr_client_ctx::common::ui::CommonConsoleOptions;
use bsmr_client_ctx::daemon::client::BsmrdClientConnector;
use bsmr_client_ctx::daemon::client::NoPartialResultHandler;
use bsmr_client_ctx::events_ctx::EventsCtx;
use bsmr_client_ctx::exit_result::ClientIoError;
use bsmr_client_ctx::exit_result::ExitResult;
use bsmr_client_ctx::final_console::FinalConsole;
use bsmr_client_ctx::output_destination_arg::OutputDestinationArg;
use bsmr_client_ctx::streaming::StreamingCommand;
use bsmr_core::bsmr_env;
use bsmr_core::fs::project::ProjectRoot;
use bsmr_error::BsmrErrorContext;
use bsmr_error::bsmr_error;
use dupe::Dupe;

use crate::commands::build::out::copy_to_out;
use crate::print::PrintOutputs;

mod out;

#[derive(Debug, clap::Parser)]
#[clap(
    name = "build",
    about = "Build a package and its dependencies",
    long_about = "Build a package and its dependencies. Run from your project root.\n\nExamples:\n\n    bsmr build apps/api\n    bsmr build apps/api --show-output\n\nUse the package directory or an explicit target pattern.\nProject requirements: https://oss.dedaluslabs.ai/bsmr/getting_started/quickstart/"
)]
pub struct BuildCommand {
    /// Write an immutable receipt (`bsmr.receipt`) without replacing an existing file.
    #[clap(long, value_name = "PATH", value_parser = clap::builder::NonEmptyStringValueParser::new(), conflicts_with_all = ["build_report", "streaming_build_report"])]
    receipt: Option<String>,

    /// Builder principal or runner identity recorded in `--receipt` provenance.
    #[clap(long, value_name = "IDENTITY", value_parser = clap::builder::NonEmptyStringValueParser::new(), requires = "receipt")]
    receipt_builder: Option<String>,

    /// Workflow name or identifier recorded in `--receipt` provenance.
    #[clap(long, value_name = "WORKFLOW", value_parser = clap::builder::NonEmptyStringValueParser::new(), requires = "receipt")]
    receipt_workflow: Option<String>,

    /// 1-based execution run attempt recorded in `--receipt` provenance.
    #[clap(long, value_name = "ATTEMPT", requires = "receipt")]
    receipt_run_attempt: Option<u64>,

    /// Optional URL linking to the build execution log recorded in `--receipt` provenance.
    #[clap(long, value_name = "URL", value_parser = clap::builder::NonEmptyStringValueParser::new(), requires = "receipt")]
    receipt_build_url: Option<String>,

    #[clap(flatten)]
    show_output: CommonOutputOptions,

    #[clap(
        long = "materializations",
        short = 'M',
        help = "Materialize or skip final build artifacts, overriding `.bsmr`.",
        ignore_case = true,
        value_enum
    )]
    materializations: Option<FinalArtifactMaterializations>,

    #[clap(
        long = "upload-final-artifacts",
        help = "Upload (or skip) the final artifacts.",
        ignore_case = true,
        value_enum
    )]
    upload_final_artifacts: Option<FinalArtifactUploads>,

    #[allow(unused)]
    #[clap(
        long,
        group = "default-info",
        help = "Build default info (this is the default)"
    )]
    build_default_info: bool,

    #[clap(
        long,
        group = "default-info",
        help = "Do not build default info (this is not the default)"
    )]
    skip_default_info: bool,

    #[allow(unused)]
    #[clap(
        long,
        group = "run-info",
        help = "Build runtime dependencies (this is the default)"
    )]
    build_run_info: bool,

    #[clap(
        long,
        group = "run-info",
        help = "Do not build runtime dependencies (this is not the default)"
    )]
    skip_run_info: bool,

    #[clap(
        long,
        group = "test-info",
        help = "Build tests (this is not the default)"
    )]
    build_test_info: bool,

    #[allow(unused)]
    #[clap(
        long,
        group = "test-info",
        help = "Do not build tests (this is the default)"
    )]
    skip_test_info: bool,

    #[clap(
        long = "out",
        help = "Copy the output of the built target to this path (`-` to stdout)"
    )]
    output_path: Option<OutputDestinationArg>,

    #[clap(name = "TARGET_PATTERNS", default_value = ".", help = "Patterns to build", value_hint = clap::ValueHint::Other)]
    patterns: Vec<String>,

    #[clap(flatten)]
    build_opts: CommonBuildOptions,

    #[clap(flatten)]
    target_cfg: TargetCfgWithUniverseOptions,

    #[clap(flatten)]
    timeout_options: CommonTimeoutOptions,

    #[clap(flatten)]
    common_opts: CommonCommandOptions,
}

impl BuildCommand {
    fn default_info(&self) -> build_providers::Action {
        if self.skip_default_info {
            return build_providers::Action::Skip;
        }
        build_providers::Action::Build
    }

    fn run_info(&self) -> build_providers::Action {
        if self.skip_run_info {
            return build_providers::Action::Skip;
        }
        build_providers::Action::BuildIfAvailable
    }

    fn test_info(&self) -> build_providers::Action {
        if self.build_test_info {
            return build_providers::Action::BuildIfAvailable;
        }
        build_providers::Action::Skip
    }

    /// Validates client-side receipt options and required provenance flags.
    fn receipt_options(&self) -> bsmr_error::Result<Option<BuildReceiptOptions>> {
        let Some(output_filename) = self.receipt.clone() else {
            return Ok(None);
        };
        if matches!(
            self.materializations,
            Some(FinalArtifactMaterializations::None)
        ) {
            return Err(BuildReceiptOptionsError::MaterializationsNone.into());
        }
        let builder_identity = self
            .receipt_builder
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .ok_or(BuildReceiptOptionsError::MissingProvenance {
                flag: "--receipt-builder",
            })?
            .to_owned();
        let workflow = self
            .receipt_workflow
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .ok_or(BuildReceiptOptionsError::MissingProvenance {
                flag: "--receipt-workflow",
            })?
            .to_owned();
        let run_attempt =
            self.receipt_run_attempt
                .ok_or(BuildReceiptOptionsError::MissingProvenance {
                    flag: "--receipt-run-attempt",
                })?;
        if run_attempt == 0 {
            return Err(BuildReceiptOptionsError::InvalidRunAttempt {
                attempt: run_attempt,
            }
            .into());
        }
        let build_url = self
            .receipt_build_url
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_owned);
        Ok(Some(BuildReceiptOptions {
            output_filename,
            builder_identity,
            workflow,
            run_attempt,
            build_url,
        }))
    }
}

#[derive(Debug, bsmr_error::Error)]
#[bsmr(tag = Input)]
enum BuildReceiptOptionsError {
    #[error(
        "`--receipt` requires materialized final artifacts and cannot be combined with \
         `--materializations none`"
    )]
    MaterializationsNone,
    #[error("`--receipt` requires `{flag}`")]
    MissingProvenance { flag: &'static str },
    #[error("`--receipt-run-attempt` must be >= 1, got {attempt}")]
    InvalidRunAttempt { attempt: u64 },
}

#[derive(Debug, Clone, Dupe, clap::ValueEnum)]
#[clap(rename_all = "snake_case")]
pub enum FinalArtifactMaterializations {
    All,
    None,
}
pub trait MaterializationsToProto {
    fn to_proto(&self) -> bsmr_cli_proto::build_request::Materializations;
}
impl MaterializationsToProto for Option<FinalArtifactMaterializations> {
    fn to_proto(&self) -> bsmr_cli_proto::build_request::Materializations {
        match self {
            Some(FinalArtifactMaterializations::All) => {
                bsmr_cli_proto::build_request::Materializations::Materialize
            }
            Some(FinalArtifactMaterializations::None) => {
                bsmr_cli_proto::build_request::Materializations::Skip
            }
            None => bsmr_cli_proto::build_request::Materializations::Default,
        }
    }
}

#[derive(Debug, Clone, Dupe, clap::ValueEnum)]
#[clap(rename_all = "snake_case")]
pub enum FinalArtifactUploads {
    Always,
    Never,
}
pub trait UploadsToProto {
    fn to_proto(&self) -> bsmr_cli_proto::build_request::Uploads;
}
impl UploadsToProto for Option<FinalArtifactUploads> {
    fn to_proto(&self) -> bsmr_cli_proto::build_request::Uploads {
        match self {
            Some(FinalArtifactUploads::Always) => bsmr_cli_proto::build_request::Uploads::Always,
            Some(FinalArtifactUploads::Never) => bsmr_cli_proto::build_request::Uploads::Never,
            None => bsmr_cli_proto::build_request::Uploads::Never,
        }
    }
}

pub fn print_build_result(
    console: &FinalConsole,
    errors: &[bsmr_data::ErrorReport],
) -> bsmr_error::Result<()> {
    for error in errors {
        console.print_error(&error.message)?;
    }
    Ok(())
}

#[async_trait(?Send)]
impl StreamingCommand for BuildCommand {
    const COMMAND_NAME: &'static str = "build";

    async fn exec_impl(
        self,
        bsmrd: &mut BsmrdClientConnector,
        matches: BsmrArgMatches<'_>,
        ctx: &mut ClientCommandContext<'_>,
        events_ctx: &mut EventsCtx,
    ) -> ExitResult {
        crate::commands::go::ensure_synced_for_patterns(
            &self.patterns,
            &self
                .build_config_opts()
                .config_args(matches, &ctx.working_dir)?,
            ctx,
        )
        .await?;
        let context = ctx.client_context(matches, &self)?;
        let receipt_options = self.receipt_options()?;

        let result = bsmrd
            .with_flushing()
            .build(
                BuildRequest {
                    context: Some(context),
                    target_patterns: self.patterns.clone(),
                    target_cfg: Some(self.target_cfg.target_cfg.target_cfg()),
                    build_providers: Some(BuildProviders {
                        default_info: self.default_info() as i32,
                        run_info: self.run_info() as i32,
                        test_info: self.test_info() as i32,
                    }),
                    response_options: Some(ResponseOptions {
                        return_outputs: self.show_output.format().is_some()
                            || self.output_path.is_some(),
                        return_run_args: false,
                    }),
                    build_opts: Some(self.build_opts.to_proto()),
                    final_artifact_materializations: self.materializations.to_proto() as i32,
                    final_artifact_uploads: self.upload_final_artifacts.to_proto() as i32,
                    target_universe: self.target_cfg.target_universe,
                    timeout: self.timeout_options.overall_timeout()?,
                    run_args_missing_separator: false,
                    receipt_options,
                },
                events_ctx,
                ctx.console_interaction_stream(&self.common_opts.console_opts),
                &mut NoPartialResultHandler,
            )
            .await;
        let success = match &result {
            Ok(CommandOutcome::Success(response)) => response.errors.is_empty(),
            Ok(CommandOutcome::Failure(_)) => false,
            Err(_) => false,
        };

        let console = self.common_opts.console_opts.final_console();
        print_bsmr_ui_and_rating(&console, ctx, events_ctx.used_superconsole)?;

        if success {
            if self.patterns.is_empty() {
                console.print_warning("NO BUILD TARGET PATTERNS SPECIFIED")?;
            } else {
                print_build_succeeded(&console, ctx, None)?;
            }
        } else {
            print_build_failed(&console)?;
        }

        if bsmr_env!("BSMR_TEST_BUILD_ERROR", bool, applicability = testing)? {
            return bsmr_error!(
                bsmr_error::ErrorTag::TestOnly,
                "Injected Build Response Error"
            )
            .into();
        }

        // Most build errors are returned in the `result.errors` field, but some are not and printed
        // here.
        let response = result??;

        print_build_result(&console, &response.errors)?;

        let mut stdout = Vec::new();

        if let Some(build_report) = response.serialized_build_report {
            stdout.extend(build_report.as_bytes());
            writeln!(&mut stdout)?;
        }

        if let Some(format) = self.show_output.format() {
            let root_path = ctx.paths()?.project_root().clone();
            print_outputs(&mut stdout, &response.build_targets, root_path, format)?;
        }

        let res = if success {
            if let Some(stdout) = &self.output_path {
                copy_to_out(
                    &response.build_targets,
                    ctx.paths()?.project_root(),
                    &ctx.working_dir,
                    stdout,
                )
                .await
                .bsmr_error_context("Error requesting specific output path for --out")?;
            }

            ExitResult::success()
        } else {
            ExitResult::from_command_result_errors(response.errors)
        };

        res.with_stdout(stdout)
    }

    fn console_opts(&self) -> &CommonConsoleOptions {
        &self.common_opts.console_opts
    }

    fn event_log_opts(&self) -> &CommonEventLogOptions {
        &self.common_opts.event_log_opts
    }

    fn build_config_opts(&self) -> &CommonBuildConfigurationOptions {
        &self.common_opts.config_opts
    }

    fn starlark_opts(&self) -> &CommonStarlarkOptions {
        &self.common_opts.starlark_opts
    }
}

pub(crate) fn print_build_succeeded(
    console: &FinalConsole,
    ctx: &ClientCommandContext<'_>,
    extra: Option<&str>,
) -> bsmr_error::Result<()> {
    if ctx.verbosity.print_success_message() {
        console.print_success_no_newline("BUILD SUCCEEDED")?;
        console.print_stderr(extra.unwrap_or_default())?;
    }
    Ok(())
}

/// Re-prints the Build ID when a superconsole was used for the command.
///
/// Superconsole's live area clears on exit, so without this re-print the Build ID
/// would disappear from scrollback. Simple-console runs already print it at command start.
pub(crate) fn print_bsmr_ui_and_rating(
    console: &FinalConsole,
    ctx: &ClientCommandContext<'_>,
    used_superconsole: bool,
) -> bsmr_error::Result<()> {
    if used_superconsole {
        console.print_stderr(&format!("Build ID: {}", ctx.trace_id))?;
    }
    Ok(())
}

pub(crate) fn print_build_failed(console: &FinalConsole) -> bsmr_error::Result<()> {
    console.print_error("BUILD FAILED")
}

pub(crate) fn print_outputs(
    out: impl Write,
    targets: &[BuildTarget],
    root_path: ProjectRoot,
    format: PrintOutputsFormat,
) -> Result<(), ClientIoError> {
    let mut print = PrintOutputs::new(out, root_path, format)?;

    for build_target in targets {
        // just print the default info for build command
        let outputs = build_target.outputs.iter().filter(|output| {
            output
                .providers
                .as_ref()
                .is_none_or(|p| p.default_info && !p.other)
        });

        // Omit the path when a target produces multiple default outputs; each output line
        // prints at most one path for the unconfigured target.
        if outputs.clone().count() > 1 {
            print.output(&build_target.target, None)?;
            continue;
        }
        for output in outputs {
            print.output(&build_target.target, Some(&output.path))?;
        }
    }

    print.finish()
}

#[cfg(test)]
mod tests {
    use assert_matches::assert_matches;
    use build_providers::Action;
    use clap::Parser;

    use super::*;

    fn parse(args: &[&str]) -> bsmr_error::Result<BuildCommand> {
        Ok(BuildCommand::try_parse_from(
            std::iter::once("program").chain(args.iter().copied()),
        )?)
    }

    #[test]
    fn infos_default() -> bsmr_error::Result<()> {
        let opts = parse(&[])?;

        assert_eq!(opts.default_info(), Action::Build);
        assert_eq!(opts.run_info(), Action::BuildIfAvailable);
        assert_eq!(opts.test_info(), Action::Skip);

        Ok(())
    }

    #[test]
    fn sandbox_is_one_flag_and_conflicts_with_remote_execution() -> bsmr_error::Result<()> {
        assert!(parse(&["--sandbox"])?.build_opts.to_proto().sandbox);
        assert_matches!(parse(&["--sandbox", "--remote-only"]), Err(..));
        assert_matches!(parse(&["--sandbox", "--prefer-remote"]), Err(..));
        Ok(())
    }

    #[test]
    fn infos_noop() -> bsmr_error::Result<()> {
        let opts = parse(&[
            "--skip-test-info",
            "--build-default-info",
            "--build-run-info",
        ])?;

        assert_eq!(opts.default_info(), Action::Build);
        assert_eq!(opts.run_info(), Action::BuildIfAvailable);
        assert_eq!(opts.test_info(), Action::Skip);

        Ok(())
    }

    #[test]
    fn infos_configure() -> bsmr_error::Result<()> {
        let opts = parse(&["--skip-default-info"])?;
        assert_eq!(opts.default_info(), Action::Skip);

        let opts = parse(&["--skip-run-info"])?;
        assert_eq!(opts.run_info(), Action::Skip);

        let opts = parse(&["--build-test-info"])?;
        assert_eq!(opts.test_info(), Action::BuildIfAvailable);

        Ok(())
    }

    #[test]
    fn infos_validation() -> bsmr_error::Result<()> {
        // Test duplicate args
        assert_matches!(
            parse(&["--build-default-info", "--skip-default-info"]),
            Err(..)
        );
        assert_matches!(parse(&["--build-run-info", "--skip-run-info"]), Err(..));
        assert_matches!(parse(&["--build-test-info", "--skip-test-info"]), Err(..));

        // Test args across all groups.
        assert_matches!(
            parse(&[
                "--skip-default-info",
                "--skip-run-info",
                "--build-test-info"
            ]),
            Ok(..)
        );

        Ok(())
    }
}
