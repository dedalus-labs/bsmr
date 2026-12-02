//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Stores and loads generated Go manifests in Bessemer's per-checkout state root.

//! Keeps generated Go manifests and module ownership indexes outside the project tree.
//!
//! `bsmr go sync` writes readable manifests under `~/.bsmr/go-manifests/<project-key>/`
//! and atomically updates a `stamp` file. The daemon reads only that stamp on warm builds
//! and reloads manifests into DICE only when the stamp changes.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::fs;
use std::io;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use allocative::Allocative;
use bsmr_core::cells::CellResolver;
use bsmr_core::cells::cell_path::CellPath;
use bsmr_core::cells::cell_path::CellPathRef;
use bsmr_core::cells::name::CellName;
use bsmr_core::cells::paths::CellRelativePath;
use bsmr_core::fs::project_rel_path::ProjectRelativePath;
use bsmr_core::fs::project_rel_path::ProjectRelativePathBuf;
use bsmr_core::package::PackageLabel;
use bsmr_core::pattern::pattern::ParsedPattern;
use bsmr_core::pattern::pattern::ParsedPatternWithModifiers;
use bsmr_core::pattern::pattern_type::ConfiguredProvidersPatternExtra;
use bsmr_core::target_aliases::TargetAliasResolver;
use bsmr_fs::paths::abs_norm_path::AbsNormPath;
use bsmr_fs::paths::abs_norm_path::AbsNormPathBuf;
use bsmr_fs::paths::file_name::FileName;
use bsmr_fs::paths::forward_rel_path::ForwardRelativePath;
use dice::DiceComputations;
use dice::InjectedKey;
use dice::PagableValueSerialize;
use dice::ValueSerialize;
use dupe::Dupe;
use pagable::Pagable;
use pagable::pagable_typetag;
use parking_lot::Mutex;
use sha2::Digest;
use sha2::Sha256;

use crate::file_ops::dice::DiceFileComputations;
use crate::find_buildfile::find_buildfile;
use crate::invocation_roots::home_bsmr_dir;
use crate::invocation_roots::project_state_key;

/// Fixed manifest file name stored per Go package inside the state root.
pub const STATE_MANIFEST_FILE: &str = "BUILD.bsmr";

/// Reserved direct-child package name prefix for virtual external Go module packages.
pub const VIRTUAL_MODULE_PREFIX: &str = "__bsmr_go_mod_";

const MANIFESTS_SUBDIR: &str = "manifests";
const INDEXES_SUBDIR: &str = "indexes";
const STAMP_FILE: &str = "stamp";

/// Generated Go manifests for the active checkout, loaded from the user state root.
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
#[display("GoManifests")]
#[pagable_typetag(dice::DiceKeyDyn)]
pub struct GoManifests;

impl InjectedKey for GoManifests {
    type Value = Arc<BTreeMap<PackageLabel, Arc<str>>>;

    fn equality(x: &Self::Value, y: &Self::Value) -> bool {
        Arc::ptr_eq(x, y) || x == y
    }

    fn value_serialize() -> impl ValueSerialize<Value = Self::Value> {
        PagableValueSerialize::<Self::Value>::new()
    }
}

/// Returns the per-checkout state directory storing generated Go manifests and indexes.
pub fn go_manifests_directory(project_root: &AbsNormPath) -> bsmr_error::Result<AbsNormPathBuf> {
    let key = project_state_key(project_root);
    Ok(home_bsmr_dir()?
        .join(FileName::unchecked_new("go-manifests"))
        .join(FileName::unchecked_new(&key)))
}

/// Returns where one module graph's rendered manifests are shared across checkouts.
///
/// `digest` covers every input of the graph and none of the checkout's location, so any
/// checkout of the same module content reuses the manifests another checkout rendered.
pub fn shared_graph_path(digest: &str) -> bsmr_error::Result<PathBuf> {
    Ok(home_bsmr_dir()?
        .join(FileName::unchecked_new("go-graphs"))
        .into_path_buf()
        .join(format!("{digest}.json")))
}

