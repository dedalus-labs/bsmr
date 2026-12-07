//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Orchestrates native Go toolchain acquisition and package-graph synchronization.

//! Defines the boundary between Go's selected graph and Bessemer-owned build IR.
//!
//! The selected official SDK remains the semantic authority for packages, build
//! constraints, tests, and embeds. This module runs that SDK without ambient Go
//! state or network access, then passes its metadata through `GoGraph` into
//! frontend-owned manifests.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::process::ExitStatus;

use bsmr_client_ctx::client_ctx::ClientCommandContext;
use bsmr_client_ctx::common::BsmrArgMatches;
use bsmr_common::argv::Argv;
use bsmr_common::argv::SanitizedArgv;
use bsmr_common::config::cells::BsmrConfigBasedCells;
use bsmr_common::config::key::BsmrconfigKeyRef;
use bsmr_common::go_manifests::go_manifests_directory;
use bsmr_common::go_manifests::module_index_path;
use bsmr_common::go_manifests::resolve_pattern_dir;
use bsmr_common::go_manifests::shared_graph_path;
use bsmr_common::go_modules::go_proxy_from_toolchain;
use bsmr_common::go_modules::graph_digest;
use bsmr_common::go_modules::inputs_fingerprint;
use bsmr_common::go_modules::trees_digest;
use bsmr_common::native_toolchains::enclosing_go_module;
use bsmr_common::native_toolchains::go_sdk_metadata_directory;
use bsmr_core::bsmr_env;
use bsmr_core::fs::output_path::BSMR_OUTPUT_ROOT;
use bsmr_core::fs::project::ProjectRoot;
use bsmr_core::fs::project_rel_path::ProjectRelativePathBuf;
use bsmr_fs::paths::file_name::FileName;

use crate::commands::go_generated;
use crate::commands::go_graph::ExternalModuleContext;
use crate::commands::go_graph::GoGraph;
use crate::commands::go_manifest::SharedGraph;
use crate::commands::go_manifest::SyncMode;
use crate::commands::go_manifest::SyncReport;
use crate::commands::go_manifest::index_matches_inputs;
use crate::commands::go_manifest::load_shared_graph;
use crate::commands::go_manifest::refuse_in_tree_manifests;
use crate::commands::go_manifest::render_manifests;
use crate::commands::go_manifest::store_shared_graph;
use crate::commands::go_manifest::sync_manifests;
use crate::commands::go_mod_cache;
use crate::commands::go_toolchain;

/// Native Go ecosystem commands.
#[derive(Debug, clap::Parser)]
#[clap(name = "go", about = "Build Go package graphs with Bessemer")]
pub struct GoCommand {
    #[clap(subcommand)]
    command: GoSubcommand,
}

#[derive(Debug, clap::Subcommand)]
enum GoSubcommand {
    /// Pin or verify the exact official Go SDK used by Bessemer.
    Toolchain(GoToolchainCommand),

    /// Synchronize Go SDK metadata into generated Bessemer manifests.
    Sync(GoSyncCommand),
}

/// Options controlling exact official Go SDK selection.
#[derive(Debug, clap::Parser)]
struct GoToolchainCommand {
    /// Go module or workspace directory (defaults to the current directory).
    module: Option<PathBuf>,

    /// Require this version to match the exact Go pin in go.mod or go.work.
    #[clap(long)]
    version: Option<String>,

    /// Rejected: edit the Go pin in go.mod or go.work instead.
    #[clap(long, conflicts_with_all = ["check", "version"])]
    update: bool,

    /// Verify the committed lock and generated toolchain without network access.
    #[clap(long)]
    check: bool,
}

/// A supported Go source-selection target, independent of the SDK execution host.
#[derive(Clone, Copy, Debug, Eq, PartialEq, clap::ValueEnum)]
pub(crate) enum GoTarget {
    #[clap(name = "darwin/amd64")]
    DarwinAmd64,
    #[clap(name = "darwin/arm64")]
    DarwinArm64,
    #[clap(name = "linux/amd64")]
    LinuxAmd64,
    #[clap(name = "linux/arm64")]
    LinuxArm64,
}

impl GoTarget {
    /// Selects the Go target matching the current execution host.
    fn host() -> Result<Self, GoCommandError> {
        match (std::env::consts::OS, std::env::consts::ARCH) {
            ("macos", "x86_64") => Ok(Self::DarwinAmd64),
            ("macos", "aarch64") => Ok(Self::DarwinArm64),
            ("linux", "x86_64") => Ok(Self::LinuxAmd64),
            ("linux", "aarch64") => Ok(Self::LinuxArm64),
            (os, arch) => Err(GoCommandError::UnsupportedTarget(format!("{os}/{arch}"))),
        }
    }

