//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

//! Selects pinned Rust distributions from the project's standard toolchain file.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::num::NonZeroU64;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use allocative::Allocative;
use dice::InjectedKey;
use dice::PagableValueSerialize;
use dice::ValueSerialize;
use dupe::Dupe;
use pagable::Pagable;
use pagable::pagable_typetag;
use serde::Deserialize;

use super::RustGraphError;
use super::unsupported;

/// Installed rustup toolchain directory names with both `bin/cargo` and `bin/rustc`, read once per command.
///
/// `rustup toolchain install` writes outside every checkout, so the file watcher never sees a
/// change; injecting the installed set per command lets a running daemon pick up a newly
/// installed release.
#[derive(
    Clone,
    Dupe,
    Debug,
    Eq,
    PartialEq,
    Hash,
    Allocative,
    Pagable,
    derive_more::Display
)]
#[display("InstalledRustToolchains")]
#[pagable_typetag(dice::DiceKeyDyn)]
pub struct InstalledRustToolchains;

impl InjectedKey for InstalledRustToolchains {
    type Value = Arc<BTreeSet<String>>;

    fn equality(x: &Self::Value, y: &Self::Value) -> bool {
        x == y
    }

    fn value_serialize() -> impl ValueSerialize<Value = Self::Value> {
        PagableValueSerialize::<Self::Value>::new()
    }
}

/// Returns the rustup home directory from `RUSTUP_HOME` or `~/.rustup`.
fn rustup_home() -> Option<PathBuf> {
    std::env::var_os("RUSTUP_HOME")
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|p| p.join(".rustup")))
}

/// Reads installed rustup toolchain directory names that contain both `bin/cargo` and `bin/rustc`.
pub fn capture_installed_toolchains() -> bsmr_error::Result<BTreeSet<String>> {
    let Some(home) = rustup_home() else {
        return Ok(BTreeSet::new());
    };
    let directory = home.join("toolchains");
    let entries = match std::fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(error) => return Err(error.into()),
    };
    let mut toolchains = BTreeSet::new();
    for entry in entries {
        let entry = entry?;
        let bin = entry.path().join("bin");
        if bin.join("cargo").is_file() && bin.join("rustc").is_file() {
            toolchains.insert(entry.file_name().to_string_lossy().into_owned());
        }
    }
    Ok(toolchains)
}

/// Outcome of resolving a `rust-toolchain.toml` pin against the host rustup installation.
pub(super) enum ResolvedToolchain {
    /// Pinned release is installed and ready for offline Cargo resolution.
    Installed(RustToolchain),
    /// Pinned release is supported by Bessemer but not installed in rustup.
    Missing {
        /// Exact channel pinned in `rust-toolchain.toml`.
        channel: String,
        /// Validated host triple matching this execution platform.
        host: &'static str,
    },
}

/// Locates an executable `rustup` binary on `PATH`.
fn find_rustup() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join("rustup"))
        .find(|candidate| is_executable(candidate))
}

