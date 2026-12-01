//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Concurrent state machine driver exercising Bessemer and NativeLink under fault injection.

mod assertions;
mod cargo;
mod deps;
mod fresh_go;
mod restart;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use hegel::generators as gs;
use hegel::stateful::machine;
use hegel::TestCase;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const WORKSPACE_DIR: &str = "/workspace/project";
const COMMITS: &[&str] = &["v0", "v1", "v2", "v3"];
const ALL_TARGETS: &[&str] = &[
    "//rust:app",
    "//go:app",
    "//genrule:stage1",
    "//genrule:stage2",
    "//genrule:stage3",
];
const REMOTE_ONLY_TARGETS: &[&str] = &["//rust:app", "//go:app", "//genrule:stage1"];
const MAX_IN_FLIGHT_PER_CLIENT: usize = 8;
const RULE_BUILD_WAIT: Duration = Duration::from_secs(30);
const RULE_SHORT_WAIT: Duration = Duration::from_secs(5);
const GOLDEN_CALL_WAIT: Duration = Duration::from_secs(210);
const EVENTUALLY_DEADLINE: Duration = Duration::from_secs(240);

/// Reference digest and size computed by a local-only build of a commit and target.
#[derive(Clone, Debug)]
struct ExpectedArtifact {
    sha256: String,
    size: u64,
}

/// Operation metadata tracked from submission until its response arrives or the client restarts.
#[derive(Clone, Debug)]
enum OpMeta {
    Build {
        client: String,
        commit: String,
        targets: Vec<String>,
        mode: String,
        clean_before: bool,
        wipe_local_cache: bool,
        overlapped_same_commit: bool,
        was_post_kill_verify: bool,
    },
    Clean,
    SigkillDaemon {
        client: String,
    },
    Golden {
        client: String,
    },
    CargoBuild {
        client: String,
    },
    DepsCycle {
        client: String,
    },
    Health,
}

/// One client response outcome decoded from the JSON-RPC 2.0 `result` envelope.
#[derive(Clone, Debug)]
enum ClientOutcome {
    Ok(Value),
    Failed(Value),
    Unknown(String),
}

/// Synchronization handle for a caller waiting briefly on an in-flight RPC.
struct WaitSlot {
    done: Mutex<Option<Option<ClientOutcome>>>,
    cv: Condvar,
}

impl WaitSlot {
    fn new() -> Self {
        Self {
            done: Mutex::new(None),
            cv: Condvar::new(),
        }
    }

    fn resolve(&self, val: Option<ClientOutcome>) {
        let mut guard = self.done.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(val);
        self.cv.notify_all();
    }

    fn wait_timeout(&self, timeout: Duration) -> Option<Option<ClientOutcome>> {
        let mut guard = self.done.lock().unwrap_or_else(|e| e.into_inner());
        let start = Instant::now();
        while guard.is_none() {
            let Some(rem) = timeout.checked_sub(start.elapsed()) else {
                return None;
            };
            let (next, res) = self
                .cv
                .wait_timeout(guard, rem)
                .unwrap_or_else(|e| e.into_inner());
            guard = next;
            if res.timed_out() && guard.is_none() {
                return None;
            }
        }
        guard.clone()
    }
}

/// Shared model judging all responses asynchronously as they arrive on client reader threads.
struct Model {
    references: HashMap<(String, String), ExpectedArtifact>,
    baseline_golden_steps: Mutex<BTreeSet<String>>,
    active_ops: Mutex<HashMap<u64, OpMeta>>,
    pending_post_kill: Mutex<HashMap<String, String>>,
    last_kill_at: Mutex<HashMap<String, Instant>>,
    deps_baseline: OnceLock<Value>,
    workload_active: AtomicBool,
}

impl Model {
    fn new(references: HashMap<(String, String), ExpectedArtifact>) -> Self {
        Self {
            references,
            baseline_golden_steps: Mutex::new(BTreeSet::new()),
            active_ops: Mutex::new(HashMap::new()),
            pending_post_kill: Mutex::new(HashMap::new()),
            last_kill_at: Mutex::new(HashMap::new()),
            deps_baseline: OnceLock::new(),
            workload_active: AtomicBool::new(false),
        }
    }

    fn set_baseline_golden_steps(&self, steps: BTreeSet<String>) {
        let mut guard = self
            .baseline_golden_steps
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *guard = steps;
    }

    fn get_baseline_golden_steps(&self) -> BTreeSet<String> {
        self.baseline_golden_steps
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Registers an operation before dispatch and marks overlapping builds of the same commit.
    fn record_sent(&self, op_id: u64, mut meta: OpMeta) {
        let mut ops = self.active_ops.lock().unwrap_or_else(|e| e.into_inner());
        if let OpMeta::Build {
            ref client,
            ref commit,
            ref mut overlapped_same_commit,
            ..
        } = meta
        {
            let mut found_overlap = false;
            for existing in ops.values_mut() {
                if let OpMeta::Build {
                    client: other_client,
                    commit: other_commit,
                    overlapped_same_commit: other_overlap,
                    ..
                } = existing
                {
                    if other_client != client && other_commit == commit {
                        *other_overlap = true;
                        found_overlap = true;
                    }
                }
            }
            if found_overlap {
                *overlapped_same_commit = true;
            }
        }
        ops.insert(op_id, meta);
    }

    /// Removes an unsent operation when a client is disconnected or at its concurrency cap.
    fn record_not_sent(&self, op_id: u64) {
        let mut ops = self.active_ops.lock().unwrap_or_else(|e| e.into_inner());
        ops.remove(&op_id);
    }

    /// Checks whether a client currently has an active build in flight.
    fn client_has_in_flight_build(&self, client: &str) -> Option<String> {
        let ops = self.active_ops.lock().unwrap_or_else(|e| e.into_inner());
        for meta in ops.values() {
            if let OpMeta::Build {
                client: c, commit, ..
            } = meta
            {
                if c == client {
                    return Some(commit.clone());
                }
            }
        }
        None
    }

    /// Judges one completed RPC outcome against the 6 correctness, cache, crash, concurrency, and fault properties.
    fn complete(&self, op_id: u64, outcome: ClientOutcome) {
        let meta = {
            let mut ops = self.active_ops.lock().unwrap_or_else(|e| e.into_inner());
            ops.remove(&op_id)
        };
        let Some(meta) = meta else {
            return;
        };
        if !self.workload_active.load(Ordering::Acquire) {
            return;
        }

        match meta {
            OpMeta::Build {
                client,
                commit,
                targets,
                mode,
                clean_before,
                wipe_local_cache,
                overlapped_same_commit,
                was_post_kill_verify,
            } => {
                self.judge_build(
                    &client,
                    &commit,
                    &targets,
                    &mode,
                    clean_before,
                    wipe_local_cache,
                    overlapped_same_commit,
                    was_post_kill_verify,
                    outcome,
                );
            }
            OpMeta::SigkillDaemon { client } => {
                if let ClientOutcome::Ok(val) = outcome {
                    let during = val
                        .get("during_build")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if during {
                        harness_sometimes!(
                            true,
                            "bsmr daemon is SIGKILLed mid-build",
                            &json!({ "client": client, "result": val })
                        );
                        let commit = val
                            .get("commit")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned)
                            .or_else(|| self.client_has_in_flight_build(&client));
                        if let Some(commit) = commit {
                            let mut pending = self
                                .pending_post_kill
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            pending.insert(client, commit);
                        }
                    }
                }
            }
            OpMeta::Golden { client } => {
                self.judge_golden(&client, outcome);
            }
            OpMeta::CargoBuild { client } => {
                cargo::judge(&self.references, &client, &outcome, false);
            }
            OpMeta::DepsCycle { client } => {
                let baseline = self.deps_baseline.get().expect("dependency baseline is set before the workload");
                deps::judge_cycle(baseline, &client, &outcome);
            }
            OpMeta::Clean | OpMeta::Health => {}
        }
    }

