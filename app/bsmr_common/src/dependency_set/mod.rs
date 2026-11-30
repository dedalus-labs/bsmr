//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Defines the project manifest, its exact lock, release receipts, and their errors.

//! Cross-repository dependencies declared as one source and a version requirement.
//!
//! A project's `bsmr.toml` names each dependency's source, a Git URL whose
//! tags are its versions or a local checkout directory, and the semver versions
//! it accepts. `bsmr deps update` picks the newest matching tag of each Git
//! source, reads each directory's own `bsmr.toml`, and writes the exact commit
//! and tree of every dependency to `bsmr.lock`. Builds verify that lock before
//! analysis, fetch a locked commit that is missing from the cache, and never
//! choose a newer version. A release receipt certifies one verified lock and
//! the artifacts built from it.

mod git;
mod lock;
mod manifest;
mod receipt;
mod resolve;

use sha2::Digest;
use sha2::Sha256;

pub use self::lock::DependencyLock;
pub use self::lock::LockedDependency;
pub use self::manifest::Dependency;
pub use self::manifest::ProjectManifest;
pub use self::manifest::Source;
pub use self::receipt::ActionEvidence;
pub use self::receipt::ActionOutcome;
pub use self::receipt::BuilderProvenance;
pub use self::receipt::ReceiptArtifact;
pub use self::receipt::ReleaseReceipt;
pub use self::resolve::Resolution;
pub use self::resolve::resolve;
pub use self::resolve::verify;
pub use self::resolve::verify_project_before_build;
use crate::cas_digest::RawDigest;

/// Project manifest filename at a repository root and at every dependency's directory.
pub const PROJECT_MANIFEST_FILE: &str = "bsmr.toml";

/// Lockfile filename at a repository root.
pub const DEPENDENCY_LOCK_FILE: &str = "bsmr.lock";

/// Supported schema version for locks and receipts.
pub const SCHEMA_VERSION: u32 = 1;

/// Domain prefix for canonical project manifest bytes.
const PROJECT_MANIFEST_FORMAT: &[u8] = b"bsmr.project.v1\0";

/// Domain prefix for canonical dependency lock bytes.
const DEPENDENCY_LOCK_FORMAT: &[u8] = b"bsmr.dependency-lock.v1\0";

/// Domain prefix for canonical release receipt bytes.
const RELEASE_RECEIPT_FORMAT: &[u8] = b"bsmr.release-receipt.v1\0";

/// Typed errors raised while reading, resolving, verifying, or certifying dependencies.
#[derive(Debug, bsmr_error::Error)]
#[bsmr(tag = Input)]
pub enum DependencySetError {
    /// Failed to read or write a dependency file.
    #[error("{operation} `{path}`: {message}")]
    Io {
        operation: &'static str,
        path: String,
        message: String,
    },

    /// A `bsmr.toml` failed schema or field validation.
    #[error("invalid `{path}`: {message}")]
    InvalidManifest { path: String, message: String },

    /// A dependency lock failed schema or field validation.
    #[error("invalid dependency lock: {0}")]
    InvalidLock(String),

    /// A release receipt failed schema, policy, or digest validation.
    #[error("invalid release receipt: {0}")]
    InvalidReceipt(String),

    /// A dependency name failed canonical identifier validation.
    #[error("invalid dependency name `{name}`: {reason}")]
    InvalidDependencyName { name: String, reason: String },

    /// A Git object ID was not 40 lowercase hexadecimal characters.
    #[error("invalid Git object `{id}`: expected 40 lowercase hexadecimal characters")]
    InvalidGitObject { id: String },

    /// A SHA-256 content digest field failed format validation.
    #[error("invalid {field} digest `{value}`: {reason}")]
    InvalidSha256Digest {
        field: &'static str,
        value: String,
        reason: String,
    },

    /// A dependency's directory does not hold a `bsmr.toml` that declares a version.
    #[error("dependency `{name}` at `{dir}` declares no `version` in its `bsmr.toml`")]
    MissingVersion { name: String, dir: String },

