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

#![feature(used_with_arg)]

use std::thread;

use bsmr_client::commands::build::BuildCommand;
use bsmr_client::commands::bxl::BxlCommand;
use bsmr_client::commands::clean::CleanCommand;
use bsmr_client::commands::ctargets::ConfiguredTargetsCommand;
use bsmr_client::commands::deps::DepsCommand;
use bsmr_client::commands::expand_external_cell::ExpandExternalCellsCommand;
use bsmr_client::commands::go::GoCommand;
use bsmr_client::commands::help_env::HelpEnvCommand;
use bsmr_client::commands::init::InitCommand;
use bsmr_client::commands::install::InstallCommand;
use bsmr_client::commands::kill::KillCommand;
use bsmr_client::commands::killall::KillallCommand;
use bsmr_client::commands::lsp::LspCommand;
use bsmr_client::commands::profile::ProfileCommand;
use bsmr_client::commands::query::aquery::AqueryCommand;
use bsmr_client::commands::query::cquery::CqueryCommand;
use bsmr_client::commands::query::uquery::UqueryCommand;
use bsmr_client::commands::root::RootCommand;
use bsmr_client::commands::run::RunCommand;
use bsmr_client::commands::server::ServerCommand;
use bsmr_client::commands::status::StatusCommand;
use bsmr_client::commands::subscribe::SubscribeCommand;
use bsmr_client::commands::targets::TargetsCommand;
use bsmr_client::commands::test::TestCommand;
use bsmr_client_ctx::agent_context::AgentContextEntry;
use bsmr_client_ctx::agent_context::parse_agent_context;
use bsmr_client_ctx::argfiles::expand_argv;
use bsmr_client_ctx::client_ctx::BsmrSubcommand;
use bsmr_client_ctx::client_ctx::ClientCommandContext;
use bsmr_client_ctx::client_metadata::ClientMetadata;
use bsmr_client_ctx::common::BsmrArgMatches;
use bsmr_client_ctx::exit_result::ExitResult;
use bsmr_client_ctx::immediate_config::ImmediateConfigContext;
use bsmr_client_ctx::version::BsmrVersion;
use bsmr_cmd_audit_client::AuditCommand;
use bsmr_cmd_debug_client::DebugCommand;
use bsmr_cmd_log_client::LogCommand;
use bsmr_cmd_starlark_client::StarlarkCommand;
use bsmr_common::argv::Argv;
use bsmr_common::invocation_paths_result::InvocationPathsResult;
use bsmr_common::invocation_roots::get_invocation_paths_result;
use bsmr_core::bsmr_env;
use bsmr_core::bsmr_env_name;
use bsmr_data::ErrorReport;
use bsmr_error::BsmrErrorContext;
use bsmr_error::ErrorTag;
use bsmr_error::ExitCode;
use bsmr_error::bsmr_error;
use bsmr_error::conversion::clap::bsmr_error_clap_parser;
use bsmr_event_observer::verbosity::Verbosity;
use bsmr_fs::paths::file_name::FileNameBuf;
use bsmr_util::threads::thread_spawn_scoped;
use clap::CommandFactory;
use clap::FromArgMatches;
use dupe::Dupe;

use crate::check_user_allowed::check_user_allowed;
use crate::process_context::ProcessContext;

mod check_user_allowed;
mod cli_style;
pub(crate) mod commands;
pub mod error_reporting;
pub mod process_context;

fn parse_isolation_dir(s: &str) -> bsmr_error::Result<FileNameBuf> {
    FileNameBuf::try_from(s.to_owned()).bsmr_error_context("isolation dir must be a directory name")
}