    /// Evaluates Property 7 on one completed `test/golden/run.ts` iteration under faults.
    fn judge_golden(&self, client: &str, outcome: ClientOutcome) {
        let baseline = self.get_baseline_golden_steps();
        if baseline.is_empty() {
            return;
        }
        match outcome {
            ClientOutcome::Ok(val) => {
                let top_panicked = val
                    .get("panicked")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let top_signal = val.get("signal").and_then(Value::as_i64);
                let steps = val
                    .get("steps")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();

                if steps.is_empty() {
                    harness_always!(
                        !top_panicked && top_signal.is_none(),
                        "failed golden-path step under faults exits without panic or crash signal",
                        &json!({ "client": client, "val": val })
                    );
                    return;
                }

                let mut seen_baseline = 0usize;
                let mut passed_baseline = 0usize;
                for step in &steps {
                    let name = step.get("name").and_then(Value::as_str).unwrap_or("");
                    if !baseline.contains(name) {
                        continue;
                    }
                    seen_baseline += 1;
                    let ok = step.get("ok").and_then(Value::as_bool).unwrap_or(false);
                    let seconds = step.get("seconds").and_then(Value::as_f64).unwrap_or(0.0);
                    if ok {
                        passed_baseline += 1;
                        harness_sometimes!(
                            true,
                            "a baseline-passing golden-path step succeeds under faults",
                            &json!({ "client": client, "step": name, "seconds": seconds })
                        );
                    } else {
                        let wrong_output = step
                            .get("wrong_output")
                            .and_then(Value::as_bool)
                            .unwrap_or(true);
                        let panicked = step
                            .get("panicked")
                            .and_then(Value::as_bool)
                            .unwrap_or(true)
                            || top_panicked;
                        let has_clear_error = step
                            .get("has_clear_error")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let error = step.get("error").and_then(Value::as_str).unwrap_or("");

                        harness_always!(
                            !wrong_output,
                            "golden-path step never produces wrong outputs under faults",
                            &json!({ "client": client, "step": name, "error": error })
                        );
                        harness_always!(
                            !panicked,
                            "failed golden-path step under faults exits without panic or crash signal",
                            &json!({ "client": client, "step": name, "error": error })
                        );
                        harness_always!(
                            has_clear_error,
                            "failed golden-path step under faults reports a clear error message",
                            &json!({ "client": client, "step": name })
                        );
                        harness_sometimes!(
                            true,
                            "a baseline-passing golden-path step fails cleanly under faults",
                            &json!({ "client": client, "step": name })
                        );
                    }
                }

                if seen_baseline == baseline.len() && passed_baseline == baseline.len() {
                    harness_sometimes!(
                        true,
                        "a full golden-path iteration passes all baseline steps under faults",
                        &json!({ "client": client, "passed": passed_baseline })
                    );
                }
            }
            ClientOutcome::Failed(val) => {
                let panicked = val
                    .get("panicked")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let signal = val.get("signal").and_then(Value::as_i64);
                let stderr = val.get("stderr").and_then(Value::as_str).unwrap_or("");
                harness_always!(
                    !panicked && signal.is_none(),
                    "failed golden-path step under faults exits without panic or crash signal",
                    &json!({ "client": client, "signal": signal, "stderr": stderr })
                );
            }
            ClientOutcome::Unknown(_err) => {
                // Timeouts / container pauses are allowed under faults.
            }
        }
    }

