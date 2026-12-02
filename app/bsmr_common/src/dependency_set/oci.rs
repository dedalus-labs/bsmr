//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Lists an OCI repository's version tags, reads a tag's digest, and downloads an image by digest
// over the distribution API.

use std::collections::BTreeSet;
use std::path::Path;

use bsmr_http::HttpClient;
use bsmr_http::HttpClientBuilder;
use bytes::Bytes;
use http::HeaderMap;
use http::Method;
use http::Request;
use http::StatusCode;
use http::header;
use serde::Deserialize;
use serde::Serialize;

use super::DependencySetError;
use super::newest_matching_tag;
use super::sha256_prefixed;
use super::validate_sha256_digest;

/// Tags requested per page of `tags/list`.
const PAGE_SIZE: usize = 1000;

/// Redirects followed per request. Registries send blob reads to storage hosts this way.
const MAX_REDIRECTS: usize = 10;

/// Index kinds, which list one manifest per platform.
const INDEX_TYPES: [&str; 2] = [
    "application/vnd.oci.image.index.v1+json",
    "application/vnd.docker.distribution.manifest.list.v2+json",
];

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
        let mut registry = Registry::open(&target, open_client(&target).await?);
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

/// Writes the image `reference` (`<registry>/<path>@sha256:...`) names for `platform`
/// (`<os>/<architecture>`) as an OCI image layout in the empty directory `output`.
///
/// Every byte is checked against the digest that names it, starting from the locked digest, so
/// the layout is the locked image whatever the registry serves. An index is narrowed to the
/// manifest for `platform`, which the layout's `index.json` then names.
pub async fn download_image(
    reference: &str,
    platform: &str,
    output: &Path,
) -> Result<(), DependencySetError> {
    let invalid = |reason: &str| DependencySetError::InvalidImage {
        name: reference.to_owned(),
        image: reference.to_owned(),
        reason: reason.to_owned(),
    };
    let (repository, digest) = reference
        .split_once('@')
        .ok_or_else(|| invalid("it must be `<registry>/<path>@sha256:<digest>`"))?;
    validate_sha256_digest("digest", digest)?;
    let (os, architecture) = platform
        .split_once('/')
        .ok_or_else(|| invalid("the platform must be `<os>/<architecture>`"))?;
    let target = Target::parse(reference, repository)?;
    let mut registry = Registry::open(&target, open_client(&target).await?);
    let (media_type, bytes) = registry.manifest(digest).await?;
    let (selected, manifest_bytes) = if INDEX_TYPES.contains(&media_type.as_str()) {
        let index: Index = target.decode(&bytes)?;
        let entry = index
            .manifests
            .into_iter()
            .find(|entry| {
                entry.platform.as_ref().is_some_and(|candidate| {
                    candidate.os == os && candidate.architecture == architecture
                })
            })
            .ok_or_else(|| target.error(format!("{digest} lists no manifest for {platform}")))?;
        let (_, manifest_bytes) = registry.manifest(&entry.digest).await?;
        (entry, manifest_bytes)
    } else {
        let descriptor = Descriptor {
            media_type,
            digest: digest.to_owned(),
            size: bytes.len() as u64,
            platform: Some(Platform {
                os: os.to_owned(),
                architecture: architecture.to_owned(),
                variant: None,
            }),
        };
        (descriptor, bytes)
    };
    let manifest: Manifest = target.decode(&manifest_bytes)?;
    let blobs = output.join("blobs").join("sha256");
    target
        .write(&blobs.join(&selected.digest[7..]), &manifest_bytes)
        .await?;
    for blob in std::iter::once(&manifest.config).chain(&manifest.layers) {
        let body = registry.blob(&blob.digest).await?;
        if body.len() as u64 != blob.size {
            return Err(target.error(format!(
                "blob {} is {} bytes, but its manifest says {}",
                blob.digest,
                body.len(),
                blob.size
            )));
        }
        target.write(&blobs.join(&blob.digest[7..]), &body).await?;
    }
    target
        .write(
            &output.join("oci-layout"),
            br#"{"imageLayoutVersion":"1.0.0"}"#,
        )
        .await?;
    let index = serde_json::json!({
        "schemaVersion": 2,
        "mediaType": INDEX_TYPES[0],
        "manifests": [selected],
    });
    target
        .write(&output.join("index.json"), index.to_string().as_bytes())
        .await
}

/// Opens an HTTP client that leaves redirects to [`Registry::get`], which drops the token
/// before following one to another host.
async fn open_client(target: &Target) -> Result<HttpClient, DependencySetError> {
    let mut builder = HttpClientBuilder::oss()
        .await
        .map_err(|err| target.error(err.to_string()))?;
    builder.with_max_redirects(0);
    Ok(builder.build())
}

/// The fields of an image index this client reads.
#[derive(Deserialize)]
struct Index {
    /// One manifest per platform.
    manifests: Vec<Descriptor>,
}

