//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

//! Names invalid or unsupported Cargo contracts before compilation.

use std::path::PathBuf;

use bsmr_core::cells::cell_path::CellPath;

/// Reason native Cargo import was deferred while loading non-Rust targets in the same package.
#[derive(
    Clone,
    Debug,
    Eq,
    Hash,
    PartialEq,
    allocative::Allocative,
    pagable::Pagable
)]
pub enum DeferredRustImport {
    /// The pinned Rust release in `rust-toolchain.toml` is not installed through rustup.
    MissingToolchain(String),
    /// The enclosing Cargo workspace has no `Cargo.lock`.
    MissingLockfile {
        /// Workspace-relative lockfile path that was not found.
        path: String,
        /// Exact Cargo command that generates the missing lockfile.
        command: String,
    },
    /// Cargo workspace resolution failed while loading non-Rust targets in the same package.
    Resolution(String),
}

impl DeferredRustImport {
    /// Converts the deferred import reason into a typed error for a requested Rust target.
    pub fn into_error(self) -> bsmr_error::Error {
        match self {
            Self::MissingToolchain(channel) => RustGraphError::MissingToolchain(channel).into(),
            Self::MissingLockfile { path, command } => {
                RustGraphError::MissingLockfile { path, command }.into()
            }
            Self::Resolution(message) => {
                bsmr_error::bsmr_error!(bsmr_error::ErrorTag::Input, "{message}")
            }
        }
    }
}

/// Cargo graph input or an unsupported semantic boundary.
#[derive(Debug, bsmr_error::Error)]
#[bsmr(tag = Input)]
pub enum RustGraphError {
    #[error("Cargo directory `{0}` is not a workspace member")]
    NotWorkspaceMember(CellPath),
    #[error("invalid cargo metadata: {0}")]
    Metadata(#[source] serde_json::Error),
    #[error("native Rust import does not support {case} in `{package}`")]
    Unsupported {
        /// Package whose Cargo contract cannot yet be represented.
        package: String,
        /// Unsupported semantic requirement, safe to show to the user.
        case: String,
    },
    /// The Rust release that `rust-toolchain.toml` pins is not installed through rustup.
    #[error(
        "Rust {0} is pinned in `rust-toolchain.toml` but not installed; run `rustup toolchain install {0} --profile minimal`"
    )]
    MissingToolchain(String),
    /// Acquiring or verifying the pinned Rust release through rustup failed.
    #[error(
        "failed to install Rust {channel} pinned in `rust-toolchain.toml`: {message}; run `rustup toolchain install {channel} --profile minimal`"
    )]
    ToolchainInstall {
        /// Pinned channel from `rust-toolchain.toml`.
        channel: String,
        /// Exact failure detail from rustup or post-install verification.
        message: String,
    },
    #[error("Cargo path `{0:?}` is outside the workspace")]
    Outside(PathBuf),
    /// Cargo graph resolution requires an existing lockfile before running frozen metadata or planning.
    #[error("missing `{path}`; run `{command}`")]
    MissingLockfile {
        /// Workspace-relative lockfile path that was not found.
        path: String,
        /// Exact Cargo command that generates the missing lockfile.
        command: String,
    },
    /// The planner is a separate executable that must share the `bsmr` directory.
    #[error(
        "Cargo planner `bsmr-cargo` is missing from `{}`. From a Bessemer checkout, run `cargo +1.98.0 build --locked --release --manifest-path tools/cargo/Cargo.toml --target-dir target && install target/release/bsmr-cargo '{}'`",
        .0.display(),
        .0.display()
    )]
    MissingPlanner(PathBuf),
}

impl From<serde_json::Error> for RustGraphError {
    /// Preserve JSON decoding or serialization failure details.
    fn from(source: serde_json::Error) -> Self {
        Self::Metadata(source)
    }
}

/// Names the exact unsupported package contract.
pub(super) fn unsupported(package: &str, case: &str) -> RustGraphError {
    RustGraphError::Unsupported {
        package: package.to_owned(),
        case: case.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A missing planner names the searched directory and the pinned build and install command.
    #[test]
    fn missing_planner_names_directory_and_fix() {
        let message = RustGraphError::MissingPlanner(PathBuf::from("/opt/bsmr/bin")).to_string();
        assert!(
            message.contains("missing from `/opt/bsmr/bin`"),
            "{message}"
        );
        assert!(
            message.contains("cargo +1.98.0 build --locked --release --manifest-path tools/cargo/Cargo.toml --target-dir target && install target/release/bsmr-cargo '/opt/bsmr/bin'"),
            "{message}"
        );
    }
}
