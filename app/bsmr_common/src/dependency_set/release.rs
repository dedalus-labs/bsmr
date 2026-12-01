//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Resolves pinned third-party release binaries and verifies execution-host archives.

use std::fs;
use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use bsmr_http::HttpClient;
use bsmr_http::HttpClientBuilder;
use bytes::Bytes;
use futures::StreamExt;
use http::Method;
use http::Request;
use http::StatusCode;
use http::header;
use serde::Deserialize;
use sha2::Digest;
use sha2::Sha256;

use super::DependencySetError;
use super::ReleaseArchive;
use super::validate_sha256_digest;
use crate::cas_digest::RawDigest;
use crate::http::checksum::Checksum;

/// Execution hosts every pinned release must cover, in canonical `(os, arch)` order.
pub(crate) const SUPPORTED_HOSTS: [(&str, &str); 4] = [
    ("darwin", "amd64"),
    ("darwin", "arm64"),
    ("linux", "amd64"),
    ("linux", "arm64"),
];

/// User-Agent sent on release metadata and archive requests.
const USER_AGENT: &str = "Bessemer";

/// GitHub REST API media type and pinned API version.
const GITHUB_ACCEPT: &str = "application/vnd.github+json";
const GITHUB_API_VERSION: &str = "2022-11-28";

/// Returns the current execution host as `(os, arch)` in lockfile spelling.
pub(crate) fn current_host() -> Result<(&'static str, &'static str), DependencySetError> {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        "linux" => "linux",
        other => {
            return Err(DependencySetError::UnsupportedHost {
                os: other.to_owned(),
                arch: std::env::consts::ARCH.to_owned(),
            });
        }
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => {
            return Err(DependencySetError::UnsupportedHost {
                os: os.to_owned(),
                arch: other.to_owned(),
            });
        }
    };
    Ok((os, arch))
}

/// Picks the locked archive matching the current execution host.
pub(crate) fn host_archive<'a>(
    name: &str,
    archives: &'a [ReleaseArchive],
) -> Result<&'a ReleaseArchive, DependencySetError> {
    let (os, arch) = current_host()?;
    archives
        .iter()
        .find(|archive| archive.os == os && archive.arch == arch)
        .ok_or_else(|| {
            DependencySetError::InvalidLock(format!(
                "release `{name}` has no archive for execution host `{os}/{arch}`"
            ))
        })
}

/// Validates a `release` source string from `bsmr.toml` or `bsmr.lock`.
pub(crate) fn validate_source(name: &str, release: &str) -> Result<(), DependencySetError> {
    Target::parse(name, release).map(drop)
}

/// Validates an archive download URL recorded in `bsmr.lock` or returned by a release API.
pub(crate) fn validate_archive_url(name: &str, raw_url: &str) -> Result<(), DependencySetError> {
    let parsed = url::Url::parse(raw_url).map_err(|err| {
        DependencySetError::InvalidLock(format!(
            "release `{name}` archive URL `{raw_url}` is invalid: {err}"
        ))
    })?;
    let host = parsed.host_str().unwrap_or("");
    let allowed = match parsed.scheme() {
        "https" => !host.is_empty(),
        "http" => matches!(host, "localhost" | "127.0.0.1"),
        _ => false,
    };
    if !allowed {
        return Err(DependencySetError::InvalidLock(format!(
            "release `{name}` archive URL `{raw_url}` must use https (or http only for localhost/127.0.0.1)"
        )));
    }
    Ok(())
}

/// Resolves every supported execution host's archive for `release` at `version`.
pub(super) fn resolve_release(
    name: &str,
    release: &str,
    version: &semver::Version,
) -> Result<Vec<ReleaseArchive>, DependencySetError> {
    let target = Target::parse(name, release)?;
    block_on(async {
        let client = open_client(&target.source).await?;
        match &target.vendor {
            Vendor::HashiCorp { api_base, product } => {
                resolve_hashicorp(&client, &target, name, api_base, product, version).await
            }
            Vendor::GitHub {
                api_base,
                owner,
                repo,
            } => resolve_github(&client, &target, name, api_base, owner, repo, version).await,
        }
    })
}

