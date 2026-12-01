//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Stateful JSON-RPC 2.0 client agent that drives Bessemer and its local daemon inside each client container.

mod cargo;
mod deps;
mod fresh_go;
mod restart;

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const WORKSPACE_DIR: &str = "/workspace/project";
const GOLDEN_SCRIPT_PATH: &str = "/workspace/repo/test/golden/run.ts";
const GOLDEN_HTTP_CACHE_DIR: &str = "/var/lib/bsmr-golden/http-cache";
const GOLDEN_PNPM_ACTION_CACHE_DIR: &str = "/var/lib/bsmr-golden/pnpm-action-cache";
const GOLDEN_XDG_CACHE_DIR: &str = "/var/lib/bsmr-golden/xdg-cache";
const OFFLINE_PROXY_ADDR: &str = "127.0.0.1:18080";
const OFFLINE_PROXY_URL: &str = "http://127.0.0.1:18080";
const BUILD_TIMEOUT_SECS: u64 = 90;
const GOLDEN_TIMEOUT_SECS: u64 = 180;
const AUX_TIMEOUT_SECS: u64 = 30;
const VALID_COMMITS: &[&str] = &["v0", "v1", "v2", "v3"];

static SHUTDOWN: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_shutdown_signal(_sig: libc::c_int) {
    SHUTDOWN.store(true, Ordering::SeqCst);
}

/// Shared per-container state coordinating workspace builds, golden loops, and out-of-band daemon kills.
struct AgentState {
    client_name: String,
    local_cache_dir: PathBuf,
    home_dir: PathBuf,
    workspace_lock: Mutex<()>,
    cargo_lock: Mutex<()>,
    deps_lock: Mutex<()>,
    golden_lock: Mutex<()>,
    proxy_child: Mutex<Option<Child>>,
    registry_proxy: Mutex<Option<Child>>,
    build_in_flight: AtomicBool,
    daemon_killed_during_build: AtomicBool,
    cargo_build_in_flight: AtomicBool,
    cargo_daemon_killed: AtomicBool,
    report_seq: AtomicU64,
    golden_seq: AtomicU64,
    deps_seq: AtomicU64,
    fresh_go_seq: AtomicU64,
}

#[derive(Deserialize)]
struct RpcRequest {
    jsonrpc: Option<String>,
    id: Value,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Deserialize)]
struct BuildParams {
    commit: String,
    targets: Vec<String>,
    #[serde(default = "default_mode")]
    mode: String,
    #[serde(default)]
    clean_before: bool,
    #[serde(default)]
    wipe_local_cache: bool,
}

#[derive(Deserialize)]
struct CleanParams {
    #[serde(default)]
    wipe_local_cache: bool,
    #[serde(default)]
    kill_daemon: bool,
}

#[derive(Deserialize)]
struct SigkillMidBuildParams {
    commit: String,
    #[serde(default = "default_delay_ms")]
    delay_ms: u64,
}

/// Returns the default delay in milliseconds before SIGKILLing `bsmrd` mid-build.
fn default_delay_ms() -> u64 {
    200
}

#[derive(Serialize)]
struct OutputArtifactInfo {
    path: String,
    actual_sha256: String,
    actual_size: u64,
    declared_digest: Option<String>,
    action_digest: Option<String>,
}

#[derive(Serialize)]
struct GoldenStepResult {
    name: String,
    ok: bool,
    seconds: f64,
    error: String,
    panicked: bool,
    wrong_output: bool,
    has_clear_error: bool,
}

/// Returns the default execution mode string for build RPCs.
fn default_mode() -> String {
    "default".to_owned()
}

/// Installs SIGTERM and SIGINT handlers so container shutdown exits cleanly.
fn install_signal_handlers() {
    unsafe {
        libc::signal(libc::SIGTERM, handle_shutdown_signal as *const () as usize);
        libc::signal(libc::SIGINT, handle_shutdown_signal as *const () as usize);
    }
}

/// A validated UTF-8 filesystem path; refuses non-UTF-8 paths instead of falling back.
struct Utf8Path(String);

impl Utf8Path {
    fn from_path_buf(path: PathBuf) -> Result<Self, String> {
        path.into_os_string()
            .into_string()
            .map(Self)
            .map_err(|raw| format!("non-UTF-8 path: {}", raw.to_string_lossy()))
    }

    fn as_str(&self) -> &str {
        &self.0
    }

    fn as_path(&self) -> &Path {
        Path::new(&self.0)
    }
}

/// Failure modes for running a child subprocess with a wall-clock timeout.
enum RunError {
    Timeout(String),
    SpawnOrWait(String),
    ReaderPanicked(String),
}

impl RunError {
    fn into_message(self) -> String {
        match self {
            Self::Timeout(msg) | Self::SpawnOrWait(msg) | Self::ReaderPanicked(msg) => msg,
        }
    }
}

