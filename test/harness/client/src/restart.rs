//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Builds the Cargo workspace, restarts its daemon, and reports what the identical rebuild ran.

use std::time::Duration;

use serde_json::json;
use serde_json::Value;

use crate::cargo::cargo_bsmr;
use crate::detect_panic_or_crash;
use crate::run_with_timeout;
use crate::truncate_tail;
use crate::AgentState;
use crate::RunError;
use crate::AUX_TIMEOUT_SECS;
use crate::BUILD_TIMEOUT_SECS;

/// Handles `restart_rebuild`: build, `bsmr kill`, build again, and count the second build's actions.
pub(crate) fn handle_restart_rebuild(state: &AgentState) -> Result<Value, (i32, String)> {
    let _guard = state.cargo_lock.lock().unwrap_or_else(|e| e.into_inner());
    let first = run(&["build", "--console", "simple"], BUILD_TIMEOUT_SECS)?;
    let kill = run(&["kill"], AUX_TIMEOUT_SECS)?;
    let second = run(&["build", "--console", "simple"], BUILD_TIMEOUT_SECS)?;
    let ok = [&first, &kill, &second]
        .iter()
        .all(|step| step.get("exit_code") == Some(&json!(0)));
    Ok(json!({
        "outcome": if ok { "ok" } else { "failed" },
        "value": { "first": first, "kill": kill, "second": second },
    }))
}

/// Runs one `bsmr` command in the Cargo workspace and summarizes its result.
fn run(args: &[&str], timeout_secs: u64) -> Result<Value, (i32, String)> {
    match run_with_timeout(cargo_bsmr(args), Duration::from_secs(timeout_secs)) {
        Ok((exit_code, signal, _, stderr)) => Ok(json!({
            "exit_code": exit_code,
            "signal": signal,
            "panicked": detect_panic_or_crash(&stderr, signal),
            "commands": command_counts(&stderr),
            "stderr": truncate_tail(&stderr, 2048),
        })),
        Err(RunError::ReaderPanicked(msg)) => Err((-32000, msg)),
        Err(err) => Ok(json!({ "exit_code": null, "error": err.into_message() })),
    }
}

/// Parses `Commands: N (cached: C, remote: R, local: L)` from a simple-console build.
///
/// bsmr prints the line only when the build executed or restored at least one action, so a
/// build without it ran zero actions of any kind.
fn command_counts(stderr: &str) -> Value {
    let Some(summary) = stderr
        .lines()
        .rev()
        .find_map(|line| line.split_once("Commands: ").map(|(_, rest)| rest))
    else {
        return json!({ "total": 0, "cached": 0, "remote": 0, "local": 0 });
    };
    let parse = || -> Option<Value> {
        let (total, rest) = summary.split_once(" (cached: ")?;
        let (cached, rest) = rest.split_once(", remote: ")?;
        let (remote, rest) = rest.split_once(", local: ")?;
        let local = rest.trim_end().strip_suffix(')')?;
        Some(json!({
            "total": total.trim().parse::<u64>().ok()?,
            "cached": cached.parse::<u64>().ok()?,
            "remote": remote.parse::<u64>().ok()?,
            "local": local.parse::<u64>().ok()?,
        }))
    };
    parse().unwrap_or_else(|| json!({ "unparsed": summary }))
}
