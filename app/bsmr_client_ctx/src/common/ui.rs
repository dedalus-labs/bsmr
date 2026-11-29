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

use bsmr_common::invocation_paths::InvocationPaths;
use bsmr_core::bsmr_env;
use bsmr_core::bsmr_env_name;
use bsmr_core::soft_error;
use bsmr_event_observer::event_observer::NoopEventObserverExtra;
use bsmr_event_observer::verbosity::Verbosity;
use bsmr_event_observer::what_ran::ReproPaths;
use bsmr_health_check::report::DisplayReport;
use bsmr_wrapper_common::invocation_id::TraceId;
use clap::builder::FalseyValueParser;
use dupe::Dupe;
use termwiz::istty::IsTty;
use tokio::sync::mpsc::Receiver;

use crate::final_console::FinalConsole;
use crate::subscribers::errorconsole::ErrorConsole;
use crate::subscribers::simpleconsole::SimpleConsole;
use crate::subscribers::subscriber::EventSubscriber;
use crate::subscribers::superconsole::BSMR_NO_INTERACTIVE_CONSOLE;
use crate::subscribers::superconsole::StatefulSuperConsole;
use crate::subscribers::superconsole::SuperConsoleConfig;
use crate::subscribers::superconsole::timekeeper::Timekeeper;

#[derive(
    Debug,
    serde::Serialize,
    serde::Deserialize,
    Clone,
    Dupe,
    Copy,
    clap::ValueEnum
)]
#[clap(rename_all = "lower")]
pub enum ConsoleType {
    Auto,
    None,
    Simple,
    SimpleNoTty,
    SimpleTty,
    Super,
}

impl ConsoleType {
    /// Returns true if this console type may use a superconsole.
    /// Used to decide whether to print Bsmr UI / Build ID at the end of a build,
    /// since the superconsole's live area (which shows it during the build) gets cleared.
    pub fn maybe_superconsole(self) -> bool {
        matches!(self, ConsoleType::Super | ConsoleType::Auto)
    }
}

/// Given a command name and the command arguments, create a default console /
/// superconsole. Returns the chosen subscriber along with `used_superconsole`
/// — `true` iff a superconsole was actually constructed (false for all
/// `Simple*` variants, the `Auto`-falls-back-to-simple case, the
/// init-error fallback below, and `None`). This is the authoritative answer
/// from where the decision is actually made; callers downstream that need to
/// know "did we use superconsole?" should use this instead of guessing from
/// the requested `ConsoleType`.
/// Builds real execution and output paths for formatting local failure reproducers.
pub fn repro_paths_from_invocation_paths(paths: &InvocationPaths) -> ReproPaths {
    let output_root = paths.project_root().output_root().map(|p| p.to_string());
    let work_dir = if output_root.is_some() {
        paths
            .exec_root()
            .map(|p| p.to_string())
            .unwrap_or_else(|_| paths.project_root().root().to_string())
    } else {
        paths.project_root().root().to_string()
    };
    ReproPaths {
        work_dir,
        output_root,
    }
}

pub fn get_console_with_root(
    trace_id: TraceId,
    console_type: ConsoleType,
    verbosity: Verbosity,
    expect_spans: bool,
    timekeeper: Timekeeper,
    command_name: &str,
    config: SuperConsoleConfig,
    health_check_display_reports_receiver: Option<Receiver<Vec<DisplayReport>>>,
) -> (Box<dyn EventSubscriber>, bool) {
    let repro_paths = config.repro_paths.clone();
    let result: bsmr_error::Result<(Box<dyn EventSubscriber>, bool)> = match console_type {
        ConsoleType::Simple => Ok((
            Box::new(
                SimpleConsole::<NoopEventObserverExtra>::autodetect(
                    trace_id.dupe(),
                    verbosity,
                    expect_spans,
                    health_check_display_reports_receiver,
                )
                .with_repro_paths(repro_paths.clone()),
            ),
            false,
        )),
        ConsoleType::SimpleNoTty => Ok((
            Box::new(
                SimpleConsole::<NoopEventObserverExtra>::without_tty(
                    trace_id.dupe(),
                    verbosity,
                    expect_spans,
                    health_check_display_reports_receiver,
                )
                .with_repro_paths(repro_paths.clone()),
            ),
            false,
        )),
        ConsoleType::SimpleTty => Ok((
            Box::new(
                SimpleConsole::<NoopEventObserverExtra>::with_tty(
                    trace_id.dupe(),
                    verbosity,
                    expect_spans,
                    health_check_display_reports_receiver,
                )
                .with_repro_paths(repro_paths.clone()),
            ),
            false,
        )),
        ConsoleType::Super => StatefulSuperConsole::new_with_root_forced(
            trace_id.dupe(),
            command_name,
            verbosity,
            expect_spans,
            timekeeper,
            None,
            config,
            health_check_display_reports_receiver,
        )
        .map(|c| (Box::new(c) as Box<dyn EventSubscriber>, true)),
        ConsoleType::Auto => match StatefulSuperConsole::console_builder().build() {
            Ok(Some(sc)) => StatefulSuperConsole::new(
                command_name,
                trace_id.dupe(),
                sc,
                verbosity,
                expect_spans,
                timekeeper,
                config,
                health_check_display_reports_receiver,
            )
            .map(|c| (Box::new(c) as Box<dyn EventSubscriber>, true)),
            _ => Ok((
                Box::new(
                    SimpleConsole::<NoopEventObserverExtra>::autodetect(
                        trace_id.dupe(),
                        verbosity,
                        expect_spans,
                        health_check_display_reports_receiver,
                    )
                    .with_repro_paths(repro_paths.clone()),
                ),
                false,
            )),
        },
        ConsoleType::None => Ok((Box::new(ErrorConsole), false)),
    };

    match result {
        Ok(pair) => pair,
        Err(e) => {
            eprintln!("Falling back to simple console, super console initialization failed: {e}");
            let _unused = soft_error!("console_init_failed", e);
            (
                Box::new(
                    SimpleConsole::<NoopEventObserverExtra>::autodetect(
                        trace_id,
                        verbosity,
                        expect_spans,
                        // Maybe refactor and set this.
                        None,
                    )
                    .with_repro_paths(repro_paths),
                ),
                false,
            )
        }
    }
}