/// Ensures the execution host's locked archive is cached in `~/.bsmr/http-v1` and matches `archive`.
///
/// Fails closed on any SHA-256 or byte-size mismatch and never publishes tampered bytes to cache.
pub(super) fn verify_host_archive(
    name: &str,
    archive: &ReleaseArchive,
) -> Result<(), DependencySetError> {
    let cache = cache_path(&archive.sha256)?;
    if cache.is_file() {
        let (actual_sha256, actual_size) = hash_file(&cache)?;
        if actual_sha256 == archive.sha256 && actual_size == archive.size {
            return Ok(());
        }
        fs::remove_file(&cache)
            .map_err(|err| io_error("remove corrupt cached archive", &cache, err))?;
        return Err(mismatch(name, archive, actual_sha256, actual_size));
    }
    block_on(async { download_and_cache(name, archive, &cache).await })
}

/// Where a release source's metadata API lives.
struct Target {
    source: String,
    vendor: Vendor,
}

/// Supported release metadata APIs.
enum Vendor {
    GitHub {
        api_base: String,
        owner: String,
        repo: String,
    },
    HashiCorp {
        api_base: String,
        product: String,
    },
}

impl Target {
    /// Parses `<owner>/<repo>` or `<host>/<owner>/<repo>` into a vendor API target.
    fn parse(name: &str, release: &str) -> Result<Self, DependencySetError> {
        let invalid = || DependencySetError::InvalidRelease {
            name: name.to_owned(),
            release: release.to_owned(),
            reason: "it must be `<owner>/<repo>` (such as `hashicorp/terraform` or \
                     `quarylabs/sqruff`) or `<host>/<owner>/<repo>`"
                .to_owned(),
        };
        if release.is_empty()
            || release.contains("://")
            || release.contains(['@', '?', '#', ' ', '\t', '\n', '\r'])
        {
            return Err(invalid());
        }
        let segments: Vec<&str> = release.split('/').collect();
        let vendor = match segments.as_slice() {
            [owner, repo] if is_segment(owner) && is_segment(repo) => match *owner {
                "hashicorp" | "releases.hashicorp.com" => Vendor::HashiCorp {
                    api_base: "https://releases.hashicorp.com".to_owned(),
                    product: (*repo).to_owned(),
                },
                _ if owner.contains('.') => return Err(invalid()),
                _ => Vendor::GitHub {
                    api_base: "https://api.github.com".to_owned(),
                    owner: (*owner).to_owned(),
                    repo: (*repo).to_owned(),
                },
            },
            [host, owner, repo] if is_host(host) && is_segment(owner) && is_segment(repo) => {
                let api_base = if *host == "github.com" {
                    "https://api.github.com".to_owned()
                } else {
                    format!("{}://{host}", host_scheme(host))
                };
                if *host != "github.com" && *owner == "hashicorp" {
                    Vendor::HashiCorp {
                        api_base,
                        product: (*repo).to_owned(),
                    }
                } else {
                    Vendor::GitHub {
                        api_base,
                        owner: (*owner).to_owned(),
                        repo: (*repo).to_owned(),
                    }
                }
            }
            _ => return Err(invalid()),
        };
        Ok(Self {
            source: release.to_owned(),
            vendor,
        })
    }

    /// Builds a release request error naming this source.
    fn error(&self, message: String) -> DependencySetError {
        release_error(&self.source, message)
    }
}

/// Checks whether `segment` is a safe path segment for a repository owner or name.
fn is_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Checks whether `host` names a hostname or `host:port`.
fn is_host(host: &str) -> bool {
    (host == "localhost" || host.contains('.') || host.contains(':'))
        && !host.starts_with(':')
        && !host.ends_with(':')
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b':'))
}

/// Uses plain HTTP only for loopback hosts, matching `oci.rs`.
fn host_scheme(host: &str) -> &'static str {
    let hostname = host.split_once(':').map_or(host, |(h, _)| h);
    match hostname {
        "localhost" | "127.0.0.1" => "http",
        _ => "https",
    }
}

