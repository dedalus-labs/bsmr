//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Resolves every dependency to an exact commit, verifies `bsmr.lock`, and gates builds.

use std::collections::BTreeMap;
use std::collections::VecDeque;
use std::fs;
use std::path::Path;
use std::path::PathBuf;

use serde::Serialize;

use super::DEPENDENCY_LOCK_FILE;
use super::Dependency;
use super::DependencyLock;
use super::DependencySetError;
use super::LockedDependency;
use super::PROJECT_MANIFEST_FILE;
use super::ProjectManifest;
use super::Source;
use super::git::Checkout;
use super::git::GitCache;
use super::git::read_checkout;

/// Every dependency's exact commit.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Resolution {
    /// Identity of the project's `bsmr.toml`.
    pub manifest_digest: String,
    /// Identity of `lock`.
    pub lock_digest: String,
    /// The lock this resolution would write.
    pub lock: DependencyLock,
    /// `dir` dependencies with uncommitted changes. They build but cannot be certified.
    pub dirty: Vec<String>,
}

/// How a Git dependency picks its commit.
#[derive(Clone, Copy)]
enum Pinning<'a> {
    /// The newest tag satisfying the requirement, for `bsmr deps update`.
    Newest,
    /// The commit `bsmr.lock` records. Builds never choose a newer version.
    Locked(&'a DependencyLock),
}

/// Where the `bsmr.toml` that declared a requirement lives.
#[derive(Clone)]
enum Base {
    /// A local directory, against which `dir` resolves.
    Dir(PathBuf),
    /// A commit of the named Git dependency, which has no directory.
    Git(String),
}

/// One requirement waiting to be resolved.
struct Requirement {
    /// Dependency name.
    name: String,
    /// Declared source and accepted versions.
    dependency: Dependency,
    /// Where the declaring `bsmr.toml` lives.
    base: Base,
    /// That `bsmr.toml`, for error messages.
    required_by: String,
}

/// A resolved dependency and what its own `bsmr.toml` requires.
struct Found {
    /// The locked entry.
    locked: LockedDependency,
    /// Canonical directory or URL, so two spellings of one source compare equal.
    identity: String,
    /// The `bsmr.toml` whose requirement chose this version.
    required_by: String,
    /// Whether a `dir` checkout has uncommitted changes.
    dirty: bool,
}

/// Resolves the project at `root` with the newest matching tag of every Git dependency.
pub fn resolve(root: &Path) -> Result<Resolution, DependencySetError> {
    resolve_with(root, Pinning::Newest)
}

/// Resolves `root` pinned to `lock` and fails unless the result equals `lock`.
///
/// Fetches a locked commit missing from the cache, and fails if its tree differs.
pub fn verify(root: &Path, lock: &DependencyLock) -> Result<Resolution, DependencySetError> {
    let resolution = resolve_with(root, Pinning::Locked(lock))?;
    if let Some(reason) = first_difference(lock, &resolution.lock) {
        return Err(DependencySetError::StaleLock { reason });
    }
    Ok(resolution)
}

/// Verifies `bsmr.lock` before build analysis.
///
/// A project with no `bsmr.lock` and no declared dependencies returns `Ok(None)`
/// after one file read and one stat. Otherwise a missing or stale lock fails the
/// build before any target is resolved.
pub fn verify_project_before_build(root: &Path) -> Result<Option<Resolution>, DependencySetError> {
    let lock_path = root.join(DEPENDENCY_LOCK_FILE);
    let declares_deps = ProjectManifest::read_if_present(&root.join(PROJECT_MANIFEST_FILE))?
        .is_some_and(|manifest| !manifest.deps.is_empty());
    if !lock_path.is_file() {
        if declares_deps {
            return Err(DependencySetError::MissingLockfile {
                lock_path: lock_path.display().to_string(),
            });
        }
        return Ok(None);
    }
    let lock = DependencyLock::read(&lock_path)?;
    verify(root, &lock).map(Some)
}

/// Walks requirements breadth first. Each name resolves to one source and one commit.
fn resolve_with(root: &Path, pinning: Pinning<'_>) -> Result<Resolution, DependencySetError> {
    let root = canonical_dir(root)?;
    // A project without `bsmr.toml` has no dependencies.
    let manifest =
        ProjectManifest::read_if_present(&root.join(PROJECT_MANIFEST_FILE))?.unwrap_or_default();

    let mut found: BTreeMap<String, Found> = BTreeMap::new();
    let mut pending: VecDeque<Requirement> =
        requirements(&manifest, &Base::Dir(root.clone()), PROJECT_MANIFEST_FILE).collect();
    while let Some(requirement) = pending.pop_front() {
        let (next, children) = match requirement.dependency.source(&requirement.name)? {
            Source::Dir(dir) => resolve_dir(&root, &requirement, dir, &found)?,
            Source::Git(url) => resolve_git(&requirement, url, pinning, &found)?,
        };
        pending.extend(children);
        if let Some(next) = next {
            found.insert(requirement.name, next);
        }
    }

    let dirty = found
        .iter()
        .filter(|(_, found)| found.dirty)
        .map(|(name, _)| name.clone())
        .collect();
    let lock = DependencyLock::new(found.into_values().map(|found| found.locked).collect())?;
    Ok(Resolution {
        manifest_digest: manifest.sha256_digest()?,
        lock_digest: lock.sha256_digest()?,
        lock,
        dirty,
    })
}

