//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Defines the project manifest, its exact lock, receipts, and their errors.

//! Dependencies declared as one source and a version, pinned in one lock.
//!
//! A project's `bsmr.toml` names each dependency's source and the versions it
//! accepts: a Git URL or an OCI repository whose tags are versions, a local
//! checkout directory, a managed service that runs one exact version, or a
//! third-party release binary pinned to one exact version. `bsmr deps update`
//! picks the newest matching tag of each Git and image source, resolves every
//! supported host archive of each release, reads each directory's own
//! `bsmr.toml`, and writes every exact pin to `bsmr.lock`. Builds verify that
//! lock before analysis, fetch a locked Git commit or execution-host release
//! archive that is missing from the cache, fail closed on digest mismatch,
//! never contact a registry, and never choose a newer version. Other tools read
//! pins with `bsmr deps show`. A receipt certifies one verified lock
//! and the artifacts built from it.

mod contracts;
mod git;
mod kinds;
mod lock;
mod manifest;
mod oci;
mod receipt;
mod release;
mod resolve;

use sha2::Digest;
use sha2::Sha256;

pub use self::contracts::ContractWindow;
pub use self::contracts::ratcheted_contracts;
pub use self::contracts::validate_component_contracts;
pub use self::contracts::validate_interface_name;
pub use self::contracts::verify_contracts;
pub use self::contracts::verify_ratchets;
pub use self::git::clean_head_commit;
pub use self::lock::DependencyLock;
pub use self::lock::LockedContract;
pub use self::lock::LockedDependency;
pub use self::lock::ReleaseArchive;
pub use self::manifest::Component;
pub use self::manifest::Dependency;
pub use self::manifest::ProjectManifest;
pub use self::manifest::Source;
pub use self::receipt::BuilderProvenance;
pub use self::receipt::Receipt;
pub use self::receipt::ReceiptArtifact;
pub use self::resolve::RatchetBaseline;
pub use self::resolve::Resolution;
pub use self::resolve::resolve;
pub use self::resolve::verify;
pub use self::resolve::verify_against;
pub use self::resolve::verify_for_receipt;
pub use self::resolve::verify_project_before_build;
use crate::cas_digest::RawDigest;

/// Project manifest filename at a repository root and at every dependency's directory.
pub const PROJECT_MANIFEST_FILE: &str = "bsmr.toml";

/// Lockfile filename at a repository root.
pub const DEPENDENCY_LOCK_FILE: &str = "bsmr.lock";

/// Supported schema version for dependency locks.
pub const SCHEMA_VERSION: u32 = 1;

/// Document type identifier for receipts.
pub const RECEIPT_FORMAT_NAME: &str = "bsmr.receipt";

/// Domain prefix for canonical project manifest bytes.
const PROJECT_MANIFEST_FORMAT: &[u8] = b"bsmr.project.v1\0";

/// Domain prefix for canonical dependency lock bytes.
const DEPENDENCY_LOCK_FORMAT: &[u8] = b"bsmr.dependency-lock.v1\0";

