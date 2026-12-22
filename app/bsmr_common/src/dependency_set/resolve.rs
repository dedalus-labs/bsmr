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

use super::Component;
use super::DEPENDENCY_LOCK_FILE;
use super::Dependency;
use super::DependencyLock;
use super::DependencySetError;
use super::LockedDependency;
use super::PROJECT_MANIFEST_FILE;
use super::ProjectManifest;
use super::Source;
use super::git::CommittedFile;
use super::kinds;
use super::ratcheted_contracts;
use super::verify_contracts;
use super::verify_ratchets;

/// Outcome of checking the Git baseline lock (`<rev>:./bsmr.lock`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum RatchetBaseline {
    /// Verified ratchets against the committed `bsmr.lock` at `rev`.
    Checked {
        /// Git revision whose `bsmr.lock` supplied the ratchet floor.
        rev: String,
    },
    /// Valid revision (or unborn `HEAD` in default mode) with no `bsmr.lock` baseline.
    NoBaseline {
        /// Git revision that was checked (`HEAD` or `--against`).
        rev: String,
        /// Why no committed baseline existed.
        reason: String,
    },
}

/// Every dependency's exact commit and verified component interface contracts.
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
    /// Deployable components declared by the root `bsmr.toml`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub components: BTreeMap<String, Component>,
    /// Git baseline checked for ratchets during verification or update, when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<RatchetBaseline>,
}

/// How a Git or image dependency picks its tag.
#[derive(Clone, Copy)]
pub(super) enum Pinning<'a> {
    /// The newest tag satisfying the requirement, for `bsmr deps update`.
    Newest,
    /// The commit `bsmr.lock` records. Builds never choose a newer version.
    Locked(&'a DependencyLock),
}

/// Where the `bsmr.toml` that declared a requirement lives.
#[derive(Clone)]
pub(super) enum Base {
    /// A local directory, against which `dir` resolves.
    Dir(PathBuf),
    /// A commit of the named Git dependency, which has no directory.
    Git(String),
}

/// One requirement waiting to be resolved.
pub(super) struct Requirement {
    /// Dependency name.
    pub name: String,
    /// Declared source and accepted versions.
    pub dependency: Dependency,
    /// Where the declaring `bsmr.toml` lives.
    pub base: Base,
    /// That `bsmr.toml`, for error messages.
    pub required_by: String,
}

/// A resolved dependency and what its own `bsmr.toml` requires.
pub(super) struct Found {
    /// The locked entry.
    pub locked: LockedDependency,
    /// Kind and canonical location, so two spellings of one source compare equal.
    pub identity: String,
    /// The `bsmr.toml` whose requirement chose this version.
    pub required_by: String,
    /// Whether a `dir` checkout has uncommitted changes.
    pub dirty: bool,
}

/// Checks ratchets against `<rev>:./bsmr.lock` when `--against` is given,
/// when any ratchet is declared or locked, or when `root` is inside a Git checkout.
fn check_committed_ratchets(
    root: &Path,
    components: &BTreeMap<String, Component>,
    has_locked_contracts: bool,
    against: Option<&str>,
) -> Result<Option<RatchetBaseline>, DependencySetError> {
    let has_manifest_ratchets = components
        .values()
        .any(|component| component.provides.values().any(|window| window.ratchet));
    if against.is_none()
        && !has_manifest_ratchets
        && !has_locked_contracts
        && !super::git::has_git_marker(root)
    {
        return Ok(None);
    }
    let rev_label = against.unwrap_or("HEAD").to_owned();
    match super::git::committed_file(root, DEPENDENCY_LOCK_FILE, against)? {
        CommittedFile::Present(text) => {
            let committed = DependencyLock::parse(&text)?;
            verify_ratchets(&committed.contracts, components)?;
            Ok(Some(RatchetBaseline::Checked { rev: rev_label }))
        }
        CommittedFile::Absent { reason } => Ok(Some(RatchetBaseline::NoBaseline {
            rev: rev_label,
            reason,
        })),
    }
}

/// Resolves the project at `root` with the newest matching tag of every Git and image dependency.
///
/// Ratcheted durable-state providers in `bsmr.toml` must not lower `min` or `max`
/// relative to either the on-disk `bsmr.lock` or the committed `HEAD:bsmr.lock`.
pub fn resolve(root: &Path) -> Result<Resolution, DependencySetError> {
    let lock_path = root.join(DEPENDENCY_LOCK_FILE);
    let previous = if lock_path.is_file() {
        Some(DependencyLock::read(&lock_path)?)
    } else {
        None
    };
    let mut resolution = resolve_with(root, Pinning::Newest)?;
    if let Some(previous) = &previous {
        verify_ratchets(&previous.contracts, &resolution.components)?;
    }
    let has_locked = previous.as_ref().is_some_and(|l| !l.contracts.is_empty());
    resolution.baseline = check_committed_ratchets(root, &resolution.components, has_locked, None)?;
    Ok(resolution)
}

