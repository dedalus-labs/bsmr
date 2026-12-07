//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

//! Infers private Rust targets from a frozen snapshot of tracked Cargo inputs.

use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bsmr_core::cells::cell_path::CellPath;
use bsmr_core::cells::name::CellName;
use bsmr_core::cells::paths::CellRelativePathBuf;
use bsmr_core::package::PackageLabel;
use bsmr_core::package::package_relative_path::PackageRelativePath;
use dice::DiceComputations;
use dice::Key;
use dice::OkPagableValueSerialize;
use dice::ValueSerialize;
use dice_futures::cancellation::CancellationContext;
use pagable::Pagable;
use pagable::pagable_typetag;

use super::catalog;
use super::entry::Entry;
use super::entry::Mode;
use super::entry::Origin;
use super::entry::Requested;
use super::invocation::Invocation;
use super::planner::Planner;
use super::selection::Selection;
use super::snapshot;
use super::toolchain::ResolvedToolchain;
use super::toolchain::RustToolchain;
use super::toolchain::install_toolchain;
use super::unsupported;
use crate::file_ops::dice::DiceFileComputations;
use crate::file_ops::error::FileReadErrorContext;
use crate::package_listing::dice::DicePackageListingResolver;

#[derive(
    Clone,
    Debug,
    Eq,
    Hash,
    PartialEq,
    allocative::Allocative,
    derive_more::Display,
    Pagable
)]
#[display("RustSnapshotKey({})", _0)]
#[pagable_typetag(dice::DiceKeyDyn)]
/// Cache boundary isolating Cargo resolution from unrelated file additions or removals.
struct RustSnapshotKey(CellName);

/// Frozen Cargo manifests, lockfile, configuration, and inferred target filenames for one cell.
#[derive(Debug, Eq, PartialEq, allocative::Allocative, Pagable)]
struct RustSnapshot {
    /// Relative path to file contents, or empty string for presence-only inferred `.rs` targets.
    files: BTreeMap<String, String>,
}

/// Minimal Cargo manifest fields needed to locate the owning workspace root.
#[derive(serde::Deserialize)]
struct ManifestHeader {
    workspace: Option<toml::Value>,
    package: Option<PackageHeader>,
}

#[derive(serde::Deserialize)]
struct PackageHeader {
    workspace: Option<String>,
}

/// Returns the snapshot key for a `Cargo.toml` in `dir_rel`.
fn manifest_key(dir_rel: &str) -> String {
    if dir_rel.is_empty() {
        "Cargo.toml".to_owned()
    } else {
        format!("{dir_rel}/Cargo.toml")
    }
}

/// Normalizes a relative `[package].workspace` path against `package_rel` inside the cell.
fn resolve_explicit_workspace(package_rel: &str, relative: &str) -> bsmr_error::Result<String> {
    use std::path::Component;

    let mut parts: Vec<&str> = package_rel
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    for component in Path::new(relative).components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if parts.pop().is_none() {
                    return Err(super::RustGraphError::Outside(PathBuf::from(relative)).into());
                }
            }
            Component::Normal(part) => {
                let part = part
                    .to_str()
                    .ok_or_else(|| super::RustGraphError::Outside(PathBuf::from(relative)))?;
                parts.push(part);
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(super::RustGraphError::Outside(PathBuf::from(relative)).into());
            }
        }
    }
    Ok(parts.join("/"))
}

impl RustSnapshot {
    /// Materializes every tracked Cargo input under a fresh temporary workspace root.
    fn materialize(&self, root: &Path) -> bsmr_error::Result<()> {
        for (relative, source) in &self.files {
            let destination = root.join(relative);
            std::fs::create_dir_all(destination.parent().expect("snapshot file has parent"))?;
            std::fs::write(destination, source)?;
        }
        Ok(())
    }

    /// Returns whether `workspace_rel` has a captured `Cargo.lock`.
    fn has_lockfile(&self, workspace_rel: &str) -> bool {
        let key = if workspace_rel.is_empty() {
            "Cargo.lock".to_owned()
        } else {
            format!("{workspace_rel}/Cargo.lock")
        };
        self.files.contains_key(&key)
    }

