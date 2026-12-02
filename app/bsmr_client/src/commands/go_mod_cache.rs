//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Fetches, h1-verifies, and caches Go modules from go.sum into Bessemer state.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::OnceLock;

use bsmr_common::cas_digest::CasDigestConfig;
use bsmr_common::cas_digest::DigestAlgorithm;
use bsmr_common::go_modules::GoModuleError;
use bsmr_common::go_modules::GoSum;
use bsmr_common::go_modules::escape_module_path;
use bsmr_common::go_modules::extract_zip_to;
use bsmr_common::go_modules::file_url_to_path;
use bsmr_common::go_modules::go_proxy_from_toolchain;
use bsmr_common::go_modules::h1_cache_hex;
use bsmr_common::go_modules::hash_mod;
use bsmr_common::go_modules::hash_zip;
use bsmr_common::go_modules::module_mod_url;
use bsmr_common::go_modules::module_zip_url;
use bsmr_common::http::cache as http_cache;
use bsmr_common::http::checksum::Checksum;
use bsmr_common::invocation_roots::home_bsmr_dir;
use bsmr_http::HttpClient;
use bsmr_http::HttpClientBuilder;
use futures::StreamExt;
use futures::stream;

const MAX_CONCURRENT_FETCHES: usize = 16;
const VERIFIED_MARKER: &str = ".bsmr-verified";

/// Verified `go.sum` table and resolved proxy download URLs for one synchronization.
pub(crate) struct VerifiedModCache {
    /// Parsed `go.sum` hashes used to validate every external package returned by `go list`.
    pub(crate) go_sum: GoSum,
    /// Proxy `.zip` URL that satisfied each `(module, version)` entry.
    pub(crate) zip_urls: BTreeMap<(String, String), String>,
}

/// Shared state passed to concurrent module fetch tasks.
struct FetchContext {
    client: HttpClient,
    proxies: Vec<String>,
    cache_root: PathBuf,
    module_root: PathBuf,
    gomodcache: PathBuf,
    digest_config: CasDigestConfig,
}

/// Fail-closed errors raised while populating Bessemer's verified Go module cache.
#[derive(Debug, bsmr_error::Error)]
#[bsmr(tag = Input)]
pub(crate) enum GoModCacheError {
    #[error(transparent)]
    Module(GoModuleError),
    #[error("{0}")]
    ChecksumMismatch(String),
    #[error("{0}")]
    Fetch(String),
    #[error("failed to initialize HTTP client for Go module proxy: {0}")]
    HttpClient(String),
    #[error("failed to {operation} at `{}`: {message}", path.display())]
    Io {
        operation: &'static str,
        path: PathBuf,
        message: String,
    },
    #[error("failed to resolve Bessemer Go module cache path: {0}")]
    CachePath(String),
    #[error("shared HTTP module cache verification failed: {0}")]
    Cache(String),
}

/// Returns the SHA-256 CAS digest config used when verifying shared HTTP cache entries.
fn http_cache_digest_config() -> Result<CasDigestConfig, GoModCacheError> {
    static CONFIG: OnceLock<CasDigestConfig> = OnceLock::new();
    if let Some(config) = CONFIG.get() {
        return Ok(*config);
    }
    let config = CasDigestConfig::leak_new(vec![DigestAlgorithm::Sha256], None)
        .map_err(|e| GoModCacheError::Cache(e.to_string()))?;
    let _ = CONFIG.set(config);
    Ok(config)
}

impl From<GoModuleError> for GoModCacheError {
    fn from(error: GoModuleError) -> Self {
        Self::Module(error)
    }
}