/// Runs a subprocess with a wall-clock timeout and captures stdout, stderr, and exit status.
fn run_with_timeout(
    mut cmd: Command,
    timeout: Duration,
) -> Result<(Option<i32>, Option<i32>, String, String), RunError> {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| RunError::SpawnOrWait(format!("failed to spawn command: {e}")))?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let out_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = stdout_pipe {
            let _ = std::io::Read::read_to_end(&mut pipe, &mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    });
    let err_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = stderr_pipe {
            let _ = std::io::Read::read_to_end(&mut pipe, &mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    });

    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    out_handle
                        .join()
                        .map_err(|_| RunError::ReaderPanicked("stdout reader thread panicked".to_owned()))?;
                    err_handle
                        .join()
                        .map_err(|_| RunError::ReaderPanicked("stderr reader thread panicked".to_owned()))?;
                    return Err(RunError::Timeout(format!(
                        "command timed out after {}s",
                        timeout.as_secs()
                    )));
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(RunError::SpawnOrWait(format!(
                    "failed waiting on command: {e}"
                )));
            }
        }
    };

    let stdout = out_handle
        .join()
        .map_err(|_| RunError::ReaderPanicked("stdout reader thread panicked".to_owned()))?;
    let stderr = err_handle
        .join()
        .map_err(|_| RunError::ReaderPanicked("stderr reader thread panicked".to_owned()))?;
    Ok((status.code(), status.signal(), stdout, stderr))
}

/// Computes lowercase hex SHA-256 and byte length for a materialized file on disk.
fn hash_file(path: &Path) -> Result<(String, u64), String> {
    let bytes = fs::read(path).map_err(|e| format!("failed reading {}: {e}", path.display()))?;
    let size = bytes.len() as u64;
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok((hex, size))
}

/// Finds running `bsmrd` daemon PIDs inside this container by scanning `/proc`.
fn find_bsmrd_pids() -> Vec<i32> {
    let my_pid = std::process::id() as i32;
    let mut pids = Vec::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return pids;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Ok(pid) = name.to_string_lossy().parse::<i32>() else {
            continue;
        };
        if pid <= 1 || pid == my_pid {
            continue;
        }
        // Processes may exit between /proc readdir and reading cmdline; skip vanished PIDs.
        let Ok(cmdline) = fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        let cmd_str = String::from_utf8_lossy(&cmdline);
        if cmd_str.contains("bsmrd[") || (cmd_str.contains("bsmr") && cmd_str.contains("\0daemon\0"))
        {
            pids.push(pid);
        }
    }
    pids.sort_unstable();
    pids
}

/// Removes local action caches so the next build must consult NativeLink's remote ActionCache.
fn wipe_local_caches(state: &AgentState) {
    let _ = fs::remove_dir_all(&state.local_cache_dir);
    let _ = fs::create_dir_all(&state.local_cache_dir);
    let default_action_cache = state.home_dir.join(".bsmr").join("action-v1");
    let _ = fs::remove_dir_all(&default_action_cache);
}

/// Checks out the requested fixture commit cleanly without leaving stale untracked files.
fn checkout_commit(commit: &str) -> Result<(), RunError> {
    let mut co = Command::new("git");
    co.current_dir(WORKSPACE_DIR)
        .args(["checkout", "--force", "--quiet", commit]);
    let (code, _, _, stderr) = run_with_timeout(co, Duration::from_secs(AUX_TIMEOUT_SECS))?;
    if code != Some(0) {
        return Err(RunError::SpawnOrWait(format!(
            "git checkout {commit} failed: {stderr}"
        )));
    }
    let mut clean = Command::new("git");
    clean
        .current_dir(WORKSPACE_DIR)
        .args(["clean", "-fdx", "-q"]);
    let (code, _, _, stderr) = run_with_timeout(clean, Duration::from_secs(AUX_TIMEOUT_SECS))?;
    if code != Some(0) {
        return Err(RunError::SpawnOrWait(format!("git clean failed: {stderr}")));
    }
    Ok(())
}

/// Returns any dirty or ignored paths left in the Git checkout at `dir`.
fn git_dirty_paths(dir: &str) -> Result<Vec<String>, RunError> {
    let mut cmd = Command::new("git");
    cmd.current_dir(dir)
        .args(["status", "--porcelain", "--ignored"]);
    let (code, _, stdout, stderr) = run_with_timeout(cmd, Duration::from_secs(15))?;
    if code != Some(0) {
        return Err(RunError::SpawnOrWait(format!(
            "git status failed (exit {:?}): {}",
            code,
            truncate_tail(&stderr, 512)
        )));
    }
    Ok(stdout
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(ToOwned::to_owned)
        .collect())
}

/// Extracts `Build ID: <uuid>` from Bessemer stderr output.
fn extract_build_id(stderr: &str) -> Option<String> {
    for line in stderr.lines() {
        if let Some(idx) = line.find("Build ID:") {
            let rest = line[idx + "Build ID:".len()..].trim();
            let id = rest.split_whitespace().next()?;
            if !id.is_empty() {
                return Some(id.to_owned());
            }
        }
    }
    None
}

