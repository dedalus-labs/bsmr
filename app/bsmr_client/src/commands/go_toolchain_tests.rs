//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Verifies exact Go SDK selection, lock ownership, and acquisition ownership.

use std::fs;

use crate::commands::go_toolchain::GoToolchainError;
use crate::commands::go_toolchain::module_pin;
use crate::commands::go_toolchain::select_release;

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