/// A newly found dependency, if any, and the requirements its `bsmr.toml` adds.
type Step = (Option<Found>, Vec<Requirement>);

/// Resolves a local checkout. Its version is the one its `bsmr.toml` declares.
fn resolve_dir(
    root: &Path,
    requirement: &Requirement,
    dir: &str,
    found: &BTreeMap<String, Found>,
) -> Result<Step, DependencySetError> {
    let Base::Dir(base) = &requirement.base else {
        let Base::Git(parent) = &requirement.base else {
            unreachable!("`Base` has two variants");
        };
        return Err(DependencySetError::DirInsideGit {
            name: requirement.name.clone(),
            parent: parent.clone(),
        });
    };
    let dir = canonical_dir(&base.join(dir))?;
    let rel = relative_dir(root, &dir)?;
    let identity = dir.display().to_string();
    if seen_before(requirement, &identity, found)? {
        return Ok((None, Vec::new()));
    }

    // A missing `bsmr.toml` and one without `version` fail the same way below.
    let manifest =
        ProjectManifest::read_if_present(&dir.join(PROJECT_MANIFEST_FILE))?.unwrap_or_default();
    let Some(version) = manifest.version.clone() else {
        return Err(DependencySetError::MissingVersion {
            name: requirement.name.clone(),
            dir: rel,
        });
    };
    check_version(requirement, &version, &rel)?;
    let checkout = read_checkout(&dir)?;
    let required_by = format!("{rel}/{PROJECT_MANIFEST_FILE}");
    let children = requirements(&manifest, &Base::Dir(dir), &required_by).collect();
    let locked = LockedDependency {
        name: requirement.name.clone(),
        dir: Some(rel),
        git: None,
        tag: None,
        version,
        revision: checkout.revision,
        tree: checkout.tree,
    };
    let next = Found {
        locked,
        identity,
        required_by: requirement.required_by.clone(),
        dirty: checkout.dirty,
    };
    Ok((Some(next), children))
}

/// Resolves a Git source to a tag's commit. Its version is the tag's.
fn resolve_git(
    requirement: &Requirement,
    url: &str,
    pinning: Pinning<'_>,
    found: &BTreeMap<String, Found>,
) -> Result<Step, DependencySetError> {
    if seen_before(requirement, url, found)? {
        return Ok((None, Vec::new()));
    }

    let cache = GitCache::open(url)?;
    let (tag, version, checkout) = match pinning {
        Pinning::Newest => {
            let requested = &requirement.dependency.version;
            let Some((tag, version)) = cache.newest_tag(requested)? else {
                return Err(DependencySetError::NoMatchingTag {
                    name: requirement.name.clone(),
                    url: url.to_owned(),
                    requirement: requested.to_string(),
                });
            };
            let checkout = cache.fetch_tag(&tag)?;
            (tag, version, checkout)
        }
        Pinning::Locked(lock) => {
            let locked = locked_git_entry(lock, &requirement.name, url)?;
            check_version(requirement, &locked.version, url)?;
            let Some(tag) = locked.tag.clone() else {
                unreachable!("`DependencyLock::read` rejects a Git entry without a tag");
            };
            let checkout = verify_locked_tag(&cache, &requirement.name, &tag, locked)?;
            (tag, locked.version.clone(), checkout)
        }
    };

    let path = format!("{}@{version}/{PROJECT_MANIFEST_FILE}", requirement.name);
    let manifest = match cache.manifest_text(&checkout.revision)? {
        Some(text) => ProjectManifest::parse(&text, &path)?,
        None => ProjectManifest::default(),
    };
    let base = Base::Git(requirement.name.clone());
    let children = requirements(&manifest, &base, &path).collect();
    let locked = LockedDependency {
        name: requirement.name.clone(),
        dir: None,
        git: Some(url.to_owned()),
        tag: Some(tag),
        version,
        revision: checkout.revision,
        tree: checkout.tree,
    };
    let next = Found {
        locked,
        identity: url.to_owned(),
        required_by: requirement.required_by.clone(),
        dirty: false,
    };
    Ok((Some(next), children))
}

/// Returns whether this name already resolved, failing if the earlier resolution
/// came from another source or chose a version this requirement rejects.
fn seen_before(
    requirement: &Requirement,
    identity: &str,
    found: &BTreeMap<String, Found>,
) -> Result<bool, DependencySetError> {
    let Some(existing) = found.get(&requirement.name) else {
        return Ok(false);
    };
    if existing.identity != identity {
        return Err(DependencySetError::ConflictingSource {
            name: requirement.name.clone(),
            first: existing.identity.clone(),
            first_by: existing.required_by.clone(),
            second: identity.to_owned(),
            second_by: requirement.required_by.clone(),
        });
    }
    if !requirement
        .dependency
        .version
        .matches(&existing.locked.version)
    {
        return Err(DependencySetError::ConflictingRequirements {
            name: requirement.name.clone(),
            version: existing.locked.version.to_string(),
            chosen_by: existing.required_by.clone(),
            requirement: requirement.dependency.version.to_string(),
            required_by: requirement.required_by.clone(),
        });
    }
    Ok(true)
}

