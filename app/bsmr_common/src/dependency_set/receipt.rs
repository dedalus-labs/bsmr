//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Generates and verifies immutable receipts.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::Path;

use serde::Deserialize;
use serde::Serialize;

use super::Component;
use super::ContractWindow;
use super::DependencyLock;
use super::DependencySetError;
use super::LockedContract;
use super::LockedDependency;
use super::RECEIPT_FORMAT;
use super::RECEIPT_FORMAT_NAME;
use super::Resolution;
use super::domain_digest;
use super::validate_git_object;
use super::validate_sha256_digest;
use super::verify_contracts;

/// Outcome of a build or test action recorded in a receipt.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ActionOutcome {
    /// Required action succeeded.
    Passed,
    /// Required action failed.
    Failed,
}

/// One produced artifact attested by a receipt.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReceiptArtifact {
    /// Logical target or service name (for example `api` or `//svc-a:image`).
    pub target: String,
    /// Optional component name declared under `[components]` in `bsmr.toml`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component: Option<String>,
    /// Content digest (`sha256:<64hex>`).
    pub digest: String,
    /// Optional immutable OCI image reference (`repo@sha256:<64hex>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// Optional immutable task-definition ARN or runtime descriptor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_definition: Option<String>,
    /// Optional build action digest that produced this artifact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_digest: Option<String>,
    /// Interface windows this artifact provides (`<interface> -> {min, max, ratchet?}`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provides: BTreeMap<String, ContractWindow>,
    /// Interface versions this artifact requires (`<interface> -> <u32>`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub requires: BTreeMap<String, u32>,
}

impl ReceiptArtifact {
    /// Returns the component name used in contract verification diagnostics.
    #[must_use]
    pub fn contract_name(&self) -> &str {
        self.component.as_deref().unwrap_or(&self.target)
    }
}

/// One required build or test action recorded in a receipt.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ActionEvidence {
    /// Logical action or test suite name.
    pub name: String,
    /// Action digest (`sha256:<64hex>`).
    pub digest: String,
    /// Observed execution result.
    pub outcome: ActionOutcome,
}

/// Provenance identifying the exact build execution that certified a release.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BuilderProvenance {
    /// Builder principal or runner identity.
    pub identity: String,
    /// Workflow name or identifier.
    pub workflow: String,
    /// Execution run attempt (1-based).
    pub run_attempt: u64,
    /// Source Git commit SHA (40 lowercase hex).
    pub source_commit: String,
    /// Optional link to the build execution log.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_url: Option<String>,
}

/// Immutable receipt binding a project manifest, its exact lock, and produced artifacts.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    /// Document type identifier (`bsmr.receipt`).
    pub format: String,
    /// Identity of the project's `bsmr.toml`.
    pub manifest_digest: String,
    /// Canonical `bsmr.dependency-lock.v1` SHA-256 digest.
    pub dependency_lock_digest: String,
    /// SHA-256 digest of the canonical `bsmr.lock` TOML document bytes.
    pub lock_object_digest: String,
    /// Exact dependency commits, all fetched from Git.
    pub deps: Vec<LockedDependency>,
    /// Locked ratcheted durable-state contract windows from `bsmr.lock`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contracts: Vec<LockedContract>,
    /// Produced artifacts sorted canonically by `target`.
    pub artifacts: Vec<ReceiptArtifact>,
    /// Required build and test action evidence sorted canonically by `name`.
    #[serde(default)]
    pub actions: Vec<ActionEvidence>,
    /// Builder provenance for the certification run.
    pub builder: BuilderProvenance,
    /// Optional external provenance or attestation references.
    #[serde(default)]
    pub attestations: Vec<String>,
}

impl Receipt {
    /// Creates a receipt from a verified resolution and its build evidence.
    ///
    /// Fails closed if any dependency is a local `dir`, any required action
    /// failed, or any field is invalid.
    pub fn create(
        resolution: &Resolution,
        mut artifacts: Vec<ReceiptArtifact>,
        mut actions: Vec<ActionEvidence>,
        builder: BuilderProvenance,
        attestations: Vec<String>,
    ) -> Result<Self, DependencySetError> {
        for artifact in &mut artifacts {
            attach_component_contracts(artifact, &resolution.components)?;
        }
        artifacts.sort_by(|a, b| a.target.cmp(&b.target));
        actions.sort_by(|a, b| a.name.cmp(&b.name));

        let receipt = Self {
            format: RECEIPT_FORMAT_NAME.to_owned(),
            manifest_digest: resolution.manifest_digest.clone(),
            dependency_lock_digest: resolution.lock_digest.clone(),
            lock_object_digest: resolution.lock.file_digest()?,
            deps: resolution.lock.deps.clone(),
            contracts: resolution.lock.contracts.clone(),
            artifacts,
            actions,
            builder,
            attestations,
        };
        receipt.validate()?;
        Ok(receipt)
    }

    /// Parses and validates a receipt from JSON text.
    pub fn from_json_str(text: &str) -> Result<Self, DependencySetError> {
        let receipt: Self = serde_json::from_str(text)
            .map_err(|err| DependencySetError::InvalidReceipt(err.to_string()))?;
        receipt.validate()?;
        Ok(receipt)
    }

