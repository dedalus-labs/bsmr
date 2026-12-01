//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Lists an OCI repository's version tags and reads a tag's digest over the distribution API.

use std::collections::BTreeSet;

use bsmr_http::HttpClient;
use bsmr_http::HttpClientBuilder;
use bytes::Bytes;
use http::HeaderMap;
use http::Method;
use http::Request;
use http::StatusCode;
use http::header;
use serde::Deserialize;

use super::DependencySetError;
use super::newest_matching_tag;
use super::sha256_prefixed;

/// Tags requested per page of `tags/list`.
const PAGE_SIZE: usize = 1000;

/// Manifest kinds a tag may name. An index covers every platform, so it is preferred.
const MANIFEST_TYPES: &str = "application/vnd.oci.image.index.v1+json, \
     application/vnd.docker.distribution.manifest.list.v2+json, \
     application/vnd.oci.image.manifest.v1+json, \
     application/vnd.docker.distribution.manifest.v2+json";

/// The newest matching tag of an image and the digest consumers pull by.
pub(super) struct ImagePin {
    /// The tag.
    pub tag: String,
    /// The version the tag names.
    pub version: semver::Version,
    /// `sha256:` digest of the manifest bytes the tag named.
    pub digest: String,
}

/// Returns the newest tag of `repository` that satisfies `requirement`, with its digest.
///
/// This is the only registry access in bsmr: `bsmr deps update` calls it, and builds
/// trust the digest in `bsmr.lock`.
pub(super) fn newest_image(
    name: &str,
    repository: &str,
    requirement: &semver::VersionReq,
) -> Result<Option<ImagePin>, DependencySetError> {
    let target = Target::parse(name, repository)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| target.error(err.to_string()))?;
    runtime.block_on(async {
        let mut registry = Registry::open(&target).await?;
        let tags = registry.tags().await?;
        let Some((tag, version)) =
            newest_matching_tag(tags.iter().map(String::as_str), requirement)
        else {
            return Ok(None);
        };
        let digest = registry.digest(&tag).await?;
        Ok(Some(ImagePin {
            tag,
            version,
            digest,
        }))
    })
}

/// Where a repository's distribution API lives.
struct Target {
    /// `<registry>/<path>` as written in `bsmr.toml`.
    repository: String,
    /// `https://<host>/v2/<path>`, or `http://` for a registry on this machine.
    api: String,
    /// Repository path within the registry.
    path: String,
}

impl Target {
    /// Splits `<registry>/<path>`. The registry host is required, so no default registry applies.
    fn parse(name: &str, repository: &str) -> Result<Self, DependencySetError> {
        let invalid = || DependencySetError::InvalidImage {
            name: name.to_owned(),
            image: repository.to_owned(),
            reason: "it must be `<registry>/<path>` without a tag or digest, like \
                     `docker.io/valkey/valkey`"
                .to_owned(),
        };
        let (host, path) = repository.split_once('/').ok_or_else(invalid)?;
        let is_host = host.contains('.') || host.contains(':') || host == "localhost";
        if !is_host || path.is_empty() || repository.contains(['@', ' ']) {
            return Err(invalid());
        }
        let hostname = host
            .split_once(':')
            .map_or(host, |(hostname, _port)| hostname);
        // Docker trusts plain HTTP only for a registry on this machine, and so does bsmr.
        let scheme = match hostname {
            "localhost" | "127.0.0.1" => "http",
            _ => "https",
        };
        // Docker Hub serves its API from another host and keeps official images under `library/`.
        let (api_host, path) = match (host, path.contains('/')) {
            ("docker.io", false) => ("registry-1.docker.io", format!("library/{path}")),
            ("docker.io", true) => ("registry-1.docker.io", path.to_owned()),
            _ => (host, path.to_owned()),
        };
        Ok(Self {
            repository: repository.to_owned(),
            api: format!("{scheme}://{api_host}/v2/{path}"),
            path,
        })
    }

    /// Builds a registry error for this repository.
    fn error(&self, message: String) -> DependencySetError {
        DependencySetError::Registry {
            repository: self.repository.clone(),
            message,
        }
    }
}

/// One page of `tags/list`.
#[derive(Deserialize)]
struct TagPage {
    /// Tags on this page; registries send `null` for an empty repository.
    tags: Option<Vec<String>>,
}

/// A bearer token response. The distribution spec requires `token`.
#[derive(Deserialize)]
struct TokenResponse {
    /// The token sent as `Authorization: Bearer`.
    token: String,
}

/// An anonymous session with one repository's registry.
struct Registry<'a> {
    /// The repository.
    target: &'a Target,
    /// The HTTP client.
    client: HttpClient,
    /// A pull token, once the registry has asked for one.
    token: Option<String>,
}

impl<'a> Registry<'a> {
    /// Opens a client for `target`.
    async fn open(target: &'a Target) -> Result<Self, DependencySetError> {
        let mut builder = HttpClientBuilder::oss()
            .await
            .map_err(|err| target.error(err.to_string()))?;
        builder.with_max_redirects(10);
        Ok(Self {
            target,
            client: builder.build(),
            token: None,
        })
    }