/// Domain prefix for canonical receipt bytes.
const RECEIPT_FORMAT: &[u8] = b"bsmr.receipt\0";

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

    /// A receipt failed schema, policy, or digest validation.
    #[error("invalid receipt: {0}")]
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

    /// A dependency names no source or more than one.
    #[error(
        "dependency `{name}` must name exactly one of `dir`, `git`, `image`, `managed` or `release`"
    )]
    SourceCount { name: String },

    /// A `version` that is not a semver requirement.
    #[error(
        "dependency `{name}` has version requirement `{version}`, which is not semver: {message}"
    )]
    InvalidRequirement {
        name: String,
        version: String,
        message: String,
    },

    /// A managed dependency names a range instead of the one version the service runs.
    #[error(
        "managed dependency `{name}` has version `{version}`; a managed version is one exact \
         version the service accepts, such as `9.1`"
    )]
    InexactManagedVersion { name: String, version: String },

    /// A release dependency names a range or invalid version instead of one exact semver version.
    #[error(
        "release dependency `{name}` has version `{version}`; a release version must be one exact \
         semver version, such as `1.15.8`"
    )]
    InexactReleaseVersion { name: String, version: String },

    /// An `image` that does not start with its registry host.
    #[error("image dependency `{name}` names `{image}`; {reason}")]
    InvalidImage {
        name: String,
        image: String,
        reason: String,
    },

    /// A `release` source that is not `<owner>/<repo>` or `<host>/<owner>/<repo>`.
    #[error("release dependency `{name}` names `{release}`; {reason}")]
    InvalidRelease {
        name: String,
        release: String,
        reason: String,
    },

    /// A registry request failed or answered outside the distribution API.
    #[error("registry request for `{repository}` failed: {message}")]
    Registry { repository: String, message: String },

    /// A release API or archive download failed.
    #[error("release request for `{release}` failed: {message}")]
    Release { release: String, message: String },

    /// A downloaded or cached release archive did not match `bsmr.lock`.
    #[error(
        "release `{name}` archive `{url}` failed verification: expected {expected_sha256} \
         ({expected_size} bytes), got {actual_sha256} ({actual_size} bytes); run `bsmr deps update` \
         if the upstream release changed intentionally"
    )]
    ArchiveMismatch {
        name: String,
        url: String,
        expected_sha256: String,
        actual_sha256: String,
        expected_size: u64,
        actual_size: u64,
    },

    /// The execution host is not one of the supported release platforms.
    #[error(
        "execution host `{os}/{arch}` is not supported for release pins; supported hosts are \
         darwin/amd64, darwin/arm64, linux/amd64, linux/arm64"
    )]
    UnsupportedHost { os: String, arch: String },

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

    /// No tag of a Git or image dependency is a version that satisfies its requirement.
    #[error("no tag of `{location}` satisfies `{name}` requirement {requirement}")]
    NoMatchingTag {
        name: String,
        location: String,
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

    /// `bsmr deps show` was asked for a name `bsmr.lock` does not contain.
    #[error("`bsmr.lock` has no dependency `{0}`")]
    UnknownDependency(String),

    /// Certification needs every dependency fetched from Git, never a local directory.
    #[error(
        "cannot certify a release that builds against local `dir` dependencies: {dependencies}"
    )]
    LocalDependency { dependencies: String },

    /// Certification needs a clean working tree so `source_commit` matches the built sources.
    #[error(
        "cannot emit a receipt from dirty working tree `{dir}`; \
         commit or discard uncommitted changes first"
    )]
    DirtyWorkingTree { dir: String },

    /// An interface contract name failed canonical dot-separated identifier validation.
    #[error("invalid interface name `{name}`: {reason}")]
    InvalidInterfaceName { name: String, reason: String },

    /// A component's provided contract window has `min > max`.
    #[error(
        "component `{component}` provides invalid window for interface `{interface}`: \
         `min` ({min}) must not exceed `max` ({max})"
    )]
    InvalidContractWindow {
        component: String,
        interface: String,
        min: u32,
        max: u32,
    },

    /// A component requires an interface that it also provides.
    #[error("component `{component}` cannot both provide and require interface `{interface}`")]
    SelfContractRequirement {
        component: String,
        interface: String,
    },

    /// Two components in the same release provide the same interface.
    #[error("interface `{interface}` is provided by both `{first}` and `{second}`")]
    DuplicateContractProvider {
        interface: String,
        first: String,
        second: String,
    },

    /// A component requires an interface that no component in the release provides.
    #[error(
        "component `{requirer}` requires interface `{interface}` version {required}, \
         but no component provides `{interface}`"
    )]
    MissingContractProvider {
        requirer: String,
        interface: String,
        required: u32,
    },

    /// A consumer requires an interface version outside the provider's supported window.
    #[error(
        "component `{requirer}` requires interface `{interface}` version {required}, \
         but `{provider}` provides window {window}"
    )]
    IncompatibleContract {
        interface: String,
        provider: String,
        window: ContractWindow,
        requirer: String,
        required: u32,
    },

    /// A durable-state (`ratchet = true`) provider lowered its window or dropped `ratchet = true`.
    #[error(
        "ratcheted contract `{interface}` on component `{component}` cannot move from \
         {previous_min}..={previous_max} to {current}"
    )]
    RatchetRegression {
        component: String,
        interface: String,
        previous_min: u32,
        previous_max: u32,
        current: String,
    },

    /// A component declaration failed field validation.
    #[error("invalid component `{name}`: {reason}")]
    InvalidComponent { name: String, reason: String },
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

/// Returns the version a Git or image tag names. Tags that are not versions are not candidates.
pub(crate) fn tag_version(tag: &str) -> Option<semver::Version> {
    // A leading `v` is the common spelling of a version tag.
    let bare = tag.strip_prefix('v').unwrap_or(tag);
    semver::Version::parse(bare).ok()
}

/// Returns the tag naming the newest version that satisfies `requirement`, with that version.
pub(crate) fn newest_matching_tag<'a>(
    tags: impl IntoIterator<Item = &'a str>,
    requirement: &semver::VersionReq,
) -> Option<(String, semver::Version)> {
    tags.into_iter()
        .filter_map(|tag| tag_version(tag).map(|version| (tag, version)))
        .filter(|(_, version)| requirement.matches(version))
        .max_by(|(_, a), (_, b)| a.cmp(b))
        .map(|(tag, version)| (tag.to_owned(), version))
}

/// Accepts one literal version, such as `9.1` or `8.0.mysql_aurora.3.05.2`, and no range.
pub fn validate_managed_version(name: &str, version: &str) -> Result<(), DependencySetError> {
    let literal = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'+');
    let starts_with_digit = version.bytes().next().is_some_and(|b| b.is_ascii_digit());
    if starts_with_digit && version.bytes().all(literal) {
        return Ok(());
    }
    Err(DependencySetError::InexactManagedVersion {
        name: name.to_owned(),
        version: version.to_owned(),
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