/// Extracts declared output digests and canonical action digests per target from a build report JSON.
fn parse_build_report_digests(
    report_path: &Path,
) -> Result<BTreeMap<String, (String, Option<String>)>, String> {
    let text = fs::read_to_string(report_path)
        .map_err(|e| format!("failed reading build report {}: {e}", report_path.display()))?;
    let val = serde_json::from_str::<Value>(&text)
        .map_err(|e| format!("failed parsing build report {}: {e}", report_path.display()))?;
    let results = val
        .get("results")
        .and_then(Value::as_object)
        .ok_or_else(|| format!("build report {} missing `results` object", report_path.display()))?;
    let mut out = BTreeMap::new();
    for (target, entry) in results {
        let Some(configured) = entry.get("configured").and_then(Value::as_object) else {
            continue;
        };
        for cfg_entry in configured.values() {
            let mut declared_digest = None;
            let mut action_digest = None;
            let default_rel = cfg_entry
                .get("outputs")
                .and_then(|o| o.get(""))
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(Value::as_str);
            if let Some(by_path) = cfg_entry
                .get("artifact_info_by_path")
                .and_then(Value::as_object)
            {
                if let Some(rel) = default_rel {
                    if let Some(info) = by_path.get(rel) {
                        if info.get("kind").and_then(Value::as_str) == Some("file") {
                            declared_digest = info
                                .get("digest")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned);
                        }
                    }
                }
                if declared_digest.is_none() {
                    for info in by_path.values() {
                        if info.get("kind").and_then(Value::as_str) == Some("file") {
                            if let Some(d) = info.get("digest").and_then(Value::as_str) {
                                declared_digest = Some(d.to_owned());
                                break;
                            }
                        }
                    }
                }
            }
            if let Some(digests) = cfg_entry
                .get("artifact_action_digests")
                .and_then(Value::as_object)
            {
                if let Some(rel) = default_rel {
                    action_digest = digests.get(rel).and_then(Value::as_str).map(ToOwned::to_owned);
                }
                if action_digest.is_none() {
                    if let Some(d) = digests.values().next().and_then(Value::as_str) {
                        action_digest = Some(d.to_owned());
                    }
                }
            }
            if let Some(declared) = declared_digest {
                out.insert(target.clone(), (declared, action_digest));
                break;
            }
        }
    }
    Ok(out)
}

/// Queries `bsmr log what-ran --trace-id <id> --format json` to count Cache/Re/Local executors.
fn collect_what_ran(build_id: &str) -> Result<BTreeMap<String, u64>, RunError> {
    let mut counts = BTreeMap::new();
    let mut cmd = Command::new("bsmr");
    cmd.current_dir(WORKSPACE_DIR)
        .args(["log", "what-ran", "--trace-id", build_id, "--format", "json"]);
    let stdout = match run_with_timeout(cmd, Duration::from_secs(15)) {
        Ok((Some(0), _, stdout, _)) => stdout,
        Err(err @ RunError::ReaderPanicked(_)) => return Err(err),
        _ => return Ok(counts),
    };
    for line in stdout.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        if let Ok(entry) = serde_json::from_str::<Value>(trimmed) {
            if let Some(exec) = entry
                .get("reproducer")
                .and_then(|r| r.get("executor"))
                .and_then(Value::as_str)
            {
                *counts.entry(exec.to_owned()).or_insert(0) += 1;
            }
        }
    }
    Ok(counts)
}

/// Truncates stderr to a bounded suffix for JSON-RPC responses and assertion details.
fn truncate_tail(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut start = text.len() - max_bytes;
    while !text.is_char_boundary(start) && start < text.len() {
        start += 1;
    }
    text[start..].to_owned()
}

/// Checks whether stderr or termination signal indicates a Rust panic or fatal crash.
fn detect_panic_or_crash(stderr: &str, signal: Option<i32>) -> bool {
    if matches!(
        signal,
        Some(libc::SIGSEGV) | Some(libc::SIGABRT) | Some(libc::SIGBUS) | Some(libc::SIGILL)
    ) {
        return true;
    }
    stderr.contains("panicked at")
        || stderr.contains("fatal runtime error")
        || stderr.contains("SIGSEGV")
        || stderr.contains("SIGABRT")
}