    /// Evaluates Properties 1, 2, 3, 4, and 6 on a build outcome.
    #[allow(clippy::too_many_arguments)]
    fn judge_build(
        &self,
        client: &str,
        commit: &str,
        targets: &[String],
        mode: &str,
        clean_before: bool,
        wipe_local_cache: bool,
        overlapped_same_commit: bool,
        was_post_kill_verify: bool,
        outcome: ClientOutcome,
    ) {
        match outcome {
            ClientOutcome::Ok(val) => {
                let remote_cache_hits = val
                    .get("remote_cache_hits")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let remote_executions = val
                    .get("remote_executions")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let local_executions = val
                    .get("local_executions")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let git_dirty = val
                    .get("git_dirty")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(ToOwned::to_owned)
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();

                harness_always!(
                    git_dirty.is_empty(),
                    "bsmr build leaves project working tree clean",
                    &json!({ "client": client, "commit": commit, "dirty": git_dirty })
                );

                let Some(outputs) = val.get("outputs").and_then(Value::as_object) else {
                    harness_always!(
                        false,
                        "successful build outputs match reference local build bytes",
                        &json!({ "client": client, "commit": commit, "reason": "missing outputs map", "val": val })
                    );
                    return;
                };

                let report_error = val.get("report_error").and_then(Value::as_str);
                let mut all_match_reference = outputs.len() >= targets.len() && !outputs.is_empty();
                let mut all_match_declared = true;

                if outputs.len() < targets.len() {
                    harness_always!(
                        false,
                        "successful build outputs match reference local build bytes",
                        &json!({
                            "client": client,
                            "commit": commit,
                            "reason": "fewer outputs than requested targets",
                            "requested_targets": targets,
                            "output_keys": outputs.keys().collect::<Vec<_>>(),
                        })
                    );
                }

                for (raw_target, art_val) in outputs {
                    let norm_target = normalize_target(raw_target);
                    let actual_sha256 = art_val
                        .get("actual_sha256")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let actual_size = art_val
                        .get("actual_size")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    let declared_digest = art_val.get("declared_digest").and_then(Value::as_str);

                    let expected = self
                        .references
                        .get(&(commit.to_owned(), norm_target.clone()));
                    let matches_ref = expected
                        .is_some_and(|exp| actual_sha256 == exp.sha256 && actual_size == exp.size);
                    if !matches_ref {
                        all_match_reference = false;
                    }
                    harness_always!(
                        matches_ref,
                        "successful build outputs match reference local build bytes",
                        &json!({
                            "client": client,
                            "commit": commit,
                            "target": norm_target,
                            "mode": mode,
                            "remote_cache_hits": remote_cache_hits,
                            "expected_sha256": expected.map(|e| e.sha256.as_str()),
                            "expected_size": expected.map(|e| e.size),
                            "actual_sha256": actual_sha256,
                            "actual_size": actual_size,
                        })
                    );

                    // Every built target must appear in --build-report with a matching declared digest.
                    let actual_digest = format!("{actual_sha256}:{actual_size}");
                    let matches_decl = declared_digest == Some(actual_digest.as_str());
                    if !matches_decl {
                        all_match_declared = false;
                        all_match_reference = false;
                    }
                    harness_always!(
                        matches_decl,
                        "materialized output bytes match action declared output digest",
                        &json!({
                            "client": client,
                            "commit": commit,
                            "target": norm_target,
                            "declared_digest": declared_digest,
                            "actual_digest": actual_digest,
                            "report_error": report_error,
                            "remote_cache_hits": remote_cache_hits,
                        })
                    );
                }

                // Property 2: remote cache hit integrity.
                if remote_cache_hits > 0 {
                    harness_sometimes!(
                        true,
                        "a build hits the NativeLink remote action cache",
                        &json!({
                            "client": client,
                            "commit": commit,
                            "remote_cache_hits": remote_cache_hits,
                            "wipe_local_cache": wipe_local_cache,
                        })
                    );
                    harness_always!(
                        all_match_reference && all_match_declared,
                        "remote cache hit yields bytes matching declared output digest",
                        &json!({
                            "client": client,
                            "commit": commit,
                            "mode": mode,
                            "remote_cache_hits": remote_cache_hits,
                            "outputs": outputs,
                        })
                    );
                }

                if remote_executions > 0 {
                    harness_sometimes!(
                        true,
                        "a build executes actions remotely on NativeLink",
                        &json!({ "client": client, "commit": commit, "remote_executions": remote_executions })
                    );
                }

                if local_executions > 0 && (mode == "local_only" || mode == "write_cache" || mode == "default")
                {
                    harness_sometimes!(
                        true,
                        "a build executes locally and uploads to NativeLink",
                        &json!({
                            "client": client,
                            "commit": commit,
                            "mode": mode,
                            "local_executions": local_executions,
                        })
                    );
                }

                // Property 4: concurrent clients writing/reading the same action keys.
                if overlapped_same_commit {
                    harness_sometimes!(
                        true,
                        "concurrent clients build the same commit simultaneously",
                        &json!({ "client": client, "commit": commit, "mode": mode })
                    );
                    harness_always!(
                        all_match_reference,
                        "concurrent clients building same commit never corrupt outputs",
                        &json!({ "client": client, "commit": commit, "mode": mode, "outputs": outputs })
                    );
                }

                // Property 3: rebuild after mid-build daemon SIGKILL without clean.
                if was_post_kill_verify && !clean_before {
                    harness_always!(
                        all_match_reference,
                        "rebuild after mid-build daemon SIGKILL produces correct outputs",
                        &json!({ "client": client, "commit": commit, "outputs": outputs })
                    );
                    harness_sometimes!(
                        all_match_reference,
                        "a client rebuilds cleanly after mid-build daemon SIGKILL",
                        &json!({ "client": client, "commit": commit })
                    );
                    let mut pending = self
                        .pending_post_kill
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    pending.remove(client);
                }
            }
            ClientOutcome::Failed(val) => {
                let killed_during = val
                    .get("daemon_killed_during_build")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let panicked = val
                    .get("panicked")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let signal = val.get("signal").and_then(Value::as_i64);
                let stderr = val.get("stderr").and_then(Value::as_str).unwrap_or("");

                if killed_during {
                    let mut pending = self
                        .pending_post_kill
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    pending.insert(client.to_owned(), commit.to_owned());
                } else {
                    // Property 6: network/server faults must fail cleanly with a clear error.
                    harness_always!(
                        !panicked && signal.is_none(),
                        "failed build under faults exits without panic or crash signal",
                        &json!({
                            "client": client,
                            "commit": commit,
                            "targets": targets,
                            "mode": mode,
                            "signal": signal,
                            "stderr": stderr,
                        })
                    );
                    harness_always!(
                        !stderr.trim().is_empty(),
                        "failed build under faults reports a clear error message",
                        &json!({
                            "client": client,
                            "commit": commit,
                            "targets": targets,
                            "mode": mode,
                            "exit_code": val.get("exit_code"),
                        })
                    );
                    harness_sometimes!(
                        true,
                        "a build fails cleanly with an error during faults",
                        &json!({
                            "client": client,
                            "commit": commit,
                            "mode": mode,
                            "exit_code": val.get("exit_code"),
                        })
                    );
                }
            }
            ClientOutcome::Unknown(_err) => {
                // Unknown outcomes (timeouts / interrupted reads) are allowed under faults.
            }
        }
    }

    /// Handles a client container restart detected via Unix socket EOF.
    fn client_lost(&self, client: &str, lost_ids: Vec<u64>) {
        let mut ops = self.active_ops.lock().unwrap_or_else(|e| e.into_inner());
        for id in lost_ids {
            ops.remove(&id);
        }
        if self.workload_active.load(Ordering::Acquire) {
            eprintln!("[driver] client `{client}` connection closed (container restarted)");
        }
    }
}

/// Active connection state for one client container's Unix socket.
struct ClientConn {
    generation: u64,
    tx: mpsc::Sender<String>,
    outstanding: Arc<Mutex<HashMap<u64, Arc<WaitSlot>>>>,
}

/// Manages persistent JSON-RPC 2.0 connections to all client containers over `/clients`.
struct ClientPool {
    clients: Vec<String>,
    conns: Mutex<HashMap<String, Arc<ClientConn>>>,
    next_id: AtomicU64,
    next_gen: AtomicU64,
    model: Arc<Model>,
}

enum CallResult {
    NotSent,
    Pending,
    Lost,
    Done(ClientOutcome),
}

impl ClientPool {
    fn new(clients: Vec<String>, model: Arc<Model>) -> Arc<Self> {
        Arc::new(Self {
            clients,
            conns: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            next_gen: AtomicU64::new(1),
            model,
        })
    }

