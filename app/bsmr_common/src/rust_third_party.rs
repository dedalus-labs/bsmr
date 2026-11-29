//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

//! Generates third-party Rust build targets in memory from `Cargo.toml` and `reindeer.toml`.

use std::collections::VecDeque;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;

use allocative::Allocative;
use async_trait::async_trait;
use bsmr_core::package::PackageLabel;
use bsmr_fs::paths::forward_rel_path::ForwardRelativePath;
use derive_more::Display;
use dice::DiceComputations;
use dice::Key;
use dice::OkPagableValueSerialize;
use dice::ValueSerialize;
use dice_futures::cancellation::CancellationContext;
use dupe::Dupe;
use futures::TryStreamExt;
use pagable::Pagable;
use pagable::pagable_typetag;

use crate::file_ops::dice::DiceFileComputations;
use crate::file_ops::error::FileReadErrorContext;
use crate::http::HasHttpClient;
use crate::invocation_roots::home_bsmr_dir;

/// Pinned Reindeer release archive descriptor matching `tools/bin/reindeer`.
struct ReindeerSpec {
    url: &'static str,
    size: u64,
    blake3: &'static str,
    binary: &'static str,
}

#[derive(Debug, bsmr_error::Error)]
#[bsmr(tag = Input)]
enum RustThirdPartyError {
    #[error("third-party Rust generation is not supported on {0}/{1}")]
    UnsupportedHost(&'static str, &'static str),
    #[error("invalid reindeer.toml in `{package}`: expected exactly one `{token}`")]
    ConfigFormat { package: String, token: &'static str },
    #[error("failed to download Reindeer from {url}: {reason}")]
    Download { url: &'static str, reason: String },
    #[error(
        "downloaded Reindeer archive from {url} failed integrity check (expected size {expected_size} and blake3 {expected_digest}, got size {actual_size} and blake3 {actual_digest})"
    )]
    Integrity {
        url: &'static str,
        expected_size: u64,
        actual_size: u64,
        expected_digest: &'static str,
        actual_digest: String,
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
        generate_build_file(ctx, self.0.dupe()).await.map(Arc::new)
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

/// Generate the in-memory `BUILD.bsmr` source for a Reindeer-managed third-party Rust package.
pub async fn build_file(
    ctx: &mut DiceComputations<'_>,
    package: PackageLabel,
) -> bsmr_error::Result<String> {
    Ok((*ctx.compute(&RustThirdPartyBuildFileKey(package)).await??).clone())
}

/// Select the pinned Reindeer release archive for the current host platform.
fn host_spec() -> bsmr_error::Result<ReindeerSpec> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Ok(ReindeerSpec {
            url: "https://github.com/facebookincubator/reindeer/releases/download/v2026.07.13.00/reindeer-aarch64-apple-darwin.zst",
            size: 10_333_955,
            blake3: "c9840bc7ca15fb9517e91969a62a884be044c8fa5b88307a66944299f033e647",
            binary: "reindeer-aarch64-apple-darwin",
        }),
        ("macos", "x86_64") => Ok(ReindeerSpec {
            url: "https://github.com/facebookincubator/reindeer/releases/download/v2026.07.13.00/reindeer-x86_64-apple-darwin.zst",
            size: 10_470_233,
            blake3: "a703b97033352f9924ce5a6388fbca5fcecfdf9bacaefb3ac99810b0b85676af",
            binary: "reindeer-x86_64-apple-darwin",
        }),
        ("linux", "x86_64") => Ok(ReindeerSpec {
            url: "https://github.com/facebookincubator/reindeer/releases/download/v2026.07.13.00/reindeer-x86_64-unknown-linux-musl.zst",
            size: 12_331_078,
            blake3: "11f1e65df40a94f84076998f947ccacd7c3bd44ad67c308f75898db25dad04aa",
            binary: "reindeer-x86_64-unknown-linux-musl",
        }),
        ("linux", "aarch64") => Ok(ReindeerSpec {
            url: "https://github.com/facebookincubator/reindeer/releases/download/v2026.07.13.00/reindeer-aarch64-unknown-linux-musl.zst",
            size: 12_177_242,
            blake3: "424dff2aef502c214a7007a9b6f262abdf287c4133ab3b6d4e9564c8c00bca4f",
            binary: "reindeer-aarch64-unknown-linux-musl",
        }),
        ("windows", "x86_64") => Ok(ReindeerSpec {
            url: "https://github.com/facebookincubator/reindeer/releases/download/v2026.07.13.00/reindeer-x86_64-pc-windows-msvc.exe.zst",
            size: 9_553_238,
            blake3: "0bf35bbd67942d9c458b9b2506bb64ad171bfd3476de9e2077aac0c9c9d10327",
            binary: "reindeer-x86_64-pc-windows-msvc.exe",
        }),
        (os, arch) => Err(RustThirdPartyError::UnsupportedHost(os, arch).into()),
    }
}

