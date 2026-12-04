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

use std::str::FromStr;

use allocative::Allocative;
use bsmr_common::config::configs::BsmrConfig;
use bsmr_common::config::key::BsmrconfigKeyRef;
use bsmr_common::config::view::BsmrConfigView;

static BSMR_RE_CLIENT_CFG_SECTION: &str = "bsmr_re_client";

/// Static remote execution configuration parsed from config.
pub trait RemoteExecutionStaticMetadataImpl: Sized {
    fn from_bsmr_config(bsmr_config: &BsmrConfig) -> bsmr_error::Result<Self>;
    fn cas_semaphore_size(&self) -> usize;
    fn exec_semaphore_size(&self) -> usize;
}

/// Metadata that doesn't change between executions.
#[derive(Clone, Debug, Default, Allocative)]
pub struct RemoteExecutionStaticMetadata(pub BsmrOssReConfiguration);

impl RemoteExecutionStaticMetadataImpl for RemoteExecutionStaticMetadata {
    fn from_bsmr_config(bsmr_config: &BsmrConfig) -> bsmr_error::Result<Self> {
        Ok(Self(BsmrOssReConfiguration::from_bsmr_config(bsmr_config)?))
    }

    fn cas_semaphore_size(&self) -> usize {
        // FIXME: make this configurable?
        1024
    }

    fn exec_semaphore_size(&self) -> usize {
        self.0.execution_concurrency_limit.unwrap_or(400)
    }
}

/// Remote execution client configuration.
#[derive(Clone, Debug, Default, Allocative)]
pub struct BsmrOssReConfiguration {
    /// Address for RBE Content Addresable Storage service (including bytestream uploads service).
    pub cas_address: Option<String>,
    /// Address for RBE Engine service (including capabilities service).
    pub engine_address: Option<String>,
    /// Address for RBE Action Cache service.
    pub action_cache_address: Option<String>,
    /// Whether to use TLS to interact with remote execution. An address's `grpc://` or `grpcs://`
    /// scheme decides it; `tls` applies only to addresses without one.
    pub tls: bool,
    /// Path to a CA certificates bundle. This must be PEM-encoded. If none is set, a default
    /// bundle will be used.
    ///
    /// This can contain environment variables using shell interpolation syntax (i.e. $VAR). They
    /// will be substituted before using the value.
    pub tls_ca_certs: Option<String>,
    /// Path to a client certificate (and intermediate chain), as well as its associated private
    /// key. This must be PEM-encoded.
    ///
    /// This can contain environment variables using shell interpolation syntax (i.e. $VAR). They
    /// will be substituted before using the value.
    pub tls_client_cert: Option<String>,
    /// HTTP headers to inject in all requests to RE. This is a comma-separated list of `Header:
    /// Value` pairs. Minimal validation of those headers is done here.
    ///
    /// This can contain environment variables using shell interpolation syntax (i.e. $VAR). They
    /// will be substituted before using the value.
    pub http_headers: Vec<HttpHeader>,
    /// Command that prints request headers through the Bazel credential helper protocol. A
    /// relative path resolves against the project root.
    pub credential_helper: Option<String>,
    /// Whether to query capabilities from the RBE backend.
    pub capabilities: Option<bool>,
    /// The instance name to use in requests.
    pub instance_name: Option<String>,
    /// The max size for a GRPC message to be decoded.
    pub max_decoding_message_size: Option<usize>,
    /// The max cumulative blob size for `Read` and `BatchReadBlobs` methods.
    pub max_total_batch_size: Option<usize>,
    /// Maximum number of concurrent upload requests for each action.
    pub max_concurrent_uploads_per_action: Option<usize>,
    /// Maximum number of digests to ask about in a single
    /// `FindMissingBlobs` (a.k.a. `GetDigestsTtl`) RPC. Larger values
    /// reduce per-call wall-clock latency by issuing fewer round-trips,
    /// at the cost of bigger requests and more concurrent server load
    /// when many actions issue independent calls. Recommended to raise
    /// only in combination with `[bsmr] deduplicate_get_digests_ttl_calls`.
    pub find_missing_blobs_batch_size: Option<usize>,
    /// Time that digests are assumed to live in CAS after being touched.
    pub cas_ttl_secs: Option<i64>,
    /// Interval in seconds for HTTP/2 ping frames to detect stale connections.
    pub grpc_keepalive_time_secs: Option<u64>,
    /// Timeout in seconds for receiving HTTP/2 ping acknowledgement.
    pub grpc_keepalive_timeout_secs: Option<u64>,
    /// Whether to send HTTP/2 pings when connection is idle.
    pub grpc_keepalive_while_idle: Option<bool>,
    /// Maximum number of concurrent execution requests.
    pub execution_concurrency_limit: Option<usize>,
    /// Minimum number of HTTP/2 connections per host in the connection pool.
    pub min_connections: Option<usize>,
    /// Maximum number of HTTP/2 connections per host in the connection pool.
    pub max_connections: Option<usize>,
    /// Maximum concurrent streams per connection.
    pub max_concurrency_per_connection: Option<usize>,
}

