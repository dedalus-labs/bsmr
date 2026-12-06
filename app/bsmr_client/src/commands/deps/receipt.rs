//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Implements `bsmr deps receipt verify`.

use std::path::Path;
use std::path::PathBuf;

use bsmr_common::dependency_set::Receipt;

/// Subcommands for verifying immutable receipts emitted by `bsmr build --receipt`.
#[derive(Debug, clap::Parser)]
pub(super) struct DepsReceiptCommand {
    #[clap(subcommand)]
    command: DepsReceiptSubcommand,
}

#[derive(Debug, clap::Subcommand)]
enum DepsReceiptSubcommand {
    /// Verify an existing receipt against policy, digests, and interface contracts.
    Verify(VerifyReceiptCommand),
}

/// Options for verifying an immutable receipt.
#[derive(Debug, clap::Parser)]
struct VerifyReceiptCommand {
    /// Path to the receipt JSON file.
    receipt: PathBuf,

    /// Optional expected `bsmr.toml` digest.
    #[clap(long, value_name = "SHA256")]
    expected_manifest_digest: Option<String>,

    /// Optional expected `bsmr.lock` digest.
    #[clap(long, value_name = "SHA256")]
    expected_lock_digest: Option<String>,

    /// Print machine-readable JSON output.
    #[clap(long)]
    json: bool,
}

impl DepsReceiptCommand {
    /// Executes `bsmr deps receipt verify`.
    pub(super) fn exec(self, root: &Path) -> bsmr_error::Result<()> {
        match self.command {
            DepsReceiptSubcommand::Verify(cmd) => run_receipt_verify(root, cmd),
        }
    }
}

/// Runs `bsmr deps receipt verify`.
fn run_receipt_verify(root: &Path, cmd: VerifyReceiptCommand) -> bsmr_error::Result<()> {
    let receipt_path = root.join(&cmd.receipt);
    let receipt = Receipt::from_path(&receipt_path)?;
    receipt.verify(
        cmd.expected_manifest_digest.as_deref(),
        cmd.expected_lock_digest.as_deref(),
    )?;
    let digest = receipt.sha256_digest()?;

    if cmd.json {
        let output = serde_json::json!({
            "receipt_digest": digest,
            "manifest_digest": receipt.manifest_digest,
            "dependency_lock_digest": receipt.dependency_lock_digest,
            "source_commit": receipt.builder.source_commit,
            "artifacts": receipt.artifacts,
        });
        bsmr_client_ctx::println!("{}", serde_json::to_string_pretty(&output)?)?;
    } else {
        bsmr_client_ctx::println!("Receipt verified: {}", digest)?;
        bsmr_client_ctx::println!("Manifest: {}", receipt.manifest_digest)?;
        bsmr_client_ctx::println!("DependencyLock: {}", receipt.dependency_lock_digest)?;
        bsmr_client_ctx::println!("Source commit: {}", receipt.builder.source_commit)?;
        bsmr_client_ctx::println!("Artifacts: {}", receipt.artifacts.len())?;
    }
    Ok(())
}
