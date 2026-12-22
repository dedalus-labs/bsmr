//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Reads, canonicalizes, and atomically writes `bsmr.lock`.

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::Path;

use serde::Deserialize;
use serde::Serialize;

use super::DEPENDENCY_LOCK_FORMAT;
use super::DependencySetError;
use super::SCHEMA_VERSION;
use super::domain_digest;
use super::sha256_prefixed;
use super::tag_version;
use super::validate_dependency_name;
use super::validate_git_object;
use super::validate_interface_name;
use super::validate_managed_version;
use super::validate_sha256_digest;

/// A ratcheted durable-state provider window recorded in `bsmr.lock`.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LockedContract {
    /// Component that provides the interface.
    pub component: String,
    /// Interface name.
    pub interface: String,
    /// Inclusive lower bound recorded in the lock.
    pub min: u32,
    /// Inclusive upper bound recorded in the lock.
    pub max: u32,
}

impl LockedContract {
    /// Validates names and window bounds on a locked ratcheted contract.
    fn validate(&self) -> Result<(), DependencySetError> {
        validate_dependency_name(&self.component)?;
        validate_interface_name(&self.interface)?;
        if self.min > self.max {
            return Err(DependencySetError::InvalidLock(format!(
                "ratcheted contract `{}` on `{}` has `min` ({}) > `max` ({})",
                self.interface, self.component, self.min, self.max
            )));
        }
        Ok(())
    }
}

/// One execution-host archive for a pinned third-party release binary.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseArchive {
    /// Execution operating system (`darwin` or `linux`).
    pub os: String,
    /// Execution architecture (`amd64` or `arm64`).
    pub arch: String,
    /// Download URL for this execution host's archive or binary.
    pub url: String,
    /// Content digest (`sha256:<64 lowercase hex>`).
    pub sha256: String,
    /// Exact byte length of the downloaded archive.
    pub size: u64,
}

/// What one dependency resolved to, tagged by its kind.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum LockedDependency {
    /// A commit fetched from a Git URL by tag.
    Git {
        /// Dependency name from `bsmr.toml`.
        name: String,
        /// The version `tag` names.
        version: semver::Version,
        /// Git URL the commit is fetched from.
        url: String,
        /// Tag the commit was fetched by.
        tag: String,
        /// Exact Git commit.
        revision: String,
        /// Tree of the repository root at `revision`.
        tree: String,
    },
    /// A local checkout, for developing two repositories together.
    Dir {
        /// Dependency name from `bsmr.toml`.
        name: String,
        /// The version the checkout's own `bsmr.toml` declares.
        version: semver::Version,
        /// Checkout directory relative to the project root, with `/` separators.
        dir: String,
        /// `HEAD` commit of the checkout.
        revision: String,
        /// Tree of the directory itself at `revision`.
        tree: String,
    },
    /// An OCI image, chosen by tag and pulled by digest.
    Image {
        /// Dependency name from `bsmr.toml`.
        name: String,
        /// The version `tag` names.
        version: semver::Version,
        /// OCI repository, `<registry>/<path>`.
        repository: String,
        /// Tag the digest was read from.
        tag: String,
        /// `sha256:` digest of the index or manifest the tag named. Consumers pull by it.
        digest: String,
    },
    /// A version a managed service must run. It has no artifact.
    Managed {
        /// Dependency name from `bsmr.toml`.
        name: String,
        /// The exact version from `bsmr.toml`, unchanged.
        version: String,
        /// Managed service, such as `elasticache/valkey`.
        service: String,
    },
    /// A third-party release binary pinned per supported execution host.
    Release {
        /// Dependency name from `bsmr.toml`.
        name: String,
        /// Exact release version from `bsmr.toml`.
        version: semver::Version,
        /// Release source, such as `hashicorp/terraform` or `quarylabs/sqruff`.
        release: String,
        /// Archives for every supported execution host, sorted by `(os, arch)`.
        archives: Vec<ReleaseArchive>,
    },
}