/// Handles a `build` JSON-RPC request inside the container's checkout.
fn handle_build(state: &AgentState, params: Value) -> Result<Value, (i32, String)> {
    let parsed: BuildParams =
        serde_json::from_value(params).map_err(|e| (-32602, format!("invalid build params: {e}")))?;
    if !VALID_COMMITS.contains(&parsed.commit.as_str()) {
        return Err((-32602, format!("unknown commit `{}`", parsed.commit)));
    }
    if parsed.targets.is_empty() {
        return Err((-32602, "targets must be non-empty".to_owned()));
    }
    if !matches!(
        parsed.mode.as_str(),
        "default" | "local_only" | "remote_only" | "write_cache" | "reference_local"
    ) {
        return Err((-32602, format!("unknown mode `{}`", parsed.mode)));
    }

    let _guard = state
        .workspace_lock
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    match checkout_commit(&parsed.commit) {
        Ok(()) => {}
        Err(RunError::ReaderPanicked(msg)) => return Err((-32000, msg)),
        Err(err) => return Ok(json!({ "outcome": "unknown", "error": err.into_message() })),
    }

    if parsed.clean_before {
        let mut clean_cmd = Command::new("bsmr");
        clean_cmd.current_dir(WORKSPACE_DIR).arg("clean");
        if let Err(RunError::ReaderPanicked(msg)) =
            run_with_timeout(clean_cmd, Duration::from_secs(AUX_TIMEOUT_SECS))
        {
            return Err((-32000, msg));
        }
    }

    if parsed.wipe_local_cache {
        wipe_local_caches(state);
    }

    let seq = state.report_seq.fetch_add(1, Ordering::Relaxed);
    let report_path = Utf8Path::from_path_buf(PathBuf::from(format!(
        "/tmp/bsmr-report-{}-{seq}.json",
        state.client_name
    )))
    .map_err(|err| (-32603, err))?;
    let _ = fs::remove_file(report_path.as_path());

    let mut cmd = Command::new("bsmr");
    cmd.current_dir(WORKSPACE_DIR).arg("build");
    for target in &parsed.targets {
        cmd.arg(target);
    }
    cmd.args([
        "--show-output=json",
        "--build-report",
        report_path.as_str(),
        "--build-report-options",
        "include-artifact-hash-information",
        "--console",
        "simple",
    ]);
    match parsed.mode.as_str() {
        "local_only" => {
            cmd.arg("--local-only");
        }
        "remote_only" => {
            cmd.arg("--remote-only");
        }
        "write_cache" => {
            cmd.args(["--no-remote-cache", "--write-to-cache-anyway"]);
        }
        "reference_local" => {
            cmd.args(["--local-only", "--no-remote-cache"]);
        }
        _ => {}
    }

    state
        .daemon_killed_during_build
        .store(false, Ordering::SeqCst);
    state.build_in_flight.store(true, Ordering::SeqCst);
    let run_result = run_with_timeout(cmd, Duration::from_secs(BUILD_TIMEOUT_SECS));
    state.build_in_flight.store(false, Ordering::SeqCst);
    let killed_during = state.daemon_killed_during_build.load(Ordering::SeqCst);

    let (exit_code, signal, stdout, stderr) = match run_result {
        Ok(res) => res,
        Err(RunError::ReaderPanicked(msg)) => {
            let _ = fs::remove_file(report_path.as_path());
            return Err((-32000, msg));
        }
        Err(err) => {
            let _ = fs::remove_file(report_path.as_path());
            return Ok(json!({
                "outcome": "unknown",
                "error": err.into_message(),
                "value": {
                    "commit": parsed.commit,
                    "mode": parsed.mode,
                    "daemon_killed_during_build": killed_during,
                }
            }));
        }
    };

    if exit_code != Some(0) {
        let _ = fs::remove_file(report_path.as_path());
        let panicked = detect_panic_or_crash(&stderr, signal);
        return Ok(json!({
            "outcome": "failed",
            "value": {
                "commit": parsed.commit,
                "mode": parsed.mode,
                "exit_code": exit_code,
                "signal": signal,
                "panicked": panicked,
                "stderr": truncate_tail(&stderr, 4096),
                "daemon_killed_during_build": killed_during,
            }
        }));
    }

    let output_map: BTreeMap<String, String> = match serde_json::from_str(&stdout) {
        Ok(map) => map,
        Err(e) => {
            let _ = fs::remove_file(report_path.as_path());
            return Ok(json!({
                "outcome": "unknown",
                "error": format!("failed parsing --show-output=json: {e}; stdout={}", truncate_tail(&stdout, 512)),
            }));
        }
    };

    let (report_digests, report_error) = match parse_build_report_digests(report_path.as_path()) {
        Ok(map) => (map, None),
        Err(err) => (BTreeMap::new(), Some(err)),
    };
    let _ = fs::remove_file(report_path.as_path());

    let mut outputs = BTreeMap::new();
    for (target, out_path_str) in output_map {
        let out_path = PathBuf::from(&out_path_str);
        match hash_file(&out_path) {
            Ok((actual_sha256, actual_size)) => {
                let (declared_digest, action_digest) = match report_digests.get(&target) {
                    Some((declared, action)) => (Some(declared.clone()), action.clone()),
                    None => (None, None),
                };
                outputs.insert(
                    target,
                    OutputArtifactInfo {
                        path: out_path_str,
                        actual_sha256,
                        actual_size,
                        declared_digest,
                        action_digest,
                    },
                );
            }
            Err(err) => {
                return Ok(json!({
                    "outcome": "unknown",
                    "error": err,
                }));
            }
        }
    }

    let build_id = extract_build_id(&stderr);
    let executors = match build_id.as_deref() {
        Some(id) => match collect_what_ran(id) {
            Ok(map) => map,
            Err(RunError::ReaderPanicked(msg)) => return Err((-32000, msg)),
            Err(_) => BTreeMap::new(),
        },
        None => BTreeMap::new(),
    };
    let remote_cache_hits = executors.get("Cache").copied().unwrap_or(0);
    let remote_executions = executors.get("Re").copied().unwrap_or(0);
    let local_executions = executors.get("Local").copied().unwrap_or(0);
    let git_dirty = match git_dirty_paths(WORKSPACE_DIR) {
        Ok(paths) => paths,
        Err(RunError::ReaderPanicked(msg)) => return Err((-32000, msg)),
        Err(err) => return Ok(json!({ "outcome": "unknown", "error": err.into_message() })),
    };

    Ok(json!({
        "outcome": "ok",
        "value": {
            "commit": parsed.commit,
            "mode": parsed.mode,
            "build_id": build_id,
            "report_error": report_error,
            "outputs": outputs,
            "executors": executors,
            "remote_cache_hits": remote_cache_hits,
            "remote_executions": remote_executions,
            "local_executions": local_executions,
            "git_dirty": git_dirty,
            "daemon_killed_during_build": killed_during,
        }
    }))
}

