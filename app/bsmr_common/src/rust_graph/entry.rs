//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Identify private Cargo graphs as direct children of their real source package.

use allocative::Allocative;
use bsmr_core::package::PackageLabel;
use bsmr_fs::paths::file_name::FileName;
use bsmr_fs::paths::forward_rel_path::ForwardRelativePath;
use pagable::Pagable;
use serde::Serialize;

const PREFIX: &str = "__bsmr_cargo_";
const SELECTION_PREFIX: &str = "__bsmr_cargo_sel_";

/// Target-declared Cargo profile and feature selection overriding workspace defaults.
#[derive(Clone, Debug, Eq, Hash, PartialEq, Allocative, Pagable)]
pub struct ExplicitSelection {
    /// Whether Cargo activates the selected package's default features.
    pub default_features: bool,
    /// Whether Cargo activates every declared package feature.
    pub all_features: bool,
    /// Optional Cargo profile name; inherits workspace configuration when `None`.
    pub profile: Option<String>,
    /// Explicit Cargo feature expressions passed to the resolver.
    pub features: Vec<String>,
}

/// Explicit roots must exist and win when both forms select the same target.
/// Directory roots may be disabled by Cargo's feature rules.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Allocative, Pagable, Serialize
)]
#[serde(rename_all = "kebab-case")]
pub enum Origin {
    Explicit,
    Directory,
}

/// Preserve the user's selection contract until Cargo resolves the root set.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Allocative, Pagable)]
pub struct Requested {
    /// Physical package, target, and compiler operation.
    pub entry: Entry,
    /// Whether missing required features are an error or exclude this target.
    pub origin: Origin,
}

/// The Cargo operation intrinsic to one public entrypoint.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Allocative, Pagable)]
pub enum Mode {
    Build,
    Test,
}

impl Mode {
    /// Return the stable descriptor and planner spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Build => "build",
            Self::Test => "test",
        }
    }
}

/// A named Cargo target, validated against its package's tracked target catalog.
#[derive(Clone, Debug, Eq, Hash, PartialEq, Allocative, Pagable)]
pub enum Target {
    Lib(String),
    Bin(String),
    /// Package's single binary target, or its manifest `default-run` binary.
    DefaultBin,
    Test(String),
}

impl Target {
    /// Return the Cargo target kind used by descriptors and catalog validation.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Lib(_) => "lib",
            Self::Bin(_) | Self::DefaultBin => "bin",
            Self::Test(_) => "test",
        }
    }

    /// Return the original Cargo target name without normalizing its punctuation.
    pub fn name(&self) -> &str {
        match self {
            Self::Lib(name) | Self::Bin(name) | Self::Test(name) => name,
            Self::DefaultBin => "",
        }
    }

    /// Format the reserved direct-child directory for this target and operation.
    pub fn child_name(&self, mode: Mode) -> String {
        format!("{PREFIX}{}_{}_{}", mode.as_str(), self.kind(), self.name())
    }
}

/// A private graph request whose package is the physical parent, not the virtual path.
#[derive(Clone, Debug, Eq, Hash, PartialEq, Allocative, Pagable)]
pub struct Entry {
    /// The physical source package whose tracked catalog owns this entry.
    pub package: PackageLabel,
    /// Whether the entry compiles a build product or a test harness.
    pub mode: Mode,
    /// The original Cargo target identity, preserving punctuation.
    pub target: Target,
    /// Target-declared feature and profile overrides, when requested by `cargo_binary`.
    pub selection: Option<ExplicitSelection>,
}

#[derive(Debug, bsmr_error::Error)]
#[bsmr(tag = Input)]
enum EntryError {
    #[error("invalid private Cargo package descriptor `{0}`")]
    Invalid(PackageLabel),
}

/// Bidirectional escape table for Cargo feature, profile, and binary names in virtual paths.
const ESCAPES: &[(u8, char)] = &[
    (b'_', '_'),
    (b's', '/'),
    (b'c', ':'),
    (b'q', '?'),
    (b'u', '+'),
    (b'm', ','),
    (b'w', ' '),
];