#[derive(
    Debug,
    serde::Serialize,
    serde::Deserialize,
    Clone,
    Dupe,
    Copy,
    clap::ValueEnum
)]
#[clap(rename_all = "lower")]
pub enum UiOptions {
    Dice,
    DebugEvents,
    /// I/O panel.
    Io,
    /// RE panel.
    Re,
}

/// Defines common console options for commands.
#[derive(Debug, clap::Parser, serde::Serialize, serde::Deserialize)]
#[clap(next_help_heading = "Console Options")]
pub struct CommonConsoleOptions {
    #[clap(
        long = "console",
        help = "Which console to use for this command",
        default_value = "auto",
        ignore_case = true,
        env = bsmr_env_name!("BSMR_CONSOLE"),
        value_name = "super|simple|...",
        value_enum
    )]
    pub console_type: ConsoleType,

    /// Configure additional superconsole ui components.
    ///
    /// Accepts a comma-separated list of superconsole components to add. Possible values are:
    ///
    ///   dice - shows information about evaluated dice nodes
    ///   debugevents - shows information about the flow of events from bsmrd
    ///
    /// These components can be turned on/off interactively.
    /// Press 'h' for help when superconsole is active.
    #[clap(
        long = "ui",
        ignore_case = true,
        num_args = 1..,
        value_enum,
    )]
    pub ui: Vec<UiOptions>,

    #[clap(
        long,
        help = "Disable console interactions",
        env = bsmr_env_name!(BSMR_NO_INTERACTIVE_CONSOLE),
        value_parser = FalseyValueParser::new(),
    )]
    pub no_interactive_console: bool,
}

impl Default for CommonConsoleOptions {
    fn default() -> Self {
        Self {
            console_type: ConsoleType::Auto,
            ui: Vec::new(),
            no_interactive_console: false,
        }
    }
}

impl CommonConsoleOptions {
    pub fn default_ref() -> &'static Self {
        static OPTS: CommonConsoleOptions = CommonConsoleOptions {
            console_type: ConsoleType::Auto,
            ui: vec![],
            no_interactive_console: false,
        };
        &OPTS
    }

    pub fn simple_ref() -> &'static Self {
        static OPTS: CommonConsoleOptions = CommonConsoleOptions {
            console_type: ConsoleType::Simple,
            ui: vec![],
            no_interactive_console: false,
        };
        &OPTS
    }

    pub fn none_ref() -> &'static Self {
        static OPTS: CommonConsoleOptions = CommonConsoleOptions {
            console_type: ConsoleType::None,
            ui: vec![],
            no_interactive_console: false,
        };
        &OPTS
    }

    pub fn final_console(&self) -> FinalConsole {
        let is_tty = match self.console_type {
            ConsoleType::Auto | ConsoleType::Simple => std::io::stderr().is_tty(),
            ConsoleType::Super => true,
            ConsoleType::SimpleNoTty => false,
            ConsoleType::SimpleTty => true,
            ConsoleType::None => false,
        };
        if is_tty {
            FinalConsole::new_with_tty()
        } else {
            FinalConsole::new_without_tty()
        }
    }

    pub fn superconsole_config(&self) -> SuperConsoleConfig {
        let mut config = SuperConsoleConfig {
            expanded_progress: !bsmr_env!("BSMR_DISABLE_EXPANDED_PROGRESS", bool).unwrap_or(false),
            ..SuperConsoleConfig::default()
        };

        for option in &self.ui {
            match option {
                UiOptions::Dice => config.enable_dice = true,
                UiOptions::DebugEvents => config.enable_debug_events = true,
                UiOptions::Io => config.enable_io = true,
                UiOptions::Re => config.enable_detailed_re = true,
            }
        }
        config
    }
}