    /// Returns the target names understood by the official Go SDK.
    pub(crate) fn platform(self) -> (&'static str, &'static str) {
        match self {
            Self::DarwinAmd64 => ("darwin", "amd64"),
            Self::DarwinArm64 => ("darwin", "arm64"),
            Self::LinuxAmd64 => ("linux", "amd64"),
            Self::LinuxArm64 => ("linux", "arm64"),
        }
    }

    /// Constrains generated rules to the platform that selected their source files.
    pub(crate) fn constraints(self) -> [String; 2] {
        let os = match self {
            Self::DarwinAmd64 | Self::DarwinArm64 => "macos",
            Self::LinuxAmd64 | Self::LinuxArm64 => "linux",
        };
        let cpu = match self {
            Self::DarwinAmd64 | Self::LinuxAmd64 => "x86_64",
            Self::DarwinArm64 | Self::LinuxArm64 => "arm64",
        };
        [
            format!("config//os/constraints:{os}"),
            format!("config//cpu/constraints:{cpu}"),
        ]
    }
}

/// Options controlling deterministic Go package-graph synchronization.
#[derive(Debug, clap::Parser)]
struct GoSyncCommand {
    /// Go module or workspace directory (defaults to the current directory).
    module: Option<PathBuf>,

    /// Target GOOS/GOARCH for package selection. Defaults to the SDK execution host.
    #[clap(long, value_enum)]
    target: Option<GoTarget>,

    /// Verify generated manifests and their ownership index without changing files.
    #[clap(long)]
    check: bool,

    /// Override the configured build-file name generated in each Go package.
    #[clap(long)]
    buildfile: Option<String>,

    /// Allowlisted build tags used for both SDK selection and action identity.
    #[clap(long, value_delimiter = ',')]
    tags: Vec<String>,

    /// Include cgo-selected files using the host-native C/C++ toolchain.
    #[clap(long)]
    cgo: bool,
}

impl GoCommand {
    /// Executes a native Go command without starting the Bessemer daemon.
    pub fn exec(
        self,
        _matches: BsmrArgMatches<'_>,
        ctx: ClientCommandContext<'_>,
    ) -> bsmr_error::Result<()> {
        ctx.with_runtime(|ctx| async move {
            match self.command {
                GoSubcommand::Toolchain(command) => configure_toolchain(command, &ctx).await,
                GoSubcommand::Sync(command) => sync(command, &ctx).await,
            }
        })
    }

    /// Declares that native Go arguments contain no credential-bearing values.
    pub fn sanitize_argv(&self, argv: Argv) -> SanitizedArgv {
        argv.no_need_to_sanitize()
    }
}

/// Resolves the Go module or workspace directory from an optional path argument.
fn resolve_module_dir(module: Option<&Path>, working_dir: &Path) -> PathBuf {
    match module {
        Some(path) if path.is_absolute() => path.to_owned(),
        Some(path) => working_dir.join(path),
        None => working_dir.to_owned(),
    }
}

/// Records or verifies the pinned SDK's metadata; recording also materializes the archive.
///
/// Every flag check runs before the checkout changes, so a rejected request leaves
/// earlier generated files in place.
async fn configure_toolchain(
    command: GoToolchainCommand,
    ctx: &ClientCommandContext<'_>,
) -> bsmr_error::Result<()> {
    let module_dir =
        resolve_module_dir(command.module.as_deref(), ctx.working_dir.path().as_path());
    require_module(&module_dir, "toolchain")?;
    if command.update {
        return Err(
            go_toolchain::GoToolchainError::ImplicitUpdate(go_toolchain::pin_file_name(
                &module_dir,
            ))
            .into(),
        );
    }
    let pinned = go_toolchain::module_pin(&module_dir)?;
    if let Some(requested) = command.version.as_deref() {
        go_toolchain::require_pin(&pinned, requested)?;
    }
    let lock = if command.check {
        go_toolchain::require_metadata(&go_sdk_metadata_directory()?, pinned.version())?
    } else {
        let lock =
            go_toolchain::select_metadata(&go_sdk_metadata_directory()?, pinned.version()).await?;
        go_toolchain::sdk_go(
            &materialize_sdk_archive(&module_dir, &[], ctx.isolation())?,
            &lock,
        )?;
        lock
    };
    bsmr_client_ctx::println!(
        "Go SDK {}: {}",
        if command.check { "verified" } else { "pinned" },
        lock.version()
    )?;
    Ok(())
}

