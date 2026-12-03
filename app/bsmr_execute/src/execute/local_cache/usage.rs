//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Records the cache-wide byte count that decides when collection runs.

//! Collection records the exact size it leaves, and each process adds the bytes it published
//! since its last record. Reading the record replaces walking the cache to decide whether to
//! collect. Additions hold the shared cache lock, so a collection's exact count is never
//! overwritten by an addition that began before it.

use std::fs;
use std::fs::File;
use std::fs::OpenOptions;
use std::io::Read;
use std::io::Seek;
use std::io::SeekFrom;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::Ordering;

use super::LocalActionCache;
use super::LocalCacheError;
use super::inventory::stored_bytes;
use super::io_error;

const USAGE_FILE: &str = "usage";

impl LocalActionCache {
    /// Returns the recorded cache size, or `None` before any collection has recorded one.
    pub(crate) fn recorded_usage(&self) -> bsmr_error::Result<Option<u64>> {
        let _lock = self.shared_lock()?;
        let path = self.root.join(USAGE_FILE);
        let mut file = match File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_error("open cache usage", &path, error)),
        };
        fs4::fs_std::FileExt::lock_shared(&file)
            .map_err(|error| io_error("lock cache usage", &path, error))?;
        read_usage(&mut file, &path)
    }

    /// Records the size of the stored files when no collection has recorded one yet.
    ///
    /// Sizes come from directory metadata under the shared lock, so builds keep reading and
    /// publishing while the cache is counted once.
    pub(crate) fn record_counted_usage(&self) -> bsmr_error::Result<u64> {
        let _lock = self.shared_lock()?;
        let path = self.root.join(USAGE_FILE);
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|error| io_error("open cache usage", &path, error))?;
        fs4::fs_std::FileExt::lock_exclusive(&file)
            .map_err(|error| io_error("lock cache usage", &path, error))?;
        if let Some(recorded) = read_usage(&mut file, &path)? {
            return Ok(recorded);
        }
        let counted = stored_bytes(&self.root)?;
        self.unrecorded_bytes.store(0, Ordering::Relaxed);
        write_usage(&mut file, &path, counted)?;
        Ok(counted)
    }

    /// Adds the bytes this process published since its last record to the cache-wide count.
    ///
    /// Before any collection has recorded a count there is nothing to add to, so the next
    /// collection's exact count covers these bytes.
    pub fn record_usage(&self) -> bsmr_error::Result<()> {
        if self.unrecorded_bytes.load(Ordering::Relaxed) == 0 {
            return Ok(());
        }
        let _lock = self.shared_lock()?;
        let path = self.root.join(USAGE_FILE);
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|error| io_error("open cache usage", &path, error))?;
        fs4::fs_std::FileExt::lock_exclusive(&file)
            .map_err(|error| io_error("lock cache usage", &path, error))?;
        let delta = self.unrecorded_bytes.swap(0, Ordering::Relaxed);
        let Some(recorded) = read_usage(&mut file, &path)? else {
            return Ok(());
        };
        let total = recorded.saturating_add(delta);
        write_usage(&mut file, &path, total)?;
        self.estimated_bytes.store(total, Ordering::Relaxed);
        Ok(())
    }

    /// Records the exact size a collection leaves, while the collection holds the cache
    /// exclusively.
    pub(super) fn record_collected_usage(&self, remaining_bytes: u64) -> bsmr_error::Result<()> {
        let path = self.root.join(USAGE_FILE);
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|error| io_error("open cache usage", &path, error))?;
        write_usage(&mut file, &path, remaining_bytes)?;
        self.unrecorded_bytes.store(0, Ordering::Relaxed);
        self.record_collected_bytes(remaining_bytes);
        Ok(())
    }
}

/// Reads a decimal byte count; an empty record means no collection has recorded one.
fn read_usage(file: &mut File, path: &Path) -> bsmr_error::Result<Option<u64>> {
    let mut text = String::new();
    file.read_to_string(&mut text)
        .map_err(|error| io_error("read cache usage", path, error))?;
    if text.is_empty() {
        return Ok(None);
    }
    text.trim()
        .parse::<u64>()
        .map(Some)
        .map_err(|_| LocalCacheError::Usage(path.to_owned()).into())
}

fn write_usage(file: &mut File, path: &Path, bytes: u64) -> bsmr_error::Result<()> {
    file.set_len(0)
        .and_then(|()| file.seek(SeekFrom::Start(0)).map(|_| ()))
        .and_then(|()| file.write_all(bytes.to_string().as_bytes()))
        .map_err(|error| io_error("write cache usage", path, error))?;
    drop(fs::File::sync_data(file));
    Ok(())
}