    /// Reads, parses, and validates a receipt from disk.
    pub fn from_path(path: &Path) -> Result<Self, DependencySetError> {
        let text = fs::read_to_string(path).map_err(|err| DependencySetError::Io {
            operation: "read receipt",
            path: path.display().to_string(),
            message: err.to_string(),
        })?;
        Self::from_json_str(&text)
    }

    /// Validates receipt format, digests, component cleanliness, artifacts, actions, and builder provenance.
    pub fn validate(&self) -> Result<(), DependencySetError> {
        if self.format != RECEIPT_FORMAT_NAME {
            return Err(DependencySetError::InvalidReceipt(format!(
                "The receipt format `{}` is not supported. bsmr reads only `{RECEIPT_FORMAT_NAME}`.",
                self.format
            )));
        }
        validate_sha256_digest("manifest_digest", &self.manifest_digest)?;
        validate_sha256_digest("dependency_lock_digest", &self.dependency_lock_digest)?;
        validate_sha256_digest("lock_object_digest", &self.lock_object_digest)?;

        let local: Vec<&str> = self
            .deps
            .iter()
            .filter(|dep| matches!(dep, LockedDependency::Dir { .. }))
            .map(LockedDependency::name)
            .collect();
        if !local.is_empty() {
            return Err(DependencySetError::LocalDependency {
                dependencies: local.join(", "),
            });
        }
        let lock = DependencyLock::with_contracts(self.deps.clone(), self.contracts.clone())?;
        if lock.deps != self.deps {
            return Err(DependencySetError::InvalidReceipt(
                "deps must be sorted by name".to_owned(),
            ));
        }
        if lock.contracts != self.contracts {
            return Err(DependencySetError::InvalidReceipt(
                "contracts must be sorted by component and interface".to_owned(),
            ));
        }
        let actual_lock_digest = lock.sha256_digest()?;
        if actual_lock_digest != self.dependency_lock_digest {
            return Err(DependencySetError::InvalidReceipt(format!(
                "deps hash `{actual_lock_digest}` does not match dependency_lock_digest `{}`",
                self.dependency_lock_digest
            )));
        }
        let actual_lock_obj = lock.file_digest()?;
        if actual_lock_obj != self.lock_object_digest {
            return Err(DependencySetError::InvalidReceipt(format!(
                "canonical lock file hash `{actual_lock_obj}` does not match lock_object_digest `{}`",
                self.lock_object_digest
            )));
        }

        if self.artifacts.is_empty() {
            return Err(DependencySetError::InvalidReceipt(
                "receipt must attest at least one produced artifact".to_owned(),
            ));
        }
        let mut seen_targets = BTreeSet::new();
        for artifact in &self.artifacts {
            if artifact.target.trim().is_empty() {
                return Err(DependencySetError::InvalidReceipt(
                    "artifact target must not be empty".to_owned(),
                ));
            }
            if !seen_targets.insert(artifact.target.as_str()) {
                return Err(DependencySetError::InvalidReceipt(format!(
                    "duplicate artifact target `{}`",
                    artifact.target
                )));
            }
            validate_sha256_digest("artifact.digest", &artifact.digest)?;
            if let Some(image) = &artifact.image {
                let expected_suffix = format!("@{}", artifact.digest);
                if !image.ends_with(&expected_suffix) || image.len() <= expected_suffix.len() {
                    return Err(DependencySetError::InvalidReceipt(format!(
                        "artifact `{}` image `{image}` must end with `{expected_suffix}`",
                        artifact.target
                    )));
                }
            }
            if let Some(component) = &artifact.component
                && component.trim().is_empty()
            {
                return Err(DependencySetError::InvalidReceipt(format!(
                    "artifact `{}` component must not be empty",
                    artifact.target
                )));
            }
            if let Some(action_digest) = &artifact.action_digest {
                validate_sha256_digest("artifact.action_digest", action_digest)?;
            }
        }
        verify_contracts(self.artifacts.iter().map(|artifact| {
            (
                artifact.contract_name(),
                &artifact.provides,
                &artifact.requires,
            )
        }))?;

        for action in &self.actions {
            if action.name.trim().is_empty() {
                return Err(DependencySetError::InvalidReceipt(
                    "action evidence name must not be empty".to_owned(),
                ));
            }
            validate_sha256_digest("action.digest", &action.digest)?;
            if action.outcome != ActionOutcome::Passed {
                return Err(DependencySetError::InvalidReceipt(format!(
                    "required action `{}` did not pass",
                    action.name
                )));
            }
        }

        if self.builder.identity.trim().is_empty() {
            return Err(DependencySetError::InvalidReceipt(
                "builder.identity must not be empty".to_owned(),
            ));
        }
        if self.builder.workflow.trim().is_empty() {
            return Err(DependencySetError::InvalidReceipt(
                "builder.workflow must not be empty".to_owned(),
            ));
        }
        if self.builder.run_attempt == 0 {
            return Err(DependencySetError::InvalidReceipt(
                "builder.run_attempt must be >= 1".to_owned(),
            ));
        }
        validate_git_object(&self.builder.source_commit)?;

        for attestation in &self.attestations {
            if attestation.trim().is_empty() {
                return Err(DependencySetError::InvalidReceipt(
                    "attestation reference must not be empty".to_owned(),
                ));
            }
        }

        Ok(())
    }

