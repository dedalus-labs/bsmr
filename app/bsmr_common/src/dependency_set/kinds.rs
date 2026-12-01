//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Resolves one requirement of each source kind to the entry `bsmr.lock` records.

use std::collections::BTreeMap;
use std::path::Path;

use super::DependencySetError;
use super::LockedDependency;
use super::PROJECT_MANIFEST_FILE;
use super::ProjectManifest;
use super::git::Checkout;
use super::git::GitCache;
use super::git::read_checkout;
use super::oci::newest_image;
use super::release;
use super::resolve::Base;
use super::resolve::Found;
use super::resolve::Pinning;
use super::resolve::Requirement;
use super::resolve::Step;
use super::resolve::canonical_dir;
use super::resolve::check_version;
use super::resolve::locked_entry;
use super::resolve::relative_dir;
use super::resolve::requirements;
use super::resolve::seen_before;

/// Resolves a local checkout. Its version is the one its `bsmr.toml` declares.
pub(super) fn resolve_dir(
    root: &Path,
    requirement: &Requirement,
    dir: &str,
    found: &BTreeMap<String, Found>,
) -> Result<Step, DependencySetError> {
    let base = match &requirement.base {
        Base::Dir(base) => base,
        Base::Git(parent) => {
            return Err(DependencySetError::DirInsideGit {
                name: requirement.name.clone(),
                parent: parent.clone(),
            });
        }
    };
    let dir = canonical_dir(&base.join(dir))?;
    let rel = relative_dir(root, &dir)?;
    let identity = format!("dir {}", dir.display());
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
    let locked = LockedDependency::Dir {
        name: requirement.name.clone(),
        version,
        dir: rel,
        revision: checkout.revision,
        tree: checkout.tree,
    };
    Ok((
        Some(found_entry(requirement, locked, identity, checkout.dirty)),
        children,
    ))
}

/// Resolves a Git source to a tag's commit. Its version is the tag's.
pub(super) fn resolve_git(
    requirement: &Requirement,
    url: &str,
    pinning: Pinning<'_>,
    found: &BTreeMap<String, Found>,
) -> Result<Step, DependencySetError> {
    let identity = format!("git {url}");
    if seen_before(requirement, &identity, found)? {
        return Ok((None, Vec::new()));
    }

    let cache = GitCache::open(url)?;
    let (tag, version, checkout) = match pinning {
        Pinning::Newest => {
            let accepted = requirement.dependency.requirement(&requirement.name)?;
            let Some((tag, version)) = cache.newest_tag(&accepted)? else {
                return Err(no_matching_tag(requirement, url));
            };
            let checkout = cache.fetch_tag(&tag)?;
            (tag, version, checkout)
        }
        Pinning::Locked(lock) => {
            let locked = locked_entry(
                lock,
                &requirement.name,
                &identity,
                |entry| matches!(entry, LockedDependency::Git { url: locked, .. } if locked == url),
            )?;
            let LockedDependency::Git {
                version,
                tag,
                revision,
                tree,
                ..
            } = locked
            else {
                unreachable!("`locked_entry` returned the Git entry it was asked for");
            };
            check_version(requirement, version, url)?;
            let checkout = verify_locked_tag(&cache, &requirement.name, tag, revision, tree)?;
            (tag.clone(), version.clone(), checkout)
        }
    };

    let path = format!("{}@{version}/{PROJECT_MANIFEST_FILE}", requirement.name);
    let manifest = match cache.manifest_text(&checkout.revision)? {
        Some(text) => ProjectManifest::parse(&text, &path)?,
        None => ProjectManifest::default(),
    };
    let children = requirements(&manifest, &Base::Git(requirement.name.clone()), &path).collect();
    let locked = LockedDependency::Git {
        name: requirement.name.clone(),
        version,
        url: url.to_owned(),
        tag,
        revision: checkout.revision,
        tree: checkout.tree,
    };
    Ok((
        Some(found_entry(requirement, locked, identity, false)),
        children,
    ))
}

