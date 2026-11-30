//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Implements the `bsmr deps` CLI for locking, verifying, and certifying dependencies.

mod receipt;

use std::path::Path;
use std::path::PathBuf;

use bsmr_client_ctx::client_ctx::ClientCommandContext;
use bsmr_client_ctx::common::BsmrArgMatches;
use bsmr_common::argv::Argv;
use bsmr_common::argv::SanitizedArgv;
use bsmr_common::dependency_set::DEPENDENCY_LOCK_FILE;
use bsmr_common::dependency_set::DependencyLock;
use bsmr_common::dependency_set::Resolution;
use bsmr_common::dependency_set::resolve;
use bsmr_common::dependency_set::verify;

use self::receipt::DepsReceiptCommand;

/// Lock and verify the dependencies `bsmr.toml` declares.
#[derive(Debug, clap::Parser)]
#[clap(
    name = "deps",
    about = "Lock, verify, and certify the dependencies in bsmr.toml"
)]
pub struct DepsCommand {
    #[clap(subcommand)]
    command: DepsSubcommand,
}

#[derive(Debug, clap::Subcommand)]
enum DepsSubcommand {
    /// Check `bsmr.lock` against the dependency checkouts on disk.
    Verify(DepsOutputOptions),

    /// Read every dependency checkout and write `bsmr.lock`.
    Update(DepsUpdateCommand),

    /// Create or verify an immutable release receipt.
    Receipt(DepsReceiptCommand),
}

/// Output options shared by `verify` and `update`.
#[derive(Debug, clap::Parser)]
struct DepsOutputOptions {
    /// Print machine-readable JSON output.
    #[clap(long)]
    json: bool,
}

/// Options for `bsmr deps update`.
#[derive(Debug, clap::Parser)]
struct DepsUpdateCommand {
    /// Print what would be locked without writing `bsmr.lock`.
    #[clap(long)]
    dry_run: bool,

    #[clap(flatten)]
    output: DepsOutputOptions,
}

impl DepsCommand {
    /// Executes a `bsmr deps` subcommand without starting the Bessemer daemon.
    pub fn exec(
        self,
        _matches: BsmrArgMatches<'_>,
        ctx: ClientCommandContext<'_>,
    ) -> bsmr_error::Result<()> {
        let root = resolve_root(&ctx);
        match self.command {
            DepsSubcommand::Verify(output) => run_verify(&root, &output),
            DepsSubcommand::Update(cmd) => run_update(&root, &cmd),
            DepsSubcommand::Receipt(cmd) => cmd.exec(&root),
        }
    }

    /// Declares that `bsmr deps` arguments carry no credentials.
    pub fn sanitize_argv(&self, argv: Argv) -> SanitizedArgv {
        argv.no_need_to_sanitize()
    }
}

/// Resolves the project root when inside a cell, or the working directory for a standalone project.
fn resolve_root(ctx: &ClientCommandContext<'_>) -> PathBuf {
    match ctx.paths() {
        Ok(paths) => paths.project_root().root().as_path().to_path_buf(),
        Err(_) => ctx.working_dir.path().as_path().to_path_buf(),
    }
}

/// Runs `bsmr deps verify`.
fn run_verify(root: &Path, output: &DepsOutputOptions) -> bsmr_error::Result<()> {
    let lock = DependencyLock::read(&root.join(DEPENDENCY_LOCK_FILE))?;
    let resolution = verify(root, &lock)?;
    print(&resolution, output, "Verified")
}

/// Runs `bsmr deps update`.
fn run_update(root: &Path, cmd: &DepsUpdateCommand) -> bsmr_error::Result<()> {
    let resolution = resolve(root)?;
    if cmd.dry_run {
        return print(&resolution, &cmd.output, "Would lock");
    }
    resolution
        .lock
        .write_atomic(&root.join(DEPENDENCY_LOCK_FILE))?;
    print(&resolution, &cmd.output, "Locked")
}

/// Prints one line per dependency, then the lock identity.
fn print(
    resolution: &Resolution,
    output: &DepsOutputOptions,
    verb: &str,
) -> bsmr_error::Result<()> {
    if output.json {
        bsmr_client_ctx::println!("{}", serde_json::to_string_pretty(resolution)?)?;
        return Ok(());
    }
    for dep in &resolution.lock.deps {
        let dirty = if resolution.dirty.contains(&dep.name) {
            " (uncommitted changes)"
        } else {
            ""
        };
        bsmr_client_ctx::println!(
            "{} {} {} from {} ({}){}",
            verb,
            dep.name,
            dep.version,
            dep.location(),
            &dep.revision[..12],
            dirty
        )?;
    }
    bsmr_client_ctx::println!("DependencyLock: {}", resolution.lock_digest)?;
    Ok(())
}
