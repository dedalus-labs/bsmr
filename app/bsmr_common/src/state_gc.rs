//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Bounds per-user Bessemer state storage, reclaims stale scratch directories, and migrates legacy cache roots.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;
use std::time::SystemTime;

use bsmr_error::bsmr_error;
use bsmr_fs::paths::abs_norm_path::AbsNormPath;
use fs4::fs_std::FileExt;

use crate::invocation_roots::home_bsmr_dir;
use crate::invocation_roots::project_state_key;

/// Environment override for the inactive-checkouts byte budget under `~/.bsmr/checkouts`.
const CHECKOUTS_MAX_BYTES_ENV: &str = "BSMR_CHECKOUTS_MAX_BYTES";

/// Environment override for the HTTP cache byte budget under `~/.bsmr/http-v1`.
const HTTP_CACHE_MAX_BYTES_ENV: &str = "BSMR_HTTP_CACHE_MAX_BYTES";

/// Default byte budget for inactive checkout output trees (10 GiB).
const DEFAULT_CHECKOUTS_MAX_BYTES: u64 = 10 * 1024 * 1024 * 1024;

/// Default byte budget for verified HTTP downloads (2 GiB).
const DEFAULT_HTTP_CACHE_MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Known subdirectories migrated from older releases' OS cache root into `~/.bsmr`.
const LEGACY_CACHE_STORES: [&str; 3] = ["action-v1", "http-v1", "cargo"];

/// Metadata file storing a checkout's canonical project root path.
const CHECKOUT_ROOT_FILE: &str = ".checkout-root";

/// Non-blocking cross-daemon lock file guarding `~/.bsmr` maintenance.
const MAINTENANCE_LOCK_FILE: &str = ".maintenance.lock";

/// Minimum age before an unattributed checkout directory can be evicted by budget.
const RECENT_CHECKOUT_GRACE: Duration = Duration::from_secs(60);

/// Summary of state-root maintenance performed during daemon startup.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct StateMaintenanceReport {
    /// Legacy stores moved or merged out of `dirs::cache_dir()/bsmr`.
    pub migrated_stores: usize,
    /// Leftover entries removed from the current checkout's `tmp/` directory.
    pub removed_tmp_entries: usize,
    /// Deleted or oldest inactive checkout output directories removed.
    pub removed_checkouts: usize,
    /// Oldest verified HTTP cache files removed to stay within budget.
    pub removed_http_blobs: usize,
    /// Approximate bytes reclaimed across `tmp/`, checkouts, and `http-v1`.
    pub reclaimed_bytes: u64,
}

/// Maintains `~/.bsmr` during daemon startup without blocking concurrent daemons.
///
/// Sweeps leftover entries in `current_tmp_dir`, records `project_root` for the active
/// checkout, migrates legacy `dirs::cache_dir()/bsmr` stores, removes checkouts whose
/// project roots no longer exist, and enforces byte budgets on inactive checkouts and
/// `~/.bsmr/http-v1`.
pub fn maintain_state_root(
    project_root: &AbsNormPath,
    current_tmp_dir: &AbsNormPath,
) -> bsmr_error::Result<StateMaintenanceReport> {
    let mut report = StateMaintenanceReport::default();
    let (removed_tmp, reclaimed_tmp) = sweep_tmp_dir(current_tmp_dir.as_path())?;
    report.removed_tmp_entries = removed_tmp;
    report.reclaimed_bytes = report.reclaimed_bytes.saturating_add(reclaimed_tmp);

    let state_root = home_bsmr_dir()?.as_path();
    fs::create_dir_all(state_root)?;

    let current_key = project_state_key(project_root);
    record_checkout_root(state_root, &current_key, project_root.as_path())?;

    let lock_path = state_root.join(MAINTENANCE_LOCK_FILE);
    let lock_file = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)?;
    match FileExt::try_lock_exclusive(&lock_file) {
        Ok(()) => {}
        Err(error) if is_lock_contended(&error) => return Ok(report),
        Err(error) => return Err(error.into()),
    }

    let checkouts_budget = parse_byte_budget(CHECKOUTS_MAX_BYTES_ENV, DEFAULT_CHECKOUTS_MAX_BYTES)?;
    let http_budget = parse_byte_budget(HTTP_CACHE_MAX_BYTES_ENV, DEFAULT_HTTP_CACHE_MAX_BYTES)?;

    report.migrated_stores = migrate_legacy_cache_root(state_root)?;

    let (removed_checkouts, reclaimed_checkouts) =
        collect_checkouts(state_root, &current_key, checkouts_budget)?;
    report.removed_checkouts = removed_checkouts;
    report.reclaimed_bytes = report.reclaimed_bytes.saturating_add(reclaimed_checkouts);

    let (removed_http, reclaimed_http) = collect_http_cache(state_root, http_budget)?;
    report.removed_http_blobs = removed_http;
    report.reclaimed_bytes = report.reclaimed_bytes.saturating_add(reclaimed_http);

    let _ = FileExt::unlock(&lock_file);
    Ok(report)
}