    /// Verifies this receipt against optional expected manifest and lock digests.
    pub fn verify(
        &self,
        expected_manifest: Option<&str>,
        expected_dependency_lock: Option<&str>,
    ) -> Result<(), DependencySetError> {
        self.validate()?;
        if let Some(expected) = expected_manifest
            && self.manifest_digest != expected
        {
            return Err(DependencySetError::InvalidReceipt(format!(
                "receipt manifest_digest `{}` does not match expected `{expected}`",
                self.manifest_digest
            )));
        }
        if let Some(expected) = expected_dependency_lock
            && self.dependency_lock_digest != expected
        {
            return Err(DependencySetError::InvalidReceipt(format!(
                "receipt dependency_lock_digest `{}` does not match expected `{expected}`",
                self.dependency_lock_digest
            )));
        }
        Ok(())
    }

    /// Serializes this receipt as deterministic pretty JSON with a trailing newline.
    pub fn to_canonical_json(&self) -> Result<String, DependencySetError> {
        self.validate()?;
        let mut json = serde_json::to_string_pretty(self)
            .map_err(|err| DependencySetError::InvalidReceipt(err.to_string()))?;
        json.push('\n');
        Ok(json)
    }

    /// Returns the formatting-independent `sha256:` identity of this receipt.
    pub fn sha256_digest(&self) -> Result<String, DependencySetError> {
        self.validate()?;
        let body = serde_json::to_vec(self)
            .map_err(|err| DependencySetError::InvalidReceipt(err.to_string()))?;
        Ok(domain_digest(RECEIPT_FORMAT, &body))
    }

    /// Publishes receipt JSON bytes once without ever overwriting an existing file.
    pub fn write_noclobber(&self, path: &Path) -> Result<(), DependencySetError> {
        let json = self.to_canonical_json()?;
        let parent = path.parent().ok_or_else(|| DependencySetError::Io {
            operation: "resolve parent directory",
            path: path.display().to_string(),
            message: "receipt path must have a parent directory".to_owned(),
        })?;
        let mut temporary =
            tempfile::NamedTempFile::new_in(parent).map_err(|err| DependencySetError::Io {
                operation: "create temporary receipt",
                path: path.display().to_string(),
                message: err.to_string(),
            })?;
        temporary
            .write_all(json.as_bytes())
            .map_err(|err| DependencySetError::Io {
                operation: "write temporary receipt",
                path: path.display().to_string(),
                message: err.to_string(),
            })?;
        temporary
            .as_file()
            .sync_all()
            .map_err(|err| DependencySetError::Io {
                operation: "sync temporary receipt",
                path: path.display().to_string(),
                message: err.to_string(),
            })?;
        temporary
            .persist_noclobber(path)
            .map_err(|err| DependencySetError::Io {
                operation: "retain immutable receipt",
                path: path.display().to_string(),
                message: err.to_string(),
            })?;
        Ok(())
    }
}

/// Binds an artifact to its matching `[components]` entry in `bsmr.toml`, if any.
fn attach_component_contracts(
    artifact: &mut ReceiptArtifact,
    components: &BTreeMap<String, Component>,
) -> Result<(), DependencySetError> {
    let matched = if let Some(name) = artifact.component.as_deref() {
        components.get(name).map(|component| (name, component))
    } else if let Some(component) = components.get(artifact.target.as_str()) {
        Some((artifact.target.as_str(), component))
    } else {
        components
            .iter()
            .find(|(_, component)| component.target.as_deref() == Some(artifact.target.as_str()))
            .map(|(name, component)| (name.as_str(), component))
    };
    let Some((name, component)) = matched else {
        return Ok(());
    };
    if artifact.provides.is_empty() {
        artifact.provides = component.provides.clone();
    } else if artifact.provides != component.provides {
        return Err(DependencySetError::InvalidReceipt(format!(
            "artifact `{}` provides does not match component `{name}` in `bsmr.toml`",
            artifact.target
        )));
    }
    if artifact.requires.is_empty() {
        artifact.requires = component.requires.clone();
    } else if artifact.requires != component.requires {
        return Err(DependencySetError::InvalidReceipt(format!(
            "artifact `{}` requires does not match component `{name}` in `bsmr.toml`",
            artifact.target
        )));
    }
    match (&artifact.task_definition, &component.task_definition) {
        (None, Some(td)) => artifact.task_definition = Some(td.clone()),
        (Some(existing), Some(expected)) if existing != expected => {
            return Err(DependencySetError::InvalidReceipt(format!(
                "artifact `{}` task_definition `{existing}` does not match component `{name}` \
                 task_definition `{expected}` in `bsmr.toml`",
                artifact.target
            )));
        }
        _ => {}
    }
    Ok(())
}