/// HashiCorp release index JSON (`/<product>/<version>/index.json`).
#[derive(Deserialize)]
struct HashiCorpRelease {
    builds: Vec<HashiCorpBuild>,
}

/// One host build from HashiCorp's release index JSON.
#[derive(Deserialize)]
struct HashiCorpBuild {
    os: String,
    arch: String,
    url: String,
}

/// GitHub Releases JSON response for one tag.
#[derive(Deserialize)]
struct GitHubRelease {
    assets: Vec<GitHubAsset>,
}

/// One downloadable asset from GitHub Releases JSON.
#[derive(Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
    size: u64,
    #[serde(default)]
    digest: Option<String>,
}

/// Resolves all four supported hosts from a HashiCorp release index JSON.
async fn resolve_hashicorp(
    client: &HttpClient,
    target: &Target,
    name: &str,
    api_base: &str,
    product: &str,
    version: &semver::Version,
) -> Result<Vec<ReleaseArchive>, DependencySetError> {
    let index_url = format!("{api_base}/{product}/{version}/index.json");
    let body = fetch_json_if_found(client, target, &index_url, false)
        .await?
        .ok_or_else(|| target.error(format!("GET {index_url} answered 404 Not Found")))?;
    let release: HashiCorpRelease =
        serde_json::from_slice(&body).map_err(|err| target.error(err.to_string()))?;

    let mut archives = Vec::with_capacity(SUPPORTED_HOSTS.len());
    for &(os, arch) in &SUPPORTED_HOSTS {
        let mut matches = release
            .builds
            .iter()
            .filter(|b| b.os == os && b.arch == arch);
        let Some(build) = matches.next() else {
            return Err(target.error(format!("no build for {os}/{arch} in `{index_url}`")));
        };
        if matches.next().is_some() {
            return Err(target.error(format!("multiple builds for {os}/{arch} in `{index_url}`")));
        }
        validate_archive_url(name, &build.url)?;
        let (sha256, size) = download_stream(client, &build.url, &target.source, None).await?;
        archives.push(ReleaseArchive {
            os: os.to_owned(),
            arch: arch.to_owned(),
            url: build.url.clone(),
            sha256,
            size,
        });
    }
    Ok(archives)
}

/// Resolves all four supported hosts from a GitHub Releases JSON endpoint.
async fn resolve_github(
    client: &HttpClient,
    target: &Target,
    name: &str,
    api_base: &str,
    owner: &str,
    repo: &str,
    version: &semver::Version,
) -> Result<Vec<ReleaseArchive>, DependencySetError> {
    let candidates = [
        format!("v{version}"),
        version.to_string(),
        format!("{name}-{version}"),
        format!("{name}-v{version}"),
    ];
    let mut release: Option<GitHubRelease> = None;
    for tag in &candidates {
        let url = format!("{api_base}/repos/{owner}/{repo}/releases/tags/{tag}");
        if let Some(body) = fetch_json_if_found(client, target, &url, true).await? {
            release =
                Some(serde_json::from_slice(&body).map_err(|err| target.error(err.to_string()))?);
            break;
        }
    }
    let Some(release) = release else {
        return Err(target.error(format!(
            "no release found for version {version} (tried tags: {})",
            candidates.join(", ")
        )));
    };

    let mut archives = Vec::with_capacity(SUPPORTED_HOSTS.len());
    for &(os, arch) in &SUPPORTED_HOSTS {
        let asset = select_github_asset(target, name, &release.assets, os, arch)?;
        validate_archive_url(name, &asset.browser_download_url)?;
        let (sha256, size) = match &asset.digest {
            Some(digest) => {
                validate_sha256_digest("release archive sha256", digest)?;
                (digest.clone(), asset.size)
            }
            None => {
                let (sha256, size) =
                    download_stream(client, &asset.browser_download_url, &target.source, None)
                        .await?;
                if asset.size != 0 && size != asset.size {
                    return Err(target.error(format!(
                        "asset `{}` reported {} bytes, but downloaded {size} bytes",
                        asset.name, asset.size
                    )));
                }
                (sha256, size)
            }
        };
        archives.push(ReleaseArchive {
            os: os.to_owned(),
            arch: arch.to_owned(),
            url: asset.browser_download_url.clone(),
            sha256,
            size,
        });
    }
    Ok(archives)
}