    fn get_or_connect(self: &Arc<Self>, client: &str) -> Option<Arc<ClientConn>> {
        {
            let guard = self.conns.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(conn) = guard.get(client) {
                return Some(Arc::clone(conn));
            }
        }

        let sock_path = format!("/clients/{client}.sock");
        let stream = UnixStream::connect(&sock_path).ok()?;
        let write_stream = stream.try_clone().ok()?;
        let generation = self.next_gen.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::channel::<String>();
        let outstanding: Arc<Mutex<HashMap<u64, Arc<WaitSlot>>>> =
            Arc::new(Mutex::new(HashMap::new()));

        let conn = Arc::new(ClientConn {
            generation,
            tx,
            outstanding: Arc::clone(&outstanding),
        });

        {
            let mut guard = self.conns.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = guard.get(client) {
                return Some(Arc::clone(existing));
            }
            guard.insert(client.to_owned(), Arc::clone(&conn));
        }

        // Writer thread so a paused client only blocks its own socket writes.
        thread::spawn(move || {
            let mut w = write_stream;
            while let Ok(line) = rx.recv() {
                if w.write_all(line.as_bytes()).is_err() || w.flush().is_err() {
                    break;
                }
            }
        });

        // Reader thread delivers outcomes to both the model and waiting callers.
        let pool = Arc::clone(self);
        let client_owned = client.to_owned();
        thread::spawn(move || {
            let reader = BufReader::new(stream);
            for line in reader.lines() {
                let Ok(line) = line else {
                    break;
                };
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                let Some(id) = val.get("id").and_then(Value::as_u64) else {
                    continue;
                };
                if let Some(err) = val.get("error") {
                    harness_unreachable!(
                        "client agent returned a JSON-RPC protocol error",
                        &json!({ "client": client_owned, "id": id, "error": err })
                    );
                    let slot = outstanding
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&id);
                    pool.model.record_not_sent(id);
                    if let Some(s) = slot {
                        s.resolve(None);
                    }
                    continue;
                }
                let outcome = parse_outcome(val.get("result"));
                pool.model.complete(id, outcome.clone());
                let slot = outstanding
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id);
                if let Some(s) = slot {
                    s.resolve(Some(outcome));
                }
            }

            {
                let mut guard = pool.conns.lock().unwrap_or_else(|e| e.into_inner());
                if guard.get(&client_owned).is_some_and(|c| c.generation == generation) {
                    guard.remove(&client_owned);
                }
            }
            let lost: Vec<(u64, Arc<WaitSlot>)> = outstanding
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .drain()
                .collect();
            let lost_ids: Vec<u64> = lost.iter().map(|(id, _)| *id).collect();
            pool.model.client_lost(&client_owned, lost_ids);
            for (_, slot) in lost {
                slot.resolve(None);
            }
        });

        Some(conn)
    }

    fn call(
        self: &Arc<Self>,
        client: &str,
        method: &str,
        params: Value,
        meta: OpMeta,
        wait: Duration,
    ) -> CallResult {
        let Some(conn) = self.get_or_connect(client) else {
            return CallResult::NotSent;
        };
        let op_id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let slot = Arc::new(WaitSlot::new());
        {
            let mut out = conn.outstanding.lock().unwrap_or_else(|e| e.into_inner());
            if out.len() >= MAX_IN_FLIGHT_PER_CLIENT {
                return CallResult::NotSent;
            }
            self.model.record_sent(op_id, meta);
            out.insert(op_id, Arc::clone(&slot));
        }

        let mut req_line = serde_json::to_string(&json!({
            "jsonrpc": "2.0",
            "id": op_id,
            "method": method,
            "params": params,
        }))
        .expect("serialize request");
        req_line.push('\n');

        if conn.tx.send(req_line).is_err() {
            conn.outstanding
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&op_id);
            self.model.record_not_sent(op_id);
            return CallResult::Lost;
        }

        match slot.wait_timeout(wait) {
            Some(Some(outcome)) => CallResult::Done(outcome),
            Some(None) => CallResult::Lost,
            None => CallResult::Pending,
        }
    }

    fn outstanding_counts(&self) -> BTreeMap<String, usize> {
        let guard = self.conns.lock().unwrap_or_else(|e| e.into_inner());
        let mut counts = BTreeMap::new();
        for name in &self.clients {
            let n = guard
                .get(name)
                .map(|c| c.outstanding.lock().unwrap_or_else(|e| e.into_inner()).len())
                .unwrap_or(0);
            counts.insert(name.clone(), n);
        }
        counts
    }
}

/// Decodes a JSON-RPC result object into an `ok`, `failed`, or `unknown` outcome.
fn parse_outcome(result: Option<&Value>) -> ClientOutcome {
    let Some(res) = result else {
        return ClientOutcome::Unknown("missing result field".to_owned());
    };
    match res.get("outcome").and_then(Value::as_str) {
        Some("ok") => ClientOutcome::Ok(res.get("value").cloned().unwrap_or(Value::Null)),
        Some("failed") => ClientOutcome::Failed(res.get("value").cloned().unwrap_or(Value::Null)),
        _ => ClientOutcome::Unknown(
            res.get("error")
                .and_then(Value::as_str)
                .unwrap_or("unknown client error")
                .to_owned(),
        ),
    }
}

/// Normalizes `root//pkg:name` labels to `//pkg:name` for consistent reference lookup.
fn normalize_target(label: &str) -> String {
    if let Some(stripped) = label.strip_prefix("root//") {
        format!("//{stripped}")
    } else {
        label.to_owned()
    }
}