/// Populates `gomodcache` with symlinks and metadata strictly for modules verified by `go.sum`.
///
/// Verified `.zip` archives are stored in `~/.bsmr/http-v1/go-h1/...` so daemon `download_file`
/// actions hit them locally without re-downloading. Extracted module trees live in
/// `~/.bsmr/go-mod-v1/src/...`, never inside the user's project tree.
pub(crate) async fn prepare_verified_gomodcache(
    module_root: &Path,
    go_binary: &Path,
    gomodcache: &Path,
) -> Result<VerifiedModCache, GoModCacheError> {
    let go_sum = GoSum::load_from_root(module_root, go_binary)?;
    if go_sum.zip_hashes().is_empty() && go_sum.mod_hashes().is_empty() {
        return Ok(VerifiedModCache {
            go_sum,
            zip_urls: BTreeMap::new(),
        });
    }
    let proxies = go_proxy_from_toolchain(go_binary)?;
    let digest_config = http_cache_digest_config()?;
    let cache_root = home_bsmr_dir()
        .map_err(|e| GoModCacheError::CachePath(e.to_string()))?
        .as_path()
        .join("go-mod-v1");
    let mut builder = HttpClientBuilder::oss()
        .await
        .map_err(|e| GoModCacheError::HttpClient(e.to_string()))?;
    builder.with_max_redirects(10);
    let ctx = Arc::new(FetchContext {
        client: builder.build(),
        proxies,
        cache_root,
        module_root: module_root.to_owned(),
        gomodcache: gomodcache.to_owned(),
        digest_config,
    });

    let mod_results: Vec<Result<(), GoModCacheError>> = stream::iter(go_sum.mod_hashes().iter())
        .map(|((m, v), h)| {
            let (ctx, m, v, h) = (Arc::clone(&ctx), m.clone(), v.clone(), h.clone());
            async move { ensure_mod_file(&ctx, &m, &v, &h).await }
        })
        .buffer_unordered(MAX_CONCURRENT_FETCHES)
        .collect()
        .await;
    for result in mod_results {
        result?;
    }

    let zip_results: Vec<Result<((String, String), String), GoModCacheError>> =
        stream::iter(go_sum.zip_hashes().iter())
            .map(|((m, v), h)| {
                let (ctx, m, v, h) = (Arc::clone(&ctx), m.clone(), v.clone(), h.clone());
                async move {
                    let url = ensure_zip_module(&ctx, &m, &v, &h).await?;
                    Ok(((m, v), url))
                }
            })
            .buffer_unordered(MAX_CONCURRENT_FETCHES)
            .collect()
            .await;

    let mut zip_urls = BTreeMap::new();
    for result in zip_results {
        let (key, url) = result?;
        zip_urls.insert(key, url);
    }
    Ok(VerifiedModCache { go_sum, zip_urls })
}

