//===----------------------------------------------------------------------===//
// Upstream-Source: facebook/buck2@1560aca2002865cd73d7cafb22c705cfb640b2bc
// Modifications Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is dual-licensed under either the MIT license found in the
 * LICENSE-MIT file in the root directory of this source tree or the Apache
 * License, Version 2.0 found in the LICENSE-APACHE file in the root directory
 * of this source tree. You may select, at your option, one of the
 * above-listed licenses.
 */

use std::sync::Arc;

use dupe::Dupe;
use tokio::sync::Mutex;

pub async fn validate_certs() -> bsmr_error::Result<()> {
    Ok(())
}

#[derive(Clone, Dupe)]
pub struct CertState {
    pub state: Arc<Mutex<bool>>,
}

impl CertState {
    pub async fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(validate_certs().await.is_ok())),
        }
    }
}

pub async fn check_cert_state(cert_state: CertState) -> Option<bsmr_error::Error> {
    let mut valid = cert_state.state.lock().await;

    // If previous state is error, then we need to check regardless of the current state
    // since we are expecting users to actively fix the issue and retry
    if !*valid {
        match validate_certs().await {
            Ok(_) => *valid = true,
            Err(e) => return Some(e),
        }
    }

    None
}
