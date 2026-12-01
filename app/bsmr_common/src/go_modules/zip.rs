//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Hashes and safely extracts Go module zip archives using the maintained zip crate.

use std::collections::BTreeSet;
use std::fs;
use std::io::Cursor;
use std::io::Read;
use std::path::Component;
use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use sha2::Digest;
use sha2::Sha256;
use zip::ZipArchive;

use super::GoModuleError;
use super::io_err;

/// Computes Go's `dirhash.HashZip` (`h1:`) over a module `.zip` archive.
pub fn hash_zip(bytes: &[u8]) -> Result<String, GoModuleError> {
    let mut archive = ZipArchive::new(Cursor::new(bytes))
        .map_err(|error| GoModuleError::InvalidZip(error.to_string()))?;
    let mut entries = Vec::with_capacity(archive.len());
    let mut seen = BTreeSet::new();
    for index in 0..archive.len() {
        let entry = archive
            .by_index_raw(index)
            .map_err(|error| GoModuleError::InvalidZip(error.to_string()))?;
        let name = entry
            .name()
            .map_err(|error| GoModuleError::InvalidZip(error.to_string()))?
            .into_owned();
        if name.contains('\n') {
            return Err(GoModuleError::UnsafeZipEntry {
                entry: name,
                reason: "filenames with newlines are not supported",
            });
        }
        if !seen.insert(name.clone()) {
            return Err(GoModuleError::InvalidZip(format!(
                "duplicate zip entry `{name}`"
            )));
        }
        entries.push((name, index));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let mut summary = Sha256::new();
    for (name, index) in entries {
        let mut entry = archive
            .by_index(index)
            .map_err(|error| GoModuleError::InvalidZip(error.to_string()))?;
        let mut data = Vec::new();
        entry.read_to_end(&mut data).map_err(|error| {
            GoModuleError::InvalidZip(format!("failed to read `{name}`: {error}"))
        })?;
        let file_hash = hex::encode(Sha256::digest(&data));
        summary.update(format!("{file_hash}  {name}\n").as_bytes());
    }
    Ok(format!("h1:{}", BASE64.encode(summary.finalize())))
}

/// Extracts a verified Go module zip into `dest_dir`, stripping `expected_prefix` (`<mod>@<ver>/`).
pub fn extract_zip_to(
    bytes: &[u8],
    expected_prefix: &str,
    dest_dir: &Path,
) -> Result<(), GoModuleError> {
    let mut archive = ZipArchive::new(Cursor::new(bytes))
        .map_err(|error| GoModuleError::InvalidZip(error.to_string()))?;
    fs::create_dir_all(dest_dir).map_err(|e| io_err("create extracted module dir", dest_dir, e))?;
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|error| GoModuleError::InvalidZip(error.to_string()))?;
        let name = entry
            .name()
            .map_err(|error| GoModuleError::InvalidZip(error.to_string()))?
            .into_owned();
        let is_symlink = entry.is_symlink()
            || entry
                .unix_mode()
                .is_some_and(|mode| (mode & 0o170000) == 0o120000);
        if is_symlink {
            return Err(GoModuleError::UnsafeZipEntry {
                entry: name,
                reason: "symlinks are not allowed in Go module archives",
            });
        }
        let Some(rel) = name.strip_prefix(expected_prefix) else {
            return Err(GoModuleError::UnsafeZipEntry {
                entry: name,
                reason: "entry does not start with expected module@version prefix",
            });
        };
        if entry.is_dir() || name.ends_with('/') {
            continue;
        }
        if rel.is_empty()
            || rel.contains('\\')
            || rel.starts_with('/')
            || Path::new(rel).is_absolute()
            || Path::new(rel)
                .components()
                .any(|c| !matches!(c, Component::Normal(_)))
        {
            return Err(GoModuleError::UnsafeZipEntry {
                entry: name,
                reason: "unsafe relative path in archive",
            });
        }
        let mut data = Vec::new();
        entry.read_to_end(&mut data).map_err(|error| {
            GoModuleError::InvalidZip(format!("failed to read `{name}`: {error}"))
        })?;
        let target = dest_dir.join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| io_err("create parent dir", parent, e))?;
        }
        fs::write(&target, &data).map_err(|e| io_err("write extracted file", &target, e))?;
    }
    Ok(())
}
