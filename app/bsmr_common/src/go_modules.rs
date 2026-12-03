//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Parses go.sum files, encodes Go module proxy URLs, and verifies h1 module hashes.

mod zip;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use bsmr_core::fs::output_path::BSMR_OUTPUT_ROOT;
use serde::Deserialize;
use sha2::Digest;
use sha2::Sha256;
pub use zip::extract_zip_to;
pub use zip::hash_zip;

/// Default Go module proxy used when `GOPROXY` is unset.
pub const DEFAULT_GOPROXY: &str = "https://proxy.golang.org";

/// Fail-closed errors raised while parsing `go.sum`, computing `h1:` digests, or unpacking module zips.
#[derive(Debug, bsmr_error::Error)]
#[bsmr(tag = Input)]
pub enum GoModuleError {
    #[error("invalid go.sum entry at {}:{line}: `{content}`", path.display())]
    InvalidGoSumLine {
        path: PathBuf,
        line: usize,
        content: String,
    },
    #[error(
        "unsupported go.sum hash `{hash}` for {module}@{version} at {}:{line}; expected `h1:<base64>`",
        path.display()
    )]
    UnsupportedHash {
        path: PathBuf,
        line: usize,
        module: String,
        version: String,
        hash: String,
    },
    #[error(
        "conflicting go.sum hashes for {module}@{version} in {}; run `go mod tidy` to reconcile",
        path.display()
    )]
    ConflictingHash {
        path: PathBuf,
        module: String,
        version: String,
    },
    #[error("invalid Go module h1 checksum `{0}`; expected `h1:` followed by base64 SHA-256")]
    InvalidH1Hash(String),
    #[error(
        "GOPROXY `{0}` provides no HTTP(S) or file module proxy URL; set GOPROXY (default `{DEFAULT_GOPROXY}`)"
    )]
    InvalidProxy(String),
    #[error(
        "failed to parse go.work at `{}` via `go work edit -json`: {message}",
        path.display()
    )]
    InvalidGoWork { path: PathBuf, message: String },
    #[error("invalid Go module zip archive: {0}")]
    InvalidZip(String),
    #[error("unsafe Go module zip entry `{entry}`: {reason}")]
    UnsafeZipEntry { entry: String, reason: &'static str },
    #[error("failed to {operation} at `{}`: {message}", path.display())]
    Io {
        operation: &'static str,
        path: PathBuf,
        message: String,
    },
}

/// Verified checksum table parsed from one or more `go.sum` files.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct GoSum {
    zip_hashes: BTreeMap<(String, String), String>,
    mod_hashes: BTreeMap<(String, String), String>,
}

impl GoSum {
    /// Parses a single `go.sum` file text, rejecting malformed or conflicting entries.
    pub fn parse(path: &Path, content: &str) -> Result<Self, GoModuleError> {
        let mut sum = Self::default();
        sum.merge(path, content)?;
        Ok(sum)
    }

    /// Merges entries from one `go.sum` file into this table, failing on hash conflicts.
    pub fn merge(&mut self, path: &Path, content: &str) -> Result<(), GoModuleError> {
        for (index, raw_line) in content.lines().enumerate() {
            let line = raw_line.trim();
            if line.is_empty() {
                continue;
            }
            let parts: Vec<&str> = line.split_whitespace().collect();
            let [module, version, hash] = parts.as_slice() else {
                return Err(GoModuleError::InvalidGoSumLine {
                    path: path.to_owned(),
                    line: index + 1,
                    content: line.to_owned(),
                });
            };
            if validate_h1_hash(hash).is_err() {
                return Err(GoModuleError::UnsupportedHash {
                    path: path.to_owned(),
                    line: index + 1,
                    module: (*module).to_owned(),
                    version: (*version).to_owned(),
                    hash: (*hash).to_owned(),
                });
            }
            let (table, normalized) = match version.strip_suffix("/go.mod") {
                Some(ver) if !ver.is_empty() => (&mut self.mod_hashes, ver),
                Some(_) => {
                    return Err(GoModuleError::InvalidGoSumLine {
                        path: path.to_owned(),
                        line: index + 1,
                        content: line.to_owned(),
                    });
                }
                None => (&mut self.zip_hashes, *version),
            };
            let key = ((*module).to_owned(), normalized.to_owned());
            if let Some(existing) = table.get(&key) {
                if existing != hash {
                    return Err(GoModuleError::ConflictingHash {
                        path: path.to_owned(),
                        module: (*module).to_owned(),
                        version: (*version).to_owned(),
                    });
                }
            } else {
                table.insert(key, (*hash).to_owned());
            }
        }
        Ok(())
    }