    /// Returns the nearest enclosing `[workspace]` for `package_rel`, honoring `[package].workspace`
    /// and falling back to the nearest standalone `Cargo.toml` when no enclosing `[workspace]` exists.
    fn workspace_root(&self, package_rel: &str) -> bsmr_error::Result<Option<String>> {
        if let Some(source) = self.files.get(&manifest_key(package_rel)) {
            let header: ManifestHeader = toml::from_str(source)?;
            if header.workspace.is_some() {
                return Ok(Some(package_rel.to_owned()));
            }
            if let Some(workspace) = header.package.and_then(|pkg| pkg.workspace) {
                return Ok(Some(resolve_explicit_workspace(package_rel, &workspace)?));
            }
        }
        let mut nearest_manifest = None;
        let mut current = Some(package_rel);
        while let Some(rel) = current {
            if let Some(source) = self.files.get(&manifest_key(rel)) {
                if nearest_manifest.is_none() {
                    nearest_manifest = Some(rel.to_owned());
                }
                let header: ManifestHeader = toml::from_str(source)?;
                if header.workspace.is_some() {
                    return Ok(Some(rel.to_owned()));
                }
            }
            current = if rel.is_empty() {
                None
            } else {
                match rel.rsplit_once('/') {
                    Some((parent, _)) => Some(parent),
                    None => Some(""),
                }
            };
        }
        Ok(nearest_manifest)
    }

    /// Reads the nearest `rust-toolchain.toml` from `workspace_rel` up to the cell root.
    fn resolve_toolchain(&self, workspace_rel: &str) -> bsmr_error::Result<ResolvedToolchain> {
        let mut current = Some(workspace_rel);
        while let Some(rel) = current {
            let key = if rel.is_empty() {
                "rust-toolchain.toml".to_owned()
            } else {
                format!("{rel}/rust-toolchain.toml")
            };
            if let Some(source) = self.files.get(&key) {
                return RustToolchain::resolve(source);
            }
            current = if rel.is_empty() {
                None
            } else {
                match rel.rsplit_once('/') {
                    Some((parent, _)) => Some(parent),
                    None => Some(""),
                }
            };
        }
        Err(unsupported(
            "workspace",
            "missing rust-toolchain.toml with an exact channel; add a `rust-toolchain.toml` pinning an exact toolchain channel or generate the package's `BUILD.bsmr` file",
        )
        .into())
    }

    /// Requires an installed pinned Rust toolchain for `workspace_rel`.
    fn require_toolchain(&self, workspace_rel: &str) -> bsmr_error::Result<RustToolchain> {
        match self.resolve_toolchain(workspace_rel)? {
            ResolvedToolchain::Installed(toolchain) => Ok(toolchain),
            ResolvedToolchain::Missing { channel, .. } => {
                Err(super::RustGraphError::MissingToolchain(channel).into())
            }
        }
    }
}

/// Joins an optional cell-relative workspace path onto a materialized snapshot root.
fn join_rel(root: &Path, relative: &str) -> PathBuf {
    if relative.is_empty() {
        root.to_owned()
    } else {
        root.join(relative)
    }
}

/// Builds the missing-lockfile diagnostic path and generating command for `workspace_rel`.
fn missing_lockfile(workspace_rel: &str) -> (String, String) {
    if workspace_rel.is_empty() {
        (
            "Cargo.lock".to_owned(),
            "cargo generate-lockfile".to_owned(),
        )
    } else {
        (
            format!("{workspace_rel}/Cargo.lock"),
            format!("cargo generate-lockfile --manifest-path {workspace_rel}/Cargo.toml"),
        )
    }
}

/// Reads a Cargo lockfile and fails with its path and generating command when absent.
pub(super) fn read_lockfile(
    workspace_root: &Path,
    workspace_rel: &str,
) -> bsmr_error::Result<Vec<u8>> {
    let lock_path = workspace_root.join("Cargo.lock");
    match std::fs::read(&lock_path) {
        Ok(bytes) => Ok(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let (path, command) = missing_lockfile(workspace_rel);
            Err(super::RustGraphError::MissingLockfile { path, command }.into())
        }
        Err(error) => {
            let path = if workspace_rel.is_empty() {
                "Cargo.lock".to_owned()
            } else {
                format!("{workspace_rel}/Cargo.lock")
            };
            Err(bsmr_error::bsmr_error!(
                bsmr_error::ErrorTag::IoSource,
                "failed to read `{path}`: {error}"
            ))
        }
    }
}

#[async_trait]
impl Key for RustSnapshotKey {
    type Value = bsmr_error::Result<Arc<RustSnapshot>>;