/// Options of `bsmr` command, before subcommand.
#[derive(Clone, Debug, clap::Parser)]
#[clap(next_help_heading = "Universal Options")]
struct BeforeSubcommandOptions {
    /// Isolation directory name for build outputs and daemon state under the user output root.
    ///
    /// Instances of Bessemer share a daemon if and only if their isolation directory is identical.
    /// Using a non-default isolation directory isolates outputs and caches.
    #[clap(
        value_parser = bsmr_error_clap_parser(parse_isolation_dir),
        env("BSMR_ISOLATION_DIR"),
        long,
        global = true,
        default_value="default"
    )]
    isolation_dir: FileNameBuf,

    /// How verbose bsmr should be while logging.
    ///
    /// Values:
    /// 0 = Quiet, errors only;
    /// 1 = Show status. Default;
    /// 2 = more info about errors;
    /// 3 = more info about everything;
    /// 4 = more info about everything + stderr;
    ///
    /// It can be combined with specific log items (stderr, full_failed_command, commands, actions,
    /// status, stats, success) to fine-tune the verbosity of the log. Example usage "-v=1,stderr"
    #[clap(
        short = 'v',
        long = "verbose",
        default_value = "1",
        global = true,
        env = bsmr_env_name!("BSMR_VERBOSE"),
        value_parser = bsmr_error_clap_parser(Verbosity::try_from_cli)
    )]
    verbosity: Verbosity,

    /// Agent context key=value pairs for structured metadata (schema defined in `.bsmr`).
    /// Entries can be comma-separated or passed as separate flags.
    /// Examples:
    ///   --agent-context intent=fix,attempt=2,prior_error=missing_target
    ///   --agent-context intent=build --agent-context attempt=1
    #[clap(long, global = true, value_delimiter = ',', value_parser = bsmr_error_clap_parser(parse_agent_context))]
    agent_context: Vec<AgentContextEntry>,

    /// Do not launch a daemon process, run bsmr server in client process.
    ///
    /// This is an unsupported option used only for development work.
    #[clap(env("BSMR_NO_BSMRD"), long, global(true), hide(true))]
    no_daemon: bool,

    /// Print bsmr wrapper help.
    #[clap(skip)] // @oss-enable
    // @oss-disable: #[clap(long)]
    help_wrapper: bool,
}

#[rustfmt::skip] // Formatting in internal and in OSS versions disagree after oss markers applied.
fn help() -> &'static str {
    concat!(
        "Bessemer build system\n",
        "\n",
        "Documentation: https://oss.dedaluslabs.ai/bsmr\n", // @oss-enable
        // @oss-disable: "Documentation: https://internalfb.com/intern/staticdocs/bsmr/docs/\n",
    )
}

#[derive(Debug, clap::Parser)]
#[clap(
    name = "bsmr",
    about(Some(help())),
    version(BsmrVersion::get_version_for_clap()),
    styles = cli_style::get_styles(),
)]
pub(crate) struct Opt {
    #[clap(subcommand)]
    cmd: CommandKind,
    #[clap(flatten)]
    common_opts: BeforeSubcommandOptions,
}

const BEGINNER_COMMANDS: &[&str] = &["build", "clean", "init", "test"];

/// Builds the complete parser or the beginner help view selected by `-h`.
fn command_for_args(args: &[String]) -> clap::Command {
    let command = Opt::command();
    if !matches!(args, [_, flag] if flag == "-h") {
        return command;
    }

    command
        .mut_args(|arg| arg.hide(true))
        .mut_subcommands(|command| {
            let show = BEGINNER_COMMANDS.contains(&command.get_name());
            command.hide(!show)
        })
        .after_help(
            "Run `bsmr build --help` for build options, or `bsmr --help` for every command.",
        )
}

impl Opt {
    pub(crate) fn exec(
        self,
        process: ProcessContext<'_>,
        immediate_config: &ImmediateConfigContext,
        matches: BsmrArgMatches<'_>,
        argv: Argv,
    ) -> ExitResult {
        let subcommand_matches = matches.unwrap_subcommand();

        self.cmd.exec(
            process,
            immediate_config,
            subcommand_matches,
            argv,
            self.common_opts,
        )
    }
}

