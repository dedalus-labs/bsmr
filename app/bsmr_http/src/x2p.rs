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

use bsmr_error::bsmr_error;
use http::HeaderMap;
use http::HeaderValue;
use http::Uri;

/// Collection of different kinds of errors we can see from x2pagent. Typically
/// denotes a URL is not authorized for vpnless access and/or using the wrong,
/// non-vpnless url.
#[derive(Debug, bsmr_error::Error)]
#[bsmr(tag = Environment)]
pub enum X2PAgentError {
    #[error("Host `{host}` is not authorized for vpnless access: {message}")]
    ForbiddenHost { host: String, message: String },
    #[error("Failed to connect to `{host}`: {message}")]
    Connection { host: String, message: String },
    #[error("Host `{host}` and path `{path}` is not authorized on vpnless")]
    AccessDenied { host: String, path: String },
    #[error(transparent)]
    Error(bsmr_error::Error),
}

impl From<bsmr_error::Error> for X2PAgentError {
    fn from(e: bsmr_error::Error) -> Self {
        Self::Error(e)
    }
}

impl X2PAgentError {
    pub fn from_headers(uri: &Uri, headers: &HeaderMap) -> Option<Self> {
        fn to_str(h: &HeaderValue) -> String {
            String::from_utf8_lossy(h.as_bytes()).into_owned()
        }

        let auth_decision = headers.get("x-fb-validated-x2pauth-decision");
        let error_type = headers.get("x-x2pagentd-error-type");
        let error_msg = headers.get("x-x2pagentd-error-msg");

        let host = uri.host().unwrap_or("<no host>").to_owned();
        match (auth_decision, error_type, error_msg) {
            (Some(decision), _, _) if decision == "deny" => Some(Self::AccessDenied {
                host,
                path: uri.path().to_owned(),
            }),
            (_, Some(typ), Some(msg)) if typ == "FORBIDDEN_HOST" => Some(Self::ForbiddenHost {
                host,
                message: to_str(msg),
            }),
            (_, Some(typ), Some(msg)) if typ == "CONNECTION" => Some(Self::Connection {
                host,
                message: to_str(msg),
            }),
            (_, _, Some(message)) => Some(Self::Error(bsmr_error!(
                bsmr_error::ErrorTag::Environment,
                "{}",
                to_str(message)
            ))),
            _ => None,
        }
    }
}