/// Reports whether `path` is a regular file with execute permission.
fn is_executable(path: &Path) -> bool {
    // POSIX `PATH` lookup skips missing or inaccessible entries so a stale directory on `PATH`
    // does not prevent locating a later valid `rustup` binary.
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(_) => return false,
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Runs a short version probe binary with an empty environment and returns its stdout.
async fn run_probe(binary: &Path, arg: &str, channel: &str) -> Result<String, RustGraphError> {
    let output = tokio::time::timeout(
        Duration::from_secs(30),
        tokio::process::Command::new(binary)
            .arg(arg)
            .env_clear()
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| RustGraphError::ToolchainInstall {
        channel: channel.to_owned(),
        message: format!("`{}` verification exceeded 30 seconds", binary.display()),
    })?
    .map_err(|error| RustGraphError::ToolchainInstall {
        channel: channel.to_owned(),
        message: format!("failed to execute `{}`: {error}", binary.display()),
    })?;
    if !output.status.success() {
        return Err(RustGraphError::ToolchainInstall {
            channel: channel.to_owned(),
            message: format!(
                "`{} {arg}` exited with status {}",
                binary.display(),
                output.status
            ),
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Verifies that an installed toolchain exposes working `rustc` and `cargo` matching `channel` and `host`.
async fn verify_installed(
    cargo: &Path,
    rustc: &Path,
    channel: &str,
    host: &str,
) -> Result<(), RustGraphError> {
    if !cargo.is_file() || !rustc.is_file() {
        return Err(RustGraphError::ToolchainInstall {
            channel: channel.to_owned(),
            message: format!(
                "installed toolchain is missing `{}` or `{}`",
                cargo.display(),
                rustc.display()
            ),
        });
    }
    let rustc_version = run_probe(rustc, "-vV", channel).await?;
    let version_matches = if channel.starts_with("nightly-") {
        rustc_version.starts_with("rustc ") && rustc_version.contains("-nightly ")
    } else {
        rustc_version.starts_with(&format!("rustc {channel} "))
    };
    let host_line = format!("host: {host}");
    if !version_matches || !rustc_version.lines().any(|line| line.trim() == host_line) {
        return Err(RustGraphError::ToolchainInstall {
            channel: channel.to_owned(),
            message: format!(
                "installed rustc did not match `{channel}` for `{host}`: {}",
                rustc_version.lines().next().unwrap_or("<empty>")
            ),
        });
    }
    let cargo_version = run_probe(cargo, "--version", channel).await?;
    if !cargo_version.starts_with("cargo ") {
        return Err(RustGraphError::ToolchainInstall {
            channel: channel.to_owned(),
            message: format!(
                "unexpected cargo version output: {}",
                cargo_version.lines().next().unwrap_or("<empty>")
            ),
        });
    }
    Ok(())
}

/// Installs the pinned release via `rustup` when `rustup` is on `PATH`, then verifies its binaries.
pub(super) async fn install_toolchain(channel: &str, host: &str) -> bsmr_error::Result<()> {
    let Some(rustup) = find_rustup() else {
        return Err(RustGraphError::MissingToolchain(channel.to_owned()).into());
    };
    let output = tokio::time::timeout(
        Duration::from_secs(300),
        tokio::process::Command::new(&rustup)
            .args([
                "toolchain",
                "install",
                channel,
                "--profile",
                "minimal",
                "--no-self-update",
            ])
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| RustGraphError::ToolchainInstall {
        channel: channel.to_owned(),
        message: "rustup toolchain install exceeded 300 seconds".to_owned(),
    })?
    .map_err(|error| RustGraphError::ToolchainInstall {
        channel: channel.to_owned(),
        message: error.to_string(),
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let message = if stderr.is_empty() {
            format!("rustup exited with status {}", output.status)
        } else {
            stderr
        };
        return Err(RustGraphError::ToolchainInstall {
            channel: channel.to_owned(),
            message,
        }
        .into());
    }
    let home = rustup_home().ok_or_else(|| unsupported("toolchain", "missing rustup home"))?;
    let bin = home
        .join("toolchains")
        .join(format!("{channel}-{host}"))
        .join("bin");
    verify_installed(&bin.join("cargo"), &bin.join("rustc"), channel, host).await?;
    Ok(())
}

#[derive(Deserialize)]
struct ToolchainFile {
    /// The standard rustup selection in rust-toolchain.toml.
    toolchain: Toolchain,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Toolchain {
    /// Exact release key in the checked-in distribution catalog.
    channel: String,
    /// Only minimal and default installations are supported.
    profile: Option<String>,
    /// Additional tools, restricted to rustfmt and clippy.
    #[serde(default)]
    components: Vec<String>,
    /// Requested targets must match the execution host.
    #[serde(default)]
    targets: Vec<String>,
}

#[derive(Deserialize)]
struct Archive {
    /// Immutable compiler component archive.
    url: String,
    /// Expected digest before extraction.
    sha256: String,
    /// Pinned archive length avoids network discovery before cached materialization.
    size_bytes: NonZeroU64,
}

/// The metadata resolver and the declared compiler distribution share one release.
pub(super) struct RustToolchain {
    /// Installed resolver for this exact release.
    cargo: PathBuf,
    /// Matching compiler used by Cargo to inspect its host.
    rustc: PathBuf,
    /// Native rules that acquire and select the same compiler.
    rules: String,
}

impl RustToolchain {
    /// Validate a supported exact pin and report whether its host toolchain is installed.
    pub(super) fn resolve(source: &str) -> bsmr_error::Result<ResolvedToolchain> {
        let ToolchainFile { toolchain } = toml::from_str(source)?;
        let host = toolchain.host()?;
        let releases: BTreeMap<String, BTreeMap<String, BTreeMap<String, Archive>>> =
            serde_json::from_str(include_str!("releases.json"))?;
        let archives = releases
            .get(&toolchain.channel)
            .and_then(|r| r.get(host))
            .ok_or_else(|| {
                unsupported(
                    "toolchain",
                    &format!(
                        "channel `{}`; supported pins: {}",
                        toolchain.channel,
                        releases.keys().cloned().collect::<Vec<_>>().join(", "),
                    ),
                )
            })?;
        let home = rustup_home().ok_or_else(|| unsupported("toolchain", "missing rustup home"))?;
        let bin = home
            .join("toolchains")
            .join(format!("{}-{host}", toolchain.channel))
            .join("bin");
        let cargo = bin.join("cargo");
        let rustc = bin.join("rustc");
        if !cargo.is_file() || !rustc.is_file() {
            return Ok(ResolvedToolchain::Missing {
                channel: toolchain.channel,
                host,
            });
        }
        let rules = toolchain.rules(host, archives);
        Ok(ResolvedToolchain::Installed(Self {
            cargo,
            rustc,
            rules,
        }))
    }

    /// Require a supported exact pin and an installed Cargo for offline resolution.
    pub fn parse(source: &str) -> bsmr_error::Result<Self> {
        match Self::resolve(source)? {
            ResolvedToolchain::Installed(toolchain) => Ok(toolchain),
            ResolvedToolchain::Missing { channel, .. } => {
                Err(RustGraphError::MissingToolchain(channel).into())
            }
        }
    }

    /// Ensure the pinned release is installed, acquiring and verifying it via `rustup` if on `PATH`.
    pub(super) async fn ensure(source: &str) -> bsmr_error::Result<Self> {
        match Self::resolve(source)? {
            ResolvedToolchain::Installed(toolchain) => Ok(toolchain),
            ResolvedToolchain::Missing { channel, host } => {
                install_toolchain(&channel, host).await?;
                Self::parse(source)
            }
        }
    }

    /// Return the installed resolver paired with the admitted compiler distribution.
    pub fn cargo(&self) -> &Path {
        &self.cargo
    }

    /// Return the matching compiler used for Cargo's capability probes.
    pub fn rustc(&self) -> &Path {
        &self.rustc
    }

    /// Return native acquisition rules for this exact compiler and standard library.
    pub fn rules(&self) -> &str {
        &self.rules
    }
}

impl Toolchain {
    /// Admit native execution without silently dropping requested targets or components.
    fn host(&self) -> bsmr_error::Result<&'static str> {
        let host = match (std::env::consts::OS, std::env::consts::ARCH) {
            ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
            ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
            ("macos", "aarch64") => "aarch64-apple-darwin",
            ("macos", "x86_64") => "x86_64-apple-darwin",
            _ => return Err(unsupported("toolchain", "this execution platform").into()),
        };
        if !self.targets.iter().all(|target| target == host)
            || !self
                .components
                .iter()
                .all(|c| ["rustfmt", "clippy"].contains(&c.as_str()))
            || self
                .profile
                .as_deref()
                .is_some_and(|p| !["minimal", "default"].contains(&p))
        {
            return Err(unsupported("toolchain", "custom components or cross compilation").into());
        }
        Ok(host)
    }

    /// Render pinned archives and their single native toolchain.
    fn rules(&self, host: &str, archives: &BTreeMap<String, Archive>) -> String {
        let mut rules = String::from(
            "load(\"@prelude//rust/native:toolchain.bzl\", \"native_rust_toolchain\")\n",
        );
        for (component, archive) in archives {
            let filename = archive
                .url
                .rsplit('/')
                .next()
                .expect("catalog URL has a filename");
            let prefix = filename
                .strip_suffix(".tar.gz")
                .expect("catalog archive is gzip");
            let directory = if component != "rust-std" {
                component.clone()
            } else {
                format!("rust-std-{host}")
            };
            rules.push_str(&format!("http_archive(name = \"__bsmr_{component}\", urls = [{url:?}], sha256 = {hash:?}, size_bytes = {size}, strip_prefix = \"{prefix}/{directory}\", has_content_based_path = True)\n", url=archive.url, hash=archive.sha256, size=archive.size_bytes));
        }
        let nightly = if self.channel.starts_with("nightly-") {
            "True"
        } else {
            "False"
        };
        rules.push_str(&format!("native_rust_toolchain(name = \"__bsmr_rust\", compiler = \":__bsmr_rustc\", clippy = \":__bsmr_clippy-preview\", standard_library = \":__bsmr_rust-std\", triple = {host:?}, nightly_features = {nightly}, visibility = [\"PUBLIC\"])\n"));
        rules
    }
}