/// Resolves `root` pinned to `lock` and fails unless the result equals `lock`.
///
/// Fetches a locked Git commit missing from the cache, and fails if its tree differs.
/// Never contacts an image registry: the locked digest is the contract. Also checks
/// ratchets against both `lock` and the committed `HEAD:bsmr.lock` when applicable.
pub fn verify(root: &Path, lock: &DependencyLock) -> Result<Resolution, DependencySetError> {
    verify_against(root, lock, None)
}

/// Resolves `root` pinned to `lock` and checks ratchets against `against` (or `HEAD`).
///
/// When `against` is `Some(rev)`, reads `<rev>:./bsmr.lock` and fails closed on any
/// Git error, refusing any ratchet that falls below `<rev>:./bsmr.lock`.
pub fn verify_against(
    root: &Path,
    lock: &DependencyLock,
    against: Option<&str>,
) -> Result<Resolution, DependencySetError> {
    let mut resolution = resolve_with(root, Pinning::Locked(lock))?;
    verify_ratchets(&lock.contracts, &resolution.components)?;
    resolution.baseline = check_committed_ratchets(
        root,
        &resolution.components,
        !lock.contracts.is_empty(),
        against,
    )?;
    if let Some(reason) = first_difference(lock, &resolution.lock) {
        return Err(DependencySetError::StaleLock { reason });
    }
    Ok(resolution)
}

/// Verifies the project at `root` and always returns a [`Resolution`] for receipt emission.
///
/// Uses `bsmr.lock` when present, rejects a missing lock when `bsmr.toml`
/// declares `[deps]` or ratcheted contracts, and verifies against an empty lock
/// when neither is declared.
pub fn verify_for_receipt(root: &Path) -> Result<Resolution, DependencySetError> {
    let lock_path = root.join(DEPENDENCY_LOCK_FILE);
    if lock_path.is_file() {
        let lock = DependencyLock::read(&lock_path)?;
        return verify(root, &lock);
    }
    let manifest = ProjectManifest::read_if_present(&root.join(PROJECT_MANIFEST_FILE))?;
    let requires_lock = manifest
        .as_ref()
        .is_some_and(|m| !m.deps.is_empty() || m.has_ratchets());
    if requires_lock {
        return Err(DependencySetError::MissingLockfile {
            lock_path: lock_path.display().to_string(),
        });
    }
    let empty_lock = DependencyLock::new(Vec::new())?;
    verify(root, &empty_lock)
}