/// Returns whether a failed non-blocking file lock means another process holds it.
fn is_lock_contended(error: &io::Error) -> bool {
    error.raw_os_error() == fs4::lock_contended_error().raw_os_error()
}

/// Parses an optional exact-byte environment override, failing closed on invalid syntax.
fn parse_byte_budget(var: &str, default: u64) -> bsmr_error::Result<u64> {
    let Some(raw) = std::env::var_os(var) else {
        return Ok(default);
    };
    let text = raw.to_string_lossy();
    text.trim().parse::<u64>().map_err(|_| {
        bsmr_error!(
            bsmr_error::ErrorTag::Input,
            "Invalid {var} value `{text}`; set it to a non-negative integer byte count"
        )
    })
}

/// Removes leftover action scratch entries under `tmp_dir` while preserving the directory itself.
fn sweep_tmp_dir(tmp_dir: &Path) -> bsmr_error::Result<(usize, u64)> {
    let entries = match fs::read_dir(tmp_dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok((0, 0)),
        Err(error) => return Err(error.into()),
    };
    let mut removed = 0usize;
    let mut reclaimed = 0u64;
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        let bytes = path_bytes(&path);
        remove_entry(&path)?;
        removed += 1;
        reclaimed = reclaimed.saturating_add(bytes);
    }
    Ok((removed, reclaimed))
}

/// Persists the canonical project root beside a checkout's output directory.
fn record_checkout_root(
    state_root: &Path,
    checkout_key: &str,
    project_root: &Path,
) -> bsmr_error::Result<()> {
    let checkout_dir = state_root.join("checkouts").join(checkout_key);
    fs::create_dir_all(&checkout_dir)?;
    let target = checkout_dir.join(CHECKOUT_ROOT_FILE);
    let temp = checkout_dir.join(format!("{CHECKOUT_ROOT_FILE}.tmp.{}", std::process::id()));
    fs::write(&temp, project_root.as_os_str().as_encoded_bytes())?;
    fs::rename(&temp, &target)?;
    Ok(())
}

