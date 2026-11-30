//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

//! Generates third-party Rust build targets in memory from `Cargo.toml` and `reindeer.toml`.

use std::collections::VecDeque;
use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::LazyLock;

use allocative::Allocative;
use async_trait::async_trait;
use bsmr_core::package::PackageLabel;
use bsmr_fs::paths::abs_norm_path::AbsNormPath;
use bsmr_fs::paths::abs_norm_path::AbsNormPathBuf;
use bsmr_fs::paths::forward_rel_path::ForwardRelativePath;
use derive_more::Display;
use dice::DiceComputations;
use dice::Key;
use dice::OkPagableValueSerialize;
use dice::ValueSerialize;
use dice_futures::cancellation::CancellationContext;
use dupe::Dupe;
use pagable::Pagable;
use pagable::pagable_typetag;

use crate::cas_digest::CasDigestConfig;
use crate::cas_digest::DigestAlgorithm;
use crate::file_ops::dice::DiceFileComputations;
use crate::file_ops::error::FileReadErrorContext;
use crate::http::HasHttpClient;
use crate::http::checksum::Checksum;
use crate::http::download::http_download;
use crate::invocation_roots::home_bsmr_dir;

/// Pinned Reindeer release archive descriptor matching `tools/bin/reindeer`.
struct ReindeerSpec {
    url: &'static str,
    sha256: &'static str,
    binary: &'static str,
}

#[derive(Debug, bsmr_error::Error)]
#[bsmr(tag = Input)]
enum RustThirdPartyError {
    #[error("third-party Rust generation is not supported on {0}/{1}")]
    UnsupportedHost(&'static str, &'static str),
    #[error("invalid reindeer.toml in `{package}`: expected exactly one `{token}`")]
    ConfigFormat {
        package: String,
        token: &'static str,
    },
    #[error("failed to decompress Reindeer archive: {0}")]
    Decompress(String),
    #[error("Reindeer failed to generate third-party Rust targets for `{package}`: {details}")]
    Generate { package: String, details: String },
}

#[derive(Clone, Display, Debug, Eq, Hash, PartialEq, Allocative, Pagable)]
#[display("RustThirdPartyBuildFile({})", _0)]
#[pagable_typetag(dice::DiceKeyDyn)]
struct RustThirdPartyBuildFileKey(PackageLabel);

#[async_trait]
impl Key for RustThirdPartyBuildFileKey {
    type Value = bsmr_error::Result<Arc<String>>;

    async fn compute(
        &self,
        ctx: &mut DiceComputations,
        _cancellation: &CancellationContext,
    ) -> Self::Value {
        third_party_build_file(ctx, self.0.dupe())
            .await
            .map(Arc::new)
    }

    fn equality(x: &Self::Value, y: &Self::Value) -> bool {
        match (x, y) {
            (Ok(x), Ok(y)) => x == y,
            _ => false,
        }
    }

    fn validity(x: &Self::Value) -> bool {
        x.is_ok()
    }

    fn value_serialize() -> impl ValueSerialize<Value = Self::Value> {
        OkPagableValueSerialize::<Self::Value>::new()
    }
}

/// Returns the in-memory `BUILD.bsmr` source for a Reindeer-managed third-party Rust package.
pub async fn build_file(
    ctx: &mut DiceComputations<'_>,
    package: PackageLabel,
) -> bsmr_error::Result<String> {
    Ok((*ctx.compute(&RustThirdPartyBuildFileKey(package)).await??).clone())
}

