//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Verifies exact Go SDK selection, lock ownership, and acquisition ownership.

use std::fs;
use std::path::Path;

use bsmr_core::fs::project::ProjectRoot;
use bsmr_fs::paths::abs_norm_path::AbsNormPathBuf;
use bsmr_fs::paths::abs_path::AbsPath;

use crate::commands::go::toolchains_directory;
use crate::commands::go_toolchain::GoToolchainError;
use crate::commands::go_toolchain::LEGACY_DEFINITION_PREFIX;
use crate::commands::go_toolchain::LEGACY_MANIFEST;
use crate::commands::go_toolchain::create_toolchains_package;
use crate::commands::go_toolchain::module_pin;
use crate::commands::go_toolchain::reject_leftovers;
use crate::commands::go_toolchain::remove_leftovers;
use crate::commands::go_toolchain::select_lock;
use crate::commands::go_toolchain::select_release;
use crate::commands::init::set_up_project;

const RELEASES: &[u8] = br#"
[
  {
    "version": "go1.27rc1",
    "stable": false,
    "files": []
  },
  {
    "version": "go1.25.9",
    "stable": true,
    "files": []
  },
  {
    "version": "go1",
    "stable": true,
    "files": []
  },
  {
    "version": "go1.26.5",
    "stable": true,
    "files": [
      {"filename":"go1.26.5.darwin-amd64.tar.gz","os":"darwin","arch":"amd64","version":"go1.26.5","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","size":11,"kind":"archive"},
      {"filename":"go1.26.5.darwin-arm64.tar.gz","os":"darwin","arch":"arm64","version":"go1.26.5","sha256":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","size":12,"kind":"archive"},
      {"filename":"go1.26.5.linux-amd64.tar.gz","os":"linux","arch":"amd64","version":"go1.26.5","sha256":"cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc","size":13,"kind":"archive"},
      {"filename":"go1.26.5.linux-arm64.tar.gz","os":"linux","arch":"arm64","version":"go1.26.5","sha256":"dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd","size":14,"kind":"archive"}
    ]
  }
]
"#;

/// Confirms the default is the newest stable release, never a prerelease.
#[test]
fn selects_latest_stable_release() {
    let lock = select_release(RELEASES, None).expect("stable release");

    assert_eq!(lock.version(), "1.26.5");
    assert_eq!(lock.archives().len(), 4);
}

/// Confirms initial stable releases without a patch component remain valid exact SDKs.
#[test]
fn selects_patchless_stable_release() {
    let releases = String::from_utf8(RELEASES.to_vec())
        .expect("UTF-8 fixture")
        .replace("1.26.5", "1.27");

    let lock = select_release(releases.as_bytes(), None).expect("patchless stable release");

    assert_eq!(lock.version(), "1.27");
}

/// Confirms explicit versions resolve exactly and require every supported host archive.
#[test]
fn selects_exact_complete_release() {
    let lock = select_release(RELEASES, Some("go1.26.5")).expect("exact release");

    assert_eq!(lock.version(), "1.26.5");
    assert_eq!(lock.archives()[0].sha256(), "a".repeat(64));
    assert_eq!(lock.archives()[3].sha256(), "d".repeat(64));
}

/// Confirms release metadata cannot inject an invalid digest into generated Starlark.
#[test]
fn rejects_malformed_release_digest() {
    let releases = String::from_utf8(RELEASES.to_vec())
        .expect("UTF-8 fixture")
        .replace(&"a".repeat(64), "not-a-digest");

    let error = select_release(releases.as_bytes(), Some("1.26.5"))
        .expect_err("malformed digest must fail closed");

    assert!(error.to_string().contains("SHA-256"));
}

/// Writes one module or workspace file and reads its exact pin.
fn pin_of(file: &str, source: &str) -> Result<String, GoToolchainError> {
    let root = tempfile::tempdir().expect("temporary module");
    fs::write(root.path().join(file), source).expect("module file");
    module_pin(root.path()).map(|pin| pin.version().to_owned())
}

/// Confirms valid and invalid module pin forms follow Go's modfile grammar and pin policy.
#[test]
fn parses_and_rejects_module_pin_forms() {
    let valid = [
        ("go 1.26.0\ntoolchain go1.26.1\n", "1.26.1"),
        ("go 1.26.1\n", "1.26.1"),
        (
            "go 1.26\ntoolchain go1.26.1\nignore (\n\ttoolchain\n)\n",
            "1.26.1",
        ),
        ("go 1.26.0\r\n\ttoolchain\tgo1.26.1 // exact\r\n", "1.26.1"),
    ];
    for (body, expected) in valid {
        let source = format!("module example.com/p\n\n{body}");
        assert_eq!(pin_of("go.mod", &source).expect(body), expected, "{body}");
    }
    let invalid = [
        "go 1.26\n",
        "go 1.27rc1\n",
        "go 1.26.2\ntoolchain go1.26.1\n",
        "go 1.26.0\ntoolchain (\n\tgo1.26.1\n)\n",
        "go 1.26.0\ntoolchain\u{a0}go1.26.1\n",
        "/* bad */\ngo 1.26.1\n",
        "go 1.26.0\ntoolchain go2.0.0\n",
        "go 1.26.0\ntoolchain go0.1.0\n",
        "go 1.26.1\ngo 1.26.2\n",
    ];
    for body in invalid {
        let source = format!("module example.com/p\n\n{body}");
        assert!(pin_of("go.mod", &source).is_err(), "{body}");
    }
}

/// Confirms a workspace root takes the pin from `go.work`, even beside `go.mod`.
#[test]
fn pin_reads_workspace_file() {
    let root = tempfile::tempdir().expect("temporary workspace");
    fs::write(root.path().join("go.work"), "go 1.26.1\n\nuse ./app\n").expect("workspace file");
    let pin = module_pin(root.path()).expect("workspace pin");
    assert_eq!((pin.file(), pin.version()), ("go.work", "1.26.1"));
    fs::write(
        root.path().join("go.mod"),
        "module example.com/root\n\ngo 1.26.0\ntoolchain go1.26.2\n",
    )
    .expect("module file");
    let pin = module_pin(root.path()).expect("workspace pin overrides go.mod");
    assert_eq!((pin.file(), pin.version()), ("go.work", "1.26.1"));
}
/// Confirms `tool` roots are requested only from SDKs that define the meta-pattern.
#[test]
fn gates_tool_directives_on_sdk_version() {
    let supported = select_release(RELEASES, Some("1.26.5")).expect("release");
    let releases = String::from_utf8(RELEASES.to_vec())
        .expect("UTF-8 fixture")
        .replace("1.26.5", "1.23.4");
    let unsupported = select_release(releases.as_bytes(), Some("1.23.4")).expect("release");

    assert!(supported.supports_tool_directives().expect("valid version"));
    assert!(
        !unsupported
            .supports_tool_directives()
            .expect("valid version")
    );
}

/// Invariant: the locked toolchain joins the package `toolchains//` names.
///
/// `bsmr init` aliases `toolchains` to the root cell, so a new project's toolchain is at its root.
///
/// Witness:
/// the configuration `bsmr init` writes resolves `toolchains` to the project root.
#[test]
fn resolves_toolchains_to_the_root_in_an_init_project() {
    let directory = tempfile::tempdir().expect("temporary repository");
    let path = AbsNormPathBuf::new(directory.path().canonicalize().expect("canonical root"))
        .expect("absolute root");
    set_up_project(AbsPath::new(&path).expect("absolute root"), false, true)
        .expect("initialized project");
    let project_root = ProjectRoot::new(path.clone()).expect("project root");

    let toolchains = futures::executor::block_on(toolchains_directory(&project_root))
        .expect("configured toolchains");

    assert_eq!(toolchains, path.as_path());
}

/// Initializes a project whose `.bsmr` declares a `toolchains` cell at `<root>/toolchains`.
fn declared_toolchains_project(directory: &Path) -> ProjectRoot {
    let path = AbsNormPathBuf::new(directory.canonicalize().expect("canonical root"))
        .expect("absolute root");
    set_up_project(AbsPath::new(&path).expect("absolute root"), false, true)
        .expect("initialized project");
    let config = path.as_path().join(".bsmr");
    let declared = fs::read_to_string(&config)
        .expect("project configuration")
        .replace("  toolchains = root\n", "")
        .replace("  none = none", "  none = none\n  toolchains = toolchains");
    fs::write(&config, declared).expect("declared toolchains cell");
    ProjectRoot::new(path).expect("project root")
}

/// Invariant: acquisition creates a declared `toolchains//` package whose directory is absent.
///
/// The SDK archive is a target of that package, so its directory must exist and define the
/// package before `bsmr go toolchain` builds it; `bsmr` 0.0.8 created it the same way.
///
/// Witness:
/// a project that declares `toolchains = toolchains` and has no such directory gains
/// `toolchains/BUILD.bsmr` with the default toolchains other than Go, and a rerun keeps an
/// edited manifest.
#[test]
fn creates_a_missing_declared_toolchains_package() {
    let directory = tempfile::tempdir().expect("temporary repository");
    let project_root = declared_toolchains_project(directory.path());
    let root = project_root.root().as_path();
    let toolchains = futures::executor::block_on(toolchains_directory(&project_root))
        .expect("configured toolchains");
    assert_eq!(toolchains, root.join("toolchains"));
    assert!(!toolchains.exists());

    remove_leftovers(root, &toolchains).expect("nothing to retire");
    create_toolchains_package(&toolchains).expect("toolchains package");

    let manifest = toolchains.join("BUILD.bsmr");
    assert_eq!(
        fs::read_to_string(&manifest).expect("manifest"),
        "load(\"@prelude//toolchains:demo.bzl\", \"system_demo_toolchains\")\n\nsystem_demo_toolchains(include_go = False)\n"
    );
    fs::write(&manifest, "custom_toolchain()\n").expect("edited manifest");
    create_toolchains_package(&toolchains).expect("existing package");
    assert_eq!(
        fs::read_to_string(&manifest).expect("manifest"),
        "custom_toolchain()\n"
    );
}

/// Invariant: a `toolchains//` directory that cannot be listed fails before the SDK build.
///
/// Witness:
/// a regular file at `<root>/toolchains` yields one message naming the path and the I/O cause.
#[test]
fn names_an_unlistable_toolchains_directory() {
    let root = tempfile::tempdir().expect("temporary repository");
    let toolchains = root.path().join("toolchains");
    fs::write(&toolchains, "").expect("regular file");
    let cause = fs::read_dir(&toolchains).expect_err("a file is not a directory");

    let error = create_toolchains_package(&toolchains).expect_err("must fail closed");

    assert_eq!(
        error.to_string(),
        format!("failed to read `{}`: {cause}", toolchains.display())
    );
}

/// Writes the files an earlier release generated under `<root>/toolchains/`.
fn write_legacy_toolchains(root: &Path) {
    let legacy = root.join("toolchains");
    for directory in [".bsmr-go-sdk", ".bsmr-go-tools"] {
        fs::create_dir_all(legacy.join(directory)).expect("acquisition directory");
        fs::write(
            legacy.join(directory).join(".bsmr-metadata.json"),
            r#"{"generated_by":"bsmr go toolchain","state":"acquiring","version":"1.26.5","os":"darwin","arch":"arm64","sha256":"b"}"#,
        )
        .expect("acquisition marker");
    }
    fs::write(legacy.join("BUILD.bsmr"), LEGACY_MANIFEST).expect("generated manifest");
    fs::write(
        legacy.join("bsmr_go_toolchain.bzl"),
        format!("{LEGACY_DEFINITION_PREFIX}\ndef bsmr_go_toolchains():\n    pass\n"),
    )
    .expect("generated definition");
}

/// Invariant: the migration deletes only files that carry the generator's exact marker.
///
/// Under the `toolchains = root` alias, earlier releases left a full toolchain package in
/// `<root>/toolchains/` that no cell names; a user file beside it must survive.
///
/// Witness:
/// check mode names the four generated paths and keeps them; removal deletes them and keeps
/// `toolchains/notes.txt` and its directory.
#[test]
fn removes_owned_leftovers_outside_the_toolchains_package() {
    let root = tempfile::tempdir().expect("temporary repository");
    write_legacy_toolchains(root.path());
    fs::write(root.path().join("toolchains/notes.txt"), "mine\n").expect("user file");

    let error = reject_leftovers(root.path(), root.path()).expect_err("leftovers must fail");
    let GoToolchainError::Leftover(paths) = error else {
        panic!("expected leftovers, got {error:?}");
    };
    assert_eq!(paths.len(), 4);
    assert!(root.path().join("toolchains/BUILD.bsmr").is_file());

    remove_leftovers(root.path(), root.path()).expect("removal");

    let remaining = fs::read_dir(root.path().join("toolchains"))
        .expect("user directory")
        .map(|entry| entry.expect("entry").file_name())
        .collect::<Vec<_>>();
    assert_eq!(remaining, ["notes.txt"]);
    reject_leftovers(root.path(), root.path()).expect("nothing left");
}

/// Invariant: a manifest the user edited is never a leftover, even with the marker line.
///
/// Witness:
/// a generated manifest with one appended target stays, and removal leaves the directory.
#[test]
fn keeps_edited_generated_manifest() {
    let root = tempfile::tempdir().expect("temporary repository");
    fs::create_dir(root.path().join("toolchains")).expect("legacy directory");
    let edited = format!("{LEGACY_MANIFEST}custom_toolchain()\n");
    fs::write(root.path().join("toolchains/BUILD.bsmr"), &edited).expect("edited manifest");

    remove_leftovers(root.path(), root.path()).expect("nothing owned");

    assert_eq!(
        fs::read_to_string(root.path().join("toolchains/BUILD.bsmr")).expect("manifest"),
        edited
    );
}

/// Invariant: in a declared `toolchains` cell, the migration keeps the cell's package.
///
/// The generated manifest there defines `toolchains//`; deleting it would undefine the cell,
/// and keeping `bsmr_go_toolchains()` would declare `go` twice beside the injected targets.
///
/// Witness:
/// the manifest keeps only `system_demo_toolchains(include_go = False)`, and the definition and
/// both acquisition directories are removed.
#[test]
fn rewrites_the_generated_manifest_of_a_declared_cell() {
    let root = tempfile::tempdir().expect("temporary repository");
    write_legacy_toolchains(root.path());
    let toolchains = root.path().join("toolchains");

    remove_leftovers(root.path(), &toolchains).expect("migration");

    let manifest = fs::read_to_string(toolchains.join("BUILD.bsmr")).expect("manifest");
    assert!(manifest.contains("system_demo_toolchains(include_go = False)"));
    assert!(!manifest.contains("bsmr_go_toolchains"));
    assert!(!toolchains.join("bsmr_go_toolchain.bzl").exists());
    assert!(!toolchains.join(".bsmr-go-sdk").exists());
    assert!(!toolchains.join(".bsmr-go-tools").exists());
    reject_leftovers(root.path(), &toolchains).expect("nothing left");
}