/// Resolves an OCI image. Only `bsmr deps update` reads the registry; verifying trusts the lock.
pub(super) fn resolve_image(
    requirement: &Requirement,
    repository: &str,
    pinning: Pinning<'_>,
    found: &BTreeMap<String, Found>,
) -> Result<Step, DependencySetError> {
    let identity = format!("image {repository}");
    if seen_before(requirement, &identity, found)? {
        return Ok((None, Vec::new()));
    }

    let locked = match pinning {
        Pinning::Newest => {
            let accepted = requirement.dependency.requirement(&requirement.name)?;
            let Some(pin) = newest_image(&requirement.name, repository, &accepted)? else {
                return Err(no_matching_tag(requirement, repository));
            };
            LockedDependency::Image {
                name: requirement.name.clone(),
                version: pin.version,
                repository: repository.to_owned(),
                tag: pin.tag,
                digest: pin.digest,
            }
        }
        Pinning::Locked(lock) => {
            let locked = locked_entry(
                lock,
                &requirement.name,
                &identity,
                |entry| matches!(entry, LockedDependency::Image { repository: locked, .. } if locked == repository),
            )?;
            let LockedDependency::Image { version, .. } = locked else {
                unreachable!("`locked_entry` returned the image entry it was asked for");
            };
            check_version(requirement, version, repository)?;
            locked.clone()
        }
    };
    Ok((
        Some(found_entry(requirement, locked, identity, false)),
        Vec::new(),
    ))
}

/// Resolves a managed service's version, which `bsmr.toml` states exactly. No network.
pub(super) fn resolve_managed(
    requirement: &Requirement,
    service: &str,
    found: &BTreeMap<String, Found>,
) -> Result<Step, DependencySetError> {
    let identity = format!("managed {service}");
    if seen_before(requirement, &identity, found)? {
        return Ok((None, Vec::new()));
    }
    let locked = LockedDependency::Managed {
        name: requirement.name.clone(),
        version: requirement.dependency.version.clone(),
        service: service.to_owned(),
    };
    Ok((
        Some(found_entry(requirement, locked, identity, false)),
        Vec::new(),
    ))
}

/// Resolves a third-party release binary. `update` records every supported host's archive;
/// `verify` and builds download (if uncached) and verify the execution host's archive.
pub(super) fn resolve_release(
    requirement: &Requirement,
    source: &str,
    pinning: Pinning<'_>,
    found: &BTreeMap<String, Found>,
) -> Result<Step, DependencySetError> {
    let identity = format!("release {source}");
    if seen_before(requirement, &identity, found)? {
        return Ok((None, Vec::new()));
    }
    let declared_version = requirement.dependency.exact_version(&requirement.name)?;
    let locked = match pinning {
        Pinning::Newest => {
            let archives = release::resolve_release(&requirement.name, source, &declared_version)?;
            LockedDependency::Release {
                name: requirement.name.clone(),
                version: declared_version,
                release: source.to_owned(),
                archives,
            }
        }
        Pinning::Locked(lock) => {
            let locked = locked_entry(
                lock,
                &requirement.name,
                &identity,
                |entry| matches!(entry, LockedDependency::Release { release: locked, .. } if locked == source),
            )?;
            let LockedDependency::Release {
                version, archives, ..
            } = locked
            else {
                unreachable!("`locked_entry` returned the release entry it was asked for");
            };
            if *version != declared_version {
                return Err(DependencySetError::StaleLock {
                    reason: format!(
                        "`{}` is locked at version {version}, but `bsmr.toml` declares {declared_version}",
                        requirement.name
                    ),
                });
            }
            let host = release::host_archive(&requirement.name, archives)?;
            release::verify_host_archive(&requirement.name, host)?;
            locked.clone()
        }
    };
    Ok((
        Some(found_entry(requirement, locked, identity, false)),
        Vec::new(),
    ))
}

/// Records a resolved entry with the requirement that chose it.
fn found_entry(
    requirement: &Requirement,
    locked: LockedDependency,
    identity: String,
    dirty: bool,
) -> Found {
    Found {
        locked,
        identity,
        required_by: requirement.required_by.clone(),
        dirty,
    }
}

/// Reports that no tag of `source` satisfies the requirement.
fn no_matching_tag(requirement: &Requirement, location: &str) -> DependencySetError {
    DependencySetError::NoMatchingTag {
        name: requirement.name.clone(),
        location: location.to_owned(),
        requirement: requirement.dependency.version.clone(),
    }
}

/// Checks that the cached or freshly fetched `tag` still names the locked commit and tree.
fn verify_locked_tag(
    cache: &GitCache,
    name: &str,
    tag: &str,
    revision: &str,
    tree: &str,
) -> Result<Checkout, DependencySetError> {
    let checkout = cache.locked_tag(tag)?;
    let cache_path = cache.path().display().to_string();
    if checkout.revision != revision {
        return Err(DependencySetError::TagMoved {
            name: name.to_owned(),
            tag: tag.to_owned(),
            expected: revision.to_owned(),
            actual: checkout.revision,
            cache: cache_path,
        });
    }
    if checkout.tree != tree {
        return Err(DependencySetError::TreeMismatch {
            name: name.to_owned(),
            revision: revision.to_owned(),
            expected: tree.to_owned(),
            actual: checkout.tree,
            cache: cache_path,
        });
    }
    Ok(checkout)
}