/// Moves or merges legacy `dirs::cache_dir()/bsmr` stores into `~/.bsmr` and removes the old root when empty.
fn migrate_legacy_cache_root(state_root: &Path) -> bsmr_error::Result<usize> {
    let Some(cache_dir) = dirs::cache_dir() else {
        return Ok(0);
    };
    let legacy_root = cache_dir.join("bsmr");
    if !legacy_root.is_dir() {
        return Ok(0);
    }
    if let (Ok(legacy_canon), Ok(state_canon)) =
        (fs::canonicalize(&legacy_root), fs::canonicalize(state_root))
        && legacy_canon == state_canon
    {
        return Ok(0);
    }

    let custom_action_dir = std::env::var_os("BSMR_LOCAL_CACHE_DIR").map(PathBuf::from);
    let custom_http_dir = std::env::var_os("BSMR_HTTP_CACHE_DIR").map(PathBuf::from);

    let mut migrated = 0usize;
    for store in LEGACY_CACHE_STORES {
        let src = legacy_root.join(store);
        if !src.exists() {
            continue;
        }
        if store == "action-v1"
            && custom_action_dir
                .as_ref()
                .is_some_and(|dir| dir.starts_with(&legacy_root))
        {
            continue;
        }
        if store == "http-v1"
            && custom_http_dir
                .as_ref()
                .is_some_and(|dir| dir.starts_with(&legacy_root))
        {
            continue;
        }
        let dst = state_root.join(store);
        if !dst.exists() {
            if fs::rename(&src, &dst).is_err() {
                merge_directory_tree(&src, &dst)?;
                remove_entry(&src)?;
            }
        } else {
            merge_directory_tree(&src, &dst)?;
            remove_entry(&src)?;
        }
        migrated += 1;
    }

    // Remove legacy_root only if completely empty so unknown user files are never deleted.
    let _ = fs::remove_dir(&legacy_root);
    Ok(migrated)
}

/// Moves missing entries from `src` into `dst` without overwriting existing files in `dst`.
fn merge_directory_tree(src: &Path, dst: &Path) -> bsmr_error::Result<()> {
    let metadata = fs::symlink_metadata(src)?;
    if !metadata.is_dir() {
        if !dst.exists() {
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)?;
            }
            if fs::rename(src, dst).is_err() && metadata.is_file() {
                fs::copy(src, dst)?;
            }
        }
        return Ok(());
    }
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let child_src = entry.path();
        let child_dst = dst.join(entry.file_name());
        if !child_dst.exists() && fs::rename(&child_src, &child_dst).is_ok() {
            continue;
        }
        merge_directory_tree(&child_src, &child_dst)?;
    }
    Ok(())
}

/// Reclaims deleted checkouts and evicts oldest inactive checkouts above `max_bytes`.
fn collect_checkouts(
    state_root: &Path,
    current_key: &str,
    max_bytes: u64,
) -> bsmr_error::Result<(usize, u64)> {
    let checkouts_dir = state_root.join("checkouts");
    let entries = match fs::read_dir(&checkouts_dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok((0, 0)),
        Err(error) => return Err(error.into()),
    };

    let now = SystemTime::now();
    let mut removed = 0usize;
    let mut reclaimed = 0u64;
    let mut inactive: Vec<(SystemTime, u64, PathBuf)> = Vec::new();

    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        if name == OsStr::new(current_key) {
            continue;
        }
        let path = entry.path();
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let recorded_root = read_checkout_root(&path);
        if let Some(ref root) = recorded_root
            && checkout_has_live_daemon(state_root, root)
        {
            continue;
        }
        if let Some(ref root) = recorded_root
            && !root.exists()
        {
            let bytes = path_bytes(&path);
            remove_entry(&path)?;
            removed += 1;
            reclaimed = reclaimed.saturating_add(bytes);
            continue;
        }
        let mtime = directory_activity_time(&path);
        if recorded_root.is_none()
            && now.duration_since(mtime).unwrap_or(Duration::ZERO) < RECENT_CHECKOUT_GRACE
        {
            continue;
        }
        let bytes = path_bytes(&path);
        inactive.push((mtime, bytes, path));
    }

    let mut total_bytes: u64 = inactive.iter().map(|(_, bytes, _)| *bytes).sum();
    inactive.sort_by_key(|(mtime, _, _)| *mtime);
    for (_, bytes, path) in inactive {
        if total_bytes <= max_bytes {
            break;
        }
        remove_entry(&path)?;
        total_bytes = total_bytes.saturating_sub(bytes);
        removed += 1;
        reclaimed = reclaimed.saturating_add(bytes);
    }

    Ok((removed, reclaimed))
}

/// Reads the recorded project root path from a checkout directory if present and valid.
fn read_checkout_root(checkout_dir: &Path) -> Option<PathBuf> {
    let bytes = fs::read(checkout_dir.join(CHECKOUT_ROOT_FILE)).ok()?;
    if bytes.is_empty() {
        return None;
    }
    let text = String::from_utf8(bytes).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(PathBuf::from(trimmed))
}