/// The fields of an image manifest this client reads.
#[derive(Deserialize)]
struct Manifest {
    /// The image config blob.
    config: Descriptor,
    /// Filesystem layer blobs, base first.
    layers: Vec<Descriptor>,
}

/// A content descriptor, as the image spec writes it.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Descriptor {
    /// Kind of the content.
    media_type: String,
    /// `sha256:` digest of the content.
    digest: String,
    /// Length of the content in bytes.
    size: u64,
    /// Platform an index entry runs on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    platform: Option<Platform>,
}

/// The platform an index entry runs on.
#[derive(Deserialize, Serialize)]
struct Platform {
    /// Operating system, such as `linux`.
    os: String,
    /// CPU architecture, such as `arm64`.
    architecture: String,
    /// CPU variant, such as `v8`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    variant: Option<String>,
}

/// The one field every manifest and index carries that names its kind.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MediaType {
    /// Kind of the document.
    media_type: String,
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

    /// Parses a registry document.
    fn decode<'de, T: Deserialize<'de>>(&self, bytes: &'de [u8]) -> Result<T, DependencySetError> {
        serde_json::from_slice(bytes).map_err(|err| self.error(err.to_string()))
    }

    /// Writes one file of an image layout, creating its directory.
    async fn write(&self, path: &Path, bytes: &[u8]) -> Result<(), DependencySetError> {
        let io = |err: std::io::Error| DependencySetError::Io {
            operation: "write",
            path: path.display().to_string(),
            message: err.to_string(),
        };
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(io)?;
        }
        tokio::fs::write(path, bytes).await.map_err(io)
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
    /// Opens a session for `target` over `client`.
    fn open(target: &'a Target, client: HttpClient) -> Self {
        Self {
            target,
            client,
            token: None,
        }
    }

    /// Returns the kind and bytes of the manifest or index `digest` names, checked against it.
    async fn manifest(&mut self, digest: &str) -> Result<(String, Bytes), DependencySetError> {
        validate_sha256_digest("digest", digest)?;
        let url = format!("{}/manifests/{digest}", self.target.api);
        let (_, body) = self.get(&url, MANIFEST_TYPES).await?;
        self.verify(digest, &body)?;
        let kind: MediaType = self.target.decode(&body)?;
        Ok((kind.media_type, body))
    }

    /// Returns the bytes of the blob `digest` names, checked against it.
    async fn blob(&mut self, digest: &str) -> Result<Bytes, DependencySetError> {
        validate_sha256_digest("digest", digest)?;
        let url = format!("{}/blobs/{digest}", self.target.api);
        let (_, body) = self.get(&url, "application/octet-stream").await?;
        self.verify(digest, &body)?;
        Ok(body)
    }

    /// Rejects content that does not hash to the digest it was requested by.
    fn verify(&self, digest: &str, body: &[u8]) -> Result<(), DependencySetError> {
        let actual = sha256_prefixed(body);
        if actual != digest {
            return Err(self.target.error(format!(
                "requested {digest}, but the content hashes to {actual}"
            )));
        }
        Ok(())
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
    ///
    /// Redirects lead to storage hosts that sign their own URLs, so they are followed without
    /// the token.
    async fn get(
        &mut self,
        url: &str,
        accept: &str,
    ) -> Result<(HeaderMap, Bytes), DependencySetError> {
        let (status, headers, body) = self.send(url, accept, true).await?;
        let (mut status, mut headers, mut body) = match (status, &self.token) {
            (StatusCode::UNAUTHORIZED, None) => {
                self.token = Some(self.pull_token(&headers).await?);
                self.send(url, accept, true).await?
            }
            _ => (status, headers, body),
        };
        let mut location =
            url::Url::parse(url).map_err(|err| self.target.error(err.to_string()))?;
        for _ in 0..MAX_REDIRECTS {
            if !status.is_redirection() {
                break;
            }
            let next = headers
                .get(header::LOCATION)
                .ok_or_else(|| {
                    self.target
                        .error(format!("GET {url} redirected without a Location"))
                })?
                .to_str()
                .map_err(|err| self.target.error(err.to_string()))?;
            location = location
                .join(next)
                .map_err(|err| self.target.error(err.to_string()))?;
            (status, headers, body) = self.send(location.as_str(), accept, false).await?;
        }
        if !status.is_success() {
            return Err(self.target.error(format!("GET {url} answered {status}")));
        }
        Ok((headers, body))
    }

    /// Sends one GET, with the current token when `authorized`, and reads the whole body.
    async fn send(
        &self,
        url: &str,
        accept: &str,
        authorized: bool,
    ) -> Result<(StatusCode, HeaderMap, Bytes), DependencySetError> {
        let mut request = Request::builder()
            .method(Method::GET)
            .uri(url)
            .header(header::ACCEPT, accept);
        if let Some(token) = self.token.as_ref().filter(|_| authorized) {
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
        let (status, _, body) = self.send(url.as_str(), "application/json", false).await?;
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
