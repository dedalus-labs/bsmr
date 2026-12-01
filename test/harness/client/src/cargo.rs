//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Builds the native Cargo workspace fixture and audits the crate source snapshots it leaves behind.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::Ordering;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    detect_panic_or_crash, git_dirty_paths, hash_file, run_with_timeout, truncate_tail,
    wipe_local_caches, AgentState, RunError, AUX_TIMEOUT_SECS, BUILD_TIMEOUT_SECS,
};

/// The committed Cargo workspace, whose root is also its Git repository root.
pub(crate) const CARGO_DIR: &str = "/workspace/cargo";
/// Rust toolchain archives fetched at image build, so builds never reach the network.
pub(crate) const CARGO_HTTP_CACHE_DIR: &str = "/var/lib/bsmr-cargo/http-cache";
/// Crate source snapshots live in directories named `__source_<n>__` below the checkout root.
const SNAPSHOT_PREFIX: &str = "__source_";
/// A violation list longer than this already proves the property false.
const MAX_REPORTED_VIOLATIONS: usize = 16;

#[derive(Deserialize)]
struct CargoBuildParams {
    clean_before: bool,
    wipe_local_cache: bool,
}

/// One file a crate snapshot holds although it lies off that crate's path.
struct Violation {
    snapshot: String,
    package: String,
    file: String,
}

/// Returns a `bsmr` command running in the Cargo workspace against the pre-warmed archives.
pub(crate) fn cargo_bsmr(args: &[&str]) -> Command {
    let mut cmd = Command::new("bsmr");
    cmd.current_dir(CARGO_DIR)
        .env("BSMR_HTTP_CACHE_DIR", CARGO_HTTP_CACHE_DIR)
        .args(args);
    cmd
}

/// Handles a `build_cargo` request: builds every workspace member and audits its snapshots.
pub(crate) fn handle_build_cargo(
    state: &AgentState,
    params: Value,
) -> Result<Value, (i32, String)> {
    let parsed: CargoBuildParams = serde_json::from_value(params)
        .map_err(|e| (-32602, format!("invalid build_cargo params: {e}")))?;
    let _guard = state.cargo_lock.lock().unwrap_or_else(|e| e.into_inner());

    if parsed.clean_before {
        if let Err(RunError::ReaderPanicked(msg)) = run_with_timeout(
            cargo_bsmr(&["clean"]),
            Duration::from_secs(AUX_TIMEOUT_SECS),
        ) {
            return Err((-32000, msg));
        }
    }
    if parsed.wipe_local_cache {
        wipe_local_caches(state);
    }

    state.cargo_daemon_killed.store(false, Ordering::SeqCst);
    state.cargo_build_in_flight.store(true, Ordering::SeqCst);
    let run_result = run_with_timeout(
        cargo_bsmr(&["build", "--show-output=json", "--console", "simple"]),
        Duration::from_secs(BUILD_TIMEOUT_SECS),
    );
    state.cargo_build_in_flight.store(false, Ordering::SeqCst);
    let killed_during = state.cargo_daemon_killed.load(Ordering::SeqCst);

    let (exit_code, signal, stdout, stderr) = match run_result {
        Ok(res) => res,
        Err(RunError::ReaderPanicked(msg)) => return Err((-32000, msg)),
        Err(err) => return Ok(json!({ "outcome": "unknown", "error": err.into_message() })),
    };
    if exit_code != Some(0) {
        return Ok(json!({
            "outcome": "failed",
            "value": {
                "exit_code": exit_code,
                "signal": signal,
                "panicked": detect_panic_or_crash(&stderr, signal),
                "stderr": truncate_tail(&stderr, 4096),
                "daemon_killed_during_build": killed_during,
            }
        }));
    }

    let output_map: BTreeMap<String, String> = match serde_json::from_str(&stdout) {
        Ok(map) => map,
        Err(e) => {
            return Ok(json!({
                "outcome": "unknown",
                "error": format!("failed parsing --show-output=json: {e}; stdout={}", truncate_tail(&stdout, 512)),
            }));
        }
    };
    let mut outputs = BTreeMap::new();
    for (target, path) in output_map {
        let (sha256, size) = match hash_file(Path::new(&path)) {
            Ok(hashed) => hashed,
            Err(err) => return Ok(json!({ "outcome": "unknown", "error": err })),
        };
        outputs.insert(
            target,
            json!({ "path": path, "actual_sha256": sha256, "actual_size": size }),
        );
    }

    let checkouts = state.home_dir.join(".bsmr").join("checkouts");
    let (snapshots, violations) = match audit_snapshots(&checkouts) {
        Ok(audit) => audit,
        Err(err) => return Ok(json!({ "outcome": "unknown", "error": err })),
    };
    let git_dirty = match git_dirty_paths(CARGO_DIR) {
        Ok(paths) => paths,
        Err(RunError::ReaderPanicked(msg)) => return Err((-32000, msg)),
        Err(err) => return Ok(json!({ "outcome": "unknown", "error": err.into_message() })),
    };

    Ok(json!({
        "outcome": "ok",
        "value": {
            "outputs": outputs,
            "snapshots": snapshots,
            "scope_violations": violations
                .iter()
                .take(MAX_REPORTED_VIOLATIONS)
                .map(|v| json!({ "snapshot": v.snapshot, "package": v.package, "file": v.file }))
                .collect::<Vec<_>>(),
            "scope_violation_count": violations.len(),
            "git_dirty": git_dirty,
            "daemon_killed_during_build": killed_during,
        }
    }))
}