/// Fails when `root` holds no Go module, naming the command to run and the modules below `root`.
fn require_module(root: &Path, command: &'static str) -> Result<(), GoCommandError> {
    if root.join("go.mod").is_file() || root.join("go.work").is_file() {
        return Ok(());
    }
    let mut modules = Vec::new();
    let mut pending = vec![root.to_owned()];
    while let Some(directory) = pending.pop() {
        let read = |error: std::io::Error| GoCommandError::Io {
            operation: "read directory",
            path: directory.clone(),
            message: error.to_string(),
        };
        for entry in fs::read_dir(&directory).map_err(read)? {
            let path = entry.map_err(read)?.path();
            let name = path.file_name().and_then(|name| name.to_str());
            let name = name.ok_or_else(|| GoCommandError::NonUtf8Entry(path.clone()))?;
            if !path.is_dir() || ignored_root_directory(name) || name == "node_modules" {
                continue;
            }
            if path.join("go.mod").is_file() {
                let module = path
                    .strip_prefix(root)
                    .expect("the walk stays below its root");
                modules.push(module.to_string_lossy().into_owned());
            } else {
                pending.push(path);
            }
        }
    }
    modules.sort();
    Err(GoCommandError::NoModule {
        root: root.to_owned(),
        command,
        modules: if modules.is_empty() {
            "none".to_owned()
        } else {
            modules.join(", ")
        },
    })
}

/// Synchronizes one Go module's SDK graph into the checkout's state root.
async fn sync_module(
    module_dir: &Path,
    tags: &[String],
    cgo: bool,
    target: GoTarget,
    mode: SyncMode,
    buildfile_override: Option<&str>,
    config_args: &[String],
    ctx: &ClientCommandContext<'_>,
) -> bsmr_error::Result<(usize, SyncReport)> {
    let buildfile = resolve_buildfile(buildfile_override, tags, ctx)?;
    let root = std::fs::canonicalize(module_dir).map_err(|error| GoCommandError::Io {
        operation: "canonicalize synchronization root",
        path: module_dir.to_owned(),
        message: error.to_string(),
    })?;
    require_module(&root, "sync")?;
    let project_root = ctx.paths()?.project_root();
    let pinned = go_toolchain::module_pin(&root)?;
    // A check never writes, so it verifies the recorded pin. A write records the pin's official
    // metadata on first use, the step `bsmr go toolchain` takes, so a fresh checkout builds.
    let directory = go_sdk_metadata_directory()?;
    let lock = match mode {
        SyncMode::Check => go_toolchain::require_metadata(&directory, pinned.version())?,
        SyncMode::Write => go_toolchain::select_metadata(&directory, pinned.version()).await?,
    };
    let host_target = GoTarget::host()?;
    if cgo && target != host_target {
        return Err(GoCommandError::CrossCgoTarget.into());
    }
    let sdk = materialize_sdk_archive(&root, config_args, ctx.isolation())?;
    let go = go_toolchain::sdk_go(&sdk, &lock)?;
    let (cell_name, cell_root, module_rel) = module_cell_context(&root, project_root)?;
    let scope = root
        .strip_prefix(&cell_root)
        .map_err(|_| GoCommandError::Io {
            operation: "resolve module path within cell root",
            path: root.clone(),
            message: format!("not inside {}", cell_root.display()),
        })?
        .to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/");
    let state_dir = go_manifests_directory(project_root.root())?;
    let fingerprint = inputs_fingerprint(&root)?;
    let (generated, unavailable) =
        go_generated::materialize(&root, &cell_root, &cell_name, config_args, ctx.isolation())?;
    let mut settings = graph_settings(&go, lock.version(), &cell_name, &scope, tags, cgo, target)?;
    if !generated.is_empty() {
        // Generated files are outside the module tree, so the graph's key names their content.
        // It also names the manifest layout, because a cached graph holds rendered manifests.
        let directories = generated.iter().map(|tree| tree.directory.clone());
        let digest = trees_digest(&directories.collect::<Vec<_>>(), &buildfile)?;
        settings.push_str(&format!("\ngenerated-packages={digest}"));
    }
    let shared = shared_graph_path(&graph_digest(&root, &settings, &buildfile)?)?;
    if mode == SyncMode::Write
        && let Some(graph) = load_shared_graph(&shared)?
        && reached_digest(&cell_root, &graph.reached, &buildfile)? == graph.reached_digest
    {
        let report = sync_manifests(
            state_dir.as_path(),
            &module_rel,
            &graph.manifests,
            Some(&fingerprint),
            mode,
        )?;
        go_generated::report(&unavailable)?;
        return Ok((graph.packages, report));
    }
    let mut patterns = discover_patterns(&root)?;
    // Tool directives are part of the module's graph, so their packages are roots even
    // when they live only in the vendor tree or external modules that directory discovery skips.
    if lock.supports_tool_directives()? {
        patterns.push("tool".to_owned());
    }
    let vendored = root.join("vendor/modules.txt").is_file();
    let scratch = tempfile::Builder::new()
        .prefix("bsmr-go-list-")
        .tempdir()
        .map_err(|error| GoCommandError::Io {
            operation: "create isolated Go metadata state",
            path: std::env::temp_dir(),
            message: error.to_string(),
        })?;
    let gomodcache = scratch.path().join("modules");
    let verified = if vendored {
        None
    } else {
        Some(go_mod_cache::prepare_verified_gomodcache(&root, &go, &gomodcache).await?)
    };
    // An empty graph is a valid SDK answer: synchronization then retires every manifest it
    // owns. `go list` without patterns would list `.`, which fails in a root without Go files.
    let output = if patterns.is_empty() {
        Vec::new()
    } else {
        run_go_list(
            tags,
            cgo,
            target,
            &root,
            &go,
            &patterns,
            vendored,
            scratch.path(),
            &gomodcache,
            go_generated::write_overlay(&generated, scratch.path())?.as_deref(),
        )
        .map_err(|error| go_generated::explain(error, &unavailable))?
    };
    let ext_ctx = verified.as_ref().map(|c| ExternalModuleContext {
        module_scope: &scope,
        go_sum: &c.go_sum,
        zip_urls: &c.zip_urls,
    });
    let graph =
        GoGraph::from_go_list_with_modules(&output, &cell_root, "", ext_ctx.as_ref(), &generated)?;
    refuse_in_tree_manifests(&cell_root, &buildfile, &graph)?;
    let rendered = render_manifests(&cell_name, &graph, tags, cgo, target)?;
    let report = sync_manifests(
        state_dir.as_path(),
        &module_rel,
        &rendered,
        Some(&fingerprint),
        mode,
    )?;
    if mode == SyncMode::Write
        && let Some(reached) = reached_modules(&graph, &cell_root, Path::new(&scope))
    {
        let reached_digest = reached_digest(&cell_root, &reached, &buildfile)?;
        store_shared_graph(
            &shared,
            &SharedGraph {
                reached,
                reached_digest,
                packages: graph.total_packages(),
                manifests: rendered,
            },
        )?;
    }
    go_generated::report(&unavailable)?;
    Ok((graph.total_packages(), report))
}

