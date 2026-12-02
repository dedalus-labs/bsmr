//===----------------------------------------------------------------------===//
// Upstream-Source: facebook/buck2@1560aca2002865cd73d7cafb22c705cfb640b2bc
// Modifications Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is dual-licensed under either the MIT license found in the
 * LICENSE-MIT file in the root directory of this source tree or the Apache
 * License, Version 2.0 found in the LICENSE-APACHE file in the root directory
 * of this source tree. You may select, at your option, one of the
 * above-listed licenses.
 */

use std::collections::BTreeMap;
use std::fmt::Display;
use std::fmt::Write;
use std::sync::Arc;

use allocative::Allocative;
use bsmr_common::starlark_profiler::StarlarkProfileDataAndStatsDyn;
use bsmr_core::build_file_path::BuildFilePath;
use bsmr_core::bzl::ImportPath;
use bsmr_core::package::PackageLabel;
use bsmr_core::pattern::pattern::PackageSpec;
use bsmr_core::pattern::pattern_type::PatternType;
use bsmr_core::target::label::label::TargetLabel;
use bsmr_core::target::name::TargetName;
use bsmr_core::target::name::TargetNameRef;
use dupe::Dupe;
use gazebo::prelude::*;
use itertools::Itertools;
use pagable::Pagable;

use crate::attrs::coerced_attr::CoercedAttr;
use crate::attrs::inspect_options::AttrInspectOptions;
use crate::nodes::targets_map::TargetsMap;
use crate::nodes::unconfigured::TargetNode;
use crate::nodes::unconfigured::TargetNodeRef;
use crate::super_package::SuperPackage;

/// Heuristic to determine if a target is generated or not, used for UI things.
///
/// FIXME(JakobDegen): This is kind of a hack, we shouldn't really be inspecting
/// attribute we know nothing about. It's also pretty difficult to fix this right now
/// though.
pub fn is_generated_target(node: TargetNodeRef) -> bool {
    if let Some(labels) = node.attr_or_none("labels", AttrInspectOptions::All) {
        if let CoercedAttr::List(labels) = labels.value {
            return labels.iter().any(|label| match label {
                CoercedAttr::String(label) => ***label == *"generated",
                _ => false,
            });
        }
    }
    false
}

fn is_internal_target(name: &TargetNameRef) -> bool {
    name.as_str().starts_with("__bsmr_")
}

#[derive(Debug, bsmr_error::Error)]
#[error("Unknown target `{target}` from package `{package}`.\n{details}")]
#[bsmr(tag = MissingTarget)]
pub struct MissingTargetError {
    pub target: TargetName,
    pub package: PackageLabel,
    details: MissingTargetDetails,
}

#[derive(Debug)]
enum MissingTargetDetails {
    UnlockedPython,
    Targets {
        num_targets: usize,
        buildfile_path: Arc<BuildFilePath>,
        similar_targets: SuggestedSimilarTargets,
        all_targets: AllTargetsDisplay,
    },
}

impl Display for MissingTargetDetails {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnlockedPython => write!(
                f,
                "This package has a `pyproject.toml`, but native Python targets require `pylock.toml` and `pylock.build.toml` at the repository root.\n\
Export them with uv:\n\
  uv export --locked --format pylock.toml --no-default-groups --no-emit-workspace --output-file pylock.toml\n\
  uv pip compile pylock.build.in --universal --format pylock.toml --output-file pylock.build.toml"
            ),
            Self::Targets {
                num_targets,
                buildfile_path,
                similar_targets,
                all_targets,
            } => write!(
                f,
                "Did you mean one of the {num_targets} targets in {buildfile_path}?{similar_targets}{all_targets}"
            ),
        }
    }
}

#[derive(Debug)]
struct AllTargetsDisplay {
    package: PackageLabel,
    targets: Vec<TargetName>,
    total_count: usize,
}

