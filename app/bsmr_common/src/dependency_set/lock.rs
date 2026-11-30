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
use super::Source;
use super::domain_digest;
use super::git::tag_version;
use super::sha256_prefixed;
use super::validate_dependency_name;
use super::validate_git_object;

/// The exact checkout one dependency resolved to.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LockedDependency {
    /// Dependency name from `bsmr.toml`.
    pub name: String,
    /// Local checkout directory relative to the project root, with `/` separators.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
    /// Git URL the commit is fetched from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<String>,
    /// Tag the commit was fetched by. Present exactly for `git`, and its version is `version`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    /// The tag's version for `git`, the declared `version` for `dir`.
    pub version: semver::Version,
    /// Exact Git commit.
    pub revision: String,
    /// Git tree at `revision`: the repository root for `git`, the directory itself for `dir`.
    pub tree: String,
}

impl LockedDependency {
    /// Returns where this dependency was locked from.
    pub fn source(&self) -> Result<Source<'_>, DependencySetError> {
        Source::of(&self.name, self.dir.as_deref(), self.git.as_deref())
    }

    /// Requires a tag naming `version` for a Git source and none for a directory.
    fn validate_tag(&self) -> Result<(), DependencySetError> {
        let invalid = |reason: &str| {
            Err(DependencySetError::InvalidLock(format!(
                "dependency `{}` {reason}",
                self.name
            )))
        };
        match (self.source()?, self.tag.as_deref()) {
            (Source::Dir(_), None) => Ok(()),
            (Source::Dir(_), Some(_)) => invalid("has a `tag` but no `git` source"),
            (Source::Git(_), None) => invalid("has a `git` source but no `tag`"),
            (Source::Git(_), Some(tag)) if tag_version(tag).as_ref() == Some(&self.version) => {
                Ok(())
            }
            (Source::Git(_), Some(tag)) => invalid(&format!(
                "is locked at version {}, but its tag `{tag}` does not name that version",
                self.version
            )),
        }
    }

    /// Names the source for humans: the directory or the URL.
    #[must_use]
    pub fn location(&self) -> &str {
        match (&self.dir, &self.git) {
            (Some(dir), _) => dir,
            (None, Some(url)) => url,
            (None, None) => unreachable!("`DependencyLock::new` rejects an entry without a source"),
        }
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
}

impl DependencyLock {
    /// Builds a canonical lock from resolved dependencies.
    pub fn new(mut deps: Vec<LockedDependency>) -> Result<Self, DependencySetError> {
        deps.sort_by(|a, b| a.name.cmp(&b.name));
        let lock = Self {
            schema: SCHEMA_VERSION,
            deps,
        };
        lock.validate()?;
        Ok(lock)
    }

    /// Reads, validates, and canonicalizes `path`.
    pub fn read(path: &Path) -> Result<Self, DependencySetError> {
        let text = fs::read_to_string(path).map_err(|err| DependencySetError::Io {
            operation: "read",
            path: path.display().to_string(),
            message: err.to_string(),
        })?;
        let lock: Self = toml::from_str(&text)
            .map_err(|err| DependencySetError::InvalidLock(err.to_string()))?;
        if lock.schema != SCHEMA_VERSION {
            return Err(DependencySetError::InvalidLock(format!(
                "unsupported schema version {}; expected {SCHEMA_VERSION}",
                lock.schema
            )));
        }
        Self::new(lock.deps)
    }

    /// Rejects invalid names, Git objects, and duplicate entries.
    fn validate(&self) -> Result<(), DependencySetError> {
        let mut seen = BTreeSet::new();
        for dep in &self.deps {
            validate_dependency_name(&dep.name)?;
            dep.validate_tag()?;
            validate_git_object(&dep.revision)?;
            validate_git_object(&dep.tree)?;
            if !seen.insert(dep.name.as_str()) {
                return Err(DependencySetError::InvalidLock(format!(
                    "duplicate dependency `{}`",
                    dep.name
                )));
            }
        }
        Ok(())
    }

    /// Looks up a locked dependency by name.
    #[must_use]
    pub fn dependency(&self, name: &str) -> Option<&LockedDependency> {
        self.deps.iter().find(|dep| dep.name == name)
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
