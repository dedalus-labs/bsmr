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
use bsmr_common::dependency_set::DependencySetError;
use bsmr_common::dependency_set::LockedDependency;
use bsmr_common::dependency_set::PROJECT_MANIFEST_FILE;
use bsmr_common::dependency_set::ProjectManifest;
use bsmr_common::dependency_set::RatchetBaseline;
use bsmr_common::dependency_set::Resolution;
use bsmr_common::dependency_set::resolve;
use bsmr_common::dependency_set::verify_against;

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
    Verify(DepsVerifyCommand),

    /// Resolve every dependency, the only step that reads registries and releases, and write `bsmr.lock`.
    Update(DepsUpdateCommand),

    /// Print locked pins for Terraform, CI and compose files to read.
    Show(DepsShowCommand),

    /// Create or verify an immutable receipt.
    Receipt(DepsReceiptCommand),
}

/// Output options shared by `verify` and `update`.
#[derive(Debug, clap::Parser)]
struct DepsOutputOptions {
    /// Print machine-readable JSON output.
    #[clap(long)]
    json: bool,
}

/// Options for `bsmr deps verify`.
#[derive(Debug, clap::Parser)]
struct DepsVerifyCommand {
    /// Git revision whose `bsmr.lock` supplies the ratchet floor (for example, `git merge-base HEAD origin/main`).
    #[clap(long, value_name = "REV", value_parser = clap::builder::NonEmptyStringValueParser::new())]
    against: Option<String>,

    #[clap(flatten)]
    output: DepsOutputOptions,
}

/// Options for `bsmr deps show`.
#[derive(Debug, clap::Parser)]
struct DepsShowCommand {
    /// Print only this dependency, as one object.
    name: Option<String>,

    #[clap(flatten)]
    output: DepsOutputOptions,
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
            DepsSubcommand::Verify(cmd) => run_verify(&root, &cmd),
            DepsSubcommand::Update(cmd) => run_update(&root, &cmd),
            DepsSubcommand::Show(cmd) => run_show(&root, &cmd),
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

/// Reads `bsmr.lock`, or returns an empty lock when `bsmr.toml` declares no `[deps]` and no ratchets.
pub(super) fn read_lock_for_verify(root: &Path) -> bsmr_error::Result<DependencyLock> {
    let lock_path = root.join(DEPENDENCY_LOCK_FILE);
    if lock_path.is_file() {
        return Ok(DependencyLock::read(&lock_path)?);
    }
    match ProjectManifest::read_if_present(&root.join(PROJECT_MANIFEST_FILE))? {
        Some(manifest) if manifest.deps.is_empty() && !manifest.has_ratchets() => {
            Ok(DependencyLock::new(Vec::new())?)
        }
        Some(_) => Err(DependencySetError::MissingLockfile {
            lock_path: lock_path.display().to_string(),
        }
        .into()),
        None => Ok(DependencyLock::read(&lock_path)?),
    }
}

/// Runs `bsmr deps verify`.
fn run_verify(root: &Path, cmd: &DepsVerifyCommand) -> bsmr_error::Result<()> {
    let lock = read_lock_for_verify(root)?;
    let resolution = verify_against(root, &lock, cmd.against.as_deref())?;
    print(&resolution, &cmd.output, "Verified")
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
        let dirty = if resolution.dirty.iter().any(|name| name == dep.name()) {
            " (uncommitted changes)"
        } else {
            ""
        };
        bsmr_client_ctx::println!("{} {} {}{}", verb, dep.name(), dep.describe(), dirty)?;
    }
    if let Some(RatchetBaseline::NoBaseline { rev, reason }) = &resolution.baseline {
        bsmr_client_ctx::println!("Baseline ({}): no baseline ({})", rev, reason)?;
    }
    bsmr_client_ctx::println!("DependencyLock: {}", resolution.lock_digest)?;
    Ok(())
}

/// Runs `bsmr deps show`. Reads `bsmr.lock` only, so it needs no network.
fn run_show(root: &Path, cmd: &DepsShowCommand) -> bsmr_error::Result<()> {
    let lock = DependencyLock::read(&root.join(DEPENDENCY_LOCK_FILE))?;
    let entries: Vec<&LockedDependency> = match &cmd.name {
        Some(name) => vec![
            lock.dependency(name)
                .ok_or_else(|| DependencySetError::UnknownDependency(name.clone()))?,
        ],
        None => lock.deps.iter().collect(),
    };
    if !cmd.output.json {
        for dep in &entries {
            bsmr_client_ctx::println!("{} {}", dep.name(), dep.describe())?;
        }
        return Ok(());
    }
    let values = entries
        .iter()
        .map(|dep| show_value(dep))
        .collect::<Result<Vec<_>, _>>()?;
    let json = match (&cmd.name, values.as_slice()) {
        (Some(_), [one]) => serde_json::to_string_pretty(one)?,
        _ => serde_json::to_string_pretty(&values)?,
    };
    bsmr_client_ctx::println!("{}", json)?;
    Ok(())
}

/// Returns one entry as a flat object of strings, the shape Terraform's `external` data source
/// requires, with `reference` added for images and the execution host's archive for releases.
fn show_value(dep: &LockedDependency) -> bsmr_error::Result<serde_json::Value> {
    if let LockedDependency::Release {
        name,
        version,
        release,
        ..
    } = dep
    {
        let archive = dep.host_archive()?.ok_or_else(|| {
            DependencySetError::InvalidLock(format!("release `{name}` has no host archive"))
        })?;
        return Ok(serde_json::json!({
            "kind": "release",
            "name": name,
            "version": version.to_string(),
            "release": release,
            "os": archive.os,
            "arch": archive.arch,
            "url": archive.url,
            "sha256": archive.sha256,
            "size": archive.size.to_string(),
        }));
    }
    let mut value = serde_json::to_value(dep)?;
    if let (Some(reference), Some(object)) = (dep.reference(), value.as_object_mut()) {
        object.insert("reference".to_owned(), serde_json::Value::String(reference));
    }
    Ok(value)
}
