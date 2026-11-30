//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Parses `bsmr.toml`: a project's own version and the dependencies it accepts.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use serde::Deserialize;
use serde::Serialize;

use super::DependencySetError;
use super::PROJECT_MANIFEST_FORMAT;
use super::domain_digest;
use super::validate_dependency_name;

/// One dependency: exactly one source and the versions accepted from it.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Dependency {
    /// Local checkout directory, relative to the `bsmr.toml` that declares it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
    /// Git URL whose tags are the dependency's versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<String>,
    /// Accepted versions: tags for `git`, the declared `version` for `dir`.
    pub version: semver::VersionReq,
}

/// Where one dependency's source comes from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Source<'a> {
    /// A local checkout directory.
    Dir(&'a str),
    /// A Git URL.
    Git(&'a str),
}

impl<'a> Source<'a> {
    /// Returns the one non-empty source among `dir` and `git`.
    pub fn of(
        name: &str,
        dir: Option<&'a str>,
        git: Option<&'a str>,
    ) -> Result<Self, DependencySetError> {
        let present = |value: Option<&'a str>| value.filter(|v| !v.trim().is_empty());
        match (present(dir), present(git)) {
            (Some(dir), None) => Ok(Self::Dir(dir)),
            (None, Some(url)) if url.starts_with('-') => Err(DependencySetError::OptionLikeUrl {
                name: name.to_owned(),
            }),
            (None, Some(url)) => Ok(Self::Git(url)),
            _ => Err(DependencySetError::SourceCount {
                name: name.to_owned(),
            }),
        }
    }
}

impl Dependency {
    /// Returns this dependency's source.
    pub fn source(&self, name: &str) -> Result<Source<'_>, DependencySetError> {
        Source::of(name, self.dir.as_deref(), self.git.as_deref())
    }
}

/// A parsed `bsmr.toml`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectManifest {
    /// This project's version. Required only when another project depends on it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<semver::Version>,
    /// Dependencies by name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub deps: BTreeMap<String, Dependency>,
}

impl ProjectManifest {
    /// Parses and validates `text`, naming `path` in any error.
    pub fn parse(text: &str, path: &str) -> Result<Self, DependencySetError> {
        let manifest: Self =
            toml::from_str(text).map_err(|err| DependencySetError::InvalidManifest {
                path: path.to_owned(),
                message: err.to_string(),
            })?;
        for (name, dependency) in &manifest.deps {
            validate_dependency_name(name)?;
            dependency.source(name)?;
        }
        Ok(manifest)
    }

    /// Reads `path`, or returns `None` when the file does not exist.
    pub fn read_if_present(path: &Path) -> Result<Option<Self>, DependencySetError> {
        match fs::read_to_string(path) {
            Ok(text) => Self::parse(&text, &path.display().to_string()).map(Some),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
            Err(err) => Err(DependencySetError::Io {
                operation: "read",
                path: path.display().to_string(),
                message: err.to_string(),
            }),
        }
    }

    /// Returns the formatting-independent `sha256:` identity of this manifest.
    pub fn sha256_digest(&self) -> Result<String, DependencySetError> {
        let body = serde_json::to_vec(self).map_err(|err| DependencySetError::InvalidManifest {
            path: super::PROJECT_MANIFEST_FILE.to_owned(),
            message: err.to_string(),
        })?;
        Ok(domain_digest(PROJECT_MANIFEST_FORMAT, &body))
    }
}