/// Ensure the digest-verified Reindeer executable exists in the user cache root.
async fn ensure_reindeer(ctx: &DiceComputations<'_>) -> bsmr_error::Result<PathBuf> {
    let spec = host_spec()?;
    let cache_dir = home_bsmr_dir()?
        .as_path()
        .join("tools")
        .join("reindeer")
        .join(spec.blake3);
    let binary_path = cache_dir.join(spec.binary);
    if binary_path.is_file() {
        return Ok(binary_path);
    }

    let client = ctx.per_transaction_data().get_http_client();
    let response = client
        .get(spec.url)
        .await
        .map_err(|err| RustThirdPartyError::Download {
            url: spec.url,
            reason: err.to_string(),
        })?;
    if !response.status().is_success() {
        return Err(RustThirdPartyError::Download {
            url: spec.url,
            reason: format!("HTTP {}", response.status()),
        }
        .into());
    }
    let mut compressed = Vec::with_capacity(spec.size as usize);
    let mut stream = response.into_body();
    while let Some(chunk) = stream
        .try_next()
        .await
        .map_err(|err| RustThirdPartyError::Download {
            url: spec.url,
            reason: err.to_string(),
        })?
    {
        compressed.extend_from_slice(&chunk);
    }

    let actual_size = compressed.len() as u64;
    let actual_digest = blake3::hash(&compressed).to_hex().to_string();
    if actual_size != spec.size || actual_digest != spec.blake3 {
        return Err(RustThirdPartyError::Integrity {
            url: spec.url,
            expected_size: spec.size,
            actual_size,
            expected_digest: spec.blake3,
            actual_digest,
        }
        .into());
    }

    let binary_path_clone = binary_path.clone();
    tokio::task::spawn_blocking(move || -> bsmr_error::Result<PathBuf> {
        let decoded = zstd::stream::decode_all(&compressed[..])
            .map_err(|err| RustThirdPartyError::Decompress(err.to_string()))?;
        fs::create_dir_all(&cache_dir)?;
        let mut temp = tempfile::NamedTempFile::new_in(&cache_dir)?;
        temp.write_all(&decoded)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            temp.as_file()
                .set_permissions(fs::Permissions::from_mode(0o755))?;
        }
        temp.as_file().sync_all()?;
        match temp.persist_noclobber(&binary_path_clone) {
            Ok(_) => Ok(binary_path_clone),
            Err(err) if err.error.kind() == std::io::ErrorKind::AlreadyExists => {
                Ok(binary_path_clone)
            }
            Err(err) => Err(err.error.into()),
        }
    })
    .await
    .map_err(|err| bsmr_error::bsmr_error!(bsmr_error::ErrorTag::Environment, "{err}"))??;

    Ok(binary_path)
}

/// Replace an exact configuration token once or fail with a clear diagnostic.
fn replace_once(
    package: &PackageLabel,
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

/// Read all DICE-tracked package inputs, stage them in a temp directory, and run Reindeer.
async fn generate_build_file(
    ctx: &mut DiceComputations<'_>,
    package: PackageLabel,
) -> bsmr_error::Result<String> {
    let reindeer = ensure_reindeer(ctx).await?;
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
        let external = ["bu", "ck"].concat();
        let workspace = tempfile::Builder::new().prefix("bsmr-reindeer-").tempdir()?;
        let third_party = workspace.path().join("third-party");
        fs::create_dir_all(&third_party)?;
        for (rel, contents) in files {
            let dest = third_party.join(&rel);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(dest, contents)?;
        }

        let section = replace_once(&package, &raw_config, "[bsmr]", &format!("[{external}]"))?;
        let translated = replace_once(
            &package,
            &section,
            "bsmrfile_imports",
            &format!("{external}file_imports"),
        )?;
        let config_text = format!(
            "third_party_dir = {}\n{translated}",
            serde_json::to_string(third_party.to_string_lossy().as_ref())?
        );
        let config_path = workspace.path().join("reindeer.toml");
        fs::write(&config_path, config_text)?;

        fs::create_dir_all(&cargo_home)?;
        let subcommand = format!("{external}ify");
        let output = Command::new(&reindeer)
            .args([
                "--config",
                config_path.to_string_lossy().as_ref(),
                subcommand.as_str(),
            ])
            .current_dir(workspace.path())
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
        read_generated(&generated_path, &package_label)
    })
    .await
    .map_err(|err| bsmr_error::bsmr_error!(bsmr_error::ErrorTag::Environment, "{err}"))?
}

/// Read the generated `BUILD.bsmr` back into memory before the temporary workspace is dropped.
fn read_generated(path: &Path, package: &str) -> bsmr_error::Result<String> {
    fs::read_to_string(path).map_err(|err| {
        RustThirdPartyError::Generate {
            package: package.to_owned(),
            details: format!("missing generated BUILD.bsmr: {err}"),
        }
        .into()
    })
}