impl AllTargetsDisplay {
    fn new<'a>(
        target: &TargetNameRef,
        package: PackageLabel,
        available_targets: impl IntoIterator<Item = TargetNodeRef<'a>>,
    ) -> Self {
        const MAX_TARGETS_TO_SHOW: usize = 25;

        let mut all_targets: Vec<(TargetName, usize, bool, bool)> = available_targets
            .into_iter()
            .map(|node| {
                let t = node.label().name();
                let distance = strsim::levenshtein(target.as_str(), t.as_str());
                let has_prefix_match = target.as_str().starts_with(t.as_str())
                    || t.as_str().starts_with(target.as_str());
                let is_generated = is_generated_target(node);
                (t.to_owned(), distance, has_prefix_match, is_generated)
            })
            .collect();

        let total_count = all_targets.len();

        // Sort by relevance: non-generated first, then prefix matches, then by Levenshtein distance, then alphabetically
        all_targets.sort_by(
            |(name1, dist1, prefix1, is_gen1), (name2, dist2, prefix2, is_gen2)| {
                // Non-generated targets should come first (false < true)
                is_gen1
                    .cmp(is_gen2)
                    .then_with(|| prefix2.cmp(prefix1)) // Prefix matches first (reversed)
                    .then_with(|| dist1.cmp(dist2)) // Shorter distance first
                    .then_with(|| name1.as_str().cmp(name2.as_str())) // Alphabetically
            },
        );

        let mut targets: Vec<TargetName> = all_targets
            .into_iter()
            .take(MAX_TARGETS_TO_SHOW)
            .map(|(name, _, _, _)| name)
            .collect();

        // Sort alphabetically for display
        targets.sort_by(|a, b| a.as_str().cmp(b.as_str()));

        Self {
            package,
            targets,
            total_count,
        }
    }
}

impl Display for AllTargetsDisplay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.targets.is_empty() {
            return Ok(());
        }

        let targets: Vec<String> = self
            .targets
            .iter()
            .map(|target| format!("  {}:{}", self.package, target))
            .collect();

        write!(f, "\n\nAvailable targets")?;
        if self.total_count > self.targets.len() {
            writeln!(
                f,
                " (showing {} of {}):",
                self.targets.len(),
                self.total_count
            )?;
        } else {
            writeln!(f, ":")?;
        }
        write!(f, "{}", targets.join("\n"))?;

        if self.total_count > self.targets.len() {
            writeln!(
                f,
                "\n\nTo see all {} targets, run:\n  bsmr query {}:\n",
                self.total_count, self.package
            )?;
        }

        Ok(())
    }
}

impl MissingTargetError {
    fn new<'a>(
        target: &TargetNameRef,
        package: PackageLabel,
        buildfile_path: Arc<BuildFilePath>,
        available_targets: impl IntoIterator<Item = TargetNodeRef<'a>>,
    ) -> Self {
        let show_internal = is_internal_target(target);
        let visible: Vec<TargetNodeRef<'a>> = available_targets
            .into_iter()
            .filter(|node| show_internal || !is_internal_target(node.label().name()))
            .collect();
        let details = if !show_internal
            && visible.is_empty()
            && buildfile_path.filename().as_str() == "pyproject.toml"
        {
            MissingTargetDetails::UnlockedPython
        } else {
            let similar_targets = SuggestedSimilarTargets::suggest(
                target,
                package.dupe(),
                visible.iter().map(|node| node.label().name()),
            );
            let all_targets =
                AllTargetsDisplay::new(target, package.dupe(), visible.iter().copied());
            MissingTargetDetails::Targets {
                num_targets: visible.len(),
                buildfile_path,
                similar_targets,
                all_targets,
            }
        };
        Self {
            target: target.to_owned(),
            package,
            details,
        }
    }
}