/// Encodes a Cargo profile, feature, or binary name into a filename-safe segment.
fn encode_segment(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if let Some(&(code, _)) = ESCAPES.iter().find(|&&(_, raw)| raw == ch) {
            out.push('_');
            out.push(code as char);
        } else {
            out.push(ch);
        }
    }
    out
}

/// Decodes one segment encoded by `encode_segment`, stopping before uppercase field tags.
fn decode_segment(
    bytes: &[u8],
    cursor: &mut usize,
    stop_tags: &[u8],
) -> Result<(String, Option<u8>), ()> {
    let mut out = String::new();
    while let Some(&byte) = bytes.get(*cursor) {
        if byte == b'_' {
            let &next = bytes.get(*cursor + 1).ok_or(())?;
            *cursor += 2;
            if stop_tags.contains(&next) {
                return Ok((out, Some(next)));
            }
            let &(_, decoded) = ESCAPES.iter().find(|&&(code, _)| code == next).ok_or(())?;
            out.push(decoded);
        } else if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.') {
            out.push(byte as char);
            *cursor += 1;
        } else {
            return Err(());
        }
    }
    Ok((out, None))
}

/// Decodes a target-declared Cargo binary selection descriptor (`__bsmr_cargo_sel_...`).
fn parse_selection(package: PackageLabel, encoded: &str) -> bsmr_error::Result<Entry> {
    let invalid = || EntryError::Invalid(package.clone());
    let bytes = encoded.as_bytes();
    let flag = |slice: Option<&[u8]>, f: &[u8], t: &[u8]| match slice {
        s if s == Some(f) => Ok(false),
        s if s == Some(t) => Ok(true),
        _ => Err(invalid()),
    };
    let default_features = flag(bytes.get(0..2), b"d0", b"d1")?;
    let all_features = flag(bytes.get(2..5), b"_A0", b"_A1")?;
    if bytes.get(5..7) != Some(b"_P") {
        return Err(invalid().into());
    }
    let mut cursor = 7;
    let (profile_raw, tag) = decode_segment(bytes, &mut cursor, &[b'F']).map_err(|()| invalid())?;
    if tag != Some(b'F') {
        return Err(invalid().into());
    }
    let mut features = Vec::new();
    let mut saw_sep = false;
    loop {
        let (item, tag) =
            decode_segment(bytes, &mut cursor, &[b'X', b'B']).map_err(|()| invalid())?;
        if !item.is_empty() {
            features.push(item);
        } else if saw_sep || tag == Some(b'X') {
            return Err(invalid().into());
        }
        match tag {
            Some(b'X') => saw_sep = true,
            Some(b'B') => break,
            _ => return Err(invalid().into()),
        }
    }
    let (bin_raw, tag) = decode_segment(bytes, &mut cursor, &[]).map_err(|()| invalid())?;
    if tag.is_some() {
        return Err(invalid().into());
    }
    Ok(Entry {
        package: package.parent()?.ok_or_else(invalid)?,
        mode: Mode::Build,
        target: if bin_raw.is_empty() {
            Target::DefaultBin
        } else {
            Target::Bin(bin_raw)
        },
        selection: Some(ExplicitSelection {
            default_features,
            all_features,
            profile: (!profile_raw.is_empty()).then_some(profile_raw),
            features,
        }),
    })
}