/// Checks NativeLink's HTTP health endpoint without external HTTP client dependencies.
fn check_nativelink_health(health_url: &str) -> Result<(), String> {
    let stripped = health_url
        .strip_prefix("http://")
        .unwrap_or(health_url);
    let (host_port, path) = match stripped.find('/') {
        Some(idx) => (&stripped[..idx], &stripped[idx..]),
        None => (stripped, "/status"),
    };
    let mut stream = TcpStream::connect(host_port).map_err(|e| format!("connect {host_port}: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
    let req = format!("GET {path} HTTP/1.1\r\nHost: {host_port}\r\nConnection: close\r\n\r\n");
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("write health request: {e}"))?;
    let mut buf = [0u8; 256];
    let n = stream
        .read(&mut buf)
        .map_err(|e| format!("read health response: {e}"))?;
    let resp = String::from_utf8_lossy(&buf[..n]);
    if resp.starts_with("HTTP/1.1 200") || resp.starts_with("HTTP/1.0 200") {
        Ok(())
    } else {
        Err(format!("unexpected health response: {}", resp.lines().next().unwrap_or("")))
    }
}

/// Computes SHA-256 and byte length for a local file on disk.
fn hash_file(path: &Path) -> Result<ExpectedArtifact, String> {
    let bytes = fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let size = bytes.len() as u64;
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(ExpectedArtifact { sha256: hex, size })
}

/// Computes reference local-only build outputs on the driver for every fixture commit before setup completes.
fn compute_reference_outputs() -> HashMap<(String, String), ExpectedArtifact> {
    let mut refs = HashMap::new();
    for commit in COMMITS {
        let co = Command::new("git")
            .current_dir(WORKSPACE_DIR)
            .args(["checkout", "--force", "--quiet", commit])
            .status()
            .expect("git checkout reference commit");
        assert!(co.success(), "git checkout {commit} failed");

        let output = Command::new("bsmr")
            .current_dir(WORKSPACE_DIR)
            .arg("build")
            .args(ALL_TARGETS)
            .args([
                "--local-only",
                "--no-remote-cache",
                "--show-output=json",
                "--console",
                "simple",
            ])
            .output()
            .expect("run reference local bsmr build");
        assert!(
            output.status.success(),
            "reference local build for {commit} failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let map: BTreeMap<String, String> = serde_json::from_slice(&output.stdout).unwrap_or_else(|e| {
            panic!(
                "parse reference --show-output=json for {commit}: {e}\nstdout={}",
                String::from_utf8_lossy(&output.stdout)
            )
        });
        for (raw_target, path_str) in map {
            let norm = normalize_target(&raw_target);
            let artifact = hash_file(&PathBuf::from(&path_str))
                .unwrap_or_else(|e| panic!("hash reference output {path_str}: {e}"));
            refs.insert(((*commit).to_owned(), norm), artifact);
        }
    }

    // Verify clean local rebuild determinism on v0 before snapshotting.
    let _ = Command::new("bsmr")
        .current_dir(WORKSPACE_DIR)
        .arg("clean")
        .status();
    let _ = Command::new("git")
        .current_dir(WORKSPACE_DIR)
        .args(["checkout", "--force", "--quiet", "v0"])
        .status();
    let check_out = Command::new("bsmr")
        .current_dir(WORKSPACE_DIR)
        .arg("build")
        .args(ALL_TARGETS)
        .args([
            "--local-only",
            "--no-remote-cache",
            "--show-output=json",
            "--console",
            "simple",
        ])
        .output()
        .expect("run reference determinism verification build");
    assert!(
        check_out.status.success(),
        "reference determinism build failed:\n{}",
        String::from_utf8_lossy(&check_out.stderr)
    );
    let check_map: BTreeMap<String, String> =
        serde_json::from_slice(&check_out.stdout).expect("parse determinism outputs");
    for (raw_target, path_str) in check_map {
        let norm = normalize_target(&raw_target);
        let art = hash_file(&PathBuf::from(&path_str)).expect("hash determinism output");
        let expected = refs
            .get(&("v0".to_owned(), norm.clone()))
            .expect("missing reference target");
        assert_eq!(
            art.sha256, expected.sha256,
            "non-deterministic local build for target {norm}: {} != {}",
            art.sha256, expected.sha256
        );
    }

    // Stop the driver's own bsmrd daemon before signaling setup completion.
    let _ = Command::new("bsmr")
        .current_dir(WORKSPACE_DIR)
        .arg("kill")
        .status();

    refs.extend(cargo::reference_outputs());

    eprintln!(
        "[driver] computed and verified {} deterministic reference outputs across {} commits",
        refs.len(),
        COMMITS.len()
    );
    refs
}

/// Concurrent Hegel state machine driving all Bessemer client containers against NativeLink.
struct BsmrWorkload {
    pool: Arc<ClientPool>,
    model: Arc<Model>,
    health_url: String,
    started_at: Instant,
    disable_eventually: bool,
    eventually_after_secs: Option<u64>,
    eventually_started: Arc<AtomicBool>,
}

impl BsmrWorkload {
    fn run_eventually(&self) {
        if self.eventually_started.swap(true, Ordering::SeqCst) {
            return;
        }
        eprintln!("[driver] eventually: stopping faults and verifying liveness");

        assertions::stop_faults();

        let deadline = Instant::now() + EVENTUALLY_DEADLINE;
        let mut nativelink_ok = false;
        let mut clients_ok = false;

        while Instant::now() < deadline {
            nativelink_ok = check_nativelink_health(&self.health_url).is_ok();
            let outstanding = self.pool.outstanding_counts();
            let all_drained = outstanding.values().all(|&n| n == 0);
            let mut all_healthy = true;
            for client in &self.pool.clients {
                let res = self.pool.call(
                    client,
                    "health",
                    json!({}),
                    OpMeta::Health,
                    Duration::from_secs(5),
                );
                if !matches!(res, CallResult::Done(ClientOutcome::Ok(_))) {
                    all_healthy = false;
                }
            }
            if nativelink_ok && all_drained && all_healthy {
                clients_ok = true;
                break;
            }
            thread::sleep(Duration::from_secs(2));
        }

        eprintln!(
            "[driver] eventually: recovery check nativelink_ok={nativelink_ok} clients_ok={clients_ok}"
        );
        harness_always!(
            nativelink_ok && clients_ok,
            "system recovers once faults stop",
            &json!({
                "nativelink_ok": nativelink_ok,
                "clients_ok": clients_ok,
                "outstanding": self.pool.outstanding_counts(),
            })
        );

        if nativelink_ok && clients_ok {
            let mut all_builds_ok = true;
            let mut details = BTreeMap::new();
            for (idx, client) in self.pool.clients.iter().enumerate() {
                let clean_before = idx == 0;
                let wipe_local_cache = idx == 0;
                let commit = "v0";
                let targets: Vec<String> = ALL_TARGETS.iter().map(|s| (*s).to_owned()).collect();
                let res = self.pool.call(
                    client,
                    "build",
                    json!({
                        "commit": commit,
                        "targets": targets,
                        "mode": "default",
                        "clean_before": clean_before,
                        "wipe_local_cache": wipe_local_cache,
                    }),
                    OpMeta::Build {
                        client: client.clone(),
                        commit: commit.to_owned(),
                        targets,
                        mode: "default".to_owned(),
                        clean_before,
                        wipe_local_cache,
                        overlapped_same_commit: false,
                        was_post_kill_verify: false,
                    },
                    Duration::from_secs(90),
                );
                let ok = match res {
                    CallResult::Done(ClientOutcome::Ok(val)) => {
                        let verified = verify_outputs_against_ref(&self.model.references, commit, &val);
                        details.insert(client.clone(), json!({ "status": "ok", "verified": verified }));
                        verified
                    }
                    CallResult::Done(ClientOutcome::Failed(val)) => {
                        details.insert(client.clone(), json!({ "status": "failed", "val": val }));
                        false
                    }
                    CallResult::Done(ClientOutcome::Unknown(err)) => {
                        details.insert(client.clone(), json!({ "status": "unknown", "error": err }));
                        false
                    }
                    CallResult::Pending => {
                        details.insert(client.clone(), json!({ "status": "timeout" }));
                        false
                    }
                    CallResult::Lost => {
                        details.insert(client.clone(), json!({ "status": "lost" }));
                        false
                    }
                    CallResult::NotSent => {
                        details.insert(client.clone(), json!({ "status": "not_sent" }));
                        false
                    }
                };
                if !ok {
                    all_builds_ok = false;
                }
            }

            harness_always!(
                all_builds_ok,
                "with faults paused a build completes with correct outputs",
                &json!({ "clients": details })
            );

            // Verify every baseline golden-path step completes cleanly once faults stop.
            let baseline = self.model.get_baseline_golden_steps();
            if !baseline.is_empty() {
                let client = self.pool.clients[0].clone();
                let res = self.pool.call(
                    &client,
                    "run_golden",
                    json!({}),
                    OpMeta::Golden { client: client.clone() },
                    Duration::from_secs(240),
                );
                let (golden_ok, observed) = match res {
                    CallResult::Done(ClientOutcome::Ok(val)) => {
                        let mut map = BTreeMap::new();
                        if let Some(steps) = val.get("steps").and_then(Value::as_array) {
                            for step in steps {
                                if let Some(name) = step.get("name").and_then(Value::as_str) {
                                    let ok = step.get("ok").and_then(Value::as_bool).unwrap_or(false);
                                    map.insert(name.to_owned(), ok);
                                }
                            }
                        }
                        let all_pass = baseline
                            .iter()
                            .all(|name| map.get(name).copied().unwrap_or(false));
                        (all_pass, json!(map))
                    }
                    other => (
                        false,
                        json!({ "status": format!("{:?}", matches!(other, CallResult::Done(_))) }),
                    ),
                };
                let baseline_vec: Vec<String> = baseline.into_iter().collect();
                harness_always!(
                    golden_ok,
                    "with faults paused all baseline golden-path steps complete cleanly",
                    &json!({
                        "client": client,
                        "baseline": baseline_vec,
                        "observed": observed,
                    })
                );
            }
        }

        if nativelink_ok && clients_ok {
            cargo::check_fault_free(&self.pool, &self.model.references);
            let baseline = self.model.deps_baseline.get().expect("dependency baseline is set before the workload");
            deps::check_fault_free(&self.pool, baseline);
            restart::check_fault_free(&self.pool);
            fresh_go::check_fault_free(&self.pool);
        }

        eprintln!("[driver] eventually: ending run");
        std::process::exit(assertions::exit_code());
    }
}

