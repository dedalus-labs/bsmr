//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Properties of dependency pins against a Git server container and a registry container.

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use serde_json::Value;

use crate::harness_always;
use crate::harness_sometimes;
use crate::CallResult;
use crate::ClientOutcome;
use crate::ClientPool;
use crate::OpMeta;

/// `^1` selects the newest 1.x tag the Git server and the registry carry.
const NEWEST_GIT_TAG: &str = "v1.1.0";
const NEWEST_IMAGE_TAG: &str = "1.1.0";
const DEPS_WAIT: Duration = Duration::from_secs(300);

/// Locks the dependencies once before faults start; every later lock must equal this one.
pub(crate) fn baseline(pool: &Arc<ClientPool>) -> Value {
    let client = &pool.clients[0];
    let res = pool.call(client, "deps_cycle", json!({}), OpMeta::Health, DEPS_WAIT);
    let CallResult::Done(ClientOutcome::Ok(val)) = res else {
        panic!(
            "fault-free bsmr deps update and verify failed on {client}: {}",
            describe(&res)
        );
    };
    let lock = val.get("lock").cloned().unwrap_or(Value::Null);
    let git_tag = lock.pointer("/lib/tag").and_then(Value::as_str);
    let image_tag = lock.pointer("/base/tag").and_then(Value::as_str);
    assert!(
        git_tag == Some(NEWEST_GIT_TAG) && image_tag == Some(NEWEST_IMAGE_TAG),
        "fault-free bsmr deps update locked {lock}, expected {NEWEST_GIT_TAG} and {NEWEST_IMAGE_TAG}"
    );
    lock
}

/// Judges one `deps_cycle` run under faults: the baseline pins, or a clean failure.
pub(crate) fn judge_cycle(baseline: &Value, client: &str, outcome: &ClientOutcome) {
    match outcome {
        ClientOutcome::Ok(val) => {
            let lock = val.get("lock").unwrap_or(&Value::Null);
            harness_always!(
                lock == baseline,
                "dependency update under faults locks the fault-free pins",
                &json!({ "client": client, "lock": lock, "baseline": baseline })
            );
            harness_sometimes!(
                true,
                "dependency update and verify succeed under faults",
                &json!({ "client": client })
            );
        }
        ClientOutcome::Failed(val) => {
            for step in ["update", "verify"] {
                if let Some(result) = val.get(step).filter(|r| !r.is_null()) {
                    if result.get("exit_code").and_then(Value::as_i64) != Some(0) {
                        judge_clean_failure(client, step, result);
                    }
                }
            }
            harness_sometimes!(
                true,
                "dependency update fails cleanly under faults",
                &json!({ "client": client })
            );
        }
        ClientOutcome::Unknown(_) => {}
    }
}

/// With faults paused, runs the whole scenario on the first client and checks every step.
pub(crate) fn check_fault_free(pool: &Arc<ClientPool>, baseline: &Value) {
    let client = &pool.clients[0];
    let res = pool.call(client, "deps_check", json!({}), OpMeta::Health, DEPS_WAIT);
    let CallResult::Done(ClientOutcome::Ok(val)) = res else {
        harness_always!(
            false,
            "with faults paused bsmr deps update then deps verify succeed",
            &json!({ "client": client, "result": describe(&res) })
        );
        return;
    };
    let succeeded = |key: &str| {
        val.pointer(&format!("/{key}/exit_code"))
            .and_then(Value::as_i64)
            == Some(0)
    };

    harness_always!(
        succeeded("update") && succeeded("verify") && val.get("lock") == Some(baseline),
        "with faults paused bsmr deps update then deps verify succeed",
        &json!({ "client": client, "update": val.get("update"), "verify": val.get("verify"), "lock": val.get("lock") })
    );
    harness_always!(
        succeeded("refetch_build") && val.get("git_cache_refetched") == Some(&json!(true)),
        "a build refetches the locked Git commit after its cache is deleted",
        &json!({ "client": client, "build": val.get("refetch_build") })
    );
    fails_closed(
        client,
        &val,
        "tampered_tree_verify",
        &["lib", "tree"],
        "a tampered Git tree in bsmr.lock fails closed with a clear error",
    );
    fails_closed(
        client,
        &val,
        "tampered_registry_update",
        &["hashes to", "registry reports"],
        "a registry manifest that does not match its digest fails closed with a clear error",
    );
}

/// Asserts that a tampering step failed without crashing and named what it rejected.
fn fails_closed(client: &str, val: &Value, key: &str, expected: &[&str], message: &str) {
    let step = val.get(key).unwrap_or(&Value::Null);
    let exit_code = step.get("exit_code").and_then(Value::as_i64);
    let panicked = step
        .get("panicked")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let stderr = step.get("stderr").and_then(Value::as_str).unwrap_or("");
    let named = expected.iter().all(|needle| stderr.contains(needle));
    harness_always!(
        exit_code.is_some_and(|code| code != 0) && !panicked && named,
        message,
        &json!({ "client": client, "step": step, "expected_in_stderr": expected })
    );
}

/// Asserts one failed dependency command under faults exited cleanly with an error message.
fn judge_clean_failure(client: &str, step: &str, result: &Value) {
    let panicked = result
        .get("panicked")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let signal = result.get("signal").and_then(Value::as_i64);
    let stderr = result.get("stderr").and_then(Value::as_str).unwrap_or("");
    harness_always!(
        !panicked && signal.is_none() && !stderr.trim().is_empty(),
        "a failed dependency command under faults exits cleanly with a clear error",
        &json!({ "client": client, "step": step, "result": result })
    );
}

/// Renders a call result for assertion details.
fn describe(res: &CallResult) -> String {
    match res {
        CallResult::Done(outcome) => format!("{outcome:?}"),
        CallResult::Pending => "timeout".to_owned(),
        CallResult::Lost => "lost".to_owned(),
        CallResult::NotSent => "not_sent".to_owned(),
    }
}