/// Handles a `clean` JSON-RPC request inside the container's checkout.
fn handle_clean(state: &AgentState, params: Value) -> Result<Value, (i32, String)> {
    let parsed: CleanParams =
        serde_json::from_value(params).map_err(|e| (-32602, format!("invalid clean params: {e}")))?;
    let _guard = state
        .workspace_lock
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let mut clean_cmd = Command::new("bsmr");
    clean_cmd.current_dir(WORKSPACE_DIR).arg("clean");
    let clean_res = run_with_timeout(clean_cmd, Duration::from_secs(AUX_TIMEOUT_SECS));

    if parsed.kill_daemon {
        let mut kill_cmd = Command::new("bsmr");
        kill_cmd.current_dir(WORKSPACE_DIR).arg("kill");
        if let Err(RunError::ReaderPanicked(msg)) =
            run_with_timeout(kill_cmd, Duration::from_secs(AUX_TIMEOUT_SECS))
        {
            return Err((-32000, msg));
        }
    }

    if parsed.wipe_local_cache {
        wipe_local_caches(state);
    }

    match clean_res {
        Ok((Some(0), _, _, _)) => Ok(json!({
            "outcome": "ok",
            "value": {
                "wiped_local_cache": parsed.wipe_local_cache,
                "killed_daemon": parsed.kill_daemon,
            }
        })),
        Ok((code, signal, _, stderr)) => Ok(json!({
            "outcome": "failed",
            "value": {
                "exit_code": code,
                "signal": signal,
                "stderr": truncate_tail(&stderr, 1024),
            }
        })),
        Err(RunError::ReaderPanicked(msg)) => Err((-32000, msg)),
        Err(err) => Ok(json!({ "outcome": "unknown", "error": err.into_message() })),
    }
}

/// Handles a `sigkill_daemon` JSON-RPC request without acquiring the workspace build lock.
fn handle_sigkill_daemon(state: &AgentState) -> Value {
    let during_build = state.build_in_flight.load(Ordering::SeqCst);
    let during_cargo_build = state.cargo_build_in_flight.load(Ordering::SeqCst);
    let pids = find_bsmrd_pids();
    let mut killed = Vec::new();
    for pid in pids {
        let rc = unsafe { libc::kill(pid, libc::SIGKILL) };
        if rc == 0 {
            killed.push(pid);
        }
    }
    if during_build && !killed.is_empty() {
        state
            .daemon_killed_during_build
            .store(true, Ordering::SeqCst);
    }
    if during_cargo_build && !killed.is_empty() {
        state.cargo_daemon_killed.store(true, Ordering::SeqCst);
    }
    json!({
        "outcome": "ok",
        "value": {
            "killed_pids": killed,
            "during_build": during_build && !killed.is_empty(),
        }
    })
}

/// Starts a real clean build and SIGKILLs `bsmrd` after a drawn offset while the build is in flight.
fn handle_sigkill_mid_build(state: &AgentState, params: Value) -> Result<Value, (i32, String)> {
    let parsed: SigkillMidBuildParams = serde_json::from_value(params)
        .map_err(|e| (-32602, format!("invalid sigkill_mid_build params: {e}")))?;
    if !VALID_COMMITS.contains(&parsed.commit.as_str()) {
        return Err((-32602, format!("unknown commit `{}`", parsed.commit)));
    }
    let delay_ms = parsed.delay_ms.min(2000);

    let _guard = state
        .workspace_lock
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    match checkout_commit(&parsed.commit) {
        Ok(()) => {}
        Err(RunError::ReaderPanicked(msg)) => return Err((-32000, msg)),
        Err(err) => return Ok(json!({ "outcome": "unknown", "error": err.into_message() })),
    }

    let mut clean_cmd = Command::new("bsmr");
    clean_cmd.current_dir(WORKSPACE_DIR).arg("clean");
    if let Err(RunError::ReaderPanicked(msg)) =
        run_with_timeout(clean_cmd, Duration::from_secs(AUX_TIMEOUT_SECS))
    {
        return Err((-32000, msg));
    }
    wipe_local_caches(state);

    let mut cmd = Command::new("bsmr");
    cmd.current_dir(WORKSPACE_DIR)
        .args([
            "build",
            "//rust:app",
            "//go:app",
            "//genrule:stage1",
            "//genrule:stage2",
            "//genrule:stage3",
            "--no-remote-cache",
            "--write-to-cache-anyway",
            "--console",
            "simple",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return Ok(json!({ "outcome": "unknown", "error": format!("spawn bsmr: {e}") })),
    };

    // Wait briefly until bsmrd is alive while the build child is still running, then offset by delay_ms.
    let wait_start = Instant::now();
    let mut killed = Vec::new();
    let mut during_build = false;
    while wait_start.elapsed() < Duration::from_secs(5) {
        if let Ok(Some(_)) = child.try_wait() {
            break;
        }
        if !find_bsmrd_pids().is_empty() {
            thread::sleep(Duration::from_millis(delay_ms));
            if matches!(child.try_wait(), Ok(None)) {
                let pids = find_bsmrd_pids();
                for pid in pids {
                    let rc = unsafe { libc::kill(pid, libc::SIGKILL) };
                    if rc == 0 {
                        killed.push(pid);
                    }
                }
                during_build = !killed.is_empty();
            }
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }

    let exit_start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) if exit_start.elapsed() >= Duration::from_secs(30) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Ok(None) => thread::sleep(Duration::from_millis(25)),
            Err(_) => break None,
        }
    };

    Ok(json!({
        "outcome": "ok",
        "value": {
            "commit": parsed.commit,
            "delay_ms": delay_ms,
            "killed_pids": killed,
            "during_build": during_build,
            "build_exit_code": status.and_then(|s| s.code()),
        }
    }))
}