/// Returns the cell-relative roots of the other modules whose packages the graph reaches.
///
/// Returns `None` when a reached package belongs to no module below the cell root: its sources
/// cannot be named among the shared graph's inputs, so the graph is not shared.
fn reached_modules(graph: &GoGraph, cell_root: &Path, module: &Path) -> Option<Vec<PathBuf>> {
    let mut reached = BTreeSet::new();
    for package in graph.packages() {
        let directory = package.relative_dir();
        if directory.starts_with(module) {
            continue;
        }
        let root = enclosing_go_module(&cell_root.join(directory), cell_root)?;
        let relative = root
            .strip_prefix(cell_root)
            .expect("enclosing_go_module returns a directory at or below its stop directory");
        reached.insert(relative.to_owned());
    }
    Some(reached.into_iter().collect())
}

/// Digests the reached module trees as they are in this checkout.
fn reached_digest(
    cell_root: &Path,
    reached: &[PathBuf],
    buildfile: &str,
) -> bsmr_error::Result<String> {
    let roots = reached
        .iter()
        .map(|relative| cell_root.join(relative))
        .collect::<Vec<_>>();
    Ok(trees_digest(&roots, buildfile)?)
}

/// Names every synchronization choice that shapes a module's manifests besides its files.
///
/// Module proxies appear in rendered archive URLs, so they are part of the graph's identity.
fn graph_settings(
    go: &Path,
    go_version: &str,
    cell_name: &str,
    scope: &str,
    tags: &[String],
    cgo: bool,
    target: GoTarget,
) -> bsmr_error::Result<String> {
    let proxies = go_proxy_from_toolchain(go)?;
    Ok(format!(
        "go={go_version}\ncell={cell_name}\nscope={scope}\ntags={}\ncgo={cgo}\ntarget={}\nproxies={}",
        tags.join(","),
        target.constraints().join(","),
        proxies.join(","),
    ))
}