#[derive(Clone, Debug, Default, Allocative)]
pub struct HttpHeader {
    pub key: String,
    pub value: String,
}

impl FromStr for HttpHeader {
    type Err = bsmr_error::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let mut iter = s.splitn(2, ':');
        match (iter.next(), iter.next()) {
            (Some(key), Some(value)) => Ok(Self {
                key: key.trim().to_owned(),
                value: value.trim().to_owned(),
            }),
            _ => Err(bsmr_error::bsmr_error!(
                bsmr_error::ErrorTag::Input,
                "Invalid header (expect name and value separated by `:`): `{}`",
                s
            )),
        }
    }
}

/// A `[bsmr_re_client]` transport that addresses and `tls` contradict.
#[derive(Debug, bsmr_error::Error)]
#[bsmr(tag = Input)]
pub enum ReTransportError {
    /// One address says `grpc://` and another says `grpcs://`.
    #[error(
        "`[bsmr_re_client]` addresses mix `grpc://` (plaintext) and `grpcs://` (TLS); use one \
         scheme for every service"
    )]
    MixedSchemes,

    /// `tls` contradicts the scheme every address states.
    #[error(
        "`[bsmr_re_client] tls = {configured}` contradicts the `{scheme}://` addresses; \
         `grpc://` is plaintext and `grpcs://` is TLS, so remove `tls`"
    )]
    SchemeConflict {
        configured: bool,
        scheme: &'static str,
    },
}

/// `credential_helper` and an `Authorization` entry in `http_headers` both claim the header.
#[derive(Debug, bsmr_error::Error)]
#[bsmr(tag = Input)]
#[error(
    "`[bsmr_re_client]` sets both `credential_helper` and an `Authorization` header in \
     `http_headers`; remove one"
)]
pub struct AuthorizationConflict;

/// Returns the transport an address's scheme states: `grpc://` is plaintext and `grpcs://` is
/// TLS, the same convention Bazel uses. Other spellings state nothing.
fn scheme_tls(address: &str) -> Option<bool> {
    if address.starts_with("grpcs://") {
        Some(true)
    } else if address.starts_with("grpc://") {
        Some(false)
    } else {
        None
    }
}

/// Decides TLS from the addresses' schemes, then from `tls`, then TLS for scheme-less addresses.
fn resolve_tls<'a>(
    addresses: impl Iterator<Item = &'a String>,
    configured: Option<bool>,
) -> Result<bool, ReTransportError> {
    let stated: std::collections::BTreeSet<bool> =
        addresses.filter_map(|address| scheme_tls(address)).collect();
    let mut stated = stated.into_iter();
    match (stated.next(), stated.next(), configured) {
        (Some(_), Some(_), _) => Err(ReTransportError::MixedSchemes),
        (Some(scheme), None, Some(configured)) if scheme != configured => {
            Err(ReTransportError::SchemeConflict {
                configured,
                scheme: if scheme { "grpcs" } else { "grpc" },
            })
        }
        (Some(scheme), None, _) => Ok(scheme),
        (None, _, Some(configured)) => Ok(configured),
        // A scheme-less address is a remote service, which is reached over TLS.
        (None, _, None) => Ok(true),
    }
}

impl BsmrOssReConfiguration {
    /// Returns whether any REAPI service endpoint address is configured.
    pub fn has_any_address(&self) -> bool {
        self.cas_address.is_some()
            || self.action_cache_address.is_some()
            || self.engine_address.is_some()
    }

    /// Parses a non-empty endpoint address from `[bsmr_re_client]`.
    fn parse_address(
        config: &mut impl BsmrConfigView,
        property: &'static str,
    ) -> bsmr_error::Result<Option<String>> {
        Ok(config
            .parse::<String>(BsmrconfigKeyRef {
                section: BSMR_RE_CLIENT_CFG_SECTION,
                property,
            })?
            .filter(|value| !value.trim().is_empty()))
    }

    /// Parses `(cas_address, engine_address, action_cache_address)` from `[bsmr_re_client]`.
    fn parse_addresses(
        config: &mut impl BsmrConfigView,
    ) -> bsmr_error::Result<(Option<String>, Option<String>, Option<String>)> {
        // `address` applies to all three services unless overridden per service.
        let default_address = Self::parse_address(config, "address")?;
        let cas_address =
            Self::parse_address(config, "cas_address")?.or_else(|| default_address.clone());
        let engine_address =
            Self::parse_address(config, "engine_address")?.or_else(|| default_address.clone());
        let action_cache_address =
            Self::parse_address(config, "action_cache_address")?.or(default_address);
        Ok((cas_address, engine_address, action_cache_address))
    }