pub fn exec(process: ProcessContext<'_>) -> ExitResult {
    let cwd = process.shared.working_dir.clone();
    let mut immediate_config = ImmediateConfigContext::new(&cwd);
    let arg0_override = bsmr_env!("BSMR_ARG0")?;
    let expanded_args = expand_argv(
        arg0_override,
        process.shared.args.to_vec(),
        &mut immediate_config,
        &cwd,
    )
    .bsmr_error_context("Error expanding argsfiles")?;

    let argv = Argv {
        argv: process.shared.args.to_vec(),
        expanded_argv: expanded_args,
    };

    let clap = command_for_args(&process.shared.args);
    let matches = match clap.try_get_matches_from(argv.expanded_argv.args()) {
        Ok(matches) => matches,
        Err(e) => {
            // Print colorized output, ExitResult::report will not colorize
            e.print()?;
            return if e.exit_code() == 0 {
                ExitResult::success()
            } else {
                let e = bsmr_error::Error::from(e).tag([ErrorTag::ClapMatch]);
                ExitResult::status_with_emitted_errors(
                    ExitCode::UserError,
                    vec![ErrorReport::from(&e)],
                )
            };
        }
    };
    let mut opt = ParsedArgv::parse(argv, matches)?;

    let agent_env_metadata = AgentContextEntry::from_env()?;
    if !agent_env_metadata.is_empty() {
        opt.opt
            .common_opts
            .agent_context
            .splice(0..0, agent_env_metadata);
    }

    opt.exec(process, &immediate_config)
}

struct ParsedArgv {
    opt: Opt,
    argv: Argv,
    matches: clap::ArgMatches,
}

impl ParsedArgv {
    fn parse(argv: Argv, matches: clap::ArgMatches) -> bsmr_error::Result<Self> {
        let opt: Opt = Opt::from_arg_matches(&matches)?;

        if opt.common_opts.help_wrapper {
            return Err(bsmr_error!(
                bsmr_error::ErrorTag::Tier0,
                "`--help-wrapper` should have been handled by the wrapper"
            ));
        }

        match &opt.cmd {
            #[cfg(not(client_only))]
            CommandKind::Daemon(..) | CommandKind::Forkserver(..) => {}
            CommandKind::Clean(..) => {}
            _ => {
                check_user_allowed()?;
            }
        }

        Ok(ParsedArgv { opt, argv, matches })
    }

    fn exec(
        self,
        process: ProcessContext<'_>,
        immediate_config: &ImmediateConfigContext,
    ) -> ExitResult {
        let expanded_args = self.argv.expanded_argv.clone();
        self.opt.exec(
            process,
            immediate_config,
            BsmrArgMatches::from_clap(&self.matches, &expanded_args),
            self.argv,
        )
    }
}

#[derive(Debug, clap::Subcommand)]
pub(crate) enum CommandKind {
    #[cfg(not(client_only))]
    #[clap(hide = true)]
    Daemon(bsmr_daemon::daemon::DaemonCommand),
    #[cfg(not(client_only))]
    #[clap(hide = true)]
    Forkserver(crate::commands::forkserver::ForkserverCommand),
    #[cfg(not(client_only))]
    #[clap(hide = true)]
    InternalTestRunner(crate::commands::internal_test_runner::InternalTestRunnerCommand),
    Build(BuildCommand),
    Test(TestCommand),
    Run(RunCommand),
    Clean(CleanCommand),
    Init(InitCommand),
    Targets(TargetsCommand),
    Query(UqueryCommand),
    Deps(DepsCommand),
    Go(GoCommand),
    Root(RootCommand),
    Status(StatusCommand),
    Kill(KillCommand),
    #[clap(subcommand)]
    Log(LogCommand),
    #[clap(subcommand, hide = true)]
    Audit(AuditCommand),
    #[clap(hide = true)]
    Aquery(AqueryCommand),
    #[clap(hide = true)]
    Bxl(BxlCommand),
    #[clap(hide = true)]
    HelpEnv(HelpEnvCommand),
    #[clap(hide = true)]
    Cquery(CqueryCommand),
    #[clap(hide = true)]
    ExpandExternalCell(ExpandExternalCellsCommand),
    #[clap(hide = true)]
    Install(InstallCommand),
    #[clap(hide = true)]
    Killall(KillallCommand),
    #[clap(hide = true)]
    Server(ServerCommand),
    #[clap(subcommand, hide = true)]
    Starlark(StarlarkCommand),
    #[clap(hide = true)]
    Ctargets(ConfiguredTargetsCommand),
    #[clap(subcommand, hide = true)]
    Debug(DebugCommand),
    #[clap(hide = true)]
    Complete(bsmr_cmd_completion_client::complete::CompleteCommand),
    #[clap(hide = true)]
    Completion(bsmr_cmd_completion_client::completion::CompletionCommand),
    #[clap(hide = true)]
    Docs(bsmr_cmd_docs_client::DocsCommand),
    #[clap(subcommand, hide = true)]
    Profile(ProfileCommand),
    #[clap(hide = true)]
    Lsp(LspCommand),
    #[clap(hide = true)]
    Subscribe(SubscribeCommand),
}