/// Helper verifying every target output in a build response matches reference local bytes.
fn verify_outputs_against_ref(
    references: &HashMap<(String, String), ExpectedArtifact>,
    commit: &str,
    val: &Value,
) -> bool {
    let Some(outputs) = val.get("outputs").and_then(Value::as_object) else {
        return false;
    };
    if outputs.len() < ALL_TARGETS.len() {
        return false;
    }
    for (raw_target, art_val) in outputs {
        let norm = normalize_target(raw_target);
        let Some(expected) = references.get(&(commit.to_owned(), norm)) else {
            return false;
        };
        let sha = art_val
            .get("actual_sha256")
            .and_then(Value::as_str)
            .unwrap_or("");
        let size = art_val
            .get("actual_size")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let declared = art_val.get("declared_digest").and_then(Value::as_str);
        let actual_digest = format!("{sha}:{size}");
        if sha != expected.sha256 || size != expected.size || declared != Some(actual_digest.as_str())
        {
            return false;
        }
    }
    true
}

#[hegel::concurrent_state_machine]
impl BsmrWorkload {
    #[rule(groups = ["main"], weight = 8)]
    fn build_targets(&self, tc: TestCase) {
        if self.eventually_started.load(Ordering::Acquire) {
            return;
        }
        // If any client recently had its daemon SIGKILLed mid-build, prioritize a non-clean rebuild.
        let pending_entry = {
            let pending = self
                .model
                .pending_post_kill
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            pending
                .iter()
                .next()
                .map(|(k, v)| (k.clone(), v.clone()))
        };

        let (client, commit, clean_before, wipe_local_cache, mode, targets, was_post_kill_verify) =
            if let Some((killed_client, c)) = pending_entry {
                let targets: Vec<String> = ALL_TARGETS.iter().map(|s| (*s).to_owned()).collect();
                (
                    killed_client,
                    c,
                    false,
                    false,
                    "default".to_owned(),
                    targets,
                    true,
                )
            } else {
                let client_idx = tc.draw(
                    gs::integers::<usize>()
                        .min_value(0)
                        .max_value(self.pool.clients.len() - 1),
                );
                let client = self.pool.clients[client_idx].clone();
                let commit_idx = tc.draw(
                    gs::integers::<usize>()
                        .min_value(0)
                        .max_value(COMMITS.len() - 1),
                );
                let commit = COMMITS[commit_idx].to_owned();
                let mode_idx = tc.draw(gs::integers::<usize>().min_value(0).max_value(3));
                let mode = match mode_idx {
                    0 => "default",
                    1 => "local_only",
                    2 => "write_cache",
                    _ => "remote_only",
                }
                .to_owned();
                let targets: Vec<String> = if mode == "remote_only" {
                    REMOTE_ONLY_TARGETS.iter().map(|s| (*s).to_owned()).collect()
                } else {
                    ALL_TARGETS.iter().map(|s| (*s).to_owned()).collect()
                };
                let clean_before = tc.draw(gs::weighted_booleans(0.45));
                let wipe_local_cache = tc.draw(gs::weighted_booleans(0.60));
                (
                    client,
                    commit,
                    clean_before,
                    wipe_local_cache,
                    mode,
                    targets,
                    false,
                )
            };

        let _ = self.pool.call(
            &client,
            "build",
            json!({
                "commit": commit,
                "targets": targets,
                "mode": mode,
                "clean_before": clean_before,
                "wipe_local_cache": wipe_local_cache,
            }),
            OpMeta::Build {
                client: client.clone(),
                commit,
                targets,
                mode,
                clean_before,
                wipe_local_cache,
                overlapped_same_commit: false,
                was_post_kill_verify,
            },
            RULE_BUILD_WAIT,
        );
    }

    #[rule(groups = ["main"], weight = 4)]
    fn concurrent_same_commit_build(&self, tc: TestCase) {
        if self.eventually_started.load(Ordering::Acquire) {
            return;
        }
        let client_idx = tc.draw(
            gs::integers::<usize>()
                .min_value(0)
                .max_value(self.pool.clients.len() - 1),
        );
        let client = &self.pool.clients[client_idx];
        // Focus on v0/v1 so multiple workers frequently collide on the same action keys.
        let commit_idx = tc.draw(gs::integers::<usize>().min_value(0).max_value(1));
        let commit = COMMITS[commit_idx].to_owned();
        let force_write = tc.draw(gs::weighted_booleans(0.5));
        let mode = if force_write {
            "write_cache".to_owned()
        } else {
            "default".to_owned()
        };
        let targets: Vec<String> = ALL_TARGETS.iter().map(|s| (*s).to_owned()).collect();

        let _ = self.pool.call(
            client,
            "build",
            json!({
                "commit": commit,
                "targets": targets,
                "mode": mode,
                "clean_before": true,
                "wipe_local_cache": true,
            }),
            OpMeta::Build {
                client: client.clone(),
                commit,
                targets,
                mode,
                clean_before: true,
                wipe_local_cache: true,
                overlapped_same_commit: false,
                was_post_kill_verify: false,
            },
            RULE_BUILD_WAIT,
        );
    }