/// Deterministic tie-breaking rank `(exact_arch, name_prefix, libc, archive_format)`.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
struct AssetRank(u8, u8, u8, u8);

/// Picks the single best GitHub release asset for `(os, arch)`, failing closed on absence or tie.
fn select_github_asset<'a>(
    target: &Target,
    dep_name: &str,
    assets: &'a [GitHubAsset],
    os: &str,
    arch: &str,
) -> Result<&'a GitHubAsset, DependencySetError> {
    let mut ranked: Vec<(AssetRank, &'a GitHubAsset)> = assets
        .iter()
        .filter_map(|asset| {
            classify_asset(&asset.name, dep_name, os, arch).map(|rank| (rank, asset))
        })
        .collect();
    ranked.sort_by_key(|(rank, _)| *rank);
    let Some((best_rank, best)) = ranked.first().copied() else {
        return Err(target.error(format!("no release asset matched {os}/{arch}")));
    };
    if let Some((second_rank, second)) = ranked.get(1)
        && *second_rank == best_rank
    {
        return Err(target.error(format!(
            "ambiguous release assets for {os}/{arch}: `{}` and `{}`",
            best.name, second.name
        )));
    }
    Ok(best)
}

/// Classifies an asset name for `(os, arch)` and returns a preference rank, or `None` if ineligible.
fn classify_asset(
    filename: &str,
    dep_name: &str,
    target_os: &str,
    target_arch: &str,
) -> Option<AssetRank> {
    let lower = filename.to_ascii_lowercase();
    let (stem, format_rank) = strip_archive_format(&lower)?;
    let tokens: Vec<&str> = stem
        .split(['-', '_', '.'])
        .filter(|t| !t.is_empty())
        .collect();

    let mut matched_os: Option<&str> = None;
    let mut matched_arch: Option<(&str, u8)> = None;
    let mut libc_rank: u8 = 0;

    let mut idx = 0;
    while idx < tokens.len() {
        match tokens[idx] {
            "darwin" | "macos" | "osx" => set_unique(&mut matched_os, "darwin")?,
            "linux" => set_unique(&mut matched_os, "linux")?,
            "windows" | "win32" | "win64" | "freebsd" | "openbsd" | "netbsd" | "illumos"
            | "solaris" | "android" => return None,
            "x86" if tokens.get(idx + 1) == Some(&"64") => {
                set_unique(&mut matched_arch, ("amd64", 0))?;
                idx += 1;
            }
            "amd64" | "x64" => set_unique(&mut matched_arch, ("amd64", 0))?,
            "arm64" | "aarch64" => set_unique(&mut matched_arch, ("arm64", 0))?,
            "universal" if matched_arch.is_none() => matched_arch = Some(("universal", 1)),
            "386" | "i386" | "i686" | "x86" | "arm" | "armv6" | "armv7" | "armv7l" | "ppc64"
            | "ppc64le" | "s390x" | "riscv64" | "riscv64gc" | "loongarch64" | "mips" | "mips64" => {
                return None;
            }
            "gnu" => libc_rank = 1,
            "musl" => libc_rank = 2,
            _ => {}
        }
        idx += 1;
    }

    if matched_os != Some(target_os) {
        return None;
    }
    let (arch, exact_arch_rank) = matched_arch?;
    if arch != target_arch && !(target_os == "darwin" && arch == "universal") {
        return None;
    }
    let name_rank = u8::from(!lower.starts_with(&dep_name.to_ascii_lowercase()));
    Some(AssetRank(
        exact_arch_rank,
        name_rank,
        libc_rank,
        format_rank,
    ))
}

/// Records `value` into `slot`, returning `None` if `slot` already holds a different value.
fn set_unique<T: Eq>(slot: &mut Option<T>, value: T) -> Option<()> {
    if slot.as_ref().is_some_and(|prev| *prev != value) {
        return None;
    }
    *slot = Some(value);
    Some(())
}