/// Synchronizes the SDK graph into frontend-owned build manifests in the state root.
async fn sync(
    mut command: GoSyncCommand,
    ctx: &ClientCommandContext<'_>,
) -> bsmr_error::Result<()> {
    command.tags.sort();
    command.tags.dedup();
    let module_dir =
        resolve_module_dir(command.module.as_deref(), ctx.working_dir.path().as_path());
    let target = command.target.unwrap_or(GoTarget::host()?);
    let mode = if command.check {
        SyncMode::Check
    } else {
        SyncMode::Write
    };
    let (packages, report) = sync_module(
        &module_dir,
        &command.tags,
        command.cgo,
        target,
        mode,
        command.buildfile.as_deref(),
        &[],
        ctx,
    )
    .await?;
    bsmr_client_ctx::println!(
        "Go graph: {} packages, {} manifests written, {} removed",
        packages,
        report.written(),
        report.removed()
    )?;
    Ok(())
}

/// Automatically synchronizes any unindexed Go module referenced by CLI target patterns.
///
/// Modules already indexed in `~/.bsmr/go-manifests/<key>/` return immediately after a single
/// `stat`, keeping warm builds fast and preserving explicit `bsmr go sync --target` choices.
pub(crate) async fn ensure_synced_for_patterns(
    patterns: &[String],
    config_args: &[String],
    ctx: &ClientCommandContext<'_>,
) -> bsmr_error::Result<()> {
    if patterns.is_empty()
        || patterns
            .iter()
            .all(|p| p.starts_with("toolchains//") || p.starts_with("prelude//"))
    {
        return Ok(());
    }
    // Synchronization builds generator targets through a child build, which must not start
    // the synchronization that is waiting for it.
    if bsmr_env!("BSMR_GO_SYNC_NESTED", bool, applicability = internal)? {
        return Ok(());
    }
    // Commands invoked outside a Bessemer project root have no checkout state to sync.
    let Ok(paths) = ctx.paths() else {
        return Ok(());
    };
    let project_root = paths.project_root();
    let cells = futures::executor::block_on(BsmrConfigBasedCells::parse_with_config_args(
        project_root,
        &[],
    ))?;
    let state_dir = go_manifests_directory(project_root.root())?;
    let mut modules: BTreeMap<PathBuf, bool> = BTreeMap::new();
    for pattern in patterns {
        let Some((proj_rel, is_recursive)) =
            resolve_pattern_dir(pattern, &paths.roots.cwd, &cells.cell_resolver)?
        else {
            continue;
        };
        let candidate = project_root.resolve(&proj_rel);
        if !candidate.as_path().is_dir() {
            continue;
        }
        let required = is_recursive || !candidate.as_path().join("BUILD.bsmr").is_file();
        if let Some(module_root) = bsmr_common::native_toolchains::enclosing_go_module(
            candidate.as_path(),
            project_root.root().as_path(),
        ) {
            modules
                .entry(module_root)
                .and_modify(|existing| *existing |= required)
                .or_insert(required);
        }
    }
    if modules.is_empty() {
        return Ok(());
    }
    let host_target = GoTarget::host()?;
    for (module_root, required) in modules {
        let rel = module_root
            .strip_prefix(project_root.root().as_path())
            .map_err(|_| GoCommandError::Io {
                operation: "resolve module path within project root",
                path: module_root.clone(),
                message: format!("not inside {}", project_root.root().display()),
            })?;
        let module_rel = rel
            .to_string_lossy()
            .replace(std::path::MAIN_SEPARATOR, "/");
        let index_path = module_index_path(state_dir.as_path(), &module_rel);
        let fingerprint = inputs_fingerprint(&module_root)?;
        if index_matches_inputs(&index_path, &fingerprint)? {
            continue;
        }
        let pinned = match go_toolchain::module_pin(&module_root) {
            Ok(pinned) => pinned,
            Err(go_toolchain::GoToolchainError::ModulePin(_)) => continue,
            Err(_) if !required => continue,
            Err(error) => return Err(error.into()),
        };
        if !required
            && go_toolchain::require_metadata(&go_sdk_metadata_directory()?, pinned.version())
                .is_err()
        {
            continue;
        }
        sync_module(
            &module_root,
            &[],
            false,
            host_target,
            SyncMode::Write,
            None,
            config_args,
            ctx,
        )
        .await?;
    }
    Ok(())
}