/// Verifies `bsmr.lock` and component contracts before build analysis.
///
/// A project with no `bsmr.lock` and no declared dependencies or components
/// returns `Ok(None)` after one file read and one stat. Otherwise a missing or
/// stale lock, or an incompatible interface contract, fails the build before
/// any target is resolved.
pub fn verify_project_before_build(root: &Path) -> Result<Option<Resolution>, DependencySetError> {
    let lock_path = root.join(DEPENDENCY_LOCK_FILE);
    let manifest = ProjectManifest::read_if_present(&root.join(PROJECT_MANIFEST_FILE))?;
    let requires_lock = manifest
        .as_ref()
        .is_some_and(|m| !m.deps.is_empty() || m.has_ratchets());
    let declares_components = manifest.as_ref().is_some_and(|m| !m.components.is_empty());
    if !lock_path.is_file() {
        if requires_lock {
            return Err(DependencySetError::MissingLockfile {
                lock_path: lock_path.display().to_string(),
            });
        }
        let has_committed_ratchets = if manifest.is_some() && super::git::has_git_marker(root) {
            match super::git::committed_file(root, DEPENDENCY_LOCK_FILE, None)? {
                CommittedFile::Present(text) => !DependencyLock::parse(&text)?.contracts.is_empty(),
                CommittedFile::Absent { .. } => false,
            }
        } else {
            false
        };
        if declares_components || has_committed_ratchets {
            let empty_lock = DependencyLock::new(Vec::new())?;
            return verify(root, &empty_lock).map(Some);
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
    verify_contracts(
        manifest
            .components
            .iter()
            .map(|(name, component)| (name.as_str(), &component.provides, &component.requires)),
    )?;

    let mut found: BTreeMap<String, Found> = BTreeMap::new();
    let mut pending: VecDeque<Requirement> =
        requirements(&manifest, &Base::Dir(root.clone()), PROJECT_MANIFEST_FILE).collect();
    while let Some(requirement) = pending.pop_front() {
        let (next, children) = match requirement.dependency.source(&requirement.name)? {
            Source::Dir(dir) => kinds::resolve_dir(&root, &requirement, dir, &found)?,
            Source::Git(url) => kinds::resolve_git(&requirement, url, pinning, &found)?,
            Source::Image(repository) => {
                kinds::resolve_image(&requirement, repository, pinning, &found)?
            }
            Source::Managed(service) => kinds::resolve_managed(&requirement, service, &found)?,
            Source::Release(source) => {
                kinds::resolve_release(&requirement, source, pinning, &found)?
            }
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
    let contracts = ratcheted_contracts(&manifest.components);
    let lock = DependencyLock::with_contracts(
        found.into_values().map(|found| found.locked).collect(),
        contracts,
    )?;
    Ok(Resolution {
        manifest_digest: manifest.sha256_digest()?,
        lock_digest: lock.sha256_digest()?,
        lock,
        dirty,
        components: manifest.components,
        baseline: None,
    })
}

/// A newly found dependency, if any, and the requirements its `bsmr.toml` adds.
pub(super) type Step = (Option<Found>, Vec<Requirement>);

/// Returns whether this name already resolved, failing if the earlier resolution
/// came from another source or chose a version this requirement rejects.
pub(super) fn seen_before(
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
    if !accepts(requirement, &existing.locked)? {
        return Err(DependencySetError::ConflictingRequirements {
            name: requirement.name.clone(),
            version: existing.locked.version(),
            chosen_by: existing.required_by.clone(),
            requirement: requirement.dependency.version.clone(),
            required_by: requirement.required_by.clone(),
        });
    }
    Ok(true)
}

/// Returns whether `requirement` accepts the version already chosen for its name.
fn accepts(
    requirement: &Requirement,
    locked: &LockedDependency,
) -> Result<bool, DependencySetError> {
    match locked {
        LockedDependency::Managed { version, .. } => Ok(&requirement.dependency.version == version),
        LockedDependency::Release { version, .. } => {
            Ok(requirement.dependency.exact_version(&requirement.name)? == *version)
        }
        LockedDependency::Git { version, .. }
        | LockedDependency::Dir { version, .. }
        | LockedDependency::Image { version, .. } => Ok(requirement
            .dependency
            .requirement(&requirement.name)?
            .matches(version)),
    }
}

/// Returns `name`'s locked entry when `is_same_source` accepts it, or a stale-lock error.
pub(super) fn locked_entry<'a>(
    lock: &'a DependencyLock,
    name: &str,
    declared: &str,
    is_same_source: impl Fn(&LockedDependency) -> bool,
) -> Result<&'a LockedDependency, DependencySetError> {
    let stale = |reason: String| DependencySetError::StaleLock { reason };
    let Some(locked) = lock.dependency(name) else {
        return Err(stale(format!("`{name}` is not locked")));
    };
    if !is_same_source(locked) {
        return Err(stale(format!(
            "`{name}` is locked as {}, but `bsmr.toml` names {declared}",
            locked.describe()
        )));
    }
    Ok(locked)
}

/// Lists the requirements one `bsmr.toml` declares.
pub(super) fn requirements<'a>(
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
pub(super) fn check_version(
    requirement: &Requirement,
    version: &semver::Version,
    location: &str,
) -> Result<(), DependencySetError> {
    let accepted = requirement.dependency.requirement(&requirement.name)?;
    if accepted.matches(version) {
        return Ok(());
    }
    Err(DependencySetError::IncompatibleVersion {
        name: requirement.name.clone(),
        dir: location.to_owned(),
        found: version.to_string(),
        requirement: accepted.to_string(),
        required_by: requirement.required_by.clone(),
    })
}

/// Names the first entry where `locked` and `current` disagree.
fn first_difference(locked: &DependencyLock, current: &DependencyLock) -> Option<String> {
    for dep in &current.deps {
        match locked.dependency(dep.name()) {
            None => return Some(format!("`{}` is not locked", dep.name())),
            Some(old) if old != dep => {
                return Some(format!(
                    "`{}` is locked as {}, but is now {}",
                    dep.name(),
                    old.describe(),
                    dep.describe()
                ));
            }
            Some(_) => {}
        }
    }
    if let Some(old) = locked
        .deps
        .iter()
        .find(|old| current.dependency(old.name()).is_none())
    {
        return Some(format!("`{}` is locked but no longer declared", old.name()));
    }
    for contract in &current.contracts {
        match locked.contract(&contract.component, &contract.interface) {
            None => {
                return Some(format!(
                    "ratcheted contract `{}` on `{}` is not locked",
                    contract.interface, contract.component
                ));
            }
            Some(old) if old != contract => {
                return Some(format!(
                    "ratcheted contract `{}` on `{}` is locked as {}..={}, but is now {}..={}",
                    contract.interface,
                    contract.component,
                    old.min,
                    old.max,
                    contract.min,
                    contract.max
                ));
            }
            Some(_) => {}
        }
    }
    locked
        .contracts
        .iter()
        .find(|old| current.contract(&old.component, &old.interface).is_none())
        .map(|old| {
            format!(
                "ratcheted contract `{}` on `{}` is locked but no longer declared",
                old.interface, old.component
            )
        })
}

/// Canonicalizes `path`, so two spellings of one checkout compare equal.
pub(super) fn canonical_dir(path: &Path) -> Result<PathBuf, DependencySetError> {
    fs::canonicalize(path).map_err(|err| DependencySetError::Io {
        operation: "resolve directory",
        path: path.display().to_string(),
        message: err.to_string(),
    })
}

/// Spells `dir` relative to `root` with `/` separators, so `bsmr.lock` is portable.
pub(super) fn relative_dir(root: &Path, dir: &Path) -> Result<String, DependencySetError> {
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