    /// Collects only the Cargo inputs that affect `cargo metadata` or target discovery.
    async fn compute(
        &self,
        ctx: &mut DiceComputations,
        _cancellations: &CancellationContext,
    ) -> Self::Value {
        let mut files = BTreeMap::new();
        let mut pending = vec![String::new()];
        // File names determine Cargo's automatic targets, contents determine its resolver.
        while let Some(directory) = pending.pop() {
            let package =
                PackageLabel::new(self.0, &CellRelativePathBuf::try_from(directory.clone())?)?;
            let listing = DicePackageListingResolver(ctx)
                .resolve_package_listing(package)
                .await?;
            for nested in listing.subpackages_within(PackageRelativePath::empty()) {
                pending.push(if directory.is_empty() {
                    nested.to_string()
                } else {
                    format!("{directory}/{nested}")
                });
            }
            for file in listing.files().files() {
                let relative = if directory.is_empty() {
                    file.to_string()
                } else {
                    format!("{directory}/{file}")
                };
                self.collect(ctx, &mut files, &relative).await?;
            }
        }
        Ok(Arc::new(RustSnapshot { files }))
    }

    /// Cuts off downstream Cargo resolution when non-Rust files change.
    fn equality(x: &Self::Value, y: &Self::Value) -> bool {
        matches!((x, y), (Ok(x), Ok(y)) if x == y)
    }

    /// Persists successful snapshots through DICE.
    fn value_serialize() -> impl ValueSerialize<Value = Self::Value> {
        OkPagableValueSerialize::<Self::Value>::new()
    }
}

impl RustSnapshotKey {
    /// Records resolver contents while representing inferred compiler entrypoints by name alone.
    async fn collect(
        &self,
        ctx: &mut DiceComputations<'_>,
        files: &mut BTreeMap<String, String>,
        relative: &str,
    ) -> bsmr_error::Result<()> {
        if relative
            .split('/')
            .any(|p| ["target", "bsmr-out", ".git", "node_modules"].contains(&p))
        {
            return Ok(());
        }
        let file_name = Path::new(relative)
            .file_name()
            .and_then(|name| name.to_str());
        let configuration =
            relative.ends_with(".cargo/config") || relative.ends_with(".cargo/config.toml");
        let manifest = file_name == Some("Cargo.toml");
        let lockfile = file_name == Some("Cargo.lock");
        let toolchain = file_name == Some("rust-toolchain.toml");
        if !manifest
            && !configuration
            && !lockfile
            && !toolchain
            && !snapshot::inferred(Path::new(relative))
        {
            return Ok(());
        }
        let source = if manifest || configuration || lockfile || toolchain {
            DiceFileComputations::read_file(
                ctx,
                CellPath::new(self.0, CellRelativePathBuf::try_from(relative.to_owned())?).as_ref(),
            )
            .await
            .without_package_context_information()?
        } else {
            String::new()
        };
        files.insert(relative.to_owned(), source);
        Ok(())
    }
}

/// Controls whether resolving a Cargo workspace installs a missing pinned Rust toolchain.
#[derive(
    Clone,
    Copy,
    Debug,
    Eq,
    Hash,
    PartialEq,
    allocative::Allocative,
    derive_more::Display,
    Pagable
)]
pub enum RustToolchainPolicy {
    /// Skip Rust targets when the pinned toolchain is absent so non-Rust targets in the package load.
    Lazy,
    /// Acquire and verify the pinned toolchain through `rustup` when `rustup` is on `PATH`.
    Acquire,
}

/// Deduplicates installing a missing pinned Rust toolchain across concurrent DICE evaluations.
#[derive(
    Clone,
    Debug,
    Eq,
    Hash,
    PartialEq,
    allocative::Allocative,
    derive_more::Display,
    Pagable
)]
#[display("EnsureRustToolchainKey({}, {})", _0, _1)]
#[pagable_typetag(dice::DiceKeyDyn)]
struct EnsureRustToolchainKey(String, String);

#[async_trait]
impl Key for EnsureRustToolchainKey {
    type Value = bsmr_error::Result<()>;

    /// Installs and verifies the pinned release once per host toolchain state.
    async fn compute(
        &self,
        ctx: &mut DiceComputations,
        _cancellations: &CancellationContext,
    ) -> Self::Value {
        let _installed = ctx.compute(&super::InstalledRustToolchains).await?;
        install_toolchain(&self.0, &self.1).await
    }

    /// Reuse successful installation within the same installed-toolchain snapshot.
    fn equality(x: &Self::Value, y: &Self::Value) -> bool {
        x.is_ok() && y.is_ok()
    }

    /// Never cache toolchain installation errors across commands.
    fn validity(x: &Self::Value) -> bool {
        x.is_ok()
    }

