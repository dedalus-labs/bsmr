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

use std::time::Duration;

use bsmr_common::file_ops::metadata::TrackedFileDigest;
use bsmr_common::http::checksum::Checksum;
use bsmr_common::http::download as common_http_download;
use bsmr_core::fs::project::ProjectRoot;
use bsmr_core::fs::project_rel_path::ProjectRelativePath;
use bsmr_http::HttpClient;
use bsmr_http::retries::HttpError;
use bsmr_http::retries::HttpErrorForRetry;
use bsmr_http::retries::IntoBsmrError;
use bsmr_http::retries::http_retry;
use hyper::Response;

use crate::digest_config::DigestConfig;

#[derive(Debug, bsmr_error::Error)]
#[bsmr(tag = Http)]
enum HttpHeadError {
    #[error("Error performing http_head request")]
    Client(#[source] HttpError),
}

impl From<HttpError> for HttpHeadError {
    fn from(e: HttpError) -> Self {
        Self::Client(e)
    }
}

impl HttpErrorForRetry for HttpHeadError {
    fn is_retryable(&self) -> bool {
        match self {
            Self::Client(e) => e.is_retryable(),
        }
    }
}

impl IntoBsmrError for HttpHeadError {
    fn into_bsmr_error(self) -> bsmr_error::Error {
        bsmr_error::Error::from(self)
    }
}

pub async fn http_head(client: &HttpClient, url: &str) -> bsmr_error::Result<Response<()>> {
    let response = http_retry(
        || async {
            client
                .head(url)
                .await
                .map_err(|e| HttpHeadError::Client(HttpError::Client(e)))
        },
        vec![2, 4, 8].into_iter().map(Duration::from_secs).collect(),
    )
    .await?;
    Ok(response)
}

pub async fn http_download(
    client: &HttpClient,
    fs: &ProjectRoot,
    digest_config: DigestConfig,
    path: &ProjectRelativePath,
    url: &str,
    checksum: &Checksum,
    executable: bool,
) -> bsmr_error::Result<TrackedFileDigest> {
    let abs_path = fs.resolve(path);
    let digest = common_http_download::http_download(
        client,
        &abs_path,
        digest_config.cas_digest_config(),
        url,
        checksum,
    )
    .await?;
    if executable {
        fs.set_executable(path)?;
    }
    Ok(digest)
}
