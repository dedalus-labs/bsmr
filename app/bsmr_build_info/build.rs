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

/// Resolves the Git directory for both normal clones and linked worktrees.
fn resolve_git_dir(repo_root: &Path) -> Option<PathBuf> {
    let dot_git = repo_root.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    let contents = fs::read_to_string(&dot_git).ok()?;
    let rel = contents.trim().strip_prefix("gitdir:")?.trim();
    let path = PathBuf::from(rel);
    Some(if path.is_absolute() {
        path
    } else {
        repo_root.join(path)
    })
}

/// Emits Cargo rerun directives for the current Git HEAD and ref.
fn watch_git_head(git_dir: &Path) {
    let head = git_dir.join("HEAD");
    println!("cargo:rerun-if-changed={}", head.display());
    let Ok(contents) = fs::read_to_string(&head) else {
        return;
    };
    let Some(reference) = contents.trim().strip_prefix("ref:") else {
        return;
    };
    let reference = reference.trim();
    let ref_path = git_dir.join(reference);
    if ref_path.exists() {
        println!("cargo:rerun-if-changed={}", ref_path.display());
        return;
    }
    if let Ok(common) = fs::read_to_string(git_dir.join("commondir")) {
        let common_dir = git_dir.join(common.trim());
        let packed = common_dir.join("packed-refs");
        if packed.exists() {
            println!("cargo:rerun-if-changed={}", packed.display());
        }
        let common_ref = common_dir.join(reference);
        if common_ref.exists() {
            println!("cargo:rerun-if-changed={}", common_ref.display());
        }
    }
}

/// Runs a Git command inside `repo_root` and returns trimmed stdout on success.
fn git_stdout(repo_root: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(repo_root)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    Some(text.trim().to_owned())
}

/// Returns whether tracked files in `repo_root` differ from `HEAD`.
fn is_dirty(repo_root: &Path) -> bool {
    Command::new("git")
        .args(["diff-index", "--quiet", "HEAD", "--"])
        .current_dir(repo_root)
        .status()
        .is_ok_and(|status| !status.success())
}

/// Computes the build version string for a Cargo build.
fn compute_version(repo_root: &Path, release_version: &str) -> String {
    if env::var_os("CARGO_DIST_TARGET").is_some() {
        return release_version.to_owned();
    }
    let expected_tag = format!("v{release_version}");
    let dirty = is_dirty(repo_root);
    if !dirty
        && git_stdout(repo_root, &["describe", "--tags", "--exact-match", "HEAD"]).as_deref()
            == Some(expected_tag.as_str())
    {
        return release_version.to_owned();
    }
    match git_stdout(repo_root, &["rev-parse", "--short=10", "HEAD"]) {
        Some(sha) if !sha.is_empty() => {
            if dirty {
                format!("{release_version}-dev+{sha}.dirty")
            } else {
                format!("{release_version}-dev+{sha}")
            }
        }
        _ => format!("{release_version}-dev"),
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

    if let Some(git_dir) = resolve_git_dir(repo_root) {
        watch_git_head(&git_dir);
    }

    let release_version = fs::read_to_string(&version_path)
        .expect("VERSION file must exist at repository root")
        .trim()
        .to_owned();
    let version = compute_version(repo_root, &release_version);
    println!("cargo:rustc-env=BSMR_BUILD_VERSION={version}");
}