/// Checks that the cached or freshly fetched `tag` still names the locked commit and tree.
fn verify_locked_tag(
    cache: &GitCache,
    name: &str,
    tag: &str,
    locked: &LockedDependency,
) -> Result<Checkout, DependencySetError> {
    let checkout = cache.locked_tag(tag)?;
    let cache_path = cache.path().display().to_string();
    if checkout.revision != locked.revision {
        return Err(DependencySetError::TagMoved {
            name: name.to_owned(),
            tag: tag.to_owned(),
            expected: locked.revision.clone(),
            actual: checkout.revision,
            cache: cache_path,
        });
    }
    if checkout.tree != locked.tree {
        return Err(DependencySetError::TreeMismatch {
            name: name.to_owned(),
            revision: locked.revision.clone(),
            expected: locked.tree.clone(),
            actual: checkout.tree,
            cache: cache_path,
        });
    }
    Ok(checkout)
}

/// Returns the locked entry of a Git dependency, failing if it is missing or from another URL.
fn locked_git_entry<'a>(
    lock: &'a DependencyLock,
    name: &str,
    url: &str,
) -> Result<&'a LockedDependency, DependencySetError> {
    let stale = |reason: String| DependencySetError::StaleLock { reason };
    let Some(locked) = lock.dependency(name) else {
        return Err(stale(format!("`{name}` is not locked")));
    };
    if locked.git.as_deref() != Some(url) {
        return Err(stale(format!(
            "`{name}` is locked from `{}`, but `bsmr.toml` names `{url}`",
            locked.location()
        )));
    }
    Ok(locked)
}

/// Lists the requirements one `bsmr.toml` declares.
fn requirements<'a>(
    manifest: &'a ProjectManifest,
    base: &'a Base,
    required_by: &'a str,
) -> impl Iterator<Item = Requirement> + 'a {
    manifest
        .deps
        .iter()
        .map(move |(name, dependency)| Requirement {
            name: name.clone(),
            dependency: dependency.clone(),
            base: base.clone(),
            required_by: required_by.to_owned(),
        })
}

/// Fails unless `version` satisfies `requirement`.
fn check_version(
    requirement: &Requirement,
    version: &semver::Version,
    location: &str,
) -> Result<(), DependencySetError> {
    if requirement.dependency.version.matches(version) {
        return Ok(());
    }
    Err(DependencySetError::IncompatibleVersion {
        name: requirement.name.clone(),
        dir: location.to_owned(),
        found: version.to_string(),
        requirement: requirement.dependency.version.to_string(),
        required_by: requirement.required_by.clone(),
    })
}

/// Names the first entry where `locked` and `current` disagree.
fn first_difference(locked: &DependencyLock, current: &DependencyLock) -> Option<String> {
    for dep in &current.deps {
        match locked.dependency(&dep.name) {
            None => return Some(format!("`{}` is not locked", dep.name)),
            Some(old) if old != dep => {
                return Some(format!(
                    "`{}` is locked at {} ({}) from `{}`, but is now {} ({}) from `{}`",
                    dep.name,
                    old.version,
                    &old.revision[..12],
                    old.location(),
                    dep.version,
                    &dep.revision[..12],
                    dep.location(),
                ));
            }
            Some(_) => {}
        }
    }
    locked
        .deps
        .iter()
        .find(|old| current.dependency(&old.name).is_none())
        .map(|old| format!("`{}` is locked but no longer declared", old.name))
}

/// Canonicalizes `path`, so two spellings of one checkout compare equal.
fn canonical_dir(path: &Path) -> Result<PathBuf, DependencySetError> {
    fs::canonicalize(path).map_err(|err| DependencySetError::Io {
        operation: "resolve directory",
        path: path.display().to_string(),
        message: err.to_string(),
    })
}

/// Spells `dir` relative to `root` with `/` separators, so `bsmr.lock` is portable.
fn relative_dir(root: &Path, dir: &Path) -> Result<String, DependencySetError> {
    let relative = pathdiff::diff_paths(dir, root).ok_or_else(|| DependencySetError::Io {
        operation: "spell directory",
        path: dir.display().to_string(),
        message: format!("cannot be expressed relative to `{}`", root.display()),
    })?;
    let parts = relative
        .components()
        .map(|part| part.as_os_str().to_str())
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| DependencySetError::Io {
            operation: "spell directory",
            path: dir.display().to_string(),
            message: "path is not valid UTF-8".to_owned(),
        })?;
    if parts.is_empty() {
        return Ok(".".to_owned());
    }
    Ok(parts.join("/"))
}