/// Strips a supported archive extension or accepts an extensionless binary filename.
fn strip_archive_format(lower: &str) -> Option<(&str, u8)> {
    const ARCHIVE_EXTS: [(&str, u8); 7] = [
        (".tar.gz", 0),
        (".tgz", 0),
        (".tar.xz", 1),
        (".txz", 1),
        (".zip", 2),
        (".tar.bz2", 3),
        (".tbz2", 3),
    ];
    for (ext, rank) in ARCHIVE_EXTS {
        if let Some(stem) = lower.strip_suffix(ext) {
            return Some((stem, rank));
        }
    }
    // Reject checksums, signatures, installers, and other non-binary extensions while allowing
    // raw binaries such as `controller-gen-linux-arm64` or `tool-1.2.3-linux-amd64`.
    let tail = lower
        .rsplit_once(['-', '_'])
        .map_or(lower, |(_, suffix)| suffix);
    match tail.rsplit_once('.') {
        None
        | Some((
            _,
            "amd64" | "arm64" | "x86_64" | "aarch64" | "darwin" | "linux" | "gnu" | "musl",
        )) => Some((lower, 4)),
        Some(_) => None,
    }
}

/// Opens an `HttpClient` configured with redirect handling, matching `oci.rs`.
async fn open_client(label: &str) -> Result<HttpClient, DependencySetError> {
    let mut builder = HttpClientBuilder::oss()
        .await
        .map_err(|err| release_error(label, err.to_string()))?;
    builder.with_max_redirects(10);
    Ok(builder.build())
}

/// Fetches a JSON document, returning `Ok(None)` only on `404 Not Found`.
async fn fetch_json_if_found(
    client: &HttpClient,
    target: &Target,
    url: &str,
    github: bool,
) -> Result<Option<Bytes>, DependencySetError> {
    let mut builder = Request::builder()
        .method(Method::GET)
        .uri(url)
        .header(header::USER_AGENT, USER_AGENT);
    if github {
        builder = builder
            .header(header::ACCEPT, GITHUB_ACCEPT)
            .header("X-GitHub-Api-Version", GITHUB_API_VERSION);
        if url.starts_with("https://api.github.com/")
            && let Some(token) = github_token()
        {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
    } else {
        // HashiCorp's release endpoint answers 406 to `Accept: application/json`.
        builder = builder.header(header::ACCEPT, "*/*");
    }
    let request = builder
        .body(Bytes::new())
        .map_err(|err| target.error(err.to_string()))?;
    let response = client
        .request_with_any_status(request)
        .await
        .map_err(|err| target.error(err.to_string()))?;
    let status = response.status();
    if status == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !status.is_success() {
        return Err(target.error(format!("GET {url} answered {status}")));
    }
    let body = bsmr_http::to_bytes(response.into_body())
        .await
        .map_err(|err| target.error(err.to_string()))?;
    Ok(Some(body))
}

/// Reads an optional GitHub API token from the environment to avoid unauthenticated rate limits.
fn github_token() -> Option<String> {
    std::env::var("GITHUB_TOKEN")
        .or_else(|_| std::env::var("GH_TOKEN"))
        .ok()
        .filter(|value| !value.trim().is_empty())
}

/// Downloads `url` while streaming bytes into SHA-256 and an optional output file.
async fn download_stream(
    client: &HttpClient,
    url: &str,
    label: &str,
    mut sink: Option<(&mut File, &Path)>,
) -> Result<(String, u64), DependencySetError> {
    let request = Request::builder()
        .method(Method::GET)
        .uri(url)
        .header(header::USER_AGENT, USER_AGENT)
        .body(Bytes::new())
        .map_err(|err| release_error(label, err.to_string()))?;
    let response = client
        .request(request)
        .await
        .map_err(|err| release_error(label, err.to_string()))?;
    let mut body = response.into_body();
    let mut hasher = Sha256::new();
    let mut size: u64 = 0;
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|err| release_error(label, err.to_string()))?;
        if let Some((file, path)) = sink.as_mut() {
            file.write_all(&chunk)
                .map_err(|err| io_error("write temporary", path, err))?;
        }
        hasher.update(&chunk);
        size += chunk.len() as u64;
    }
    let sha256 = format!("sha256:{}", RawDigest::Sha256(hasher.finalize().into()));
    Ok((sha256, size))
}