impl LockedDependency {
    /// Returns the dependency's name.
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Git { name, .. }
            | Self::Dir { name, .. }
            | Self::Image { name, .. }
            | Self::Managed { name, .. }
            | Self::Release { name, .. } => name,
        }
    }

    /// Returns the locked version as written in `bsmr.lock`.
    #[must_use]
    pub fn version(&self) -> String {
        match self {
            Self::Git { version, .. }
            | Self::Dir { version, .. }
            | Self::Image { version, .. }
            | Self::Release { version, .. } => version.to_string(),
            Self::Managed { version, .. } => version.clone(),
        }
    }

    /// Names the source: the directory, URL, repository, service or release.
    #[must_use]
    pub fn location(&self) -> &str {
        match self {
            Self::Git { url, .. } => url,
            Self::Dir { dir, .. } => dir,
            Self::Image { repository, .. } => repository,
            Self::Managed { service, .. } => service,
            Self::Release { release, .. } => release,
        }
    }

    /// Returns `<repository>@<digest>`, the reference an image is pulled by.
    #[must_use]
    pub fn reference(&self) -> Option<String> {
        match self {
            Self::Image {
                repository, digest, ..
            } => Some(format!("{repository}@{digest}")),
            Self::Git { .. } | Self::Dir { .. } | Self::Managed { .. } | Self::Release { .. } => {
                None
            }
        }
    }

    /// Returns the archive matching the current execution host for a `release` dependency.
    pub fn host_archive(&self) -> Result<Option<&ReleaseArchive>, DependencySetError> {
        let Self::Release { name, archives, .. } = self else {
            return Ok(None);
        };
        super::release::host_archive(name, archives).map(Some)
    }

    /// Describes the pin in one line for humans.
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Git {
                version,
                url,
                revision,
                ..
            } => format!("git {url} {version} ({})", &revision[..12]),
            Self::Dir {
                version,
                dir,
                revision,
                ..
            } => format!("dir {dir} {version} ({})", &revision[..12]),
            Self::Image {
                version,
                repository,
                digest,
                ..
            } => format!("image {repository} {version} ({digest})"),
            Self::Managed {
                version, service, ..
            } => format!("managed {service} {version}"),
            Self::Release {
                version,
                release,
                archives,
                ..
            } => format!("release {release} {version} ({} hosts)", archives.len()),
        }
    }

    /// Rejects malformed objects and a tag that does not name the locked version.
    fn validate(&self) -> Result<(), DependencySetError> {
        validate_dependency_name(self.name())?;
        match self {
            Self::Git {
                version,
                tag,
                revision,
                tree,
                ..
            } => {
                self.validate_tag(tag, version)?;
                validate_git_object(revision)?;
                validate_git_object(tree)
            }
            Self::Dir { revision, tree, .. } => {
                validate_git_object(revision)?;
                validate_git_object(tree)
            }
            Self::Image {
                version,
                tag,
                digest,
                ..
            } => {
                self.validate_tag(tag, version)?;
                validate_sha256_digest("image digest", digest)
            }
            Self::Managed { version, .. } => validate_managed_version(self.name(), version),
            Self::Release {
                name,
                release,
                archives,
                ..
            } => validate_release_lock(name, release, archives),
        }
    }

    /// Canonicalizes any nested collections so lock identity ignores ordering.
    fn canonicalize(&mut self) {
        if let Self::Release { archives, .. } = self {
            archives.sort_by(|a, b| (&a.os, &a.arch).cmp(&(&b.os, &b.arch)));
        }
    }

    /// Requires `tag` to name `version`, so the lock cannot claim a version its tag lacks.
    fn validate_tag(&self, tag: &str, version: &semver::Version) -> Result<(), DependencySetError> {
        if tag_version(tag).as_ref() == Some(version) {
            return Ok(());
        }
        Err(DependencySetError::InvalidLock(format!(
            "dependency `{}` is locked at version {version}, but its tag `{tag}` does not name \
             that version",
            self.name()
        )))
    }
}

/// The exact resolution persisted in `bsmr.lock`, sorted by dependency name.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DependencyLock {
    /// Schema version. Must be `1`.
    pub schema: u32,
    /// Locked dependencies sorted by `name`.
    #[serde(default)]
    pub deps: Vec<LockedDependency>,
    /// Locked ratcheted durable-state contract windows sorted by `(component, interface)`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contracts: Vec<LockedContract>,
}

impl DependencyLock {
    /// Builds a canonical lock from resolved dependencies.
    pub fn new(deps: Vec<LockedDependency>) -> Result<Self, DependencySetError> {
        Self::with_contracts(deps, Vec::new())
    }

    /// Builds a canonical lock from resolved dependencies and ratcheted contracts.
    pub fn with_contracts(
        mut deps: Vec<LockedDependency>,
        mut contracts: Vec<LockedContract>,
    ) -> Result<Self, DependencySetError> {
        for dep in &mut deps {
            dep.canonicalize();
        }
        deps.sort_by(|a, b| a.name().cmp(b.name()));
        contracts.sort_by(|a, b| {
            a.component
                .cmp(&b.component)
                .then_with(|| a.interface.cmp(&b.interface))
        });
        let lock = Self {
            schema: SCHEMA_VERSION,
            deps,
            contracts,
        };
        lock.validate()?;
        Ok(lock)
    }

    /// Parses, validates, and canonicalizes lockfile TOML text.
    pub fn parse(text: &str) -> Result<Self, DependencySetError> {
        let lock: Self =
            toml::from_str(text).map_err(|err| DependencySetError::InvalidLock(err.to_string()))?;
        if lock.schema != SCHEMA_VERSION {
            return Err(DependencySetError::InvalidLock(format!(
                "unsupported schema version {}; expected {SCHEMA_VERSION}",
                lock.schema
            )));
        }
        Self::with_contracts(lock.deps, lock.contracts)
    }