/// Returns the state-root path for one package's generated Go manifest.
pub fn manifest_path(state_dir: &Path, cell_name: &str, package_rel: &Path) -> PathBuf {
    let mut path = state_dir.join(MANIFESTS_SUBDIR).join(cell_name);
    if !package_rel.as_os_str().is_empty() {
        path = path.join(package_rel);
    }
    path.join(STATE_MANIFEST_FILE)
}

/// Returns the state-root ownership index path for one Go module's project-relative path.
pub fn module_index_path(state_dir: &Path, module_rel: &str) -> PathBuf {
    let mut hasher = Sha256::new();
    hasher.update(module_rel.as_bytes());
    let key = hex::encode(hasher.finalize());
    state_dir
        .join(INDEXES_SUBDIR)
        .join(format!("{}.index", &key[..32]))
}

/// Atomically updates the checkout stamp so a running daemon reloads changed Go manifests.
pub fn bump_stamp(state_dir: &Path) -> io::Result<()> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    fs::create_dir_all(state_dir)?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| {
            io::Error::other(format!(
                "system clock precedes Unix epoch while stamping Go manifests: {error}; check the system clock"
            ))
        })?
        .as_nanos();
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let token = format!("{nanos}-{}-{seq}\n", std::process::id());
    let mut temporary = tempfile::NamedTempFile::new_in(state_dir)?;
    temporary.write_all(token.as_bytes())?;
    temporary
        .persist(state_dir.join(STAMP_FILE))
        .map_err(|error| error.error)?;
    Ok(())
}

type CachedManifests = (String, Arc<BTreeMap<PackageLabel, Arc<str>>>);

/// Marker stored in per-transaction data when the server has injected `GoManifests` and `Invocation`.
#[derive(Clone, Copy, Debug)]
pub struct GoStateInjected;

/// Returns a shared empty Go manifest map.
fn empty_manifests() -> Arc<BTreeMap<PackageLabel, Arc<str>>> {
    static EMPTY: LazyLock<Arc<BTreeMap<PackageLabel, Arc<str>>>> =
        LazyLock::new(|| Arc::new(BTreeMap::new()));
    Arc::clone(&EMPTY)
}

/// Returns state-root Go manifests when injected by the server, or an empty map in standalone DICE tests.
pub async fn get_go_manifests(
    ctx: &mut DiceComputations<'_>,
) -> bsmr_error::Result<Arc<BTreeMap<PackageLabel, Arc<str>>>> {
    if ctx
        .per_transaction_data()
        .data
        .get::<GoStateInjected>()
        .is_err()
    {
        return Ok(empty_manifests());
    }
    Ok(ctx.compute(&GoManifests).await?)
}

/// Captures generated Go manifests from the checkout's state root, caching by stamp.
pub fn capture_go_manifests(
    project_root: &AbsNormPath,
    cell_resolver: &CellResolver,
) -> bsmr_error::Result<Arc<BTreeMap<PackageLabel, Arc<str>>>> {
    static CACHE: LazyLock<Mutex<HashMap<PathBuf, CachedManifests>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));

    let state_dir = go_manifests_directory(project_root)?.into_path_buf();
    let stamp = match fs::read_to_string(state_dir.join(STAMP_FILE)) {
        Ok(stamp) => stamp,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(empty_manifests()),
        Err(error) => return Err(error.into()),
    };
    if let Some((cached_stamp, cached)) = CACHE.lock().get(&state_dir)
        && *cached_stamp == stamp
    {
        return Ok(Arc::clone(cached));
    }

    let manifests_root = state_dir.join(MANIFESTS_SUBDIR);
    let mut loaded = BTreeMap::new();
    let cells_by_name: HashMap<&str, CellName> = cell_resolver
        .cells()
        .map(|(name, _)| (name.as_str(), name))
        .collect();
    if manifests_root.is_dir() {
        for entry in fs::read_dir(&manifests_root)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let name = entry.file_name();
            let Some(cell_name) = name.to_str().and_then(|s| cells_by_name.get(s).copied()) else {
                continue;
            };
            collect_cell_manifests(&entry.path(), cell_name, "", &mut loaded)?;
        }
    }
    let loaded = Arc::new(loaded);
    CACHE.lock().insert(state_dir, (stamp, Arc::clone(&loaded)));
    Ok(loaded)
}