/// Counts every crate source snapshot under `checkouts` and lists files off each crate's path.
///
/// A snapshot holds the crate's package directory, files in its ancestor directories (where
/// Cargo reads workspace manifests and configuration) and nothing else. The package is the
/// deepest directory in the snapshot with a `Cargo.toml`, since ancestors are shallower.
fn audit_snapshots(checkouts: &Path) -> Result<(usize, Vec<Violation>), String> {
    let mut roots = Vec::new();
    collect_snapshot_roots(checkouts, &mut roots)?;
    let mut violations = Vec::new();
    for root in &roots {
        let mut files = Vec::new();
        collect_files(root, root, &mut files)?;
        let package = files
            .iter()
            .filter(|f| f.ends_with("Cargo.toml"))
            .map(|f| parent_of(f))
            .max_by_key(|dir| dir.matches('/').count() + usize::from(!dir.is_empty()))
            .unwrap_or_default();
        for file in files {
            if !on_package_path(&parent_of(&file), &package) {
                violations.push(Violation {
                    snapshot: root.display().to_string(),
                    package: package.clone(),
                    file,
                });
            }
        }
    }
    Ok((roots.len(), violations))
}

/// Finds each `__source_<n>__/<config>/source` directory below `dir`.
fn collect_snapshot_roots(dir: &Path, roots: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("read {}: {e}", dir.display())),
    };
    for entry in entries {
        let entry = entry.map_err(|e| format!("read {}: {e}", dir.display()))?;
        let file_type = entry
            .file_type()
            .map_err(|e| format!("stat {}: {e}", entry.path().display()))?;
        if !file_type.is_dir() {
            continue;
        }
        let path = entry.path();
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with(SNAPSHOT_PREFIX)
        {
            for config in
                fs::read_dir(&path).map_err(|e| format!("read {}: {e}", path.display()))?
            {
                let source = config
                    .map_err(|e| format!("read {}: {e}", path.display()))?
                    .path()
                    .join("source");
                if source.is_dir() {
                    roots.push(source);
                }
            }
        } else {
            collect_snapshot_roots(&path, roots)?;
        }
    }
    Ok(())
}

/// Lists every non-directory entry below `dir` as a path relative to `root`.
fn collect_files(root: &Path, dir: &Path, files: &mut Vec<String>) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| format!("read {}: {e}", dir.display()))? {
        let entry = entry.map_err(|e| format!("read {}: {e}", dir.display()))?;
        let path = entry.path();
        if entry
            .file_type()
            .map_err(|e| format!("stat {}: {e}", path.display()))?
            .is_dir()
        {
            collect_files(root, &path, files)?;
        } else {
            let relative = path
                .strip_prefix(root)
                .map_err(|e| format!("relativize {}: {e}", path.display()))?;
            files.push(relative.to_string_lossy().into_owned());
        }
    }
    Ok(())
}

/// Returns the directory part of a relative path, empty for a file at the root.
fn parent_of(file: &str) -> String {
    file.rsplit_once('/')
        .map(|(dir, _)| dir.to_owned())
        .unwrap_or_default()
}

/// Whether `directory` is the package, one of its ancestors, or inside it.
fn on_package_path(directory: &str, package: &str) -> bool {
    directory.is_empty()
        || package.is_empty()
        || directory == package
        || package.starts_with(&format!("{directory}/"))
        || directory.starts_with(&format!("{package}/"))
}