    /// Reads, validates, and canonicalizes `path`.
    pub fn read(path: &Path) -> Result<Self, DependencySetError> {
        let text = fs::read_to_string(path).map_err(|err| DependencySetError::Io {
            operation: "read",
            path: path.display().to_string(),
            message: err.to_string(),
        })?;
        Self::parse(&text)
    }

    /// Rejects invalid names, Git objects, and duplicate entries.
    fn validate(&self) -> Result<(), DependencySetError> {
        let mut seen = BTreeSet::new();
        for dep in &self.deps {
            dep.validate()?;
            if !seen.insert(dep.name()) {
                return Err(DependencySetError::InvalidLock(format!(
                    "duplicate dependency `{}`",
                    dep.name()
                )));
            }
        }
        let mut seen_contracts = BTreeSet::new();
        for contract in &self.contracts {
            contract.validate()?;
            if !seen_contracts.insert((contract.component.as_str(), contract.interface.as_str())) {
                return Err(DependencySetError::InvalidLock(format!(
                    "duplicate ratcheted contract `{}` on `{}`",
                    contract.interface, contract.component
                )));
            }
        }
        Ok(())
    }

    /// Looks up a locked ratcheted contract by component and interface name.
    #[must_use]
    pub fn contract(&self, component: &str, interface: &str) -> Option<&LockedContract> {
        self.contracts
            .iter()
            .find(|c| c.component == component && c.interface == interface)
    }

    /// Looks up a locked dependency by name.
    #[must_use]
    pub fn dependency(&self, name: &str) -> Option<&LockedDependency> {
        self.deps.iter().find(|dep| dep.name() == name)
    }

    /// Returns the formatting-independent `sha256:` identity of this lock.
    pub fn sha256_digest(&self) -> Result<String, DependencySetError> {
        let body = serde_json::to_vec(self)
            .map_err(|err| DependencySetError::InvalidLock(err.to_string()))?;
        Ok(domain_digest(DEPENDENCY_LOCK_FORMAT, &body))
    }

    /// Formats this lock as the reviewable TOML written to disk.
    pub fn to_canonical_toml(&self) -> Result<String, DependencySetError> {
        toml::to_string_pretty(self).map_err(|err| DependencySetError::InvalidLock(err.to_string()))
    }

    /// Returns the `sha256:` digest of the exact bytes written to disk.
    pub fn file_digest(&self) -> Result<String, DependencySetError> {
        Ok(sha256_prefixed(self.to_canonical_toml()?.as_bytes()))
    }

    /// Replaces `path` atomically, so a reader never sees a partial lock.
    pub fn write_atomic(&self, path: &Path) -> Result<(), DependencySetError> {
        let io = |operation: &'static str, err: std::io::Error| DependencySetError::Io {
            operation,
            path: path.display().to_string(),
            message: err.to_string(),
        };
        let text = self.to_canonical_toml()?;
        let parent = path.parent().ok_or_else(|| DependencySetError::Io {
            operation: "resolve parent directory",
            path: path.display().to_string(),
            message: "lock path must have a parent directory".to_owned(),
        })?;
        let mut temporary =
            tempfile::NamedTempFile::new_in(parent).map_err(|e| io("create temporary", e))?;
        temporary
            .write_all(text.as_bytes())
            .map_err(|e| io("write temporary", e))?;
        temporary
            .as_file()
            .sync_all()
            .map_err(|e| io("sync temporary", e))?;
        temporary
            .persist(path)
            .map_err(|e| io("replace", e.error))?;
        Ok(())
    }
}

/// Validates a locked release's source, URLs, digests, sizes, and execution-host coverage.
fn validate_release_lock(
    name: &str,
    release: &str,
    archives: &[ReleaseArchive],
) -> Result<(), DependencySetError> {
    super::release::validate_source(name, release)?;
    let mut seen = BTreeSet::new();
    for archive in archives {
        let pair = (archive.os.as_str(), archive.arch.as_str());
        if !super::release::SUPPORTED_HOSTS.contains(&pair) {
            return Err(DependencySetError::InvalidLock(format!(
                "release `{name}` lists unsupported host `{}/{}`",
                archive.os, archive.arch
            )));
        }
        if !seen.insert(pair) {
            return Err(DependencySetError::InvalidLock(format!(
                "release `{name}` has duplicate archive for `{}/{}`",
                archive.os, archive.arch
            )));
        }
        super::release::validate_archive_url(name, &archive.url)?;
        validate_sha256_digest("release archive sha256", &archive.sha256)?;
        if archive.size == 0 {
            return Err(DependencySetError::InvalidLock(format!(
                "release `{name}` archive for `{}/{}` has zero size",
                archive.os, archive.arch
            )));
        }
    }
    for &(os, arch) in &super::release::SUPPORTED_HOSTS {
        if !seen.contains(&(os, arch)) {
            return Err(DependencySetError::InvalidLock(format!(
                "release `{name}` is missing archive for supported host `{os}/{arch}`"
            )));
        }
    }
    Ok(())
}