#[derive(Debug)]
pub struct MissingTargets {
    missing_targets: Vec<TargetLabel>,
    package: PackageLabel,
    buildfile_path: Arc<BuildFilePath>,
    all_target_nodes: Vec<TargetNode>,
    missing_rust_toolchain: Option<String>,
}

impl MissingTargets {
    /// Returns a single missing target error.
    pub fn into_first_error(self) -> bsmr_error::Error {
        self.into_first_target_error().1
    }

    /// Returns the first missing target label (when named) paired with its typed error.
    pub fn into_first_target_error(self) -> (Option<TargetLabel>, bsmr_error::Error) {
        self.into_all_errors()
            .into_iter()
            .next()
            .expect("Should be guaranteed that errors are non-empty in this same file")
    }

    /// Returns all missing target labels (when named) paired with their typed errors.
    pub fn into_all_errors(self) -> Vec<(Option<TargetLabel>, bsmr_error::Error)> {
        if let Some(channel) = self.missing_rust_toolchain {
            if self.missing_targets.is_empty() {
                return vec![(
                    None,
                    bsmr_common::rust_graph::RustGraphError::MissingToolchain(channel).into(),
                )];
            }
            return self
                .missing_targets
                .into_iter()
                .map(|target| {
                    (
                        Some(target),
                        bsmr_common::rust_graph::RustGraphError::MissingToolchain(channel.clone())
                            .into(),
                    )
                })
                .collect();
        }
        let package = self.package;
        let buildfile_path = self.buildfile_path;
        let all_target_nodes = self.all_target_nodes;

        self.missing_targets
            .into_iter()
            .map(|target| {
                let error = MissingTargetError::new(
                    target.name(),
                    package.dupe(),
                    buildfile_path.dupe(),
                    all_target_nodes.iter().map(|node| node.as_ref()),
                )
                .into();
                (Some(target), error)
            })
            .collect()
    }

    fn gen_missing_target_warning(mut missing_targets: Vec<TargetLabel>) -> String {
        missing_targets.sort_unstable();
        let (head, middle, tail): (&[TargetLabel], &str, &[TargetLabel]) =
            if missing_targets.len() > 15 {
                let head = &missing_targets[..5];
                let tail = &missing_targets[missing_targets.len() - 5..];
                (head, "...", tail)
            } else {
                (&missing_targets, "", &[])
            };
        let mut message = String::new();
        writeln!(
            message,
            "Skipped {} missing targets:",
            missing_targets.len()
        )
        .unwrap();
        for target in head {
            writeln!(message, "  {target}").unwrap();
        }
        if !middle.is_empty() {
            writeln!(message, "  {middle}").unwrap();
        }
        for target in tail {
            writeln!(message, "  {target}").unwrap();
        }
        message
    }

    /// Warning message emitted when missing targets are skipped.
    pub fn missing_targets_warning(self) -> String {
        if self.missing_targets.is_empty()
            && let Some(channel) = self.missing_rust_toolchain
        {
            return bsmr_common::rust_graph::RustGraphError::MissingToolchain(channel).to_string();
        }
        Self::gen_missing_target_warning(self.missing_targets)
    }
}

/// An EvaluationResult contains the list of targets resulting from evaluating a build file.
#[derive(Debug, Allocative, Pagable)]
pub struct EvaluationResult {
    /// The buildfile path that corresponds to this result.
    /// unlike a .bzl file, a build file (BUILD.bsmr, TARGETS, etc) will only be loaded in
    /// its own cell, so we don't need a full ImportPath here.
    buildfile_path: Arc<BuildFilePath>,
    imports: Vec<ImportPath>,
    super_package: SuperPackage,
    targets: TargetsMap,
    /// Pinned Rust toolchain channel when native Cargo import was skipped for this package.
    missing_rust_toolchain: Option<String>,
    #[pagable(discard = "None")]
    pub starlark_profile: Option<Arc<dyn StarlarkProfileDataAndStatsDyn>>,
    /// Peak allocated bytes on the starlark heap during BUILD.bsmr file evaluation.
    pub starlark_peak_allocated_bytes: u64,
}