/// Recursively loads every generated manifest under one cell's state-root directory.
fn collect_cell_manifests(
    directory: &Path,
    cell_name: CellName,
    rel: &str,
    loaded: &mut BTreeMap<PackageLabel, Arc<str>>,
) -> bsmr_error::Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if file_type.is_dir() {
            let child_rel = if rel.is_empty() {
                name_str.to_owned()
            } else {
                format!("{rel}/{name_str}")
            };
            collect_cell_manifests(&entry.path(), cell_name, &child_rel, loaded)?;
        } else if file_type.is_file() && name_str == STATE_MANIFEST_FILE {
            let package = PackageLabel::new(
                cell_name,
                CellRelativePath::new(ForwardRelativePath::new(rel)?),
            )?;
            let content = fs::read_to_string(entry.path())?;
            loaded.insert(package, Arc::from(content));
        }
    }
    Ok(())
}

/// Returns whether `package` is a virtual package backed by external Go module manifests.
pub fn is_virtual_package(package: PackageLabel) -> bool {
    package
        .as_cell_path()
        .path()
        .file_name()
        .is_some_and(|name| name.as_str().starts_with(VIRTUAL_MODULE_PREFIX))
}

/// Returns whether `path` is a package with a generated Go manifest.
///
/// A path that is not a valid package label cannot have a manifest, so it is not one.
pub fn has_manifest(manifests: &BTreeMap<PackageLabel, Arc<str>>, path: CellPathRef<'_>) -> bool {
    PackageLabel::from_cell_path(path).is_ok_and(|package| manifests.contains_key(&package))
}

/// Expands a bare Go package directory path to its package targets when backed by a state-root manifest.
pub async fn directory(
    ctx: &mut DiceComputations<'_>,
    path: CellPath,
) -> bsmr_error::Result<Option<Vec<String>>> {
    let manifests = get_go_manifests(ctx).await?;
    let Ok(package) = PackageLabel::from_cell_path(path.as_ref()) else {
        return Ok(None);
    };
    if !manifests.contains_key(&package) {
        return Ok(None);
    }
    let buildfiles = DiceFileComputations::buildfiles(ctx, path.cell()).await?;
    let listing = DiceFileComputations::read_dir(ctx, path.as_ref()).await?;
    if find_buildfile(&buildfiles, &listing.included).is_some() {
        return Ok(None);
    }
    Ok(Some(vec![format!("{path}:")]))
}

/// Resolves a CLI target pattern to the project directory it names and whether it recurses.
///
/// Returns `None` for a pattern this resolver cannot parse, such as a configured target alias:
/// the build parses every pattern itself with the full alias table and reports the error there.
pub fn resolve_pattern_dir(
    pattern: &str,
    working_dir: &ProjectRelativePath,
    cells: &CellResolver,
) -> bsmr_error::Result<Option<(ProjectRelativePathBuf, bool)>> {
    struct NoAliases;
    impl TargetAliasResolver for NoAliases {
        fn get<'a>(&'a self, _: &str) -> bsmr_error::Result<Option<&'a str>> {
            Ok(None)
        }
    }
    let cwd = cells.get_cell_path(working_dir);
    let alias_resolver = cells.root_cell_cell_alias_resolver();
    let Ok(parsed) = ParsedPatternWithModifiers::<ConfiguredProvidersPatternExtra>::parse_relaxed(
        &NoAliases,
        cwd.as_ref(),
        pattern,
        cells,
        alias_resolver,
    ) else {
        return Ok(None);
    };
    let (cell_path, recursive) = match parsed.parsed_pattern {
        ParsedPattern::Target(pkg, _, _) | ParsedPattern::Package(pkg) => {
            (pkg.as_cell_path().to_owned(), false)
        }
        ParsedPattern::Recursive(path) => (path, true),
    };
    Ok(Some((cells.resolve_path(cell_path.as_ref())?, recursive)))
}
