//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Property that the local action cache survives a daemon restart.

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use serde_json::Value;

use crate::harness_always;
use crate::CallResult;
use crate::ClientOutcome;
use crate::ClientPool;
use crate::OpMeta;

const RESTART_WAIT: Duration = Duration::from_secs(240);

/// With faults paused, an identical rebuild after `bsmr kill` must restore every action from cache.
pub(crate) fn check_fault_free(pool: &Arc<ClientPool>) {
    let client = &pool.clients[0];
    let res = pool.call(client, "restart_rebuild", json!({}), OpMeta::Health, RESTART_WAIT);
    let (ok, details) = match res {
        CallResult::Done(ClientOutcome::Ok(val)) => {
            let local = val.pointer("/second/commands/local").and_then(Value::as_u64);
            (local == Some(0), val)
        }
        CallResult::Done(outcome) => (false, json!(format!("{outcome:?}"))),
        CallResult::Pending => (false, json!("timeout")),
        CallResult::Lost => (false, json!("lost")),
        CallResult::NotSent => (false, json!("not_sent")),
    };
    harness_always!(
        ok,
        "with faults paused a rebuild after a daemon restart runs no local actions",
        &json!({ "client": client, "result": details })
    );
}