impl Entry {
    /// Decode a reserved direct-child package, rejecting malformed reserved names.
    pub fn parse(package: PackageLabel) -> bsmr_error::Result<Option<Self>> {
        let Some(leaf) = package.as_cell_path().path().file_name() else {
            return Ok(None);
        };
        if let Some(encoded) = leaf.as_str().strip_prefix(SELECTION_PREFIX) {
            return parse_selection(package, encoded).map(Some);
        }
        let Some(suffix) = leaf.as_str().strip_prefix(PREFIX) else {
            return Ok(None);
        };
        let invalid = || EntryError::Invalid(package);
        let mut parts = suffix.splitn(3, '_');
        let mode = match parts.next() {
            Some("build") => Mode::Build,
            Some("test") => Mode::Test,
            _ => return Err(invalid().into()),
        };
        let kind = parts.next();
        let name = parts
            .next()
            .filter(|name| !name.is_empty())
            .ok_or_else(invalid)?;
        let target = match kind {
            Some("lib") => Target::Lib(name.to_owned()),
            Some("bin") => Target::Bin(name.to_owned()),
            Some("test") if mode == Mode::Test => Target::Test(name.to_owned()),
            _ => return Err(invalid().into()),
        };
        Ok(Some(Self {
            package: package.parent()?.ok_or_else(invalid)?,
            mode,
            target,
            selection: None,
        }))
    }

    /// Construct one direct-child virtual package without allowing path separators.
    pub fn package_label(&self) -> bsmr_error::Result<PackageLabel> {
        let leaf = if let Some(selection) = &self.selection {
            if self.mode != Mode::Build {
                return Err(EntryError::Invalid(self.package).into());
            }
            let bin = match &self.target {
                Target::Bin(name) if !name.is_empty() => encode_segment(name),
                Target::DefaultBin => String::new(),
                _ => return Err(EntryError::Invalid(self.package).into()),
            };
            let profile = selection
                .profile
                .as_deref()
                .map(encode_segment)
                .unwrap_or_default();
            let features = selection
                .features
                .iter()
                .map(|feature| encode_segment(feature))
                .collect::<Vec<_>>()
                .join("_X");
            format!(
                "{SELECTION_PREFIX}d{}_A{}_P{profile}_F{features}_B{bin}",
                u8::from(selection.default_features),
                u8::from(selection.all_features),
            )
        } else {
            FileName::new(self.target.name())?;
            if self.target.name().is_empty()
                || (matches!(self.target, Target::Test(_)) && self.mode != Mode::Test)
            {
                return Err(EntryError::Invalid(self.package).into());
            }
            self.target.child_name(self.mode)
        };
        FileName::new(&leaf)?;
        self.package.join(ForwardRelativePath::new(&leaf)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptors_preserve_target_names_and_operation() {
        for mode in [Mode::Build, Mode::Test] {
            for target in [
                Target::Lib("entry_lib-with-hyphen".into()),
                Target::Bin("entry_bin-with-hyphen".into()),
            ] {
                let entry = Entry {
                    package: PackageLabel::testing_parse("root//crates/app"),
                    mode,
                    target,
                    selection: None,
                };
                let package = entry.package_label().unwrap();
                assert_eq!(package.parent().unwrap(), Some(entry.package));
                assert_eq!(Entry::parse(package).unwrap(), Some(entry));
            }
        }
    }

    #[test]
    fn reserved_descriptors_fail_closed() {
        assert!(
            Entry::parse(PackageLabel::testing_parse("root//app"))
                .unwrap()
                .is_none()
        );
        for leaf in [
            "__bsmr_cargo_",
            "__bsmr_cargo_check_lib_app",
            "__bsmr_cargo_build_example_app",
            "__bsmr_cargo_test_bin_",
            "__bsmr_cargo_build_test_integration",
        ] {
            assert!(
                Entry::parse(PackageLabel::testing_parse(&format!("root//app/{leaf}"))).is_err()
            );
        }
        for name in ["", "nested/name"] {
            let entry = Entry {
                package: PackageLabel::testing_parse("root//app"),
                mode: Mode::Build,
                target: Target::Bin(name.into()),
                selection: None,
            };
            assert!(entry.package_label().is_err());
        }
    }

    #[test]
    fn integration_tests_have_only_test_entrypoints() {
        let mut entry = Entry {
            package: PackageLabel::testing_parse("root//app"),
            mode: Mode::Test,
            target: Target::Test("integration_test".into()),
            selection: None,
        };
        assert_eq!(
            Entry::parse(entry.package_label().unwrap()).unwrap(),
            Some(entry.clone())
        );
        entry.mode = Mode::Build;
        assert!(entry.package_label().is_err());
    }
}
