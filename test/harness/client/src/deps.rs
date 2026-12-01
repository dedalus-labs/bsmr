//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Locks, verifies, refetches and tampers with Git and image dependency pins in a scratch project.

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::Ordering;
use std::time::Duration;

use serde_json::{json, Value};

use crate::{
    detect_panic_or_crash, run_with_timeout, truncate_tail, AgentState, RunError, AUX_TIMEOUT_SECS,
};

/// The pristine project, initialized at image build; every run works on a private copy.
const DEPS_DIR: &str = "/workspace/deps";
const PROXY_SCRIPT: &str = "/usr/local/bin/bsmr-registry-proxy";
const REGISTRY_UPSTREAM: &str = "registry:5000";
/// bsmr reaches a registry over plain HTTP only on loopback, so the agent forwards from there.
const REGISTRY_LOOPBACK: &str = "127.0.0.1:5000";
/// A loopback forwarder that serves manifests whose bytes no longer match the reported digest.
const TAMPERED_LOOPBACK: &str = "127.0.0.1:5001";
const DEPS_TIMEOUT: Duration = Duration::from_secs(120);

/// Exit status and diagnostics of one `bsmr` step.
struct Step {
    exit_code: Option<i32>,
    signal: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Step {
    fn ok(&self) -> bool {
        self.exit_code == Some(0)
    }

    fn to_json(&self) -> Value {
        json!({
            "exit_code": self.exit_code,
            "signal": self.signal,
            "panicked": detect_panic_or_crash(&self.stderr, self.signal),
            "stderr": truncate_tail(&self.stderr, 2048),
        })
    }
}

/// Handles `deps_cycle`: copy the project, `bsmr deps update`, `bsmr deps verify`, report the lock.
pub(crate) fn handle_deps_cycle(state: &AgentState) -> Result<Value, (i32, String)> {
    let _guard = state.deps_lock.lock().unwrap_or_else(|e| e.into_inner());
    let dir = match prepare(state) {
        Ok(dir) => dir,
        Err(err) => return Ok(json!({ "outcome": "unknown", "error": err })),
    };
    let update = bsmr(&dir, &["deps", "update"])?;
    let verify = if update.ok() {
        Some(bsmr(&dir, &["deps", "verify"])?)
    } else {
        None
    };
    let lock = locked(&dir)?;
    finish(&dir);
    let ok = update.ok() && verify.as_ref().is_some_and(Step::ok);
    Ok(json!({
        "outcome": if ok { "ok" } else { "failed" },
        "value": {
            "update": update.to_json(),
            "verify": verify.as_ref().map(Step::to_json),
            "lock": lock,
        }
    }))
}

/// Handles `deps_check`: the full fault-free scenario, one result per step.
pub(crate) fn handle_deps_check(state: &AgentState) -> Result<Value, (i32, String)> {
    let _guard = state.deps_lock.lock().unwrap_or_else(|e| e.into_inner());
    let dir = match prepare(state) {
        Ok(dir) => dir,
        Err(err) => return Ok(json!({ "outcome": "unknown", "error": err })),
    };
    let update = bsmr(&dir, &["deps", "update"])?;
    let verify = bsmr(&dir, &["deps", "verify"])?;
    let lock = locked(&dir)?;

    // A build verifies the lock first, so with the Git cache gone it must fetch the locked tag again.
    let git_cache = state.home_dir.join(".bsmr").join("git-v1");
    let _ = fs::remove_dir_all(&git_cache);
    let refetch = bsmr(&dir, &["build", "//:hello", "--console", "simple"])?;
    let refetched = git_cache.is_dir();

    let lock_path = dir.join("bsmr.lock");
    let tampered_tree = match tamper_tree(&lock_path) {
        Ok(original) => {
            let step = bsmr(&dir, &["deps", "verify"])?;
            let _ = fs::write(&lock_path, original);
            Some(step)
        }
        Err(err) => {
            finish(&dir);
            return Ok(json!({ "outcome": "unknown", "error": err }));
        }
    };

    let tampered_registry = match spawn_proxy(TAMPERED_LOOPBACK, true) {
        Ok(mut proxy) => {
            let manifest = dir.join("bsmr.toml");
            let original = fs::read_to_string(&manifest).map_err(|e| (-32603, e.to_string()))?;
            let redirected = original.replace(REGISTRY_LOOPBACK, TAMPERED_LOOPBACK);
            fs::write(&manifest, redirected).map_err(|e| (-32603, e.to_string()))?;
            let step = bsmr(&dir, &["deps", "update"]);
            let _ = proxy.kill();
            let _ = proxy.wait();
            Some(step?)
        }
        Err(err) => {
            finish(&dir);
            return Ok(json!({ "outcome": "unknown", "error": err }));
        }
    };
    finish(&dir);

    Ok(json!({
        "outcome": "ok",
        "value": {
            "update": update.to_json(),
            "verify": verify.to_json(),
            "lock": lock,
            "refetch_build": refetch.to_json(),
            "git_cache_refetched": refetched,
            "tampered_tree_verify": tampered_tree.as_ref().map(Step::to_json),
            "tampered_registry_update": tampered_registry.as_ref().map(Step::to_json),
        }
    }))
}

/// Starts the loopback forwarder if it is not running and copies the project to a private dir.
fn prepare(state: &AgentState) -> Result<PathBuf, String> {
    {
        let mut proxy = state
            .registry_proxy
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let running = proxy
            .as_mut()
            .is_some_and(|child| matches!(child.try_wait(), Ok(None)));
        if !running {
            *proxy = Some(spawn_proxy(REGISTRY_LOOPBACK, false)?);
        }
    }
    let seq = state.deps_seq.fetch_add(1, Ordering::Relaxed);
    let dir = PathBuf::from(format!("/tmp/bsmr-deps-{}-{seq}", state.client_name));
    let _ = fs::remove_dir_all(&dir);
    let mut cp = Command::new("cp");
    cp.args(["-a", DEPS_DIR]).arg(&dir);
    match run_with_timeout(cp, Duration::from_secs(AUX_TIMEOUT_SECS)) {
        Ok((Some(0), _, _, _)) => Ok(dir),
        Ok((code, _, _, stderr)) => Err(format!("copy {DEPS_DIR} exited {code:?}: {stderr}")),
        Err(err) => Err(err.into_message()),
    }
}

/// Stops the scratch project's daemon and removes the copy.
fn finish(dir: &Path) {
    let mut kill = Command::new("bsmr");
    kill.current_dir(dir).arg("kill");
    let _ = run_with_timeout(kill, Duration::from_secs(AUX_TIMEOUT_SECS));
    let _ = fs::remove_dir_all(dir);
}

/// Starts the registry forwarder and returns once it reports that it is listening.
fn spawn_proxy(listen: &str, tamper: bool) -> Result<Child, String> {
    let mut cmd = Command::new("python3");
    cmd.args([
        PROXY_SCRIPT,
        "--listen",
        listen,
        "--upstream",
        REGISTRY_UPSTREAM,
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    if tamper {
        cmd.arg("--tamper");
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("spawn registry forwarder: {e}"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or("registry forwarder has no stdout")?;
    let mut line = String::new();
    // The forwarder prints one line after binding, so the read returns once it can accept.
    BufReader::new(stdout)
        .read_line(&mut line)
        .map_err(|e| format!("read registry forwarder readiness: {e}"))?;
    if !line.starts_with("listening ") {
        let _ = child.kill();
        let status = child.wait().map_err(|e| e.to_string())?;
        return Err(format!(
            "registry forwarder on {listen} exited before listening: {status}"
        ));
    }
    Ok(child)
}

/// Runs one `bsmr` command in the scratch project.
fn bsmr(dir: &Path, args: &[&str]) -> Result<Step, (i32, String)> {
    let mut cmd = Command::new("bsmr");
    cmd.current_dir(dir).args(args);
    match run_with_timeout(cmd, DEPS_TIMEOUT) {
        Ok((exit_code, signal, stdout, stderr)) => Ok(Step {
            exit_code,
            signal,
            stdout,
            stderr,
        }),
        Err(RunError::ReaderPanicked(msg)) => Err((-32000, msg)),
        Err(err) => Ok(Step {
            exit_code: None,
            signal: None,
            stdout: String::new(),
            stderr: err.into_message(),
        }),
    }
}

/// Reads both locked entries through `bsmr deps show`, or `null` when there is no lock.
fn locked(dir: &Path) -> Result<Value, (i32, String)> {
    if !dir.join("bsmr.lock").is_file() {
        return Ok(Value::Null);
    }
    let mut entries = serde_json::Map::new();
    for name in ["lib", "base"] {
        let step = bsmr(dir, &["deps", "show", name, "--json"])?;
        let entry = serde_json::from_str::<Value>(&step.stdout)
            .unwrap_or_else(|_| json!({ "show": step.to_json() }));
        entries.insert(name.to_owned(), entry);
    }
    Ok(Value::Object(entries))
}

/// Changes the first character of the locked Git tree and returns the original lock text.
fn tamper_tree(lock_path: &Path) -> Result<String, String> {
    let original =
        fs::read_to_string(lock_path).map_err(|e| format!("read {}: {e}", lock_path.display()))?;
    let marker = "tree = \"";
    let start = original
        .find(marker)
        .ok_or_else(|| format!("{} records no Git tree", lock_path.display()))?
        + marker.len();
    let first = &original[start..=start];
    let replacement = if first == "0" { "1" } else { "0" };
    let tampered = format!(
        "{}{replacement}{}",
        &original[..start],
        &original[start + 1..]
    );
    fs::write(lock_path, tampered).map_err(|e| format!("write {}: {e}", lock_path.display()))?;
    Ok(original)
}