/// Downloads `archive.url` into a temp file beside `cache`, verifies SHA-256 and size, and persists.
async fn download_and_cache(
    name: &str,
    archive: &ReleaseArchive,
    cache: &Path,
) -> Result<(), DependencySetError> {
    let client = open_client(&archive.url).await?;
    let parent = cache.parent().ok_or_else(|| DependencySetError::Io {
        operation: "resolve cache directory",
        path: cache.display().to_string(),
        message: "cache path must have a parent directory".to_owned(),
    })?;
    fs::create_dir_all(parent).map_err(|e| io_error("create cache directory", parent, e))?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)
        .map_err(|e| io_error("create temporary", parent, e))?;
    let temp_path = temporary.path().to_path_buf();
    let (actual_sha256, actual_size) = download_stream(
        &client,
        &archive.url,
        &archive.url,
        Some((temporary.as_file_mut(), &temp_path)),
    )
    .await?;
    if actual_sha256 != archive.sha256 || actual_size != archive.size {
        return Err(mismatch(name, archive, actual_sha256, actual_size));
    }
    temporary
        .as_file()
        .sync_all()
        .map_err(|e| io_error("sync temporary", temporary.path(), e))?;
    temporary
        .persist(cache)
        .map_err(|e| io_error("publish cache entry", cache, e.error))?;
    Ok(())
}

/// Computes `sha256:<64hex>` and byte length for an existing file on disk.
fn hash_file(path: &Path) -> Result<(String, u64), DependencySetError> {
    let mut file = File::open(path).map_err(|e| io_error("open cached archive", path, e))?;
    let mut hasher = Sha256::new();
    let size = std::io::copy(&mut file, &mut hasher)
        .map_err(|e| io_error("read cached archive", path, e))?;
    let sha256 = format!("sha256:{}", RawDigest::Sha256(hasher.finalize().into()));
    Ok((sha256, size))
}

/// Resolves the shared `~/.bsmr/http-v1` path for a `sha256:`-prefixed archive digest.
fn cache_path(sha256: &str) -> Result<PathBuf, DependencySetError> {
    let hex =
        sha256
            .strip_prefix("sha256:")
            .ok_or_else(|| DependencySetError::InvalidSha256Digest {
                field: "release archive sha256",
                value: sha256.to_owned(),
                reason: "must start with `sha256:`".to_owned(),
            })?;
    let checksum = Checksum::Sha256(Arc::from(hex));
    crate::http::cache::path(&checksum).map_err(|err| DependencySetError::Io {
        operation: "locate the bsmr HTTP cache",
        path: "~/.bsmr/http-v1".to_owned(),
        message: err.to_string(),
    })
}

/// Runs `future` on the active Tokio runtime when called from a blocking worker, or creates one.
fn block_on<F, T>(future: F) -> Result<T, DependencySetError>
where
    F: std::future::Future<Output = Result<T, DependencySetError>>,
{
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        return handle.block_on(future);
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| release_error("runtime", err.to_string()))?;
    runtime.block_on(future)
}

/// Builds a release request error.
fn release_error(release: &str, message: String) -> DependencySetError {
    DependencySetError::Release {
        release: release.to_owned(),
        message,
    }
}

/// Builds a filesystem I/O error naming `operation` and `path`.
fn io_error(operation: &'static str, path: &Path, err: std::io::Error) -> DependencySetError {
    DependencySetError::Io {
        operation,
        path: path.display().to_string(),
        message: err.to_string(),
    }
}

/// Builds a fail-closed archive verification mismatch error.
fn mismatch(
    name: &str,
    archive: &ReleaseArchive,
    actual_sha256: String,
    actual_size: u64,
) -> DependencySetError {
    DependencySetError::ArchiveMismatch {
        name: name.to_owned(),
        url: archive.url.clone(),
        expected_sha256: archive.sha256.clone(),
        actual_sha256,
        expected_size: archive.size,
        actual_size,
    }
}