    /// Lists every tag, page by page, until a page is empty or repeats the previous one.
    async fn tags(&mut self) -> Result<BTreeSet<String>, DependencySetError> {
        let mut tags = BTreeSet::new();
        let mut last: Option<String> = None;
        loop {
            let mut url = url::Url::parse(&format!("{}/tags/list", self.target.api))
                .map_err(|err| self.target.error(err.to_string()))?;
            url.query_pairs_mut()
                .append_pair("n", &PAGE_SIZE.to_string());
            if let Some(last) = &last {
                url.query_pairs_mut().append_pair("last", last);
            }
            let (_, body) = self.get(url.as_str(), "application/json").await?;
            let page: TagPage =
                serde_json::from_slice(&body).map_err(|err| self.target.error(err.to_string()))?;
            let page = page.tags.unwrap_or_default();
            let Some(page_last) = page.last().cloned() else {
                break;
            };
            if last.as_ref() == Some(&page_last) {
                break;
            }
            tags.extend(page);
            last = Some(page_last);
        }
        Ok(tags)
    }

    /// Returns the `sha256:` digest of the manifest bytes `tag` names.
    async fn digest(&mut self, tag: &str) -> Result<String, DependencySetError> {
        let url = format!("{}/manifests/{tag}", self.target.api);
        let (headers, body) = self.get(&url, MANIFEST_TYPES).await?;
        let digest = sha256_prefixed(&body);
        let reported = headers
            .get("docker-content-digest")
            .map(|value| {
                value
                    .to_str()
                    .map_err(|err| self.target.error(err.to_string()))
            })
            .transpose()?;
        if let Some(reported) = reported
            && reported != digest
        {
            return Err(self.target.error(format!(
                "manifest for tag `{tag}` hashes to {digest}, but the registry reports {reported}"
            )));
        }
        Ok(digest)
    }

    /// Sends a GET, answering one bearer challenge with an anonymous pull token.
    async fn get(
        &mut self,
        url: &str,
        accept: &str,
    ) -> Result<(HeaderMap, Bytes), DependencySetError> {
        let (status, headers, body) = self.send(url, accept).await?;
        let (status, headers, body) = match (status, &self.token) {
            (StatusCode::UNAUTHORIZED, None) => {
                self.token = Some(self.pull_token(&headers).await?);
                self.send(url, accept).await?
            }
            _ => (status, headers, body),
        };
        if !status.is_success() {
            return Err(self.target.error(format!("GET {url} answered {status}")));
        }
        Ok((headers, body))
    }

    /// Sends one GET with the current token and reads the whole body.
    async fn send(
        &self,
        url: &str,
        accept: &str,
    ) -> Result<(StatusCode, HeaderMap, Bytes), DependencySetError> {
        let mut request = Request::builder()
            .method(Method::GET)
            .uri(url)
            .header(header::ACCEPT, accept);
        if let Some(token) = &self.token {
            request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        let request = request
            .body(Bytes::new())
            .map_err(|err| self.target.error(err.to_string()))?;
        let response = self
            .client
            .request_with_any_status(request)
            .await
            .map_err(|err| self.target.error(err.to_string()))?;
        let (parts, body) = response.into_parts();
        let body = bsmr_http::to_bytes(body)
            .await
            .map_err(|err| self.target.error(err.to_string()))?;
        Ok((parts.status, parts.headers, body))
    }

    /// Requests an anonymous pull token from the realm a `Bearer` challenge names.
    async fn pull_token(&self, headers: &HeaderMap) -> Result<String, DependencySetError> {
        let challenge = headers
            .get(header::WWW_AUTHENTICATE)
            .ok_or_else(|| {
                self.target
                    .error("401 without a WWW-Authenticate challenge".to_owned())
            })?
            .to_str()
            .map_err(|err| self.target.error(err.to_string()))?;
        let challenges = http_auth::parse_challenges(challenge)
            .map_err(|err| self.target.error(format!("unreadable challenge: {err}")))?;
        let Some(bearer) = challenges
            .iter()
            .find(|c| c.scheme.eq_ignore_ascii_case("bearer"))
        else {
            return Err(self.target.error(format!(
                "registry asks for `{challenge}`; only anonymous bearer tokens are supported"
            )));
        };
        let param = |key: &str| {
            bearer
                .params
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v.to_unescaped())
        };
        let realm = param("realm").ok_or_else(|| {
            self.target
                .error("bearer challenge without a realm".to_owned())
        })?;
        let mut url = url::Url::parse(&realm).map_err(|err| self.target.error(err.to_string()))?;
        if let Some(service) = param("service") {
            url.query_pairs_mut().append_pair("service", &service);
        }
        let scope = format!("repository:{}:pull", self.target.path);
        url.query_pairs_mut().append_pair("scope", &scope);
        let (status, _, body) = self.send(url.as_str(), "application/json").await?;
        if !status.is_success() {
            return Err(self
                .target
                .error(format!("token request answered {status}")));
        }
        let response: TokenResponse =
            serde_json::from_slice(&body).map_err(|err| self.target.error(err.to_string()))?;
        Ok(response.token)
    }
}