/// Ensures one verified `.mod` file is cached and linked into `gomodcache`.
async fn ensure_mod_file(
    ctx: &FetchContext,
    module: &str,
    version: &str,
    expected_h1: &str,
) -> Result<(), GoModCacheError> {
    let hex_key = h1_cache_hex(expected_h1)?;
    let cached = ctx
        .cache_root
        .join("mod")
        .join(&hex_key[..2])
        .join(format!("{hex_key}.mod"));
    let has_valid_cache = match fs::read(&cached) {
        Ok(bytes) => {
            let actual = hash_mod(&bytes);
            if actual != expected_h1 {
                drop(fs::remove_file(&cached));
                return Err(checksum_mismatch(
                    module,
                    version,
                    "/go.mod",
                    expected_h1,
                    &actual,
                    &ctx.module_root,
                ));
            }
            true
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(io_err("read cached .mod", &cached, error)),
    };
    if !has_valid_cache {
        let urls: Vec<String> = ctx
            .proxies
            .iter()
            .map(|p| module_mod_url(p, module, version))
            .collect();
        let (bytes, _) = fetch_from_proxies(&ctx.client, &urls, module, version, "/go.mod").await?;
        let actual = hash_mod(&bytes);
        if actual != expected_h1 {
            return Err(checksum_mismatch(
                module,
                version,
                "/go.mod",
                expected_h1,
                &actual,
                &ctx.module_root,
            ));
        }
        atomic_write_file(&cached, &bytes)?;
    }
    let dest = ctx
        .gomodcache
        .join("cache/download")
        .join(escape_module_path(module))
        .join("@v")
        .join(format!("{}.mod", escape_module_path(version)));
    symlink_entry(&cached, &dest, false)
}

/// Ensures one verified module `.zip` is cached in `http-v1`, extracted, and linked into `gomodcache`.
async fn ensure_zip_module(
    ctx: &FetchContext,
    module: &str,
    version: &str,
    expected_h1: &str,
) -> Result<String, GoModCacheError> {
    let hex_key = h1_cache_hex(expected_h1)?;
    let checksum = Checksum::from_options(None, None, Some(expected_h1))
        .map_err(|e| GoModCacheError::CachePath(e.to_string()))?;
    let zip_cache =
        http_cache::path(&checksum).map_err(|e| GoModCacheError::CachePath(e.to_string()))?;
    let src_cache = ctx
        .cache_root
        .join("src")
        .join(&hex_key[..2])
        .join(&hex_key);
    let marker = src_cache.join(VERIFIED_MARKER);
    let urls: Vec<String> = ctx
        .proxies
        .iter()
        .map(|p| module_zip_url(p, module, version))
        .collect();

    let mut resolved_url = urls[0].clone();
    let src_ready = match fs::read_to_string(&marker) {
        Ok(content) => content.trim() == expected_h1,
        // Cache miss: marker does not exist until atomic extraction completes.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(io_err("read verified marker", &marker, error)),
    };

    if !(zip_cache.is_file() && src_ready) {
        let scratch = tempfile::Builder::new()
            .prefix("bsmr-go-zip-")
            .tempdir()
            .map_err(|e| io_err("create zip scratch dir", &ctx.cache_root, e))?;
        let temp_zip = scratch.path().join("module.zip");
        let zip_bytes =
            match http_cache::restore(&zip_cache, &temp_zip, &checksum, ctx.digest_config)
                .map_err(|e| GoModCacheError::Cache(e.to_string()))?
            {
                Some(_) => {
                    fs::read(&temp_zip).map_err(|e| io_err("read restored zip", &temp_zip, e))?
                }
                None => {
                    let (bytes, url) =
                        fetch_from_proxies(&ctx.client, &urls, module, version, "").await?;
                    let actual = hash_zip(&bytes)?;
                    if actual != expected_h1 {
                        return Err(checksum_mismatch(
                            module,
                            version,
                            "",
                            expected_h1,
                            &actual,
                            &ctx.module_root,
                        ));
                    }
                    fs::write(&temp_zip, &bytes)
                        .map_err(|e| io_err("stage downloaded zip", &temp_zip, e))?;
                    http_cache::import(&zip_cache, &temp_zip, &checksum, ctx.digest_config)
                        .map_err(|e| GoModCacheError::Cache(e.to_string()))?;
                    resolved_url = url;
                    bytes
                }
            };
        if !src_ready {
            extract_atomically(&zip_bytes, module, version, expected_h1, &src_cache)?;
        }
    }

    let escaped_mod = escape_module_path(module);
    let escaped_ver = escape_module_path(version);
    symlink_entry(
        &src_cache,
        &ctx.gomodcache.join(format!("{escaped_mod}@{escaped_ver}")),
        true,
    )?;
    let ziphash = ctx
        .gomodcache
        .join("cache/download")
        .join(&escaped_mod)
        .join("@v")
        .join(format!("{escaped_ver}.ziphash"));
    atomic_write_file(&ziphash, format!("{expected_h1}\n").as_bytes())?;
    Ok(resolved_url)
}

/// Downloads bytes from the first proxy URL that returns HTTP 2xx or a readable `file://` path.
async fn fetch_from_proxies(
    client: &HttpClient,
    urls: &[String],
    module: &str,
    version: &str,
    suffix: &'static str,
) -> Result<(Vec<u8>, String), GoModCacheError> {
    let mut last_error = String::from("no proxy URLs configured");
    let mut last_url = String::new();
    for url in urls {
        last_url = url.clone();
        if url.starts_with("file://") {
            let path = file_url_to_path(url)?;
            match fs::read(&path) {
                Ok(bytes) => return Ok((bytes, url.clone())),
                Err(error) => {
                    last_error = error.to_string();
                    continue;
                }
            }
        }
        match client.get(url).await {
            Ok(response) if response.status().is_success() => {
                match bsmr_http::to_bytes(response.into_body()).await {
                    Ok(bytes) => return Ok((bytes.to_vec(), url.clone())),
                    Err(error) => last_error = error.to_string(),
                }
            }
            Ok(response) => last_error = format!("HTTP {}", response.status()),
            Err(error) => last_error = error.to_string(),
        }
    }
    Err(GoModCacheError::Fetch(format!(
        "failed to fetch Go module {module}@{version}{suffix} from {last_url}: {last_error}; verify GOPROXY and go.sum"
    )))
}

/// Formats an actionable `go.sum` checksum mismatch error.
fn checksum_mismatch(
    module: &str,
    version: &str,
    suffix: &'static str,
    expected: &str,
    actual: &str,
    module_root: &Path,
) -> GoModCacheError {
    GoModCacheError::ChecksumMismatch(format!(
        "go.sum checksum mismatch for {module}@{version}{suffix}: expected {expected}, got {actual}; verify go.sum or run `go mod tidy` in `{}`",
        module_root.display()
    ))
}

/// Extracts a verified module zip into a sibling temporary directory, then atomically renames it.
fn extract_atomically(
    zip_bytes: &[u8],
    module: &str,
    version: &str,
    expected_h1: &str,
    dest: &Path,
) -> Result<(), GoModCacheError> {
    let parent = parent_dir(dest)?;
    fs::create_dir_all(parent).map_err(|e| io_err("create cache parent", parent, e))?;
    let staging = tempfile::Builder::new()
        .prefix("extract-")
        .tempdir_in(parent)
        .map_err(|e| io_err("create staging dir", parent, e))?;
    extract_zip_to(zip_bytes, &format!("{module}@{version}/"), staging.path())?;
    fs::write(
        staging.path().join(VERIFIED_MARKER),
        format!("{expected_h1}\n"),
    )
    .map_err(|e| io_err("write verified marker", staging.path(), e))?;
    let staged_path = staging.keep();
    match fs::rename(&staged_path, dest) {
        Ok(()) => Ok(()),
        Err(_) if dest.join(VERIFIED_MARKER).is_file() => {
            drop(fs::remove_dir_all(&staged_path));
            Ok(())
        }
        Err(error) => {
            drop(fs::remove_dir_all(&staged_path));
            Err(io_err("publish extracted module", dest, error))
        }
    }
}

/// Atomically writes `bytes` to `path` via a sibling temporary file.
fn atomic_write_file(path: &Path, bytes: &[u8]) -> Result<(), GoModCacheError> {
    let parent = parent_dir(path)?;
    fs::create_dir_all(parent).map_err(|e| io_err("create parent dir", parent, e))?;
    let mut temp =
        tempfile::NamedTempFile::new_in(parent).map_err(|e| io_err("create temp file", path, e))?;
    temp.write_all(bytes)
        .map_err(|e| io_err("write temp file", path, e))?;
    temp.persist(path)
        .map_err(|e| io_err("persist file", path, e.error))?;
    Ok(())
}

/// Symlinks a cached file or extracted module directory into the scratch `GOMODCACHE` view.
fn symlink_entry(src: &Path, dest: &Path, is_dir: bool) -> Result<(), GoModCacheError> {
    let parent = parent_dir(dest)?;
    fs::create_dir_all(parent).map_err(|e| io_err("create cache link parent", parent, e))?;
    if dest.symlink_metadata().is_ok() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        let _ = is_dir;
        std::os::unix::fs::symlink(src, dest).map_err(|e| io_err("symlink cached entry", dest, e))
    }
    #[cfg(not(unix))]
    {
        if is_dir {
            std::os::windows::fs::symlink_dir(src, dest)
                .map_err(|e| io_err("symlink module dir", dest, e))
        } else {
            fs::copy(src, dest)
                .map(|_| ())
                .map_err(|e| io_err("copy cached file", dest, e))
        }
    }
}

/// Returns the parent directory of `path`, failing closed if absent.
fn parent_dir(path: &Path) -> Result<&Path, GoModCacheError> {
    path.parent()
        .ok_or_else(|| io_err("resolve parent", path, std::io::Error::other("no parent")))
}

/// Wraps a filesystem error with its operation and path.
fn io_err(operation: &'static str, path: &Path, error: std::io::Error) -> GoModCacheError {
    GoModCacheError::Io {
        operation,
        path: path.to_owned(),
        message: error.to_string(),
    }
}