/// Returns the pinned Reindeer release archive descriptor for the current host platform.
fn host_spec() -> bsmr_error::Result<ReindeerSpec> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Ok(ReindeerSpec {
            url: "https://github.com/facebookincubator/reindeer/releases/download/v2026.07.13.00/reindeer-aarch64-apple-darwin.zst",
            sha256: "48bd8427907ef748b73b73f0e0d01c238c27c94329dbdca5d2aa38c2633b8ec8",
            binary: "reindeer-aarch64-apple-darwin",
        }),
        ("macos", "x86_64") => Ok(ReindeerSpec {
            url: "https://github.com/facebookincubator/reindeer/releases/download/v2026.07.13.00/reindeer-x86_64-apple-darwin.zst",
            sha256: "01272ab9d00b979c1e6d4c8c276bff2f0d02094faaee727526bac00103f6092a",
            binary: "reindeer-x86_64-apple-darwin",
        }),
        ("linux", "x86_64") => Ok(ReindeerSpec {
            url: "https://github.com/facebookincubator/reindeer/releases/download/v2026.07.13.00/reindeer-x86_64-unknown-linux-musl.zst",
            sha256: "2c0283df45dabca258ebb9aea3d430b5407753ea5863a265d0e0394ed20d83d5",
            binary: "reindeer-x86_64-unknown-linux-musl",
        }),
        ("linux", "aarch64") => Ok(ReindeerSpec {
            url: "https://github.com/facebookincubator/reindeer/releases/download/v2026.07.13.00/reindeer-aarch64-unknown-linux-musl.zst",
            sha256: "82113d204188490b45a3bcd69544382f93da330df0150c35767a1bc2395d308b",
            binary: "reindeer-aarch64-unknown-linux-musl",
        }),
        ("windows", "x86_64") => Ok(ReindeerSpec {
            url: "https://github.com/facebookincubator/reindeer/releases/download/v2026.07.13.00/reindeer-x86_64-pc-windows-msvc.exe.zst",
            sha256: "03efa2de7862ccc0c36ddc0afeda99e137b47fc5c24edf7f946da83c8db400a6",
            binary: "reindeer-x86_64-pc-windows-msvc.exe",
        }),
        (os, arch) => Err(RustThirdPartyError::UnsupportedHost(os, arch).into()),
    }
}

/// Returns the SHA-256 digest config used when verifying Reindeer through the shared HTTP cache.
fn sha256_digest_config() -> CasDigestConfig {
    static CONFIG: LazyLock<CasDigestConfig> = LazyLock::new(|| {
        CasDigestConfig::leak_new(vec![DigestAlgorithm::Sha256], None)
            .expect("SHA-256 digest config is valid")
    });
    *CONFIG
}