/// Ensures the local offline go.dev metadata proxy is running on 127.0.0.1:18080.
fn ensure_offline_proxy(state: &AgentState) -> Result<(), String> {
    if TcpStream::connect(OFFLINE_PROXY_ADDR).is_ok() {
        return Ok(());
    }
    let mut guard = state.proxy_child.lock().unwrap_or_else(|e| e.into_inner());
    if TcpStream::connect(OFFLINE_PROXY_ADDR).is_ok() {
        return Ok(());
    }
    if let Some(mut old) = guard.take() {
        let _ = old.kill();
        let _ = old.wait();
    }
    let child = Command::new("python3")
        .arg("/usr/local/bin/bsmr-offline-proxy")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("failed spawning offline proxy: {e}"))?;
    *guard = Some(child);
    drop(guard);

    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        if TcpStream::connect(OFFLINE_PROXY_ADDR).is_ok() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(50));
    }
    Err("offline proxy did not start listening on 127.0.0.1:18080".to_owned())
}

/// Parses a `PASS <step> (<secs>s)[ [note]]` or `FAIL <step> (<secs>s)[ [note]]` line.
fn parse_golden_header(line: &str, prefix: &str) -> Option<(String, f64)> {
    let rest = line.strip_prefix(prefix)?;
    let without_note = match rest.rfind(" [") {
        Some(idx) if rest.ends_with(']') => &rest[..idx],
        _ => rest,
    };
    let open = without_note.rfind(" (")?;
    if !without_note.ends_with("s)") {
        return None;
    }
    let secs_str = &without_note[open + 2..without_note.len() - 2];
    let seconds = secs_str.parse::<f64>().ok()?;
    let name = without_note[..open].trim();
    if name.is_empty() {
        return None;
    }
    Some((name.to_owned(), seconds))
}

/// Classifies whether a golden-path step failure indicates wrong outputs rather than a clean error.
fn detect_golden_wrong_output(err_body: &str) -> bool {
    let err = err_body.trim();
    if err.is_empty() {
        return false;
    }
    if let Some(rest) = err.strip_prefix("command failed: ") {
        if err.contains("unexpectedly succeeded") {
            return true;
        }
        let first_line = rest.lines().next().unwrap_or("");
        let cmd_token = first_line.split_whitespace().next().unwrap_or("");
        if cmd_token == "bsmr" || cmd_token.ends_with("/bsmr") {
            return false;
        }
        if cmd_token == "python3" || cmd_token.ends_with("/python3") || cmd_token == "pipx" {
            return err.contains("AssertionError")
                && !err.contains(" failed:")
                && !err.contains("returncode == 0")
                && !err.contains("TimeoutExpired")
                && !err.contains("CalledProcessError");
        }
        return err.contains("SyntaxError")
            || err.contains("ReferenceError")
            || err.contains("Exec format error")
            || err.contains("Cannot find module");
    }
    // Error did not come from a non-zero command exit: a post-build Node assertion or check failed.
    !(err.contains("ENOSPC") || err.contains("EIO:") || err.contains("ETIMEDOUT"))
}

/// Parses stdout and stderr from `test/golden/run.ts` into per-step structured outcomes.
fn parse_golden_steps(stdout: &str, stderr: &str, signal: Option<i32>) -> Vec<GoldenStepResult> {
    let mut steps = Vec::new();
    for line in stdout.lines() {
        if let Some((name, seconds)) = parse_golden_header(line, "PASS ") {
            steps.push(GoldenStepResult {
                name,
                ok: true,
                seconds,
                error: String::new(),
                panicked: false,
                wrong_output: false,
                has_clear_error: true,
            });
        }
    }

    let mut cur_fail: Option<(String, f64, Vec<String>)> = None;
    for line in stderr.lines() {
        if let Some((name, seconds)) = parse_golden_header(line, "FAIL ") {
            if let Some((prev_name, prev_secs, lines)) = cur_fail.take() {
                let full_err = lines.join("\n");
                let trimmed_err = full_err.trim();
                let panicked = detect_panic_or_crash(trimmed_err, signal);
                let wrong_output = detect_golden_wrong_output(trimmed_err);
                let has_clear_error = !trimmed_err.is_empty();
                let err_body = truncate_tail(trimmed_err, 4096);
                steps.push(GoldenStepResult {
                    name: prev_name,
                    ok: false,
                    seconds: prev_secs,
                    error: err_body,
                    panicked,
                    wrong_output,
                    has_clear_error,
                });
            }
            cur_fail = Some((name, seconds, Vec::new()));
        } else if let Some((_, _, ref mut lines)) = cur_fail {
            lines.push(line.to_owned());
        }
    }
    if let Some((prev_name, prev_secs, lines)) = cur_fail {
        let full_err = lines.join("\n");
        let trimmed_err = full_err.trim();
        let panicked = detect_panic_or_crash(trimmed_err, signal);
        let wrong_output = detect_golden_wrong_output(trimmed_err);
        let has_clear_error = !trimmed_err.is_empty();
        let err_body = truncate_tail(trimmed_err, 4096);
        steps.push(GoldenStepResult {
            name: prev_name,
            ok: false,
            seconds: prev_secs,
            error: err_body,
            panicked,
            wrong_output,
            has_clear_error,
        });
    }
    steps
}

