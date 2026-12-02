//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Clones a Go module that only pins its toolchain in go.mod and builds it under a fresh home.

use std::collections::BTreeMap;
use std::fs;
use std::process::Command;
use std::sync::atomic::Ordering;
use std::time::Duration;

use serde_json::json;
use serde_json::Value;

use crate::detect_panic_or_crash;
use crate::ensure_offline_proxy;
use crate::run_with_timeout;
use crate::truncate_tail;
use crate::AgentState;
use crate::RunError;
use crate::AUX_TIMEOUT_SECS;
use crate::GOLDEN_HTTP_CACHE_DIR;
use crate::OFFLINE_PROXY_URL;

/// Bare repository holding the Go module, its `bsmr init` configuration, and nothing else.
const GO_ORIGIN: &str = "/var/lib/bsmr-fixtures/go.git";
const GO_TARGET: &str = "//cmd/hello:bin";
const GO_OUTPUT: &str = "harness-fresh-clone";
const GO_BUILD_TIMEOUT: Duration = Duration::from_secs(300);

/// Handles `fresh_go`: clone, build the binary with no prior toolchain record, run it.
pub(crate) fn handle_fresh_go(state: &AgentState) -> Result<Value, (i32, String)> {
    if let Err(err) = ensure_offline_proxy(state) {
        return Ok(json!({ "outcome": "unknown", "error": err }));
    }
    let seq = state.fresh_go_seq.fetch_add(1, Ordering::Relaxed);
    let checkout = format!("/tmp/bsmr-fresh-go-{}-{seq}", state.client_name);
    let home = format!("/tmp/bsmr-fresh-home-{}-{seq}", state.client_name);
    let _ = fs::remove_dir_all(&checkout);
    let _ = fs::remove_dir_all(&home);
    fs::create_dir_all(&home).map_err(|e| (-32603, format!("create {home}: {e}")))?;

    let mut clone = Command::new("git");
    // A local clone hardlinks object files, which some container filesystems refuse.
    clone.args(["clone", "--quiet", "--no-local", GO_ORIGIN, &checkout]);
    let cloned = step(clone, Duration::from_secs(AUX_TIMEOUT_SECS))?;
    let build = if cloned.get("exit_code") == Some(&json!(0)) {
        let mut cmd = bsmr(&checkout, &home);
        cmd.args(["build", GO_TARGET, "--show-output=json", "--console", "simple"]);
        Some(run_build(cmd)?)
    } else {
        None
    };
    let output = build
        .as_ref()
        .and_then(|b| b.get("output").and_then(Value::as_str))
        .map(|path| {
            let mut run = Command::new(path);
            run.current_dir(&checkout);
            step(run, Duration::from_secs(AUX_TIMEOUT_SECS))
        })
        .transpose()?;
    let printed = output
        .as_ref()
        .and_then(|o| o.get("stdout").and_then(Value::as_str))
        .map(str::trim);

    let mut kill = bsmr(&checkout, &home);
    kill.arg("kill");
    let _ = run_with_timeout(kill, Duration::from_secs(AUX_TIMEOUT_SECS));
    let _ = fs::remove_dir_all(&checkout);
    let _ = fs::remove_dir_all(&home);

    let ok = printed == Some(GO_OUTPUT);
    Ok(json!({
        "outcome": if ok { "ok" } else { "failed" },
        "value": { "clone": cloned, "build": build, "run": output },
    }))
}

/// Returns a `bsmr` command in `checkout` whose home holds no toolchain record yet.
fn bsmr(checkout: &str, home: &str) -> Command {
    let mut cmd = Command::new("bsmr");
    cmd.current_dir(checkout)
        .env("HOME", home)
        .env("BSMR_HTTP_CACHE_DIR", GOLDEN_HTTP_CACHE_DIR)
        .env("HTTPS_PROXY", OFFLINE_PROXY_URL)
        .env("HTTP_PROXY", OFFLINE_PROXY_URL)
        .env("NO_PROXY", "localhost,127.0.0.1");
    cmd
}

/// Runs the build and adds the single output path it reported.
fn run_build(cmd: Command) -> Result<Value, (i32, String)> {
    let mut result = step(cmd, GO_BUILD_TIMEOUT)?;
    let outputs: Option<BTreeMap<String, String>> = result
        .get("stdout")
        .and_then(Value::as_str)
        .and_then(|stdout| serde_json::from_str(stdout).ok());
    let output = outputs.and_then(|map| map.into_values().next());
    result["output"] = json!(output);
    Ok(result)
}

/// Runs one command and summarizes its exit, output and diagnostics.
fn step(cmd: Command, timeout: Duration) -> Result<Value, (i32, String)> {
    match run_with_timeout(cmd, timeout) {
        Ok((exit_code, signal, stdout, stderr)) => Ok(json!({
            "exit_code": exit_code,
            "signal": signal,
            "panicked": detect_panic_or_crash(&stderr, signal),
            "stdout": truncate_tail(&stdout, 2048),
            "stderr": truncate_tail(&stderr, 2048),
        })),
        Err(RunError::ReaderPanicked(msg)) => Err((-32000, msg)),
        Err(err) => Ok(json!({ "exit_code": null, "error": err.into_message() })),
    }
}