    /// Returns whether `[bsmr_re_client]` in `config` configures any REAPI endpoint address.
    pub fn has_any_address_in_view(config: &mut impl BsmrConfigView) -> bsmr_error::Result<bool> {
        let (cas_address, engine_address, action_cache_address) = Self::parse_addresses(config)?;
        Ok(Self {
            cas_address,
            engine_address,
            action_cache_address,
            ..Self::default()
        }
        .has_any_address())
    }

    pub fn from_bsmr_config(bsmr_config: &BsmrConfig) -> bsmr_error::Result<Self> {
        let (cas_address, engine_address, action_cache_address) =
            Self::parse_addresses(&mut &*bsmr_config)?;
        let configured_tls = bsmr_config.parse(BsmrconfigKeyRef {
            section: BSMR_RE_CLIENT_CFG_SECTION,
            property: "tls",
        })?;
        let addresses = [&cas_address, &engine_address, &action_cache_address];
        let tls = resolve_tls(addresses.into_iter().flatten(), configured_tls)?;
        let http_headers: Vec<HttpHeader> = bsmr_config
            .parse_list(BsmrconfigKeyRef {
                section: BSMR_RE_CLIENT_CFG_SECTION,
                property: "http_headers",
            })?
            .unwrap_or_default(); // Empty list is as good None.
        let credential_helper: Option<String> = bsmr_config.parse(BsmrconfigKeyRef {
            section: BSMR_RE_CLIENT_CFG_SECTION,
            property: "credential_helper",
        })?;
        if credential_helper.is_some()
            && http_headers
                .iter()
                .any(|header| header.key.eq_ignore_ascii_case("authorization"))
        {
            return Err(AuthorizationConflict.into());
        }

        Ok(Self {
            cas_address,
            engine_address,
            action_cache_address,
            tls,
            tls_ca_certs: bsmr_config.parse(BsmrconfigKeyRef {
                section: BSMR_RE_CLIENT_CFG_SECTION,
                property: "tls_ca_certs",
            })?,
            tls_client_cert: bsmr_config.parse(BsmrconfigKeyRef {
                section: BSMR_RE_CLIENT_CFG_SECTION,
                property: "tls_client_cert",
            })?,
            http_headers,
            credential_helper,
            capabilities: bsmr_config.parse(BsmrconfigKeyRef {
                section: BSMR_RE_CLIENT_CFG_SECTION,
                property: "capabilities",
            })?,
            instance_name: bsmr_config.parse(BsmrconfigKeyRef {
                section: BSMR_RE_CLIENT_CFG_SECTION,
                property: "instance_name",
            })?,
            max_decoding_message_size: bsmr_config.parse(BsmrconfigKeyRef {
                section: BSMR_RE_CLIENT_CFG_SECTION,
                property: "max_decoding_message_size",
            })?,
            max_total_batch_size: bsmr_config.parse(BsmrconfigKeyRef {
                section: BSMR_RE_CLIENT_CFG_SECTION,
                property: "max_total_batch_size",
            })?,
            max_concurrent_uploads_per_action: bsmr_config.parse(BsmrconfigKeyRef {
                section: BSMR_RE_CLIENT_CFG_SECTION,
                property: "max_concurrent_uploads_per_action",
            })?,
            find_missing_blobs_batch_size: bsmr_config.parse(BsmrconfigKeyRef {
                section: BSMR_RE_CLIENT_CFG_SECTION,
                property: "find_missing_blobs_batch_size",
            })?,
            cas_ttl_secs: bsmr_config.parse(BsmrconfigKeyRef {
                section: BSMR_RE_CLIENT_CFG_SECTION,
                property: "cas_ttl_secs",
            })?,
            grpc_keepalive_time_secs: bsmr_config.parse(BsmrconfigKeyRef {
                section: BSMR_RE_CLIENT_CFG_SECTION,
                property: "grpc_keepalive_time_secs",
            })?,
            grpc_keepalive_timeout_secs: bsmr_config.parse(BsmrconfigKeyRef {
                section: BSMR_RE_CLIENT_CFG_SECTION,
                property: "grpc_keepalive_timeout_secs",
            })?,
            grpc_keepalive_while_idle: bsmr_config.parse(BsmrconfigKeyRef {
                section: BSMR_RE_CLIENT_CFG_SECTION,
                property: "grpc_keepalive_while_idle",
            })?,
            execution_concurrency_limit: bsmr_config.parse(BsmrconfigKeyRef {
                section: BSMR_RE_CLIENT_CFG_SECTION,
                property: "execution_concurrency_limit",
            })?,
            min_connections: bsmr_config.parse(BsmrconfigKeyRef {
                section: BSMR_RE_CLIENT_CFG_SECTION,
                property: "min_connections",
            })?,
            max_connections: bsmr_config.parse(BsmrconfigKeyRef {
                section: BSMR_RE_CLIENT_CFG_SECTION,
                property: "max_connections",
            })?,
            max_concurrency_per_connection: bsmr_config.parse(BsmrconfigKeyRef {
                section: BSMR_RE_CLIENT_CFG_SECTION,
                property: "max_concurrency_per_connection",
            })?,
        })
    }
}
