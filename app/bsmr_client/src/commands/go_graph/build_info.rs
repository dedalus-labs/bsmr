//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Derives the module lines Go records in a package's `debug.BuildInfo`.

//! Mirrors the module half of `setBuildInfo` in `cmd/go/internal/load/pkg.go`.
//!
//! Each package carries only its own module identity: a `main` package emits
//! `mod`, a library emits `dep`, and a replaced module is followed by its `=>`
//! line. The link rule merges transitive library modules in path order so
//! binary manifests stay short instead of repeating every dependency module.
//!
//! Sums are always empty. `go build -mod=vendor` records none, and synchronization
//! admits only vendored modules, replaced modules, and repository-local workspace
//! modules, none of which `go build` gives a sum. Build settings belong to the
//! prelude, which knows the configured platform at analysis time.

use super::metadata::ListedModule;
use super::metadata::ListedPackage;

/// Returns `mod`/`dep` and optional `=>` lines for one package's own module.
pub(super) fn module_lines(package: &ListedPackage) -> Vec<String> {
    let mut lines = Vec::new();
    let Some(module) = &package.module else {
        return lines;
    };
    let word = if package.name == "main" { "mod" } else { "dep" };
    push_module(&mut lines, word, module);
    lines
}

/// Appends one module in `debug.BuildInfo.String` form, with its replacement if any.
fn push_module(lines: &mut Vec<String>, word: &str, module: &ListedModule) {
    // Go reports main and workspace modules without a version and records them as `(devel)`.
    let version = if module.version.is_empty() {
        "(devel)"
    } else {
        &module.version
    };
    match &module.replace {
        None => lines.push(format!(
            "{word}\t{}\t{version}\t{}",
            module.path, module.sum
        )),
        Some(replacement) => {
            lines.push(format!("{word}\t{}\t{version}", module.path));
            push_module(lines, "=>", replacement);
        }
    }
}