/// Runs `test/golden/run.ts` once inside the container using pre-warmed offline caches.
fn handle_run_golden(state: &AgentState) -> Result<Value, (i32, String)> {
    let _guard = state
        .golden_lock
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    if let Err(err) = ensure_offline_proxy(state) {
        return Ok(json!({ "outcome": "unknown", "error": err }));
    }

    let seq = state.golden_seq.fetch_add(1, Ordering::Relaxed);
    let iter_action_cache = Utf8Path::from_path_buf(PathBuf::from(format!(
        "/tmp/bsmr-golden-action-{}-{seq}",
        state.client_name
    )))
    .map_err(|err| (-32603, err))?;
    let _ = fs::remove_dir_all(iter_action_cache.as_path());
    if Path::new(GOLDEN_PNPM_ACTION_CACHE_DIR).exists() {
        let mut cp_cmd = Command::new("cp");
        cp_cmd.args(["-a", GOLDEN_PNPM_ACTION_CACHE_DIR, iter_action_cache.as_str()]);
        match run_with_timeout(cp_cmd, Duration::from_secs(AUX_TIMEOUT_SECS)) {
            Ok(_) => {}
            Err(RunError::ReaderPanicked(msg)) => {
                let _ = fs::remove_dir_all(iter_action_cache.as_path());
                return Err((-32000, msg));
            }
            Err(err) => {
                let _ = fs::remove_dir_all(iter_action_cache.as_path());
                return Ok(json!({
                    "outcome": "unknown",
                    "error": format!("seed action cache: {}", err.into_message())
                }));
            }
        }
    } else {
        let _ = fs::create_dir_all(iter_action_cache.as_path());
    }

    let mut cmd = Command::new("node");
    cmd.args([GOLDEN_SCRIPT_PATH, "/usr/local/bin/bsmr"])
        .env("BSMR_HTTP_CACHE_DIR", GOLDEN_HTTP_CACHE_DIR)
        .env("BSMR_LOCAL_CACHE_DIR", iter_action_cache.as_str())
        .env("XDG_CACHE_HOME", GOLDEN_XDG_CACHE_DIR)
        .env("RUSTUP_HOME", "/usr/local/rustup")
        .env("CARGO_HOME", "/usr/local/cargo")
        .env("HTTPS_PROXY", OFFLINE_PROXY_URL)
        .env("HTTP_PROXY", OFFLINE_PROXY_URL)
        .env("NO_PROXY", "nativelink,localhost,127.0.0.1");

    let run_result = run_with_timeout(cmd, Duration::from_secs(GOLDEN_TIMEOUT_SECS));
    let _ = fs::remove_dir_all(iter_action_cache.as_path());

    let (exit_code, signal, stdout, stderr) = match run_result {
        Ok(res) => res,
        Err(RunError::ReaderPanicked(msg)) => return Err((-32000, msg)),
        Err(err) => return Ok(json!({ "outcome": "unknown", "error": err.into_message() })),
    };

    let steps = parse_golden_steps(&stdout, &stderr, signal);
    let panicked = detect_panic_or_crash(&stderr, signal);

    Ok(json!({
        "outcome": "ok",
        "value": {
            "exit_code": exit_code,
            "signal": signal,
            "panicked": panicked,
            "steps": steps,
            "stdout_tail": truncate_tail(&stdout, 2048),
            "stderr_tail": truncate_tail(&stderr, 2048),
        }
    }))
}

/// Dispatches one JSON-RPC request and writes its single-line response back on the connection.
fn dispatch_request(state: &AgentState, req: RpcRequest, writer: &Mutex<UnixStream>) {
    let _ = req.jsonrpc;
    let response = match req.method.as_str() {
        "health" => json!({
            "jsonrpc": "2.0",
            "id": req.id,
            "result": {
                "outcome": "ok",
                "value": {
                    "client": state.client_name,
                    "pid": std::process::id(),
                    "bsmrd_pids": find_bsmrd_pids(),
                }
            }
        }),
        "build" => match handle_build(state, req.params) {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": req.id, "result": result }),
            Err((code, message)) => {
                json!({ "jsonrpc": "2.0", "id": req.id, "error": { "code": code, "message": message } })
            }
        },
        "clean" => match handle_clean(state, req.params) {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": req.id, "result": result }),
            Err((code, message)) => {
                json!({ "jsonrpc": "2.0", "id": req.id, "error": { "code": code, "message": message } })
            }
        },
        "build_cargo" => match cargo::handle_build_cargo(state, req.params) {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": req.id, "result": result }),
            Err((code, message)) => {
                json!({ "jsonrpc": "2.0", "id": req.id, "error": { "code": code, "message": message } })
            }
        },
        "deps_cycle" => match deps::handle_deps_cycle(state) {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": req.id, "result": result }),
            Err((code, message)) => {
                json!({ "jsonrpc": "2.0", "id": req.id, "error": { "code": code, "message": message } })
            }
        },
        "deps_check" => match deps::handle_deps_check(state) {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": req.id, "result": result }),
            Err((code, message)) => {
                json!({ "jsonrpc": "2.0", "id": req.id, "error": { "code": code, "message": message } })
            }
        },
        "restart_rebuild" => match restart::handle_restart_rebuild(state) {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": req.id, "result": result }),
            Err((code, message)) => {
                json!({ "jsonrpc": "2.0", "id": req.id, "error": { "code": code, "message": message } })
            }
        },
        "fresh_go" => match fresh_go::handle_fresh_go(state) {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": req.id, "result": result }),
            Err((code, message)) => {
                json!({ "jsonrpc": "2.0", "id": req.id, "error": { "code": code, "message": message } })
            }
        },
        "sigkill_daemon" => json!({
            "jsonrpc": "2.0",
            "id": req.id,
            "result": handle_sigkill_daemon(state),
        }),
        "sigkill_mid_build" => match handle_sigkill_mid_build(state, req.params) {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": req.id, "result": result }),
            Err((code, message)) => {
                json!({ "jsonrpc": "2.0", "id": req.id, "error": { "code": code, "message": message } })
            }
        },
        "run_golden" => match handle_run_golden(state) {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": req.id, "result": result }),
            Err((code, message)) => {
                json!({ "jsonrpc": "2.0", "id": req.id, "error": { "code": code, "message": message } })
            }
        },
        other => json!({
            "jsonrpc": "2.0",
            "id": req.id,
            "error": { "code": -32601, "message": format!("unknown method `{other}`") },
        }),
    };

    if let Ok(mut line) = serde_json::to_string(&response) {
        line.push('\n');
        let mut stream = writer.lock().unwrap_or_else(|e| e.into_inner());
        let _ = stream.write_all(line.as_bytes());
        let _ = stream.flush();
    }
}