impl EvaluationResult {
    pub fn new(
        buildfile_path: Arc<BuildFilePath>,
        imports: Vec<ImportPath>,
        super_package: SuperPackage,
        targets: TargetsMap,
    ) -> Self {
        Self {
            buildfile_path,
            imports,
            super_package,
            targets,
            missing_rust_toolchain: None,
            // This is populated later when `Evaluator` is finalized.
            starlark_profile: None,
            starlark_peak_allocated_bytes: 0,
        }
    }

    /// Records that native Cargo import was skipped because the pinned toolchain is not installed.
    pub fn set_missing_rust_toolchain(&mut self, channel: Option<String>) {
        self.missing_rust_toolchain = channel;
    }

    /// Returns the pinned Rust toolchain channel if native Cargo import was skipped for this package.
    pub fn missing_rust_toolchain(&self) -> Option<&str> {
        self.missing_rust_toolchain.as_deref()
    }

    /// Returns whether `spec` requests a wildcard or a target absent from this package while native Rust import was skipped.
    pub fn needs_rust_toolchain<T: PatternType>(&self, spec: &PackageSpec<T>) -> bool {
        if self.missing_rust_toolchain.is_none() {
            return false;
        }
        match spec {
            PackageSpec::All() => true,
            PackageSpec::Targets(targets) => targets
                .iter()
                .any(|(name, _)| self.get_target(name.as_ref()).is_none()),
        }
    }

    pub fn buildfile_path(&self) -> &Arc<BuildFilePath> {
        &self.buildfile_path
    }

    pub fn package(&self) -> PackageLabel {
        self.buildfile_path.package()
    }

    pub fn targets(&self) -> &TargetsMap {
        &self.targets
    }

    pub fn imports(&self) -> &[ImportPath] {
        &self.imports
    }

    pub fn super_package(&self) -> &SuperPackage {
        &self.super_package
    }

    pub fn get_target<'a>(&'a self, name: &TargetNameRef) -> Option<TargetNodeRef<'a>> {
        self.targets.get(name)
    }

    pub fn resolve_target<'a>(
        &'a self,
        path: &TargetNameRef,
    ) -> bsmr_error::Result<TargetNodeRef<'a>> {
        self.get_target(path).ok_or_else(|| {
            if let Some(channel) = &self.missing_rust_toolchain {
                return bsmr_common::rust_graph::RustGraphError::MissingToolchain(channel.clone())
                    .into();
            }
            MissingTargetError::new(
                path,
                self.package().dupe(),
                self.buildfile_path.dupe(),
                self.targets.values(),
            )
            .into()
        })
    }

    pub fn apply_spec<T: PatternType>(
        &self,
        spec: PackageSpec<T>,
    ) -> (
        BTreeMap<(TargetName, T), TargetNode>,
        Option<MissingTargets>,
    ) {
        match spec {
            PackageSpec::All() => {
                let mut label_to_node = BTreeMap::new();
                for target_info in self.targets().values() {
                    label_to_node.insert(
                        (target_info.label().name().to_owned(), T::default()),
                        target_info.to_owned(),
                    );
                }
                let missing = self
                    .missing_rust_toolchain
                    .as_ref()
                    .map(|channel| MissingTargets {
                        missing_targets: Vec::new(),
                        package: self.package(),
                        buildfile_path: self.buildfile_path().dupe(),
                        all_target_nodes: Vec::new(),
                        missing_rust_toolchain: Some(channel.clone()),
                    });
                (label_to_node, missing)
            }
            PackageSpec::Targets(targets) => {
                let mut label_to_node = BTreeMap::new();
                let mut missing_targets = Vec::new();
                for (target_name, extra) in targets {
                    let node = self.get_target(target_name.as_ref());
                    match node {
                        Some(node) => {
                            label_to_node.insert((target_name, extra), node.to_owned());
                        }
                        None => missing_targets
                            .push(TargetLabel::new(self.package(), target_name.as_ref())),
                    }
                }
                let missing_targets = if missing_targets.is_empty() {
                    None
                } else {
                    Some(MissingTargets {
                        missing_targets,
                        package: self.package(),
                        buildfile_path: self.buildfile_path().dupe(),
                        all_target_nodes: self
                            .targets
                            .values()
                            .map(|node| node.to_owned())
                            .collect(),
                        missing_rust_toolchain: self.missing_rust_toolchain.clone(),
                    })
                };
                (label_to_node, missing_targets)
            }
        }
    }
}