/// Resolves the cell name, canonical cell root, and project-relative module path for `module_root`.
fn module_cell_context(
    module_root: &Path,
    project_root: &ProjectRoot,
) -> bsmr_error::Result<(String, PathBuf, String)> {
    let canonical_project =
        fs::canonicalize(project_root.root().as_path()).map_err(|error| GoCommandError::Io {
            operation: "canonicalize project root",
            path: project_root.root().as_path().to_owned(),
            message: error.to_string(),
        })?;
    let rel = module_root
        .strip_prefix(&canonical_project)
        .map_err(|_| GoCommandError::Io {
            operation: "resolve module path within project root",
            path: module_root.to_owned(),
            message: format!("not inside {}", canonical_project.display()),
        })?;
    let module_rel = rel
        .to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/");
    let cells = futures::executor::block_on(BsmrConfigBasedCells::parse_with_config_args(
        project_root,
        &[],
    ))?;
    let proj_rel = ProjectRelativePathBuf::try_from(module_rel.clone())?;
    let cell = cells.cell_resolver.find(&proj_rel);
    let cell_path = cells
        .cell_resolver
        .get(cell)?
        .path()
        .as_project_relative_path();
    let cell_root =
        fs::canonicalize(project_root.resolve(cell_path).as_path()).map_err(|error| {
            GoCommandError::Io {
                operation: "canonicalize cell root",
                path: project_root.resolve(cell_path).into_path_buf(),
                message: error.to_string(),
            }
        })?;
    Ok((cell.as_str().to_owned(), cell_root, module_rel))
}

/// Resolves the generator destination from the active cell configuration.
fn resolve_buildfile(
    override_name: Option<&str>,
    build_tags: &[String],
    ctx: &ClientCommandContext<'_>,
) -> bsmr_error::Result<String> {
    let paths = ctx.paths()?;
    let cells = futures::executor::block_on(BsmrConfigBasedCells::parse_with_config_args(
        paths.project_root(),
        &[],
    ))?;
    let cell = cells.cell_resolver.find(&paths.roots.cwd);
    let config = futures::executor::block_on(cells.parse_single_cell(cell, paths.project_root()))?;
    let allowed_tags = config
        .parse_list::<String>(BsmrconfigKeyRef {
            section: "go",
            property: "allowed_build_tags",
        })?
        .unwrap_or_default();
    validate_build_tags(build_tags, &allowed_tags)?;
    if let Some(buildfile) = override_name {
        validate_buildfile(buildfile)?;
        return Ok(buildfile.to_owned());
    }
    Ok(select_buildfile(
        config.parse_list::<String>(BsmrconfigKeyRef {
            section: "buildfile",
            property: "name_v2",
        })?,
        config.parse_list::<String>(BsmrconfigKeyRef {
            section: "buildfile",
            property: "name",
        })?,
    )?)
}

/// Requires every graph-selection tag to exist in Bessemer's configuration space.
pub(super) fn validate_build_tags(
    requested: &[String],
    allowed: &[String],
) -> Result<(), GoCommandError> {
    let missing = requested
        .iter()
        .filter(|tag| !allowed.contains(tag))
        .cloned()
        .collect::<Vec<_>>();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(GoCommandError::UnconfiguredBuildTags(missing))
    }
}

/// Selects one configured build-file name or requires an explicit override.
pub(super) fn select_buildfile(
    name_v2: Option<Vec<String>>,
    name: Option<Vec<String>>,
) -> Result<String, GoCommandError> {
    let configured = name_v2
        .or(name)
        .unwrap_or_else(|| vec!["BUILD.bsmr".to_owned()]);
    if configured.len() != 1 {
        return Err(GoCommandError::AmbiguousBuildfiles(configured));
    }
    let buildfile = configured
        .into_iter()
        .next()
        .ok_or(GoCommandError::AmbiguousBuildfiles(Vec::new()))?;
    validate_buildfile(&buildfile)?;
    Ok(buildfile)
}

/// Runs the exact Go SDK in offline, non-auto-upgrading mode.
fn run_go_list(
    tags: &[String],
    cgo: bool,
    target: GoTarget,
    root: &Path,
    go: &Path,
    patterns: &[String],
    vendored: bool,
    scratch: &Path,
    gomodcache: &Path,
    overlay: Option<&Path>,
) -> Result<Vec<u8>, GoCommandError> {
    let mut process = Command::new(go);
    process.args(["list", "-deps", "-json", "-test"]);
    if let Some(overlay) = overlay {
        process.arg("-overlay").arg(overlay);
    }
    process.arg(if vendored {
        "-mod=vendor"
    } else {
        "-mod=readonly"
    });
    if !tags.is_empty() {
        process.args(["-tags", &tags.join(",")]);
    }
    process.args(patterns);
    let (os, arch) = target.platform();
    process
        .current_dir(root)
        .env_clear()
        .env("CGO_ENABLED", if cgo { "1" } else { "0" })
        .env("GOOS", os)
        .env("GOARCH", arch)
        .env("GOCACHE", scratch.join("cache"))
        .env("GOENV", "off")
        .env("GOFLAGS", "")
        .env("GOMODCACHE", gomodcache)
        .env("GOPATH", scratch.join("gopath"))
        .env("GOPROXY", "off")
        .env("GOSUMDB", "off")
        .env("GOTOOLCHAIN", "local")
        .env("GOWORK", go_work(root))
        .env("TMPDIR", scratch);
    let output = process.output().map_err(|error| GoCommandError::Spawn {
        executable: go.to_owned(),
        message: error.to_string(),
    })?;
    if !output.status.success() {
        let mut stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        if !vendored
            && (stderr.contains("missing go.sum entry")
                || stderr.contains("module lookup disabled by GOPROXY=off"))
        {
            stderr.push_str(&format!(
                "\nhint: a required Go module is missing from go.sum; run `go mod tidy` in `{}`",
                root.display()
            ));
        }
        return Err(GoCommandError::GoList {
            executable: go.to_owned(),
            status: output.status.code(),
            stderr,
        });
    }
    Ok(output.stdout)
}