    #[rule(groups = ["main"], weight = 3)]
    fn sigkill_daemon(&self, tc: TestCase) {
        if self.eventually_started.load(Ordering::Acquire) {
            return;
        }
        let client_idx = tc.draw(
            gs::integers::<usize>()
                .min_value(0)
                .max_value(self.pool.clients.len() - 1),
        );
        let prefer_in_flight = tc.draw(gs::weighted_booleans(0.8));
        let client = if prefer_in_flight {
            self.pool
                .clients
                .iter()
                .find(|c| self.model.client_has_in_flight_build(c).is_some())
                .unwrap_or(&self.pool.clients[client_idx])
        } else {
            &self.pool.clients[client_idx]
        };

        // Pace disruptive daemon kills with a short per-client cooldown.
        {
            let mut last = self
                .model
                .last_kill_at
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(prev) = last.get(client) {
                if prev.elapsed() < Duration::from_secs(4) {
                    return;
                }
            }
            last.insert(client.clone(), Instant::now());
        }

        let targeted_mid_build = tc.draw(gs::weighted_booleans(0.7));
        if targeted_mid_build {
            let commit_idx = tc.draw(
                gs::integers::<usize>()
                    .min_value(0)
                    .max_value(COMMITS.len() - 1),
            );
            let commit = COMMITS[commit_idx];
            let delay_ms = tc.draw(gs::integers::<u64>().min_value(50).max_value(700));
            let _ = self.pool.call(
                client,
                "sigkill_mid_build",
                json!({ "commit": commit, "delay_ms": delay_ms }),
                OpMeta::SigkillDaemon {
                    client: client.clone(),
                },
                RULE_BUILD_WAIT,
            );
        } else {
            let _ = self.pool.call(
                client,
                "sigkill_daemon",
                json!({}),
                OpMeta::SigkillDaemon {
                    client: client.clone(),
                },
                RULE_SHORT_WAIT,
            );
        }
    }

    #[rule(groups = ["main"], weight = 2)]
    fn build_cargo(&self, tc: TestCase) {
        if self.eventually_started.load(Ordering::Acquire) {
            return;
        }
        let client_idx = tc.draw(
            gs::integers::<usize>()
                .min_value(0)
                .max_value(self.pool.clients.len() - 1),
        );
        let client = &self.pool.clients[client_idx];
        let clean_before = tc.draw(gs::weighted_booleans(0.3));
        let wipe_local_cache = tc.draw(gs::weighted_booleans(0.3));
        let _ = self.pool.call(
            client,
            "build_cargo",
            json!({ "clean_before": clean_before, "wipe_local_cache": wipe_local_cache }),
            OpMeta::CargoBuild {
                client: client.clone(),
            },
            RULE_BUILD_WAIT,
        );
    }

    #[rule(groups = ["main"], weight = 1)]
    fn deps_cycle(&self, tc: TestCase) {
        if self.eventually_started.load(Ordering::Acquire) {
            return;
        }
        let client_idx = tc.draw(
            gs::integers::<usize>()
                .min_value(0)
                .max_value(self.pool.clients.len() - 1),
        );
        let client = &self.pool.clients[client_idx];
        let _ = self.pool.call(
            client,
            "deps_cycle",
            json!({}),
            OpMeta::DepsCycle {
                client: client.clone(),
            },
            RULE_BUILD_WAIT,
        );
    }

    #[rule(groups = ["main"], weight = 2)]
    fn clean_client(&self, tc: TestCase) {
        if self.eventually_started.load(Ordering::Acquire) {
            return;
        }
        let client_idx = tc.draw(
            gs::integers::<usize>()
                .min_value(0)
                .max_value(self.pool.clients.len() - 1),
        );
        let client = &self.pool.clients[client_idx];
        let wipe_local_cache = tc.draw(gs::weighted_booleans(0.75));
        let kill_daemon = tc.draw(gs::weighted_booleans(0.3));

        let _ = self.pool.call(
            client,
            "clean",
            json!({
                "wipe_local_cache": wipe_local_cache,
                "kill_daemon": kill_daemon,
            }),
            OpMeta::Clean,
            RULE_SHORT_WAIT,
        );
    }

    #[rule(groups = ["main"], weight = 2)]
    fn maybe_eventually(&self, tc: TestCase) {
        if self.eventually_started.load(Ordering::Acquire) {
            return;
        }
        if let Some(after) = self.eventually_after_secs {
            if self.started_at.elapsed() >= Duration::from_secs(after) {
                self.run_eventually();
            }
            return;
        }
        if self.disable_eventually {
            return;
        }
        let fire = tc.draw(gs::weighted_booleans(0.18));
        if fire && self.started_at.elapsed() >= Duration::from_secs(18) {
            self.run_eventually();
        }
    }
}

