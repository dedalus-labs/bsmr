//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Properties of the native Cargo frontend: reference outputs and crate source snapshot scope.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use crate::{
    harness_always, harness_sometimes, hash_file, normalize_target, CallResult, ClientOutcome,
    ClientPool, ExpectedArtifact, OpMeta,
};

/// The committed Cargo workspace, identical in the driver and client images.
const CARGO_DIR: &str = "/workspace/cargo";
/// Rust toolchain archives fetched at image build, so builds never reach the network.
const CARGO_HTTP_CACHE_DIR: &str = "/var/lib/bsmr-cargo/http-cache";
/// Reference map key standing in for a fixture commit, since the workspace has one revision.
pub(crate) const REFERENCE_KEY: &str = "cargo";
/// One crate snapshot per workspace member: the library, the build-script crate and the binary.
/// Only a build that executes its actions writes them: one restored from the local action cache
/// after `bsmr clean` leaves intermediate outputs unmaterialized.
const MIN_SNAPSHOTS: u64 = 3;
const FAULT_FREE_WAIT: Duration = Duration::from_secs(120);

/// Builds the workspace once on the driver and records each target's bytes.
pub(crate) fn reference_outputs() -> HashMap<(String, String), ExpectedArtifact> {
    let output = Command::new("bsmr")
        .current_dir(CARGO_DIR)
        .env("BSMR_HTTP_CACHE_DIR", CARGO_HTTP_CACHE_DIR)
        .args(["build", "--show-output=json", "--console", "simple"])
        .output()
        .expect("run reference Cargo workspace build");
    assert!(
        output.status.success(),
        "reference Cargo workspace build failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let map: BTreeMap<String, String> =
        serde_json::from_slice(&output.stdout).expect("parse reference Cargo --show-output=json");
    assert!(
        !map.is_empty(),
        "reference Cargo workspace build reported no outputs"
    );
    let mut refs = HashMap::new();
    for (target, path) in map {
        let artifact = hash_file(&PathBuf::from(&path))
            .unwrap_or_else(|e| panic!("hash reference Cargo output {path}: {e}"));
        refs.insert(
            (REFERENCE_KEY.to_owned(), normalize_target(&target)),
            artifact,
        );
    }
    let _ = Command::new("bsmr")
        .current_dir(CARGO_DIR)
        .arg("kill")
        .status();
    refs
}

/// Judges one `build_cargo` outcome against the reference bytes and the snapshot scope.
///
/// `executed` marks a build that ran with no local cache after `bsmr clean`, so every crate
/// snapshot must be on disk to audit.
pub(crate) fn judge(
    references: &HashMap<(String, String), ExpectedArtifact>,
    client: &str,
    outcome: &ClientOutcome,
    executed: bool,
) -> bool {
    match outcome {
        ClientOutcome::Ok(val) => {
            let outputs_ok = outputs_match(references, val);
            harness_always!(
                outputs_ok,
                "native Cargo build outputs match the reference build",
                &json!({ "client": client, "outputs": val.get("outputs") })
            );
            let snapshots = val.get("snapshots").and_then(Value::as_u64).unwrap_or(0);
            let violations = val
                .get("scope_violation_count")
                .and_then(Value::as_u64)
                .unwrap_or(u64::MAX);
            let scope_ok = violations == 0 && (!executed || snapshots >= MIN_SNAPSHOTS);
            harness_sometimes!(
                snapshots >= MIN_SNAPSHOTS,
                "every crate source snapshot is on disk to audit",
                &json!({ "client": client, "snapshots": snapshots })
            );
            harness_always!(
                scope_ok,
                "no crate source snapshot holds files outside its crate's path",
                &json!({
                    "client": client,
                    "snapshots": snapshots,
                    "executed": executed,
                    "violation_count": violations,
                    "violations": val.get("scope_violations"),
                })
            );
            let dirty = val
                .get("git_dirty")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            harness_always!(
                dirty == 0,
                "bsmr build leaves project working tree clean",
                &json!({ "client": client, "project": "cargo", "dirty": val.get("git_dirty") })
            );
            harness_sometimes!(
                true,
                "a native Cargo build succeeds",
                &json!({ "client": client })
            );
            outputs_ok && scope_ok && dirty == 0
        }
        ClientOutcome::Failed(val) => {
            let killed = val
                .get("daemon_killed_during_build")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if !killed {
                let panicked = val
                    .get("panicked")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let signal = val.get("signal").and_then(Value::as_i64);
                let stderr = val.get("stderr").and_then(Value::as_str).unwrap_or("");
                harness_always!(
                    !panicked && signal.is_none(),
                    "failed build under faults exits without panic or crash signal",
                    &json!({ "client": client, "project": "cargo", "signal": signal, "stderr": stderr })
                );
                harness_always!(
                    !stderr.trim().is_empty(),
                    "failed build under faults reports a clear error message",
                    &json!({ "client": client, "project": "cargo", "exit_code": val.get("exit_code") })
                );
            }
            false
        }
        ClientOutcome::Unknown(_) => false,
    }
}

/// With faults paused, a clean native build on the first client must satisfy every property.
pub(crate) fn check_fault_free(
    pool: &Arc<ClientPool>,
    references: &HashMap<(String, String), ExpectedArtifact>,
) {
    let client = pool.clients[0].clone();
    let res = pool.call(
        &client,
        "build_cargo",
        json!({ "clean_before": true, "wipe_local_cache": true }),
        OpMeta::Health,
        FAULT_FREE_WAIT,
    );
    let (ok, detail) = match res {
        CallResult::Done(outcome) => (
            judge(references, &client, &outcome, true),
            format!("{outcome:?}"),
        ),
        CallResult::Pending => (false, "timeout".to_owned()),
        CallResult::Lost => (false, "lost".to_owned()),
        CallResult::NotSent => (false, "not_sent".to_owned()),
    };
    harness_always!(
        ok,
        "with faults paused a native Cargo build completes with correct outputs",
        &json!({ "client": client, "result": detail })
    );
}

/// Whether every reference target was built with the reference bytes.
fn outputs_match(references: &HashMap<(String, String), ExpectedArtifact>, val: &Value) -> bool {
    let Some(outputs) = val.get("outputs").and_then(Value::as_object) else {
        return false;
    };
    let expected: Vec<_> = references
        .keys()
        .filter(|(key, _)| key == REFERENCE_KEY)
        .collect();
    expected.len() == outputs.len()
        && outputs.iter().all(|(target, art)| {
            let key = (REFERENCE_KEY.to_owned(), normalize_target(target));
            let sha = art.get("actual_sha256").and_then(Value::as_str);
            let size = art.get("actual_size").and_then(Value::as_u64);
            references
                .get(&key)
                .is_some_and(|exp| sha == Some(exp.sha256.as_str()) && size == Some(exp.size))
        })
}
