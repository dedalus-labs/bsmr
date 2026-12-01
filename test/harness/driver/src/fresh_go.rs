//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Property that a fresh clone of a Go module builds from the toolchain pinned in its go.mod.

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;

use crate::harness_always;
use crate::CallResult;
use crate::ClientOutcome;
use crate::ClientPool;
use crate::OpMeta;

const FRESH_GO_WAIT: Duration = Duration::from_secs(360);

/// With faults paused, a fresh clone and an empty `~/.bsmr` build and run the Go binary.
pub(crate) fn check_fault_free(pool: &Arc<ClientPool>) {
    let client = &pool.clients[0];
    let res = pool.call(client, "fresh_go", json!({}), OpMeta::Health, FRESH_GO_WAIT);
    let (ok, details) = match res {
        CallResult::Done(ClientOutcome::Ok(val)) => (true, val),
        CallResult::Done(outcome) => (false, json!(format!("{outcome:?}"))),
        CallResult::Pending => (false, json!("timeout")),
        CallResult::Lost => (false, json!("lost")),
        CallResult::NotSent => (false, json!("not_sent")),
    };
    harness_always!(
        ok,
        "with faults paused a fresh clone builds its Go binary without a manual toolchain step",
        &json!({ "client": client, "result": details })
    );
}
