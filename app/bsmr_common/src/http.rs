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

/// Checksum-verified immutable blobs shared by planners and download actions.
pub mod cache;
/// Checksum declarations validated at acquisition boundaries.
pub mod checksum;
/// Verified HTTP downloads backed by the shared immutable cache.
pub mod download;

use bsmr_http::HttpClient;
use dice::UserComputationData;
use dupe::Dupe;

/// Dice implementations so we can pass along the HttpClient to various subsystems
/// that need to use it (Materializer, RunActions, etc).
pub trait HasHttpClient {
    fn get_http_client(&self) -> HttpClient;
}

pub trait SetHttpClient {
    fn set_http_client(&mut self, client: HttpClient);
}

impl HasHttpClient for UserComputationData {
    fn get_http_client(&self) -> HttpClient {
        self.data
            .get::<HttpClient>()
            .expect("HttpClient should be set")
            .dupe()
    }
}

impl SetHttpClient for UserComputationData {
    fn set_http_client(&mut self, client: HttpClient) {
        self.data.set(client);
    }
}
