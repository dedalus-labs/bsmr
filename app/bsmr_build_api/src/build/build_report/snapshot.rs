//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

//! Captures successful file artifacts without changing compiler or cache inputs.

use std::collections::BTreeMap;
use std::io::Write;

use bsmr_artifact::artifact::artifact_dump::ArtifactInfo;
use bsmr_artifact::artifact::artifact_dump::FileInfo;
use bsmr_common::cas_digest::CasDigest;
use bsmr_common::cas_digest::DigestAlgorithm;
use bsmr_common::cas_digest::RawDigest;
use bsmr_common::dependency_set::PROJECT_MANIFEST_FILE;
use bsmr_common::dependency_set::ProjectManifest;
use bsmr_common::file_ops::metadata::FileDigestKind;
use bsmr_core::fs::project::ProjectRoot;
use bsmr_core::fs::project_rel_path::ProjectRelativePath;
use serde::Serialize;

use super::BuildOutcome;
use super::BuildReport;
use super::EntryLabel;

/// An experimental output snapshot, not a certification or a `bsmr.lock`.
#[derive(Serialize)]
struct DependencyLock {
    schema: &'static str,
    digest_algorithm: &'static str,
    dependency_set: String,
    project: ProjectManifest,
    targets: BTreeMap<String, BTreeMap<String, BTreeMap<String, LockedArtifact>>>,
}

/// File identity and an available command digest. Inline copies have no command digest.
#[derive(Serialize)]
struct LockedArtifact {
    #[serde(flatten)]
    file: FileInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    action: Option<String>,
}

/// Reject declarations whose semantics this prototype cannot fulfill.
fn manifest(text: &str) -> bsmr_error::Result<ProjectManifest> {
    let value = ProjectManifest::parse(text, PROJECT_MANIFEST_FILE)?;
    if !value.deps.is_empty() {
        return Err(bsmr_error::bsmr_error!(
            bsmr_error::ErrorTag::Input,
            "snapshot does not yet verify external dependencies"
        ));
    }
    Ok(value)
}

/// Convert the collector's typed results, never paths reread from mutable output files.
fn capture(report: &BuildReport, project: ProjectManifest) -> bsmr_error::Result<DependencyLock> {
    if !report.success || report.results.is_empty() {
        return Err(bsmr_error::bsmr_error!(
            bsmr_error::ErrorTag::Input,
            "snapshot requires successful, nonempty build results"
        ));
    }
    let mut rules = b"bsmr.dependency-set.experimental.v0\0".to_vec();
    rules.extend(serde_json::to_vec(&project)?);
    let dependency_set = format!(
        "sha256:{}",
        CasDigest::<FileDigestKind>::from_content_for_algorithm(&rules, DigestAlgorithm::Sha256)
    );
    let mut targets = BTreeMap::new();
    for (label, entry) in &report.results {
        let EntryLabel::Target(label) = label else {
            return Err(bsmr_error::bsmr_error!(
                bsmr_error::ErrorTag::Input,
                "snapshot requires build targets"
            ));
        };
        if !entry.errors.is_empty() || entry.configured.is_empty() {
            return Err(bsmr_error::bsmr_error!(
                bsmr_error::ErrorTag::Input,
                "snapshot contains failed or skipped target {}",
                label
            ));
        }
        let mut configurations = BTreeMap::new();
        for (configuration, result) in &entry.configured {
            if !matches!(result.inner.success, BuildOutcome::SUCCESS)
                || !result.errors.is_empty()
                || result.artifact_info_by_path.is_empty()
            {
                return Err(bsmr_error::bsmr_error!(
                    bsmr_error::ErrorTag::Input,
                    "snapshot requires successful file outputs for {}",
                    label
                ));
            }
            let mut artifacts = BTreeMap::new();
            for (path, info) in &result.artifact_info_by_path {
                let ArtifactInfo::File(file) = info else {
                    return Err(bsmr_error::bsmr_error!(
                        bsmr_error::ErrorTag::Input,
                        "snapshot only supports files: {}",
                        path
                    ));
                };
                if !matches!(file.digest.raw_digest(), RawDigest::Sha256(_)) {
                    return Err(bsmr_error::bsmr_error!(
                        bsmr_error::ErrorTag::Input,
                        "snapshot requires SHA-256 artifacts"
                    ));
                }
                let action = result.artifact_action_digests.get(path).cloned();
                artifacts.insert(
                    path.to_string(),
                    LockedArtifact {
                        file: file.clone(),
                        action,
                    },
                );
            }
            configurations.insert(configuration.to_string(), artifacts);
        }
        targets.insert(label.to_string(), configurations);
    }
    // TODO(builder): bind reviewed source trees and exact external locks.
    // TODO(cache, #221): prove identical snapshots after remote action-cache restoration.
    // TODO(publisher): retain artifact closures durably with separate CI receipts.
    Ok(DependencyLock {
        schema: "bsmr.dependency-lock.experimental.v0",
        digest_algorithm: "sha256",
        dependency_set,
        project,
        targets,
    })
}

/// Publish complete bytes once. Existing snapshots, including older successes, are never replaced.
pub(super) fn write(
    report: &BuildReport,
    root: &ProjectRoot,
    cwd: &ProjectRelativePath,
    filename: &str,
) -> bsmr_error::Result<()> {
    let directory = root.resolve(cwd);
    let declaration = std::fs::read_to_string(directory.as_path().join(PROJECT_MANIFEST_FILE))
        .map_err(|e| {
            bsmr_error::bsmr_error!(
                bsmr_error::ErrorTag::Input,
                "read {}: {}",
                PROJECT_MANIFEST_FILE,
                e
            )
        })?;
    let lock = capture(report, manifest(&declaration)?)?;
    let bytes = toml::to_string_pretty(&lock)
        .map_err(|e| {
            bsmr_error::bsmr_error!(bsmr_error::ErrorTag::Input, "encode snapshot: {}", e)
        })?
        .into_bytes();
    let path = directory.as_path().join(filename);
    let parent = path.parent().ok_or_else(|| {
        bsmr_error::bsmr_error!(
            bsmr_error::ErrorTag::Input,
            "snapshot needs a parent directory"
        )
    })?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent).map_err(|e| {
        bsmr_error::bsmr_error!(bsmr_error::ErrorTag::Input, "create snapshot: {}", e)
    })?;
    temporary.write_all(&bytes).map_err(|e| {
        bsmr_error::bsmr_error!(bsmr_error::ErrorTag::Input, "write snapshot: {}", e)
    })?;
    temporary.as_file().sync_all().map_err(|e| {
        bsmr_error::bsmr_error!(bsmr_error::ErrorTag::Input, "sync snapshot: {}", e)
    })?;
    temporary.persist_noclobber(&path).map_err(|e| {
        bsmr_error::bsmr_error!(
            bsmr_error::ErrorTag::Input,
            "retain snapshot {}: {}",
            path.display(),
            e
        )
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unimplemented_dependencies_and_unknown_fields() {
        assert!(manifest("version='one'").is_err());
        assert!(manifest("version='1.0.0'\nunknown=true").is_err());
        assert!(
            manifest("version='1.0.0'\n[deps]\nhttp={ dir = '../http', version = '^1' }").is_err()
        );
    }

    #[test]
    fn manifest_identity_ignores_toml_formatting() {
        let a = manifest("version='1.2.0'").unwrap();
        let b = manifest("# same declaration\nversion = \"1.2.0\"   ").unwrap();
        assert_eq!(
            serde_json::to_vec(&a).unwrap(),
            serde_json::to_vec(&b).unwrap()
        );
    }
}