/// Serves one connected driver Unix socket, spawning each request concurrently.
fn serve_connection(state: Arc<AgentState>, stream: UnixStream) {
    let Ok(write_stream) = stream.try_clone() else {
        return;
    };
    let writer = Arc::new(Mutex::new(write_stream));
    let reader = BufReader::new(stream);
    for line in reader.lines() {
        let Ok(line) = line else {
            break;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: RpcRequest = match serde_json::from_str(trimmed) {
            Ok(req) => req,
            Err(e) => {
                let err_resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("parse error: {e}") },
                });
                if let Ok(mut out) = serde_json::to_string(&err_resp) {
                    out.push('\n');
                    let mut w = writer.lock().unwrap_or_else(|e| e.into_inner());
                    let _ = w.write_all(out.as_bytes());
                    let _ = w.flush();
                }
                continue;
            }
        };
        let state_clone = Arc::clone(&state);
        let writer_clone = Arc::clone(&writer);
        thread::spawn(move || {
            dispatch_request(&state_clone, req, &writer_clone);
        });
    }
}

fn main() {
    install_signal_handlers();

    let client_name = env::var("CLIENT_NAME")
        .or_else(|_| env::var("HOSTNAME"))
        .unwrap_or_else(|_| "client".to_owned());
    let home_dir = PathBuf::from(env::var("HOME").unwrap_or_else(|_| "/var/lib/bsmr-client".to_owned()));
    let local_cache_dir = PathBuf::from(
        env::var("BSMR_LOCAL_CACHE_DIR")
            .unwrap_or_else(|_| home_dir.join("local-cache").to_string_lossy().into_owned()),
    );
    let _ = fs::create_dir_all(&local_cache_dir);

    let sock_dir = Path::new("/clients");
    let _ = fs::create_dir_all(sock_dir);
    let sock_path = sock_dir.join(format!("{client_name}.sock"));
    let _ = fs::remove_file(&sock_path);

    let listener = UnixListener::bind(&sock_path)
        .unwrap_or_else(|e| panic!("failed binding {}: {e}", sock_path.display()));
    listener
        .set_nonblocking(true)
        .expect("failed setting listener non-blocking");

    eprintln!(
        "[bsmr-client-agent:{client_name}] listening on {}",
        sock_path.display()
    );

    let state = Arc::new(AgentState {
        client_name,
        local_cache_dir,
        home_dir,
        workspace_lock: Mutex::new(()),
        cargo_lock: Mutex::new(()),
        deps_lock: Mutex::new(()),
        golden_lock: Mutex::new(()),
        proxy_child: Mutex::new(None),
        registry_proxy: Mutex::new(None),
        build_in_flight: AtomicBool::new(false),
        daemon_killed_during_build: AtomicBool::new(false),
        cargo_build_in_flight: AtomicBool::new(false),
        cargo_daemon_killed: AtomicBool::new(false),
        report_seq: AtomicU64::new(0),
        golden_seq: AtomicU64::new(0),
        deps_seq: AtomicU64::new(0),
        fresh_go_seq: AtomicU64::new(0),
    });

    if let Err(err) = ensure_offline_proxy(&state) {
        eprintln!("[bsmr-client-agent] warning: offline proxy startup failed: {err}");
    }

    while !SHUTDOWN.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let state_clone = Arc::clone(&state);
                thread::spawn(move || serve_connection(state_clone, stream));
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(50));
            }
            Err(e) => {
                eprintln!("[bsmr-client-agent] accept error: {e}");
                thread::sleep(Duration::from_millis(100));
            }
        }
    }

    for slot in [&state.proxy_child, &state.registry_proxy] {
        if let Some(mut child) = slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    let _ = fs::remove_file(&sock_path);
}