    /// Persist successful marker values through DICE.
    fn value_serialize() -> impl ValueSerialize<Value = Self::Value> {
        OkPagableValueSerialize::<Self::Value>::new()
    }
}

/// Ensures the pinned Rust toolchain for `workspace_rel` is installed, acquiring via `rustup` if on `PATH`.
async fn ensure_toolchain(
    ctx: &mut DiceComputations<'_>,
    captured: &RustSnapshot,
    workspace_rel: &str,
) -> bsmr_error::Result<RustToolchain> {
    let _installed = ctx.compute(&super::InstalledRustToolchains).await?;
    match captured.resolve_toolchain(workspace_rel)? {
        ResolvedToolchain::Installed(toolchain) => Ok(toolchain),
        ResolvedToolchain::Missing { channel, host } => {
            ctx.compute(&EnsureRustToolchainKey(channel, host.to_owned()))
                .await??;
            captured.require_toolchain(workspace_rel)
        }
    }
}

/// Reason native Cargo import was deferred while loading non-Rust targets in a package.
#[derive(Clone, Debug, Eq, Hash, PartialEq, allocative::Allocative, Pagable)]
pub enum DeferredRustImport {
    /// The pinned Rust release in `rust-toolchain.toml` is not installed in rustup.
    MissingToolchain(String),
    /// The enclosing Cargo workspace has no `Cargo.lock`.
    MissingLockfile {
        /// Workspace-relative lockfile path that was not found.
        path: String,
        /// Exact Cargo command that generates the missing lockfile.
        command: String,
    },
}

impl DeferredRustImport {
    /// Converts this deferred import state into its user-facing typed error.
    pub fn into_error(self) -> super::RustGraphError {
        match self {
            Self::MissingToolchain(channel) => super::RustGraphError::MissingToolchain(channel),
            Self::MissingLockfile { path, command } => {
                super::RustGraphError::MissingLockfile { path, command }
            }
        }
    }
}

/// Cached Cargo workspace resolution, or the deferred prerequisite that prevented it.
#[derive(Debug, Eq, PartialEq, allocative::Allocative, Pagable)]
enum RustGraph {
    /// Resolved workspace catalog with generated rules and directory target selections.
    Catalog(catalog::Catalog),
    /// Native Rust import was deferred until a Rust target is explicitly requested.
    Deferred(DeferredRustImport),
}

/// Lowered native Cargo rules for a package, or the deferred prerequisite that skipped them.
pub enum RustBuildFile {
    /// Starlark rules for this package's Cargo targets.
    Rules(String),
    /// Native Rust import was deferred so non-Rust targets in the package still load.
    Deferred(DeferredRustImport),
}

#[derive(
    Clone,
    Debug,
    Eq,
    Hash,
    PartialEq,
    allocative::Allocative,
    derive_more::Display,
    Pagable
)]
#[display("RustGraphKey({}, {}, {})", _0, _1, _2)]
#[pagable_typetag(dice::DiceKeyDyn)]
/// Cache identity for one Cargo workspace root within a cell.
struct RustGraphKey(CellName, String, RustToolchainPolicy);

#[async_trait]
impl Key for RustGraphKey {
    type Value = bsmr_error::Result<Arc<RustGraph>>;

    /// Recompute only when tracked resolver inputs, target names, or installed toolchains change.
    async fn compute(
        &self,
        ctx: &mut DiceComputations,
        _cancellations: &CancellationContext,
    ) -> Self::Value {
        let captured = ctx.compute(&RustSnapshotKey(self.0)).await??;
        let toolchain = match self.2 {
            RustToolchainPolicy::Lazy => {
                let _installed = ctx.compute(&super::InstalledRustToolchains).await?;
                match captured.resolve_toolchain(&self.1)? {
                    ResolvedToolchain::Installed(toolchain) => {
                        if !captured.has_lockfile(&self.1) {
                            let (path, command) = missing_lockfile(&self.1);
                            return Ok(Arc::new(RustGraph::Deferred(
                                DeferredRustImport::MissingLockfile { path, command },
                            )));
                        }
                        toolchain
                    }
                    ResolvedToolchain::Missing { channel, .. } => {
                        return Ok(Arc::new(RustGraph::Deferred(
                            DeferredRustImport::MissingToolchain(channel),
                        )));
                    }
                }
            }
            RustToolchainPolicy::Acquire => ensure_toolchain(ctx, &captured, &self.1).await?,
        };
        let snapshot = tempfile::tempdir()?;
        let root = snapshot.path().canonicalize()?;
        captured.materialize(&root)?;
        let workspace_root = join_rel(&root, &self.1);
        let metadata = resolve(&toolchain, &root, &workspace_root, &self.1).await?;
        let mut catalog =
            catalog::render(&metadata, &workspace_root, &root, &self.1, self.0.as_str())?;
        catalog
            .rules
            .entry(self.1.clone())
            .or_default()
            .push_str(toolchain.rules());
        Ok(Arc::new(RustGraph::Catalog(catalog)))
    }

