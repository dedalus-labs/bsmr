//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

//! Maps Cargo's configured linker onto the pinned linker table.

use std::path::Path;

use serde_json::to_string as json;

use super::RustGraphError;
use super::Unit;

/// The link argument that selects a linker backend, as Cargo spells it.
const FUSE_LD: &str = "link-arg=-fuse-ld=";

/// Codegen spellings that carry a link argument to rustc.
const LINK_ARG_PREFIXES: [&str; 3] = ["link-arg=", "-Clink-arg=", "--codegen=link-arg="];

/// The linking one unit configures: a driver program and a pinned backend.
pub(super) struct Linking<'a> {
    driver: Option<&'a Path>,
    backend: Option<&'a str>,
    /// Project rustflags without the `-fuse-ld` argument that the backend replaces.
    pub(super) flags: Vec<&'a str>,
}

impl<'a> Linking<'a> {
    pub(super) fn of(unit: &'a Unit) -> Self {
        let mut flags = Vec::with_capacity(unit.rustflags.len());
        let mut backend = None;
        let mut rest = unit.rustflags.iter().map(String::as_str).peekable();
        while let Some(flag) = rest.next() {
            let joined = flag
                .strip_prefix("-C")
                .or_else(|| flag.strip_prefix("--codegen="))
                .filter(|codegen| !codegen.is_empty());
            let separate = matches!(flag, "-C" | "--codegen")
                .then(|| rest.peek().copied())
                .flatten();
            if let Some(name) = joined.and_then(|codegen| codegen.strip_prefix(FUSE_LD)) {
                backend = Some(name);
            } else if let Some(name) = separate.and_then(|codegen| codegen.strip_prefix(FUSE_LD)) {
                backend = Some(name);
                rest.next();
            } else {
                flags.push(flag);
            }
        }
        Self {
            driver: unit.linker.as_deref(),
            backend,
            flags,
        }
    }

    /// Whether Cargo configures any linking for this unit.
    pub(super) fn is_configured(&self) -> bool {
        self.driver.is_some() || self.backend.is_some()
    }

    /// Whether linking would run something the planner cannot declare: a driver named by a
    /// path rather than a program, or link arguments beyond the backend choice.
    pub(super) fn needs_isolation(&self) -> bool {
        self.driver
            .is_some_and(|driver| driver.components().count() != 1)
            || self.flags.iter().any(|flag| {
                LINK_ARG_PREFIXES
                    .iter()
                    .any(|prefix| flag.starts_with(prefix))
            })
    }

    /// Declares the unit's C++ toolchain, linking with a backend from `toolchains`.
    pub(super) fn toolchain(
        &self,
        index: usize,
        toolchains: &str,
    ) -> Result<String, RustGraphError> {
        let driver = match self.driver {
            Some(driver) => format!(", linker = {}", json(&driver.to_string_lossy())?),
            None => String::new(),
        };
        let pinned = match self.backend {
            Some(backend) => format!(
                "pinned_linker_label({}, {})",
                json(toolchains)?,
                json(backend)?
            ),
            None => format!("default_pinned_linker({})", json(toolchains)?),
        };
        Ok(format!(
            "system_cxx_toolchain(name = \"linker_{index}\"{driver}, pinned_linker = {pinned})\n"
        ))
    }
}