#[hegel::main(phases = [hegel::Phase::Generate])]
fn main(tc: TestCase) {
    assertions::init();

    let clients_env = env::var("CLIENTS").unwrap_or_else(|_| "client1,client2,client3".to_owned());
    let clients: Vec<String> = clients_env
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    assert!(!clients.is_empty(), "CLIENTS must list at least one client");

    let health_url = env::var("NATIVELINK_HEALTH_URL")
        .unwrap_or_else(|_| "http://nativelink:50061/status".to_owned());
    let disable_eventually = env::var("DISABLE_EVENTUALLY").ok().as_deref() == Some("1");
    let eventually_after_secs = env::var("EVENTUALLY_AFTER_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok());

    // 1. Wait until NativeLink answers health checks.
    let mut last_nl_err = String::new();
    loop {
        match check_nativelink_health(&health_url) {
            Ok(()) => {
                eprintln!("[driver] NativeLink healthy at {health_url}");
                break;
            }
            Err(err) => {
                if err != last_nl_err {
                    eprintln!("[driver] waiting for NativeLink ({health_url}): {err}");
                    last_nl_err = err;
                }
                thread::sleep(Duration::from_millis(500));
            }
        }
    }

    // 2. Compute deterministic reference local build outputs for commits v0..v3.
    let references = compute_reference_outputs();
    let model = Arc::new(Model::new(references));
    let pool = ClientPool::new(clients.clone(), Arc::clone(&model));

    // 3. Wait until every client container answers `health`.
    let mut last_client_wait = String::new();
    loop {
        let mut missing = Vec::new();
        for client in &clients {
            let res = pool.call(
                client,
                "health",
                json!({}),
                OpMeta::Health,
                Duration::from_secs(3),
            );
            if !matches!(res, CallResult::Done(ClientOutcome::Ok(_))) {
                missing.push(client.as_str());
            }
        }
        if missing.is_empty() {
            eprintln!("[driver] all clients healthy: {clients:?}");
            break;
        }
        let msg = format!("waiting for clients: {missing:?}");
        if msg != last_client_wait {
            eprintln!("[driver] {msg}");
            last_client_wait = msg;
        }
        thread::sleep(Duration::from_millis(500));
    }

    // 4. Verify NativeLink's local worker is registered by completing one remote smoke build.
    let mut last_probe_err = String::new();
    loop {
        let res = pool.call(
            &clients[0],
            "build",
            json!({
                "commit": "v0",
                "targets": ["//genrule:stage1"],
                "mode": "remote_only",
                "clean_before": false,
                "wipe_local_cache": true,
            }),
            OpMeta::Build {
                client: clients[0].clone(),
                commit: "v0".to_owned(),
                targets: vec!["//genrule:stage1".to_owned()],
                mode: "remote_only".to_owned(),
                clean_before: false,
                wipe_local_cache: true,
                overlapped_same_commit: false,
                was_post_kill_verify: false,
            },
            Duration::from_secs(30),
        );
        match res {
            CallResult::Done(ClientOutcome::Ok(_)) => {
                eprintln!("[driver] NativeLink worker verified via remote smoke build");
                break;
            }
            other => {
                let msg = format!("waiting for NativeLink worker smoke build: {:?}", match other {
                    CallResult::Done(ClientOutcome::Failed(v)) => format!("failed: {v}"),
                    CallResult::Done(ClientOutcome::Unknown(e)) => format!("unknown: {e}"),
                    CallResult::Pending => "pending".to_owned(),
                    CallResult::Lost => "lost".to_owned(),
                    CallResult::NotSent => "not_sent".to_owned(),
                    CallResult::Done(ClientOutcome::Ok(_)) => unreachable!(),
                });
                if msg != last_probe_err {
                    eprintln!("[driver] {msg}");
                    last_probe_err = msg;
                }
                thread::sleep(Duration::from_secs(1));
            }
        }
    }

    // 4b. Establish the fault-free golden-path baseline by running test/golden/run.ts once on client1.
    let mut baseline_golden_steps = BTreeSet::new();
    let mut baseline_failed_steps = Vec::new();
    for attempt in 1..=3 {
        let res = pool.call(
            &clients[0],
            "run_golden",
            json!({}),
            OpMeta::Golden {
                client: clients[0].clone(),
            },
            Duration::from_secs(240),
        );
        if let CallResult::Done(ClientOutcome::Ok(val)) = res {
            if let Some(steps) = val.get("steps").and_then(Value::as_array) {
                baseline_golden_steps.clear();
                baseline_failed_steps.clear();
                for step in steps {
                    let Some(name) = step.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    if step.get("ok").and_then(Value::as_bool).unwrap_or(false) {
                        baseline_golden_steps.insert(name.to_owned());
                    } else {
                        let err_preview = step
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .lines()
                            .take(4)
                            .collect::<Vec<_>>()
                            .join(" | ");
                        eprintln!("[driver] golden baseline skip `{name}`: {err_preview}");
                        baseline_failed_steps.push(name.to_owned());
                    }
                }
                if !baseline_golden_steps.is_empty() {
                    break;
                }
            }
        }
        eprintln!("[driver] golden baseline attempt {attempt} did not yield passing steps; retrying");
        thread::sleep(Duration::from_secs(2));
    }
    assert!(
        !baseline_golden_steps.is_empty(),
        "golden-path baseline with faults paused produced zero passing steps"
    );
    eprintln!(
        "[driver] golden-path baseline: {} passing ({:?}), {} non-passing ({:?})",
        baseline_golden_steps.len(),
        baseline_golden_steps,
        baseline_failed_steps.len(),
        baseline_failed_steps
    );
    model.set_baseline_golden_steps(baseline_golden_steps.clone());
    let deps_lock = deps::baseline(&pool);
    eprintln!("[driver] dependency baseline lock: {deps_lock}");
    model
        .deps_baseline
        .set(deps_lock)
        .expect("dependency baseline is set once");
    let baseline_vec: Vec<String> = baseline_golden_steps.into_iter().collect();

    // 5. Report setup complete once the cluster and baselines are ready.
    assertions::setup_complete(&json!({
        "clients": clients,
        "commits": COMMITS,
        "targets": ALL_TARGETS,
        "cargo_targets": model
            .references
            .keys()
            .filter(|(commit, _)| commit == cargo::REFERENCE_KEY)
            .map(|(_, target)| target.clone())
            .collect::<Vec<_>>(),
        "golden_baseline_steps": baseline_vec,
    }));

    // 6. Wait for any external start trigger before beginning workload fuzzing.
    assertions::wait_for_workload_start();
    model.workload_active.store(true, Ordering::Release);
    harness_reachable!("the workload starts", &json!({ "clients": clients }));

    let eventually_started = Arc::new(AtomicBool::new(false));

    // 6b. Run test/golden/run.ts in a staggered continuous loop on every client container under faults.
    for (idx, client) in clients.iter().enumerate() {
        let pool_clone = Arc::clone(&pool);
        let client_name = client.clone();
        let stop_flag = Arc::clone(&eventually_started);
        let initial_delay = Duration::from_secs((idx as u64) * 4);
        thread::spawn(move || {
            if !initial_delay.is_zero() {
                thread::sleep(initial_delay);
            }
            while !stop_flag.load(Ordering::Acquire) {
                let res = pool_clone.call(
                    &client_name,
                    "run_golden",
                    json!({}),
                    OpMeta::Golden {
                        client: client_name.clone(),
                    },
                    GOLDEN_CALL_WAIT,
                );
                match res {
                    CallResult::Done(_) => thread::sleep(Duration::from_secs(3)),
                    CallResult::Pending | CallResult::Lost | CallResult::NotSent => {
                        thread::sleep(Duration::from_secs(1));
                    }
                }
            }
        });
    }

    // 7. Run the concurrent state machine forever (ended by an eventually rule).
    let workload = BsmrWorkload {
        pool,
        model,
        health_url,
        started_at: Instant::now(),
        disable_eventually,
        eventually_after_secs,
        eventually_started,
    };

    machine(workload)
        .steps(i64::MAX)
        .max_concurrency(3)
        .run_concurrent(tc);
}
