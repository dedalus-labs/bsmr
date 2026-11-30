//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Stamps unreleased Cargo builds with a commit-bearing version distinct from releases.

use std::env;
use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;

/// Runs git in `repo_root`, returning stdout on success and stderr on a non-zero exit.
fn git(repo_root: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(repo_root)
        .output()
        .unwrap_or_else(|error| panic!("failed to run `git {}`: {error}", args.join(" ")));
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    let stdout = String::from_utf8(output.stdout).unwrap_or_else(|error| {
        panic!("`git {}` printed non-UTF-8 output: {error}", args.join(" "))
    });
    Ok(stdout.trim().to_owned())
}

/// Runs git where any failure means the checkout is unusable for versioning.
fn git_required(repo_root: &Path, args: &[&str]) -> String {
    git(repo_root, args)
        .unwrap_or_else(|stderr| panic!("`git {}` failed: {stderr}", args.join(" ")))
}

/// Reruns the build script when a path that exists changes.
///
/// Cargo treats a missing path as always changed, so absent refs are not watched.
fn watch(path: &Path) {
    if path.exists() {
        println!("cargo:rerun-if-changed={}", path.display());
    }
}

/// Watches what decides the version: HEAD, the ref it names, packed refs and the index.
fn watch_git_state(repo_root: &Path) {
    let dirs = git_required(
        repo_root,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-dir",
            "--git-common-dir",
        ],
    );
    let mut dirs = dirs.lines().map(PathBuf::from);
    let (Some(git_dir), Some(common_dir)) = (dirs.next(), dirs.next()) else {
        panic!("`git rev-parse --git-dir --git-common-dir` printed fewer than two paths");
    };
    watch(&git_dir.join("HEAD"));
    watch(&git_dir.join("index"));
    watch(&common_dir.join("packed-refs"));
    // `-q` makes a detached HEAD exit non-zero with empty stderr; HEAD is then the only input.
    match git(repo_root, &["symbolic-ref", "-q", "HEAD"]) {
        Ok(reference) => watch(&common_dir.join(reference)),
        Err(stderr) if stderr.trim().is_empty() => {}
        Err(stderr) => panic!("`git symbolic-ref -q HEAD` failed: {stderr}"),
    }
}

/// Returns whether tracked files in `repo_root` differ from `HEAD`.
fn is_dirty(repo_root: &Path) -> bool {
    let status = Command::new("git")
        .args(["diff-index", "--quiet", "HEAD", "--"])
        .current_dir(repo_root)
        .status()
        .unwrap_or_else(|error| panic!("failed to run `git diff-index`: {error}"));
    match status.code() {
        Some(0) => false,
        Some(1) => true,
        _ => panic!("`git diff-index --quiet HEAD --` failed with {status}"),
    }
}

/// Computes the version of a build from a git checkout.
fn checkout_version(repo_root: &Path, release_version: &str) -> String {
    let dirty = is_dirty(repo_root);
    // Not being at a tag is the common case, so describe's failure means "unreleased".
    let tag = git(repo_root, &["describe", "--tags", "--exact-match", "HEAD"]).ok();
    if !dirty && tag.as_deref() == Some(format!("v{release_version}").as_str()) {
        return release_version.to_owned();
    }
    let sha = git_required(repo_root, &["rev-parse", "--short=10", "HEAD"]);
    if dirty {
        format!("{release_version}-dev+{sha}.dirty")
    } else {
        format!("{release_version}-dev+{sha}")
    }
}

fn main() {
    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let repo_root = manifest_dir
        .ancestors()
        .nth(2)
        .expect("bsmr_build_info lives two levels under repo root");
    let version_path = repo_root.join("VERSION");

    println!("cargo:rerun-if-changed={}", version_path.display());
    println!("cargo:rerun-if-env-changed=BSMR_SET_EXPLICIT_VERSION");
    println!("cargo:rerun-if-env-changed=CARGO_DIST_TARGET");

    let release_version = fs::read_to_string(&version_path)
        .expect("VERSION file must exist at repository root")
        .trim()
        .to_owned();
    let version = if env::var_os("CARGO_DIST_TARGET").is_some() {
        release_version
    } else {
        match git(repo_root, &["rev-parse", "--is-inside-work-tree"]) {
            Ok(_) => {
                watch_git_state(repo_root);
                checkout_version(repo_root, &release_version)
            }
            // A source tree without git history carries only its release version.
            Err(stderr) if stderr.contains("not a git repository") => release_version,
            Err(stderr) => panic!("`git rev-parse --is-inside-work-tree` failed: {stderr}"),
        }
    };
    println!("cargo:rustc-env=BSMR_BUILD_VERSION={version}");
}