    /// Reuse only successful, identical workspace resolutions.
    fn equality(x: &Self::Value, y: &Self::Value) -> bool {
        matches!((x, y), (Ok(x), Ok(y)) if x == y)
    }

    /// Never cache resolution errors across commands.
    fn validity(x: &Self::Value) -> bool {
        x.is_ok()
    }

    /// Persist successful graph values through DICE.
    fn value_serialize() -> impl ValueSerialize<Value = Self::Value> {
        OkPagableValueSerialize::<Self::Value>::new()
    }
}

impl RustGraphKey {
    /// Preserve existing custom entrypoint paths without making absent source files exist.
    async fn entrypoints(
        &self,
        ctx: &mut DiceComputations<'_>,
        root: &Path,
        metadata: &[u8],
    ) -> bsmr_error::Result<()> {
        for source in catalog::entrypoints(metadata)? {
            let relative = source
                .strip_prefix(root)
                .map_err(|_| super::RustGraphError::Outside(source.clone()))?;
            let path = CellPath::new(
                self.0,
                CellRelativePathBuf::try_from(relative.to_string_lossy().replace('\\', "/"))?,
            );
            if source.try_exists()? {
                continue;
            }
            if DiceFileComputations::exists_matching_exact_case(ctx, path.as_ref()).await? {
                std::fs::create_dir_all(source.parent().expect("target source has a parent"))?;
                std::fs::write(source, "")?;
            }
        }
        Ok(())
    }
}

/// Resolve offline without ambient configuration or changes to the captured lockfile.
async fn resolve(
    toolchain: &RustToolchain,
    cell_root: &Path,
    workspace_root: &Path,
    workspace_rel: &str,
) -> bsmr_error::Result<Vec<u8>> {
    let lock = read_lockfile(workspace_root, workspace_rel)?;
    for ancestor in cell_root.ancestors().skip(1) {
        for config in [".cargo/config", ".cargo/config.toml"] {
            if ancestor.join(config).exists() {
                return Err(unsupported("resolver", "inherited Cargo configuration").into());
            }
        }
    }
    let cargo_home = tempfile::tempdir()?;
    let output = tokio::time::timeout(
        Duration::from_secs(30),
        tokio::process::Command::new(toolchain.cargo())
            .args(["metadata", "--format-version=1", "--frozen", "--no-deps"])
            .current_dir(workspace_root)
            .env_clear()
            .env("CARGO_HOME", cargo_home.path())
            .env(
                "PATH",
                toolchain.cargo().parent().expect("Cargo has parent"),
            )
            .env("RUSTC", toolchain.rustc())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| unsupported("resolver", "Cargo metadata exceeded 30 seconds"))??;
    if !output.status.success() {
        return Err(unsupported("resolver", &String::from_utf8_lossy(&output.stderr)).into());
    }
    if read_lockfile(workspace_root, workspace_rel)? != lock {
        return Err(unsupported("resolver", "Cargo.lock changed during frozen resolution").into());
    }
    Ok(output.stdout)
}

/// Workspace members expose entrypoints. Other Cargo packages expose only source inputs.
///
/// Under `RustToolchainPolicy::Lazy`, returns `RustBuildFile::MissingToolchain` when the pinned
/// toolchain is not installed so non-Rust targets in the same package still load. Under
/// `RustToolchainPolicy::Acquire`, installs the pinned toolchain via `rustup` when on `PATH`.
pub async fn build_file(
    ctx: &mut DiceComputations<'_>,
    package: PackageLabel,
    policy: RustToolchainPolicy,
) -> bsmr_error::Result<RustBuildFile> {
    let captured = ctx.compute(&RustSnapshotKey(package.cell_name())).await??;
    let package_rel = package.as_cell_path().path().as_str();
    let workspace_rel = captured
        .workspace_root(package_rel)?
        .unwrap_or_else(|| package_rel.to_owned());
    match ctx
        .compute(&RustGraphKey(package.cell_name(), workspace_rel, policy))
        .await??
        .as_ref()
    {
        RustGraph::Catalog(catalog) => {
            let rules = match catalog.rules.get(package_rel) {
                Some(member) => member.clone(),
                None => catalog::sources().to_owned(),
            };
            Ok(RustBuildFile::Rules(rules))
        }
        RustGraph::Deferred(deferred) => Ok(RustBuildFile::Deferred(deferred.clone())),
    }
}