/// Returns whether any isolation directory for `project_root` holds an active `bsmrd.lock`.
fn checkout_has_live_daemon(state_root: &Path, project_root: &Path) -> bool {
    let Some(daemon_base) = daemon_base_dir(state_root, project_root) else {
        return false;
    };
    let Ok(entries) = fs::read_dir(&daemon_base) else {
        return false;
    };
    for entry in entries.flatten() {
        let lock_path = entry.path().join("bsmrd.lock");
        let Ok(file) = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&lock_path)
        else {
            continue;
        };
        match FileExt::try_lock_exclusive(&file) {
            Ok(()) => {
                let _ = FileExt::unlock(&file);
            }
            Err(error) if is_lock_contended(&error) => return true,
            Err(_) => return true,
        }
    }
    false
}

/// Computes `~/.bsmr/bsmrd/<project_root>` for checking per-isolation daemon locks.
fn daemon_base_dir(state_root: &Path, project_root: &Path) -> Option<PathBuf> {
    #[cfg(unix)]
    {
        let rel = project_root.strip_prefix("/").ok()?;
        Some(state_root.join("bsmrd").join(rel))
    }
    #[cfg(not(unix))]
    {
        let _ = (state_root, project_root);
        None
    }
}

/// Evicts oldest verified HTTP cache blobs under `~/.bsmr/http-v1` until usage fits `max_bytes`.
fn collect_http_cache(state_root: &Path, max_bytes: u64) -> bsmr_error::Result<(usize, u64)> {
    let http_dir = state_root.join("http-v1");
    if !http_dir.is_dir() {
        return Ok((0, 0));
    }
    let mut files: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
    collect_files(&http_dir, &mut files)?;
    let mut total_bytes: u64 = files.iter().map(|(_, bytes, _)| *bytes).sum();
    if total_bytes <= max_bytes {
        return Ok((0, 0));
    }
    files.sort_by_key(|(mtime, _, _)| *mtime);
    let mut removed = 0usize;
    let mut reclaimed = 0u64;
    for (_, bytes, path) in files {
        if total_bytes <= max_bytes {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            total_bytes = total_bytes.saturating_sub(bytes);
            removed += 1;
            reclaimed = reclaimed.saturating_add(bytes);
            if let Some(parent) = path.parent()
                && parent != http_dir
            {
                let _ = fs::remove_dir(parent);
            }
        }
    }
    Ok((removed, reclaimed))
}

/// Recursively lists regular files under `dir` with their modification times and lengths.
fn collect_files(dir: &Path, out: &mut Vec<(SystemTime, u64, PathBuf)>) -> bsmr_error::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        if meta.is_dir() {
            collect_files(&path, out)?;
        } else if meta.is_file() {
            let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            out.push((mtime, meta.len(), path));
        }
    }
    Ok(())
}

/// Returns the latest observed modification timestamp for a checkout directory.
fn directory_activity_time(dir: &Path) -> SystemTime {
    let mut latest = fs::symlink_metadata(dir)
        .and_then(|meta| meta.modified())
        .unwrap_or(SystemTime::UNIX_EPOCH);
    if let Ok(meta) = fs::symlink_metadata(dir.join(CHECKOUT_ROOT_FILE))
        && let Ok(mtime) = meta.modified()
        && mtime > latest
    {
        latest = mtime;
    }
    latest
}

/// Computes the recursive logical byte size of a file or directory without following symlinks.
fn path_bytes(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if !meta.is_dir() {
        return meta.len();
    }
    let mut total = 0u64;
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    for entry in entries.flatten() {
        total = total.saturating_add(path_bytes(&entry.path()));
    }
    total
}

/// Removes a file, symlink, or directory tree, ignoring entries already absent.
fn remove_entry(path: &Path) -> bsmr_error::Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let result = if meta.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    };
    match result {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}
