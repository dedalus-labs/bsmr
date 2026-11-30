//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Plain-log and exit-code property assertion backend for the public fault-injection harness.

use std::env;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use serde_json::{json, Value};

static FAILURES: AtomicU64 = AtomicU64::new(0);
static LOG_LOCK: Mutex<()> = Mutex::new(());

/// Initializes the harness assertion backend.
pub fn init() {}

/// Emits one structured JSON event line to stderr and optionally to `HARNESS_LOG_PATH`.
fn emit(event: Value) {
    let Ok(line) = serde_json::to_string(&event) else {
        return;
    };
    let _guard = LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    eprintln!("{line}");
    if let Ok(path) = env::var("HARNESS_LOG_PATH") {
        if !path.trim().is_empty() {
            if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
                let _ = writeln!(file, "{line}");
            }
        }
    }
}

/// Records that cluster setup completed and is ready for fault injection.
pub fn setup_complete(details: &Value) {
    emit(json!({
        "event": "setup_complete",
        "details": details,
    }));
}

/// Waits for an optional external start trigger file (`HARNESS_START_TRIGGER`) before starting.
pub fn wait_for_workload_start() {
    if let Ok(trigger) = env::var("HARNESS_START_TRIGGER") {
        if !trigger.trim().is_empty() {
            while !Path::new(&trigger).exists() {
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

/// Invokes an optional external fault-pause command (`HARNESS_STOP_FAULTS`) before liveness checks.
pub fn stop_faults() {
    if let Ok(stop_cmd) = env::var("HARNESS_STOP_FAULTS") {
        if !stop_cmd.trim().is_empty() {
            let _ = Command::new(stop_cmd).arg("3600").status();
        }
    }
}

/// Records an `always` property assertion; increments the failure count if `cond` is false.
pub fn record_always(cond: bool, message: &str, details: &Value) {
    if !cond {
        FAILURES.fetch_add(1, Ordering::SeqCst);
    }
    emit(json!({
        "event": "assert",
        "kind": "always",
        "ok": cond,
        "message": message,
        "details": details,
    }));
}

/// Records a `sometimes` exploration assertion.
pub fn record_sometimes(cond: bool, message: &str, details: &Value) {
    emit(json!({
        "event": "assert",
        "kind": "sometimes",
        "ok": cond,
        "message": message,
        "details": details,
    }));
}

/// Records a `reachable` milestone assertion.
pub fn record_reachable(message: &str, details: &Value) {
    emit(json!({
        "event": "assert",
        "kind": "reachable",
        "ok": true,
        "message": message,
        "details": details,
    }));
}

/// Records an `unreachable` violation; always increments the failure count.
pub fn record_unreachable(message: &str, details: &Value) {
    FAILURES.fetch_add(1, Ordering::SeqCst);
    emit(json!({
        "event": "assert",
        "kind": "unreachable",
        "ok": false,
        "message": message,
        "details": details,
    }));
}

/// Returns process exit code `0` when all assertions passed, or `1` if any property failed.
pub fn exit_code() -> i32 {
    if FAILURES.load(Ordering::SeqCst) == 0 {
        0
    } else {
        1
    }
}

#[macro_export]
macro_rules! harness_always {
    ($cond:expr, $msg:expr, $details:expr) => {
        $crate::assertions::record_always($cond, $msg, $details)
    };
}

#[macro_export]
macro_rules! harness_sometimes {
    ($cond:expr, $msg:expr, $details:expr) => {
        $crate::assertions::record_sometimes($cond, $msg, $details)
    };
}

#[macro_export]
macro_rules! harness_reachable {
    ($msg:expr, $details:expr) => {
        $crate::assertions::record_reachable($msg, $details)
    };
}

#[macro_export]
macro_rules! harness_unreachable {
    ($msg:expr, $details:expr) => {
        $crate::assertions::record_unreachable($msg, $details)
    };
}