impl CommandKind {
    pub(crate) fn exec(
        self,
        process: ProcessContext<'_>,
        immediate_config: &ImmediateConfigContext,
        matches: BsmrArgMatches<'_>,
        argv: Argv,
        common_opts: BeforeSubcommandOptions,
    ) -> ExitResult {
        // Handle the daemon command earlier: it wants to fork, but the things we do below might
        // want to create threads.
        #[cfg(not(client_only))]
        if let CommandKind::Daemon(cmd) = self {
            process.events_ctx.log_invocation_record = false;
            // The client starts this internal command in its resolved project root.
            // Rediscovering Cargo here would create threads before daemonization.
            let root = process.shared.working_dir.path().to_owned();
            let output_root = match bsmr_common::invocation_roots::checkout_output_root(&root) {
                Ok(output_root) => output_root,
                Err(e) => return ExitResult::err(e),
            };
            let paths = bsmr_common::invocation_paths::InvocationPaths {
                roots: bsmr_common::invocation_roots::InvocationRoots {
                    project_root: bsmr_core::fs::project::ProjectRoot::new_unchecked(root)
                        .with_output_root(output_root),
                    cwd: bsmr_core::fs::project_rel_path::ProjectRelativePathBuf::default(),
                },
                isolation: common_opts.isolation_dir.clone(),
            };
            return cmd
                .exec(process.shared.log_reload_handle.dupe(), paths, false, || {})
                .into();
        }
        let paths_result = get_invocation_paths_result(
            &process.shared.working_dir,
            common_opts.isolation_dir.clone(),
        );
        thread::scope(|scope| {
            // Spawn a thread to have stack size independent on linker/environment.
            match thread_spawn_scoped("bsmr-main", scope, move || {
                self.exec_no_daemon(
                    common_opts,
                    process,
                    immediate_config,
                    matches,
                    argv,
                    paths_result,
                )
            }) {
                Ok(t) => match t.join() {
                    Ok(res) => res,
                    Err(_) => ExitResult::bail("Main thread panicked"),
                },
                Err(e) => ExitResult::bail(format_args!("Failed to start main thread: {e}")),
            }
        })
    }