    /// A dependency's declared version does not satisfy a requirement on it.
    #[error(
        "dependency `{name}` at `{dir}` is version {found}, but `{required_by}` requires {requirement}"
    )]
    IncompatibleVersion {
        name: String,
        dir: String,
        found: String,
        requirement: String,
        required_by: String,
    },

    /// A dependency names both or neither of `dir` and `git`.
    #[error("dependency `{name}` must name exactly one of `dir` or `git`")]
    SourceCount { name: String },

    /// A Git dependency declares a `dir` dependency, which exists only on its author's machine.
    #[error("Git dependency `{parent}` declares `{name}` by `dir`; it must use `git`")]
    DirInsideGit { name: String, parent: String },

    /// Two manifests name one dependency with different sources.
    #[error(
        "dependency `{name}` points at `{first}` in `{first_by}` and at `{second}` in `{second_by}`"
    )]
    ConflictingSource {
        name: String,
        first: String,
        first_by: String,
        second: String,
        second_by: String,
    },

    /// A later requirement rejects the version an earlier one already chose.
    #[error(
        "dependency `{name}` resolved to {version} for `{chosen_by}`, but `{required_by}` requires {requirement}"
    )]
    ConflictingRequirements {
        name: String,
        version: String,
        chosen_by: String,
        requirement: String,
        required_by: String,
    },

    /// A Git URL that git would read as an option.
    #[error("dependency `{name}` has a `git` URL starting with `-`")]
    OptionLikeUrl { name: String },

    /// No tag of a Git dependency is a version that satisfies its requirement.
    #[error("no tag of `{url}` satisfies `{name}` requirement {requirement}")]
    NoMatchingTag {
        name: String,
        url: String,
        requirement: String,
    },

    /// A fetched commit's tree differs from the tree `bsmr.lock` recorded.
    #[error(
        "dependency `{name}` commit {revision} has tree {actual}, but `bsmr.lock` records \
         {expected}; run `bsmr deps update` to lock the current tree, or delete `{cache}` to fetch again"
    )]
    TreeMismatch {
        name: String,
        revision: String,
        expected: String,
        actual: String,
        cache: String,
    },

    /// A locked tag now names a different commit than `bsmr.lock` recorded.
    #[error(
        "tag `{tag}` of dependency `{name}` names commit {actual}, but `bsmr.lock` records \
         {expected}; run `bsmr deps update` if the tag moved on purpose, or delete `{cache}` to fetch again"
    )]
    TagMoved {
        name: String,
        tag: String,
        expected: String,
        actual: String,
        cache: String,
    },

    /// Git could not report a dependency's revision or status.
    #[error("`git {args}` failed in `{dir}`: {message}")]
    Git {
        args: String,
        dir: String,
        message: String,
    },

    /// `bsmr.toml` declares dependencies but `bsmr.lock` is missing.
    #[error("`{lock_path}` is missing; run `bsmr deps update`")]
    MissingLockfile { lock_path: String },

    /// `bsmr.lock` no longer matches the dependencies on disk.
    #[error("`bsmr.lock` is stale: {reason}; run `bsmr deps update`")]
    StaleLock { reason: String },

    /// Certification needs every dependency fetched from Git, never a local directory.
    #[error(
        "cannot certify a release that builds against local `dir` dependencies: {dependencies}"
    )]
    LocalDependency { dependencies: String },
}

/// Validates a dependency name: lowercase ASCII letters, digits, `-` and `_`.
pub fn validate_dependency_name(name: &str) -> Result<(), DependencySetError> {
    let allowed = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_';
    let starts_well = name
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    if starts_well && name.bytes().all(allowed) {
        return Ok(());
    }
    Err(DependencySetError::InvalidDependencyName {
        name: name.to_owned(),
        reason: "must start with a lowercase ASCII letter or digit and contain only \
                 lowercase ASCII letters, digits, `-`, and `_`"
            .to_owned(),
    })
}

/// Validates a full 40-character lowercase hexadecimal Git object ID.
pub fn validate_git_object(id: &str) -> Result<(), DependencySetError> {
    let valid = RawDigest::parse_sha1(id.as_bytes()).is_ok_and(|parsed| parsed.to_string() == id);
    if !valid {
        return Err(DependencySetError::InvalidGitObject { id: id.to_owned() });
    }
    Ok(())
}

/// Validates a `sha256:<64 lowercase hex>` content digest.
pub fn validate_sha256_digest(field: &'static str, value: &str) -> Result<(), DependencySetError> {
    let Some(hex_part) = value.strip_prefix("sha256:") else {
        return Err(DependencySetError::InvalidSha256Digest {
            field,
            value: value.to_owned(),
            reason: "must start with `sha256:`".to_owned(),
        });
    };
    let valid = RawDigest::parse_sha256(hex_part.as_bytes())
        .is_ok_and(|parsed| parsed.to_string() == hex_part);
    if !valid {
        return Err(DependencySetError::InvalidSha256Digest {
            field,
            value: value.to_owned(),
            reason: "must carry 64 lowercase hexadecimal characters after `sha256:`".to_owned(),
        });
    }
    Ok(())
}

/// Computes `sha256:<64 lowercase hex>` over a domain prefix followed by `body`.
fn domain_digest(format: &[u8], body: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(format);
    hasher.update(body);
    format!("sha256:{}", RawDigest::Sha256(hasher.finalize().into()))
}

/// Computes `sha256:<64 lowercase hex>` over `bytes`.
#[must_use]
pub fn sha256_prefixed(bytes: &[u8]) -> String {
    format!("sha256:{}", RawDigest::Sha256(Sha256::digest(bytes).into()))
}