/// Returns whether `package` is the owning Cargo workspace root for its manifest.
pub async fn is_workspace_root(
    ctx: &mut DiceComputations<'_>,
    package: PackageLabel,
) -> bsmr_error::Result<bool> {
    let captured = ctx.compute(&RustSnapshotKey(package.cell_name())).await??;
    let package_rel = package.as_cell_path().path().as_str();
    Ok(captured.workspace_root(package_rel)?.as_deref() == Some(package_rel))
}

/// Expand a Cargo directory using the same metadata that defines its public targets.
pub async fn directory(
    ctx: &mut DiceComputations<'_>,
    path: CellPath,
) -> bsmr_error::Result<Option<Vec<String>>> {
    use bsmr_fs::paths::forward_rel_path::ForwardRelativePath;

    use crate::package_listing::PackageBuildSource;
    use crate::package_listing::find_build_source;

    let manifest = path.join(ForwardRelativePath::unchecked_new("Cargo.toml"));
    if !DiceFileComputations::exists_matching_exact_case(ctx, manifest.as_ref()).await? {
        return Ok(None);
    }
    let listing = DiceFileComputations::read_dir(ctx, path.as_ref()).await?;
    let buildfiles = DiceFileComputations::buildfiles(ctx, path.cell()).await?;
    if find_build_source(&buildfiles, &listing.included, true, path.path().is_empty())
        .is_none_or(|(_, source)| source != PackageBuildSource::Native)
    {
        return Ok(None);
    }
    let captured = ctx.compute(&RustSnapshotKey(path.cell())).await??;
    let package_rel = path.path().as_str();
    let workspace_rel = captured
        .workspace_root(package_rel)?
        .unwrap_or_else(|| package_rel.to_owned());
    let graph = ctx
        .compute(&RustGraphKey(
            path.cell(),
            workspace_rel,
            RustToolchainPolicy::Acquire,
        ))
        .await??;
    let catalog = match graph.as_ref() {
        RustGraph::Catalog(catalog) => catalog,
        RustGraph::Deferred(deferred) => return Err(deferred.clone().into_error().into()),
    };
    let labels = catalog
        .directories
        .get(package_rel)
        .ok_or_else(|| super::RustGraphError::NotWorkspaceMember(path.clone()))?;
    if labels.is_empty() {
        return Err(unsupported(&path.to_string(), "empty default target selection").into());
    }
    Ok(Some(labels.clone()))
}

/// A selected build/test graph has its own invalidation boundary.
#[derive(
    Clone,
    Debug,
    Eq,
    Hash,
    PartialEq,
    allocative::Allocative,
    derive_more::Display,
    Pagable
)]
#[display("RustPlanKey({:?}, {})", _0, _1)]
#[pagable_typetag(dice::DiceKeyDyn)]
struct RustPlanKey(Vec<Requested>, String);

/// The resolver owns both enabled roots and their compiler definitions.
#[derive(Debug, Eq, PartialEq, allocative::Allocative, Pagable)]
struct Plan {
    /// Enabled roots in the exact order returned by Cargo.
    roots: Vec<Entry>,
    /// Native definitions for those roots and their reachable dependencies.
    source: String,
}

#[async_trait]
impl Key for RustPlanKey {
    type Value = bsmr_error::Result<Arc<Plan>>;