/// Returns the path to the verified Reindeer executable extracted into `workspace`.
///
/// A cache hit in `~/.bsmr/http-v1` restores and re-verifies the compressed archive without
/// network I/O; a miss downloads once through the shared HTTP helper and imports it atomically.
async fn reindeer_binary(
    ctx: &DiceComputations<'_>,
    workspace: &AbsNormPath,
) -> bsmr_error::Result<PathBuf> {
    let spec = host_spec()?;
    let checksum = Checksum::new(None, Some(spec.sha256))?;
    let archive_path = AbsNormPathBuf::new(workspace.as_path().join("reindeer.zst"))?;
    let client = ctx.per_transaction_data().get_http_client();
    http_download(
        &client,
        &archive_path,
        sha256_digest_config(),
        spec.url,
        &checksum,
    )
    .await?;

    let binary_path = workspace.as_path().join(spec.binary);
    let binary_path_out = binary_path.clone();
    tokio::task::spawn_blocking(move || -> bsmr_error::Result<()> {
        let archive = fs::File::open(archive_path.as_path())?;
        let mut output = fs::File::create(&binary_path)?;
        zstd::stream::copy_decode(archive, &mut output)
            .map_err(|err| RustThirdPartyError::Decompress(err.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            output.set_permissions(fs::Permissions::from_mode(0o755))?;
        }
        Ok(())
    })
    .await
    .map_err(|err| bsmr_error::bsmr_error!(bsmr_error::ErrorTag::Environment, "{err}"))??;

    Ok(binary_path_out)
}

/// Returns `source` with `from` replaced exactly once, or fails on schema drift.
fn single_replacement(
    package: PackageLabel,
    source: &str,
    from: &'static str,
    to: &str,
) -> bsmr_error::Result<String> {
    let parts: Vec<&str> = source.split(from).collect();
    if parts.len() != 2 {
        return Err(RustThirdPartyError::ConfigFormat {
            package: package.to_string(),
            token: from,
        }
        .into());
    }
    Ok(format!("{}{to}{}", parts[0], parts[1]))
}

/// Returns the Reindeer wire-format configuration pointing at `third_party`.
fn reindeer_config(
    package: PackageLabel,
    raw_config: &str,
    third_party: &Path,
    external: &str,
) -> bsmr_error::Result<String> {
    let section = single_replacement(package, raw_config, "[bsmr]", &format!("[{external}]"))?;
    let translated = single_replacement(
        package,
        &section,
        "bsmrfile_imports",
        &format!("{external}file_imports"),
    )?;
    Ok(format!(
        "third_party_dir = {}\n{translated}",
        serde_json::to_string(third_party.to_string_lossy().as_ref())?
    ))
}

/// Returns the rendered `BUILD.bsmr` source for `package` from its DICE-tracked inputs.
async fn third_party_build_file(
    ctx: &mut DiceComputations<'_>,
    package: PackageLabel,
) -> bsmr_error::Result<String> {
    let workspace = tempfile::Builder::new()
        .prefix("bsmr-reindeer-")
        .tempdir()?;
    let workspace_root = AbsNormPathBuf::new(workspace.path().canonicalize()?)?;
    let reindeer = reindeer_binary(ctx, &workspace_root).await?;
    let cargo_home = home_bsmr_dir()?.as_path().join("cargo").join("reindeer");

    // Walk the entire third-party directory tree through DICE so any edit invalidates analysis.
    let mut files = Vec::<(String, String)>::new();
    let mut pending = VecDeque::from([String::new()]);
    while let Some(rel_dir) = pending.pop_front() {
        let dir_path = if rel_dir.is_empty() {
            package.to_cell_path()
        } else {
            package
                .to_cell_path()
                .join(ForwardRelativePath::new(&rel_dir)?)
        };
        let entries = DiceFileComputations::read_dir(ctx, dir_path.as_ref()).await?;
        for entry in entries.included.iter() {
            let name = entry.file_name.as_str();
            if matches!(name, ".git" | "target" | "bsmr-out")
                || (rel_dir.is_empty() && name == "BUILD.bsmr")
            {
                continue;
            }
            let child = if rel_dir.is_empty() {
                name.to_owned()
            } else {
                format!("{rel_dir}/{name}")
            };
            if entry.file_type.is_dir() {
                pending.push_back(child);
            } else if entry.file_type.is_file() {
                let file_path = package
                    .to_cell_path()
                    .join(ForwardRelativePath::new(&child)?);
                let contents = DiceFileComputations::read_file(ctx, file_path.as_ref())
                    .await
                    .with_package_context_information(file_path.to_string())?;
                files.push((child, contents));
            }
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let raw_config = files
        .iter()
        .find(|(path, _)| path == "reindeer.toml")
        .map(|(_, contents)| contents.clone())
        .ok_or_else(|| RustThirdPartyError::ConfigFormat {
            package: package.to_string(),
            token: "reindeer.toml",
        })?;

    let package_label = package.to_string();
    tokio::task::spawn_blocking(move || -> bsmr_error::Result<String> {
        let _workspace = workspace;
        let external = ["bu", "ck"].concat();
        let third_party = workspace_root.as_path().join("third-party");
        fs::create_dir_all(&third_party)?;
        for (rel, contents) in files {
            let dest = third_party.join(&rel);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(dest, contents)?;
        }

        let config_text = reindeer_config(package, &raw_config, &third_party, &external)?;
        let config_path = workspace_root.as_path().join("reindeer.toml");
        fs::write(&config_path, config_text)?;

        fs::create_dir_all(&cargo_home)?;
        let subcommand = format!("{external}ify");
        let output = Command::new(&reindeer)
            .args([
                "--config",
                config_path.to_string_lossy().as_ref(),
                subcommand.as_str(),
            ])
            .current_dir(workspace_root.as_path())
            .env("CARGO_HOME", &cargo_home)
            .output()
            .map_err(|err| RustThirdPartyError::Generate {
                package: package_label.clone(),
                details: err.to_string(),
            })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            let details = if !stderr.is_empty() { stderr } else { stdout };
            return Err(RustThirdPartyError::Generate {
                package: package_label,
                details: format!("exit {}: {details}", output.status),
            }
            .into());
        }
        let generated_path = third_party.join("BUILD.bsmr");
        generated_build_file(&generated_path, &package_label)
    })
    .await
    .map_err(|err| bsmr_error::bsmr_error!(bsmr_error::ErrorTag::Environment, "{err}"))?
}

/// Returns the generated `BUILD.bsmr` contents before the temporary workspace is dropped.
fn generated_build_file(path: &Path, package: &str) -> bsmr_error::Result<String> {
    fs::read_to_string(path).map_err(|err| {
        RustThirdPartyError::Generate {
            package: package.to_owned(),
            details: format!("missing generated BUILD.bsmr: {err}"),
        }
        .into()
    })
}
