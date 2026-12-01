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
    /// OCI repository, `<registry>/<path>`, whose tags are the image's versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// Managed service, such as `elasticache/valkey`, that must run `version`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed: Option<String>,
    /// Third-party release binary source, such as `hashicorp/terraform` or `quarylabs/sqruff`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<String>,
    /// A semver requirement, or an exact version for `managed` and `release`.
    pub version: String,
}

/// Where one dependency's source comes from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Source<'a> {
    /// A local checkout directory.
    Dir(&'a str),
    /// A Git URL.
    Git(&'a str),
    /// An OCI repository.
    Image(&'a str),
    /// A managed service.
    Managed(&'a str),
    /// A third-party release binary source.
    Release(&'a str),
}

impl Dependency {
    /// Returns the one non-empty source among `dir`, `git`, `image`, `managed` and `release`.
    pub fn source(&self, name: &str) -> Result<Source<'_>, DependencySetError> {
        let sources = [
            present(&self.dir).map(Source::Dir),
            present(&self.git).map(Source::Git),
            present(&self.image).map(Source::Image),
            present(&self.managed).map(Source::Managed),
            present(&self.release).map(Source::Release),
        ];
        let mut named = sources.into_iter().flatten();
        let (Some(source), None) = (named.next(), named.next()) else {
            return Err(DependencySetError::SourceCount {
                name: name.to_owned(),
            });
        };
        if let Source::Git(url) = source
            && url.starts_with('-')
        {
            return Err(DependencySetError::OptionLikeUrl {
                name: name.to_owned(),
            });
        }
        Ok(source)
    }

    /// Parses `version` as the semver requirement a `git`, `dir` or `image` dependency accepts.
    pub fn requirement(&self, name: &str) -> Result<semver::VersionReq, DependencySetError> {
        semver::VersionReq::parse(&self.version).map_err(|err| {
            DependencySetError::InvalidRequirement {
                name: name.to_owned(),
                version: self.version.clone(),
                message: err.to_string(),
            }
        })
    }

    /// Parses `version` as the exact semver version a `release` dependency pins.
    pub fn exact_version(&self, name: &str) -> Result<semver::Version, DependencySetError> {
        semver::Version::parse(&self.version).map_err(|_| {
            DependencySetError::InexactReleaseVersion {
                name: name.to_owned(),
                version: self.version.clone(),
            }
        })
    }

    /// Validates every field this dependency's source uses.
    fn validate(&self, name: &str) -> Result<(), DependencySetError> {
        match self.source(name)? {
            Source::Managed(_) => super::validate_managed_version(name, &self.version),
            Source::Release(release) => {
                super::release::validate_source(name, release)?;
                self.exact_version(name).map(drop)
            }
            Source::Dir(_) | Source::Git(_) | Source::Image(_) => self.requirement(name).map(drop),
        }
    }
}

/// Returns a source field's value when it is set and not blank.
fn present(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|v| !v.trim().is_empty())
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
            dependency.validate(name)?;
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