    /// Loads `go.sum` (and workspace member `go.sum` plus `go.work.sum` when `go.work` exists).
    pub fn load_from_root(root: &Path, go_binary: &Path) -> Result<Self, GoModuleError> {
        let mut sum = Self::default();
        for name in ["go.sum", "go.work.sum"] {
            sum.load_optional_file(&root.join(name))?;
        }
        let go_work = root.join("go.work");
        match fs::metadata(&go_work) {
            Ok(_) => {
                for member in go_work_use_dirs(&go_work, go_binary)? {
                    sum.load_optional_file(&root.join(member).join("go.sum"))?;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_err("stat go.work", &go_work, error)),
        }
        Ok(sum)
    }

    /// Loads one `go.sum` file if present on disk.
    fn load_optional_file(&mut self, path: &Path) -> Result<(), GoModuleError> {
        match fs::read_to_string(path) {
            Ok(content) => self.merge(path, &content),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(io_err("read go.sum", path, error)),
        }
    }

    /// Returns all module zip checksum entries keyed by `(module_path, version)`.
    pub fn zip_hashes(&self) -> &BTreeMap<(String, String), String> {
        &self.zip_hashes
    }

    /// Returns all `go.mod` checksum entries keyed by `(module_path, version)`.
    pub fn mod_hashes(&self) -> &BTreeMap<(String, String), String> {
        &self.mod_hashes
    }

    /// Returns the expected `h1:` zip checksum for `(module, version)`.
    pub fn zip_hash(&self, module: &str, version: &str) -> Option<&str> {
        self.zip_hashes
            .get(&(module.to_owned(), version.to_owned()))
            .map(String::as_str)
    }

    /// Returns the expected `h1:` `go.mod` checksum for `(module, version)`.
    pub fn mod_hash(&self, module: &str, version: &str) -> Option<&str> {
        self.mod_hashes
            .get(&(module.to_owned(), version.to_owned()))
            .map(String::as_str)
    }
}

/// JSON schema subset emitted by `go work edit -json`.
#[derive(Deserialize)]
struct GoWorkJson {
    #[serde(rename = "Use")]
    use_dirs: Option<Vec<GoWorkUse>>,
}

/// One `use` directive emitted by `go work edit -json`.
#[derive(Deserialize)]
struct GoWorkUse {
    #[serde(rename = "DiskPath")]
    disk_path: String,
}

/// Extracts `use` directory paths from `go_work` via the managed Go toolchain (`go work edit -json`).
fn go_work_use_dirs(go_work: &Path, go_binary: &Path) -> Result<Vec<String>, GoModuleError> {
    let output = Command::new(go_binary)
        .args(["work", "edit", "-json"])
        .arg(go_work)
        .env_clear()
        .env("GOENV", "off")
        .env("GOFLAGS", "")
        .env("GOPROXY", "off")
        .env("GOSUMDB", "off")
        .env("GOTOOLCHAIN", "local")
        .env("GOWORK", "off")
        .output()
        .map_err(|error| GoModuleError::InvalidGoWork {
            path: go_work.to_owned(),
            message: format!("failed to run `{}`: {error}", go_binary.display()),
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let message = if stderr.is_empty() {
            format!("exited with status {}", output.status)
        } else {
            stderr
        };
        return Err(GoModuleError::InvalidGoWork {
            path: go_work.to_owned(),
            message,
        });
    }
    let parsed: GoWorkJson =
        serde_json::from_slice(&output.stdout).map_err(|error| GoModuleError::InvalidGoWork {
            path: go_work.to_owned(),
            message: format!("invalid `go work edit -json` output: {error}"),
        })?;
    // Domain default: `go work edit -json` emits `"Use": null` when no `use` directives exist.
    match parsed.use_dirs {
        Some(entries) => Ok(entries.into_iter().map(|entry| entry.disk_path).collect()),
        None => Ok(Vec::new()),
    }
}

/// Validates a Go `h1:<base64>` checksum and returns its decoded 32-byte SHA-256 digest.
pub fn validate_h1_hash(hash: &str) -> Result<[u8; 32], GoModuleError> {
    let Some(encoded) = hash.strip_prefix("h1:") else {
        return Err(GoModuleError::InvalidH1Hash(hash.to_owned()));
    };
    let decoded = BASE64
        .decode(encoded)
        .map_err(|_| GoModuleError::InvalidH1Hash(hash.to_owned()))?;
    let bytes: [u8; 32] = decoded
        .try_into()
        .map_err(|_| GoModuleError::InvalidH1Hash(hash.to_owned()))?;
    if BASE64.encode(bytes) != encoded {
        return Err(GoModuleError::InvalidH1Hash(hash.to_owned()));
    }
    Ok(bytes)
}

/// Converts a validated `h1:<base64>` hash into a filesystem-safe 64-character lowercase hex key.
pub fn h1_cache_hex(hash: &str) -> Result<String, GoModuleError> {
    Ok(hex::encode(validate_h1_hash(hash)?))
}

/// Applies Go module path/version case escaping (`A..=Z` -> `!a..=!z`).
pub fn escape_module_path(input: &str) -> String {
    let mut escaped = String::with_capacity(input.len());
    for ch in input.chars() {
        if ch.is_ascii_uppercase() {
            escaped.push('!');
            escaped.push(ch.to_ascii_lowercase());
        } else {
            escaped.push(ch);
        }
    }
    escaped
}

/// JSON schema subset emitted by `go env -json GOPROXY`.
#[derive(Deserialize)]
struct GoEnvJson {
    #[serde(rename = "GOPROXY")]
    goproxy: String,
}

/// Resolves ordered module proxy URLs from `go env -json GOPROXY` via the managed Go toolchain.
pub fn go_proxy_from_toolchain(go_binary: &Path) -> Result<Vec<String>, GoModuleError> {
    let output = Command::new(go_binary)
        .args(["env", "-json", "GOPROXY"])
        .env("GOTOOLCHAIN", "local")
        .output()
        .map_err(|error| {
            GoModuleError::InvalidProxy(format!(
                "failed to run `{}` env -json GOPROXY: {error}",
                go_binary.display()
            ))
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let message = if stderr.is_empty() {
            format!("exited with status {}", output.status)
        } else {
            stderr
        };
        return Err(GoModuleError::InvalidProxy(format!(
            "`go env -json GOPROXY` failed: {message}"
        )));
    }
    let parsed: GoEnvJson = serde_json::from_slice(&output.stdout).map_err(|error| {
        GoModuleError::InvalidProxy(format!("invalid `go env -json GOPROXY` output: {error}"))
    })?;
    proxy_urls(Some(&parsed.goproxy))
}

/// Parses `GOPROXY` into ordered proxy base URLs, defaulting to `https://proxy.golang.org`.
pub fn proxy_urls(goproxy: Option<&str>) -> Result<Vec<String>, GoModuleError> {
    let raw = match goproxy.map(str::trim) {
        Some(value) if !value.is_empty() => value,
        _ => return Ok(vec![DEFAULT_GOPROXY.to_owned()]),
    };
    let mut urls = Vec::new();
    for entry in raw
        .split([',', '|'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if entry == "off" {
            break;
        }
        if entry == "direct" {
            continue;
        }
        if !(entry.starts_with("https://")
            || entry.starts_with("http://")
            || entry.starts_with("file://"))
        {
            return Err(GoModuleError::InvalidProxy(raw.to_owned()));
        }
        urls.push(entry.trim_end_matches('/').to_owned());
    }
    if urls.is_empty() {
        return Err(GoModuleError::InvalidProxy(raw.to_owned()));
    }
    Ok(urls)
}

/// Builds the module proxy URL for a module's `.zip` archive.
pub fn module_zip_url(proxy: &str, module: &str, version: &str) -> String {
    format!(
        "{}/{}/@v/{}.zip",
        proxy.trim_end_matches('/'),
        escape_module_path(module),
        escape_module_path(version),
    )
}

/// Builds the module proxy URL for a module's `.mod` file.
pub fn module_mod_url(proxy: &str, module: &str, version: &str) -> String {
    format!(
        "{}/{}/@v/{}.mod",
        proxy.trim_end_matches('/'),
        escape_module_path(module),
        escape_module_path(version),
    )
}

/// Computes Go's `h1:` hash for a standalone `go.mod` file (`<module> <ver>/go.mod`).
pub fn hash_mod(bytes: &[u8]) -> String {
    let file_hash = hex::encode(Sha256::digest(bytes));
    let mut summary = Sha256::new();
    summary.update(format!("{file_hash}  go.mod\n").as_bytes());
    format!("h1:{}", BASE64.encode(summary.finalize()))
}

/// Computes a deterministic SHA-256 hex digest of a Go module's dependency-graph input files.
pub fn inputs_fingerprint(root: &Path) -> Result<String, GoModuleError> {
    let mut hasher = Sha256::new();
    for rel in [
        "go.mod",
        "go.sum",
        "go.work",
        "go.work.sum",
        "vendor/modules.txt",
    ] {
        let path = root.join(rel);
        hasher.update(rel.as_bytes());
        hasher.update([0u8]);
        match fs::read(&path) {
            Ok(bytes) => {
                hasher.update([1u8]);
                hasher.update((bytes.len() as u64).to_le_bytes());
                hasher.update(&bytes);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                hasher.update([0u8]);
            }
            Err(error) => return Err(io_err("read Go module input", &path, error)),
        }
    }
    Ok(hex::encode(hasher.finalize()))
}

/// File extensions whose contents `go list` reads for package clauses, imports and build
/// constraints. Every other file reaches the graph only by name, through `//go:embed`.
const GO_SOURCE_EXTENSIONS: &[&str] = &[
    "go", "c", "cc", "cpp", "cxx", "m", "s", "S", "sx", "h", "hh", "hpp", "hxx", "f", "F", "for",
    "f90", "swig", "swigcxx",
];

/// Computes a digest of everything that determines a module's package graph, independent of
/// the directory the module is checked out in.
///
/// `settings` names the synchronization choices that also shape the graph. Build files named
/// `buildfile` are hashed by content because a generated one left in the tree fails
/// synchronization. Nested modules stay in the digest because workspaces and local
/// replacements can use them. Go never embeds from `.git`, and Bessemer output trees are not
/// sources, so both are skipped.
pub fn graph_digest(root: &Path, settings: &str, buildfile: &str) -> Result<String, GoModuleError> {
    let mut hasher = Sha256::new();
    hasher.update(settings.as_bytes());
    hasher.update([0u8]);
    hasher.update(inputs_fingerprint(root)?.as_bytes());
    hash_tree(&mut hasher, root, buildfile)?;
    Ok(hex::encode(hasher.finalize()))
}

/// Computes a digest of the module trees under `roots`, hashed as [`graph_digest`] hashes one.
pub fn trees_digest(roots: &[PathBuf], buildfile: &str) -> Result<String, GoModuleError> {
    let mut hasher = Sha256::new();
    for root in roots {
        hash_tree(&mut hasher, root, buildfile)?;
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Hashes every entry's name and type in depth-first order, plus the contents of sources and
/// build files. Each directory's entries are closed by a marker, so the nesting is unambiguous.
fn hash_tree(hasher: &mut Sha256, directory: &Path, buildfile: &str) -> Result<(), GoModuleError> {
    let mut entries = fs::read_dir(directory)
        .and_then(|entries| entries.collect::<std::io::Result<Vec<_>>>())
        .map_err(|error| io_err("read Go module directory", directory, error))?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|error| io_err("inspect Go module entry", &path, error))?;
        let name = entry.file_name();
        if file_type.is_dir() && (name == ".git" || name == BSMR_OUTPUT_ROOT) {
            continue;
        }
        hasher.update(name.as_encoded_bytes());
        hasher.update([0u8]);
        if file_type.is_dir() {
            hasher.update(b"d");
            hash_tree(hasher, &path, buildfile)?;
        } else if file_type.is_symlink() {
            let target = fs::read_link(&path)
                .map_err(|error| io_err("read Go module symlink", &path, error))?;
            hasher.update(b"l");
            hasher.update(target.as_os_str().as_encoded_bytes());
            hasher.update([0u8]);
        } else if name == buildfile
            || path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| GO_SOURCE_EXTENSIONS.contains(&extension))
        {
            let bytes =
                fs::read(&path).map_err(|error| io_err("read Go module input", &path, error))?;
            hasher.update(b"s");
            hasher.update((bytes.len() as u64).to_le_bytes());
            hasher.update(&bytes);
        } else {
            hasher.update(b"f");
        }
    }
    hasher.update([0xffu8]);
    Ok(())
}

/// Converts a `file://` Go proxy URL to its local filesystem path.
pub fn file_url_to_path(raw: &str) -> Result<PathBuf, GoModuleError> {
    let parsed = url::Url::parse(raw).map_err(|_| GoModuleError::InvalidProxy(raw.to_owned()))?;
    parsed
        .to_file_path()
        .map_err(|()| GoModuleError::InvalidProxy(raw.to_owned()))
}

/// Returns a short 12-hex-character SHA-256 prefix for collision-free virtual package names.
pub fn short_key_hash(key: &str) -> String {
    hex::encode(Sha256::digest(key.as_bytes()))[..12].to_owned()
}

/// Wraps a filesystem error with its operation and path.
fn io_err(operation: &'static str, path: &Path, error: std::io::Error) -> GoModuleError {
    GoModuleError::Io {
        operation,
        path: path.to_owned(),
        message: error.to_string(),
    }
}