#[derive(Debug)]
pub struct EvaluationResultWithStats {
    pub result: EvaluationResult,
    // Peak allocated memory in starlark mutable heap during evaluation of BUILD.bsmr file
    pub starlark_peak_allocated_bytes: u64,
    /// Instruction count during evaluation of `BUILD.bsmr` file.
    pub cpu_instruction_count: Option<u64>,
    /// Starlark tick count (function calls + loop backedges) during evaluation.
    pub starlark_tick_count: u64,
}

#[derive(Debug)]
struct SuggestedSimilarTargets {
    package: PackageLabel,
    targets: Vec<TargetName>,
}

impl SuggestedSimilarTargets {
    fn suggest<'a>(
        target: &TargetNameRef,
        package: PackageLabel,
        available_targets: impl IntoIterator<Item = &'a TargetNameRef>,
    ) -> Self {
        const MAX_RESULTS: usize = 10;
        const MAX_LEVENSHTEIN_DISTANCE: usize = 5;
        let targets: Vec<TargetName> = available_targets
            .into_iter()
            .map(|t| (t, strsim::levenshtein(target.as_str(), t.as_str())))
            .filter(|(t, lev)| {
                lev <= &MAX_LEVENSHTEIN_DISTANCE
                    || target.as_str().starts_with(t.as_str())
                    || t.as_str().starts_with(target.as_str())
            })
            .sorted_by_key(|(_, lev)| *lev)
            .take(MAX_RESULTS)
            .map(|(v, _lev)| v.to_owned())
            .collect();
        Self { package, targets }
    }
}

impl Display for SuggestedSimilarTargets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if !self.targets.is_empty() {
            let targets: Vec<String> = self
                .targets
                .map(|target| format!("  {}:{}", self.package, target));
            // Add a leading newline because this is used as a suffix in TargetsError.
            // For the same reason, print nothing when self.targets is empty.
            write!(
                f,
                "\nMaybe you meant one of these similar targets?\n{}",
                targets.join("\n")
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use bsmr_core::target::label::label::TargetLabel;

    use crate::nodes::eval_result::MissingTargets;

    #[test]
    fn test_missing_targets_message() {
        let targets: Vec<TargetLabel> = (0..30)
            .map(|i| TargetLabel::testing_parse(&format!("aaa//bbb:{i:02}")))
            .collect();
        assert_eq!(
            "Skipped 1 missing targets:\n  aaa//bbb:00\n",
            MissingTargets::gen_missing_target_warning(targets[..1].to_vec()),
        );
        assert_eq!(
            "Skipped 20 missing targets:\
                \n  aaa//bbb:00\n  aaa//bbb:01\n  aaa//bbb:02\n  aaa//bbb:03\n  aaa//bbb:04\
                \n  ...\
                \n  aaa//bbb:15\n  aaa//bbb:16\n  aaa//bbb:17\n  aaa//bbb:18\n  aaa//bbb:19\
                \n",
            MissingTargets::gen_missing_target_warning(targets[..20].to_vec()),
        );

        for i in 0..targets.len() {
            // Test it does not panic.
            let _ignore = MissingTargets::gen_missing_target_warning(targets[..i].to_vec());
        }
    }
}