/// Materializes the locked official archive, which the build verifies against the lock.
///
/// The child build runs in the module, whose `go.mod` pin selects the SDK, with the parent
/// command's `isolation` and `config_args`, so it resolves the same daemon startup config and
/// reuses the daemon the parent is connected to.
fn materialize_sdk_archive(
    root: &Path,
    config_args: &[String],
    isolation: &FileName,
) -> Result<PathBuf, GoCommandError> {
    let executable =
        std::env::current_exe().map_err(|error| GoCommandError::CurrentExecutable {
            message: error.to_string(),
        })?;
    let output = Command::new(&executable)
        .arg("--isolation-dir")
        .arg(isolation.as_str())
        .args([
            "build",
            "toolchains//:go_sdk_archive",
            "--show-output=json",
            "--console=none",
        ])
        .args(config_args)
        .current_dir(root)
        .output()
        .map_err(|error| GoCommandError::Spawn {
            executable: executable.clone(),
            message: error.to_string(),
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        if stderr.contains("Unknown target `go_sdk_archive`") {
            return Err(GoCommandError::MissingToolchainTarget);
        }
        return Err(GoCommandError::SdkBuild {
            status: output.status,
            stderr,
        });
    }
    parse_sdk_output(&output.stdout)
}

/// Extracts the single SDK directory from Bessemer's full output map.
pub(super) fn parse_sdk_output(stdout: &[u8]) -> Result<PathBuf, GoCommandError> {
    let stdout = String::from_utf8_lossy(stdout);
    let line = stdout
        .lines()
        .rev()
        .find(|line| line.starts_with('{'))
        .ok_or(GoCommandError::SdkOutput)?;
    let outputs = serde_json::from_str::<BTreeMap<String, String>>(line)
        .map_err(|_| GoCommandError::SdkOutput)?;
    if outputs.len() != 1 {
        return Err(GoCommandError::SdkOutput);
    }
    outputs
        .into_values()
        .next()
        .map(PathBuf::from)
        .ok_or(GoCommandError::SdkOutput)
}

/// Discovers recursive module roots without traversing Bessemer output trees or nested modules.
pub(super) fn discover_patterns(root: &Path) -> Result<Vec<String>, GoCommandError> {
    let mut patterns = Vec::new();
    if contains_go_source(root)? {
        patterns.push(".".to_owned());
    }
    let workspace = is_manifest_file(&root.join("go.work"), "inspect workspace manifest")?;
    let entries = fs::read_dir(root).map_err(|error| GoCommandError::Io {
        operation: "read synchronization root",
        path: root.to_owned(),
        message: error.to_string(),
    })?;
    let mut directories = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| GoCommandError::Io {
            operation: "read synchronization root entry",
            path: root.to_owned(),
            message: error.to_string(),
        })?;
        let file_type = entry.file_type().map_err(|error| GoCommandError::Io {
            operation: "inspect synchronization root entry",
            path: entry.path(),
            message: error.to_string(),
        })?;
        let name = entry.file_name();
        let name = name
            .to_str()
            .ok_or_else(|| GoCommandError::NonUtf8Entry(entry.path()))?;
        if !file_type.is_dir() || ignored_root_directory(name) {
            continue;
        }
        // In single-module mode, a child directory with its own go.mod is a separate module
        // boundary; passing `./<dir>/...` makes `go list` fail instead of skipping it.
        if !workspace && is_manifest_file(&entry.path().join("go.mod"), "inspect nested module")? {
            continue;
        }
        directories.push(name.to_owned());
    }
    directories.sort();
    patterns.extend(directories.into_iter().map(|name| format!("./{name}/...")));
    Ok(patterns)
}