    fn exec_no_daemon(
        self,
        common_opts: BeforeSubcommandOptions,
        process: ProcessContext<'_>,
        immediate_config: &ImmediateConfigContext,
        matches: BsmrArgMatches<'_>,
        argv: Argv,
        paths: InvocationPathsResult,
    ) -> ExitResult {
        if common_opts.no_daemon {
            // `no_daemon` can't work in a client-only binary
            if let Some(res) = ExitResult::retry_command_with_full_binary()? {
                return res;
            }
        }

        let fb = bsmr_common::fbinit::get_or_init_fbcode_globals();

        let ProcessContext {
            trace_id,
            events_ctx,
            shared,
            runtime,
            start_time,
        } = process;

        let runtime = runtime.get_or_init()?;

        let start_in_process_daemon = if common_opts.no_daemon {
            #[cfg(not(client_only))]
            let v = bsmr_daemon::no_daemon::start_in_process_daemon(
                immediate_config.daemon_startup_config()?,
                paths.clone().get_result()?,
                runtime,
            )?;
            #[cfg(client_only)]
            let v = unreachable!(); // case covered above
            #[allow(dead_code)]
            v
        } else {
            None
        };

        let client_metadata = ClientMetadata::from_env().unwrap_or_default();
        let command_ctx = ClientCommandContext::new(
            fb,
            immediate_config,
            paths,
            shared.working_dir.clone(),
            common_opts.verbosity,
            start_time,
            start_in_process_daemon,
            argv,
            trace_id.dupe(),
            &mut shared.stdin,
            &mut shared.restarter,
            runtime,
            None,
            client_metadata,
            common_opts.isolation_dir,
            common_opts.agent_context,
        );
        if let Some(recorder) = events_ctx.recorder.as_mut() {
            recorder.update_for_client_ctx(&command_ctx, self.command_name());
        }

        match self {
            #[cfg(not(client_only))]
            CommandKind::Daemon(..) => unreachable!("Checked earlier"),
            #[cfg(not(client_only))]
            CommandKind::Forkserver(cmd) => cmd.exec(
                matches,
                command_ctx,
                events_ctx,
                shared.log_reload_handle.dupe(),
            ),
            #[cfg(not(client_only))]
            CommandKind::InternalTestRunner(cmd) => cmd.exec(matches, command_ctx, events_ctx),
            CommandKind::Aquery(cmd) => command_ctx.exec(cmd, matches, events_ctx),
            CommandKind::Build(cmd) => command_ctx.exec(cmd, matches, events_ctx),
            CommandKind::Bxl(cmd) => command_ctx.exec(cmd, matches, events_ctx),
            CommandKind::Test(cmd) => command_ctx.exec(cmd, matches, events_ctx),
            CommandKind::Cquery(cmd) => command_ctx.exec(cmd, matches, events_ctx),
            CommandKind::HelpEnv(cmd) => cmd.exec(matches, command_ctx),
            CommandKind::Kill(cmd) => command_ctx.exec(cmd, matches, events_ctx),
            CommandKind::Killall(cmd) => command_ctx.exec(cmd, matches, events_ctx),
            CommandKind::Clean(cmd) => cmd.exec(matches, command_ctx, events_ctx),
            CommandKind::Root(cmd) => cmd.exec(matches, command_ctx).into(),
            CommandKind::Query(cmd) => command_ctx.exec(cmd, matches, events_ctx),
            CommandKind::Server(cmd) => command_ctx.exec(cmd, matches, events_ctx),
            CommandKind::Status(cmd) => cmd.exec(matches, command_ctx).into(),
            CommandKind::Targets(cmd) => command_ctx.exec(cmd, matches, events_ctx),
            CommandKind::Ctargets(cmd) => command_ctx.exec(cmd, matches, events_ctx),
            CommandKind::Audit(cmd) => command_ctx.exec(cmd, matches, events_ctx),
            CommandKind::Starlark(cmd) => cmd.exec(matches, command_ctx, events_ctx),
            CommandKind::Run(cmd) => command_ctx.exec(cmd, matches, events_ctx),
            CommandKind::Debug(cmd) => cmd.exec(matches, command_ctx, events_ctx),
            CommandKind::Complete(cmd) => cmd.exec(matches, command_ctx, events_ctx),
            CommandKind::Completion(cmd) => cmd.exec(Opt::command(), matches, command_ctx),
            CommandKind::Docs(cmd) => cmd.exec(Opt::command(), matches, command_ctx, events_ctx),
            CommandKind::Profile(cmd) => cmd.exec(matches, command_ctx, events_ctx),
            CommandKind::Init(cmd) => cmd.exec(matches, command_ctx),
            CommandKind::Install(cmd) => command_ctx.exec(cmd, matches, events_ctx),
            CommandKind::Log(cmd) => cmd.exec(matches, command_ctx, events_ctx),
            CommandKind::Lsp(cmd) => command_ctx.exec(cmd, matches, events_ctx),
            CommandKind::Subscribe(cmd) => command_ctx.exec(cmd, matches, events_ctx),
            CommandKind::ExpandExternalCell(cmd) => command_ctx.exec(cmd, matches, events_ctx),
            CommandKind::Deps(cmd) => cmd.exec(matches, command_ctx).into(),
            CommandKind::Go(cmd) => cmd.exec(matches, command_ctx).into(),
        }
    }