    /// Capture resolver inputs through DICE before asking Cargo for configured units.
    async fn compute(
        &self,
        ctx: &mut DiceComputations,
        _cancellations: &CancellationContext,
    ) -> Self::Value {
        let first = &self.0[0].entry;
        let workspace_rel = self.1.as_str();
        let captured = ctx
            .compute(&RustSnapshotKey(first.package.cell_name()))
            .await??;
        let toolchain = ensure_toolchain(ctx, &captured, workspace_rel).await?;
        let snapshot = tempfile::tempdir()?;
        let root = snapshot.path().canonicalize()?;
        captured.materialize(&root)?;
        let workspace_root = join_rel(&root, workspace_rel);
        let metadata = resolve(&toolchain, &root, &workspace_root, workspace_rel).await?;
        RustGraphKey(
            first.package.cell_name(),
            workspace_rel.to_owned(),
            RustToolchainPolicy::Acquire,
        )
        .entrypoints(ctx, &root, &metadata)
        .await?;
        let (mut packages, mut planner_entries) = (Vec::with_capacity(self.0.len()), Vec::new());
        for request in &self.0 {
            let (package, target) = catalog::resolve_entry(&metadata, &root, &request.entry)?;
            packages.push(package);
            planner_entries.push(Requested {
                entry: Entry {
                    target,
                    ..request.entry.clone()
                },
                origin: request.origin,
            });
        }
        let cell = first.package.cell_name();
        let mut selection = Selection::read(ctx, cell, first.mode).await?;
        if let Some(explicit) = &first.selection {
            selection = selection.with_override(explicit);
        }
        let bytes = Planner::new(&workspace_root, workspace_rel, &toolchain, selection)
            .resolve(&planner_entries, &packages)
            .await?;
        let graph = super::units::Graph::parse(&bytes)?;
        let roots = graph
            .roots
            .iter()
            .map(|index| {
                let unit = &graph.units[*index];
                self.0
                    .iter()
                    .zip(packages.iter().zip(&planner_entries))
                    .find(|(_, (package, resolved))| {
                        **package == unit.package_name
                            && resolved.entry.target.name() == unit.target.name
                            && (unit.target.kind == [resolved.entry.target.kind()]
                                || (resolved.entry.target.kind() == "lib"
                                    && super::libraries::is_library(&unit.target.kind)))
                    })
                    .map(|(request, _)| request.entry.clone())
                    .ok_or_else(|| unsupported("planner", "returned an unrequested root"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        if roots.is_empty() {
            return Ok(Arc::new(Plan {
                roots,
                source: String::new(),
            }));
        }
        let platform = ctx.compute(&crate::execution::ExecutionPlatformKey).await?;
        let execution = if crate::execution::has_declared_inputs_profile(&platform) {
            super::configured::CodeExecution::DeclaredInputs
        } else if ctx
            .compute(&crate::execution::DeclaredInputsPlatformKey)
            .await?
            .as_ref()
            .as_ref()
            .is_ok_and(|props| crate::execution::has_declared_inputs_profile(props))
        {
            super::configured::CodeExecution::PerActionDeclaredInputs
        } else {
            super::configured::CodeExecution::CompilerOnly
        };
        let mut starlark_sources = BTreeMap::new();
        for unit in &graph.units {
            if !matches!(
                unit.source.artifact,
                super::units::SourceArtifact::Workspace
            ) {
                continue;
            }
            let rel = unit
                .source
                .root
                .strip_prefix(&root)
                .map_err(|_| super::RustGraphError::Outside(unit.source.root.clone()))?
                .to_string_lossy()
                .replace('\\', "/");
            if starlark_sources.contains_key(&rel) {
                continue;
            }
            let pkg = PackageLabel::new(cell, &CellRelativePathBuf::try_from(rel.clone())?)?;
            let listing = DicePackageListingResolver(ctx)
                .resolve_package_listing(pkg)
                .await?;
            if listing.build_source() != crate::package_listing::PackageBuildSource::Native {
                let target = format!("{cell}//{rel}:__bsmr_checkout_sources");
                starlark_sources.insert(rel, target);
            }
        }
        let workspace_pkg = PackageLabel::new(
            cell,
            &CellRelativePathBuf::try_from(workspace_rel.to_owned())?,
        )?;
        let workspace_listing = DicePackageListingResolver(ctx)
            .resolve_package_listing(workspace_pkg)
            .await?;
        let (mut prefix, toolchain_label) = if workspace_listing.build_source()
            == crate::package_listing::PackageBuildSource::Native
        {
            (
                String::new(),
                format!("{cell}//{workspace_rel}:__bsmr_rust"),
            )
        } else {
            let mut local = toolchain.rules().to_owned();
            local.push_str(&super::checkout::render(ctx, workspace_pkg).await?);
            (local, ":__bsmr_rust".to_owned())
        };
        let rendered = super::configured::render(
            &bytes,
            &workspace_root,
            &root,
            &toolchain_label,
            &starlark_sources,
            execution,
        )?;
        prefix.push_str(&rendered);
        Ok(Arc::new(Plan {
            roots,
            source: prefix,
        }))
    }

    /// Reuse only successful byte-identical compilation definitions.
    fn equality(x: &Self::Value, y: &Self::Value) -> bool {
        matches!((x, y), (Ok(x), Ok(y)) if x == y)
    }

    /// Never cache planning errors across commands.
    fn validity(x: &Self::Value) -> bool {
        x.is_ok()
    }

    /// Persist successful generated graphs through the engine's normal cache.
    fn value_serialize() -> impl ValueSerialize<Value = Self::Value> {
        OkPagableValueSerialize::<Self::Value>::new()
    }
}

/// Share one parsed invocation across every requested entry in the same workspace and mode.
#[derive(
    Clone,
    Debug,
    Eq,
    Hash,
    PartialEq,
    allocative::Allocative,
    Pagable,
    derive_more::Display
)]
#[display("CargoRoots({:?})", self)]
#[pagable_typetag(dice::DiceKeyDyn)]
struct CargoRoots(CellName, Mode, String);

#[async_trait]
impl Key for CargoRoots {
    type Value = bsmr_error::Result<Arc<Vec<Requested>>>;

    /// Resolve command roots from tracked metadata with the native pattern parser.
    async fn compute(&self, ctx: &mut DiceComputations, _: &CancellationContext) -> Self::Value {
        let invocation = ctx.compute(&Invocation).await?;
        let Some(invocation) = invocation.as_ref() else {
            return Ok(Arc::new(Vec::new()));
        };
        let patterns = crate::pattern::parse_from_cli::cargo_patterns(
            ctx,
            invocation.patterns(),
            invocation.working_dir(),
        )
        .await?;
        let captured = ctx.compute(&RustSnapshotKey(self.0)).await??;
        let toolchain = ensure_toolchain(ctx, &captured, &self.2).await?;
        let snapshot = tempfile::tempdir()?;
        let root = snapshot.path().canonicalize()?;
        captured.materialize(&root)?;
        let workspace_root = join_rel(&root, &self.2);
        let metadata = resolve(&toolchain, &root, &workspace_root, &self.2).await?;
        Ok(Arc::new(catalog::selected(
            &metadata, &root, self.0, self.1, &patterns,
        )?))
    }

    /// Pattern spelling changes can reuse a plan when the selected entries agree.
    fn equality(x: &Self::Value, y: &Self::Value) -> bool {
        matches!((x, y), (Ok(x), Ok(y)) if x == y)
    }

    /// Never cache root-selection errors across commands.
    fn validity(x: &Self::Value) -> bool {
        x.is_ok()
    }

    /// Preserve only successful selections through DICE paging.
    fn value_serialize() -> impl ValueSerialize<Value = Self::Value> {
        OkPagableValueSerialize::<Self::Value>::new()
    }
}

/// Resolve the private package requested by a public Cargo alias.
pub async fn plan_file(
    ctx: &mut DiceComputations<'_>,
    entry: &Entry,
) -> bsmr_error::Result<String> {
    let captured = ctx
        .compute(&RustSnapshotKey(entry.package.cell_name()))
        .await??;
    let package_rel = entry.package.as_cell_path().path().as_str();
    let workspace_rel = captured
        .workspace_root(package_rel)?
        .unwrap_or_else(|| package_rel.to_owned());
    let requests = if entry.selection.is_some() {
        vec![Requested {
            entry: entry.clone(),
            origin: Origin::Explicit,
        }]
    } else {
        let selected = ctx
            .compute(&CargoRoots(
                entry.package.cell_name(),
                entry.mode,
                workspace_rel.clone(),
            ))
            .await??;
        if selected.iter().any(|request| request.entry == *entry) {
            selected.as_ref().clone()
        } else {
            vec![Requested {
                entry: entry.clone(),
                origin: Origin::Explicit,
            }]
        }
    };
    let plan = ctx.compute(&RustPlanKey(requests, workspace_rel)).await??;
    if !plan.roots.contains(entry) {
        return Ok("load(\"@prelude//rust:cargo_outputs.bzl\", \"cargo_outputs\")\ncargo_outputs(name = \"root\", outputs = [], visibility = [\"PUBLIC\"])\n".to_owned());
    }
    let entries = &plan.roots;
    let owner = &entries[0];
    if entry != owner {
        let index = entries
            .iter()
            .position(|selected| selected == entry)
            .expect("selected entry is in its plan");
        let label = format!("{}:root_{index}", owner.package_label()?);
        return Ok(format!(
            "alias(name = \"root\", actual = {}, visibility = [\"PUBLIC\"])\n",
            serde_json::to_string(&label)?
        ));
    }
    Ok(plan.source.clone())
}

/// Reject nonexistent or unsupported private packages before interpreter evaluation.
pub async fn validate_entry(
    ctx: &mut DiceComputations<'_>,
    entry: &Entry,
) -> bsmr_error::Result<()> {
    plan_file(ctx, entry).await.map(|_| ())
}