/// Reports whether `path` exists as a regular file, failing on unexpected I/O errors.
fn is_manifest_file(path: &Path, operation: &'static str) -> Result<bool, GoCommandError> {
    match fs::metadata(path) {
        Ok(meta) => Ok(meta.is_file()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(GoCommandError::Io {
            operation,
            path: path.to_owned(),
            message: error.to_string(),
        }),
    }
}

/// Reports whether the module root itself contains a Go source file.
fn contains_go_source(root: &Path) -> Result<bool, GoCommandError> {
    for entry in fs::read_dir(root).map_err(|error| GoCommandError::Io {
        operation: "read synchronization root",
        path: root.to_owned(),
        message: error.to_string(),
    })? {
        let entry = entry.map_err(|error| GoCommandError::Io {
            operation: "read synchronization root entry",
            path: root.to_owned(),
            message: error.to_string(),
        })?;
        if entry
            .file_type()
            .map_err(|error| GoCommandError::Io {
                operation: "inspect synchronization root entry",
                path: entry.path(),
                message: error.to_string(),
            })?
            .is_file()
            && entry
                .path()
                .extension()
                .is_some_and(|extension| extension == "go")
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Mirrors Go wildcard exclusions and adds Bessemer's materialization root.
fn ignored_root_directory(name: &str) -> bool {
    name == BSMR_OUTPUT_ROOT
        || name == "testdata"
        || name == "vendor"
        || name.starts_with('.')
        || name.starts_with('_')
}

/// Selects an explicit workspace file or disables ambient workspace discovery.
fn go_work(root: &Path) -> OsString {
    let workspace = root.join("go.work");
    if workspace.is_file() {
        workspace.into_os_string()
    } else {
        OsString::from("off")
    }
}

/// Rejects build-file names that could escape a package directory.
fn validate_buildfile(buildfile: &str) -> Result<(), GoCommandError> {
    let path = Path::new(buildfile);
    if buildfile.is_empty() || path.file_name() != Some(path.as_os_str()) {
        return Err(GoCommandError::InvalidBuildfile(buildfile.to_owned()));
    }
    Ok(())
}

/// Fail-closed native Go command errors.
#[derive(Debug, bsmr_error::Error)]
#[bsmr(tag = Input)]
pub(super) enum GoCommandError {
    #[error("unsupported Go synchronization target: {0}")]
    UnsupportedTarget(String),
    #[error("Go synchronization with --cgo requires the SDK execution host target")]
    CrossCgoTarget,
    #[error(
        "`{root:?}` has neither go.mod nor go.work; run `bsmr go {command} <module directory>`. Modules below it: {modules}"
    )]
    NoModule {
        root: PathBuf,
        command: &'static str,
        modules: String,
    },
    #[error("Go synchronization root contains a non-UTF-8 entry `{0:?}`")]
    NonUtf8Entry(PathBuf),
    #[error("Go build-file name must be a single non-empty path component, got `{0}`")]
    InvalidBuildfile(String),
    #[error(
        "multiple Bessemer build-file names are configured ({0:?}); select one with `--buildfile`"
    )]
    AmbiguousBuildfiles(Vec<String>),
    #[error("Go build tags {0:?} are not declared in `.bsmr` under `go.allowed_build_tags`")]
    UnconfiguredBuildTags(Vec<String>),
    #[error("failed to {operation} at `{path:?}`: {message}")]
    Io {
        operation: &'static str,
        path: PathBuf,
        message: String,
    },
    #[error("failed to execute Go SDK `{executable:?}`: {message}")]
    Spawn {
        executable: PathBuf,
        message: String,
    },
    #[error("failed to resolve the Bessemer executable: {message}")]
    CurrentExecutable { message: String },
    #[error(
        "Go toolchain target `toolchains//:go_sdk_archive` is not defined in the active project root; run `bsmr init` in this Go module directory or configure the Go toolchain in the root `.bsmr` project"
    )]
    MissingToolchainTarget,
    #[error("Bessemer emitted no output for the generator target `{0}`")]
    GeneratedOutput(String),
    #[error(
        "{list}\nThese generator targets did not build, so the Go packages they generate are missing unless the module commits them:\n{unavailable}"
    )]
    GeneratedUnavailable { list: String, unavailable: String },
    #[error(
        "generator targets `{first}` and `{second}` both write `{path:?}`; give one of them another `out` in `buf.gen.yaml`"
    )]
    GeneratedConflict {
        path: PathBuf,
        first: String,
        second: String,
    },
    #[error("failed to materialize the locked Go SDK ({status}): {stderr}")]
    SdkBuild { status: ExitStatus, stderr: String },
    #[error("Bessemer emitted no unique output for `toolchains//:go_sdk_archive`")]
    SdkOutput,
    #[error("`{executable:?} list` failed with status {status:?}: {stderr}")]
    GoList {
        executable: PathBuf,
        status: Option<i32>,
        stderr: String,
    },
}