    fn command_name(&self) -> &'static str {
        match self {
            #[cfg(not(client_only))]
            CommandKind::Daemon(_) => "daemon",
            #[cfg(not(client_only))]
            CommandKind::Forkserver(_) => "forkserver",
            #[cfg(not(client_only))]
            CommandKind::InternalTestRunner(_) => "internal-test-runner",
            CommandKind::Aquery(cmd) => cmd.logging_name(),
            CommandKind::Build(cmd) => cmd.logging_name(),
            CommandKind::Bxl(cmd) => cmd.logging_name(),
            CommandKind::Test(cmd) => cmd.logging_name(),
            CommandKind::Cquery(cmd) => cmd.logging_name(),
            CommandKind::HelpEnv(_) => "help-env",
            CommandKind::Kill(cmd) => cmd.logging_name(),
            CommandKind::Killall(cmd) => cmd.logging_name(),
            CommandKind::Clean(cmd) => cmd.command_name(),
            CommandKind::Root(_) => "root",
            CommandKind::Query(cmd) => cmd.logging_name(),
            CommandKind::Server(cmd) => cmd.logging_name(),
            CommandKind::Status(_) => "status",
            CommandKind::Targets(cmd) => cmd.logging_name(),
            CommandKind::Ctargets(cmd) => cmd.logging_name(),
            CommandKind::Audit(cmd) => cmd.logging_name(),
            CommandKind::Starlark(cmd) => cmd.command_name(),
            CommandKind::Run(cmd) => cmd.logging_name(),
            CommandKind::Debug(_) => "debug",
            CommandKind::Complete(_) => "complete",
            CommandKind::Completion(_) => "completion",
            CommandKind::Docs(_) => "docs",
            CommandKind::Profile(_) => "profile",
            CommandKind::Init(_) => "init",
            CommandKind::Install(cmd) => cmd.logging_name(),
            CommandKind::Log(cmd) => cmd.command_name(),
            CommandKind::Lsp(cmd) => cmd.logging_name(),
            CommandKind::Subscribe(cmd) => cmd.logging_name(),
            CommandKind::ExpandExternalCell(cmd) => cmd.logging_name(),
            CommandKind::Deps(_) => "deps",
            CommandKind::Go(_) => "go",
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::error::ErrorKind;

    use super::command_for_args;

    fn help(args: &[&str]) -> String {
        let args = args.iter().map(ToString::to_string).collect::<Vec<_>>();
        let error = command_for_args(&args)
            .try_get_matches_from(&args)
            .expect_err("help must stop argument parsing");
        assert_eq!(ErrorKind::DisplayHelp, error.kind());
        error.to_string()
    }

    #[test]
    fn short_help_only_shows_beginner_commands() {
        let help = help(&["bsmr", "-h"]);

        for command in ["build", "clean", "init", "test"] {
            assert!(help.contains(&format!("  {command} ")), "{help}");
        }
        for command in ["deps", "go", "query", "run", "targets"] {
            assert!(!help.contains(&format!("  {command} ")), "{help}");
        }
        assert!(help.contains("bsmr --help"), "{help}");
        assert!(!help.contains("--isolation-dir"), "{help}");
    }

    #[test]
    fn long_help_shows_core_commands_only() {
        let help = help(&["bsmr", "--help"]);

        for command in [
            "build", "clean", "deps", "go", "init", "kill", "log", "query", "root", "run",
            "status", "targets", "test",
        ] {
            assert!(help.contains(&format!("  {command} ")), "{help}");
        }
        for hidden in [
            "uquery",
            "utargets",
            "aquery",
            "cquery",
            "ctargets",
            "bxl",
            "starlark",
            "lsp",
            "profile",
            "subscribe",
            "server",
            "killall",
            "help-env",
            "expand-external-cell",
        ] {
            assert!(!help.contains(&format!("  {hidden} ")), "{help}");
        }
        assert!(help.contains("--isolation-dir"), "{help}");
        assert!(!help.contains("--oncall"), "{help}");
        assert!(!help.contains("--client-metadata"), "{help}");
        assert!(!help.contains("bsmr-out"), "{help}");
    }
}
