//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Chooses how restored cache objects reach the output tree from the filesystem both share.

use std::ffi::OsStr;
use std::fmt;
use std::path::Path;

use bsmr_fs::paths::abs_path::AbsPath;

use super::LocalCacheError;
use super::LocalCacheMaterialization;
use super::io_error;

/// The restoration each filesystem supports when the cache and the outputs share it.
///
/// Clones keep restored outputs writable without touching the cached bytes. ext4 cannot clone,
/// so its outputs share the cached inode read-only. Every filesystem missing here copies.
const SHARED_FILESYSTEM_RESTORATION: &[(&str, LocalCacheMaterialization)] = &[
    ("apfs", LocalCacheMaterialization::Reflink),
    ("btrfs", LocalCacheMaterialization::Reflink),
    ("xfs", LocalCacheMaterialization::Reflink),
    ("ext4", LocalCacheMaterialization::Hardlink),
];

/// Names the variable that overrides the filesystem's restoration.
const OVERRIDE_VARIABLE: &str = "BSMR_LOCAL_CACHE_MATERIALIZATION";

/// The restoration a daemon uses, with the facts that chose it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LocalCachePlacement {
    pub materialization: LocalCacheMaterialization,
    pub reason: PlacementReason,
}

/// Why a daemon restores cache objects the way it does.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PlacementReason {
    Override,
    Filesystem(String),
    SeparateFilesystems,
    UnsupportedPlatform,
}

impl fmt::Display for LocalCachePlacement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} (", self.materialization)?;
        match &self.reason {
            PlacementReason::Override => write!(f, "{OVERRIDE_VARIABLE}"),
            PlacementReason::Filesystem(name) => write!(f, "{name}"),
            PlacementReason::SeparateFilesystems => {
                write!(f, "cache and outputs on different filesystems")
            }
            PlacementReason::UnsupportedPlatform => write!(f, "no filesystem identity"),
        }?;
        write!(f, ")")
    }
}

impl LocalCachePlacement {
    /// Selects restoration for outputs under `output_root` from a cache rooted at `cache_root`.
    ///
    /// Links and clones cannot cross filesystems, so separate filesystems copy.
    pub fn select(cache_root: &Path, output_root: &Path) -> bsmr_error::Result<Self> {
        if let Some(value) = std::env::var_os(OVERRIDE_VARIABLE) {
            return Ok(Self {
                materialization: parse_override(&value)?,
                reason: PlacementReason::Override,
            });
        }
        for root in [cache_root, output_root] {
            std::fs::create_dir_all(root)
                .map_err(|error| io_error("create directory", root, error))?;
        }
        Self::select_for_platform(cache_root, output_root)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn select_for_platform(cache_root: &Path, output_root: &Path) -> bsmr_error::Result<Self> {
        use std::os::unix::fs::MetadataExt;

        let device = |root: &Path| {
            std::fs::metadata(root)
                .map(|metadata| metadata.dev())
                .map_err(|error| io_error("inspect", root, error))
        };
        if device(cache_root)? != device(output_root)? {
            return Ok(Self {
                materialization: LocalCacheMaterialization::Copy,
                reason: PlacementReason::SeparateFilesystems,
            });
        }
        let name = bsmr_fs::fs_util::filesystem_name(AbsPath::new(output_root)?)?;
        let materialization = SHARED_FILESYSTEM_RESTORATION
            .iter()
            .find(|(filesystem, _)| *filesystem == name)
            .map_or(LocalCacheMaterialization::Copy, |(_, restoration)| {
                *restoration
            });
        Ok(Self {
            materialization,
            reason: PlacementReason::Filesystem(name),
        })
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn select_for_platform(_cache_root: &Path, _output_root: &Path) -> bsmr_error::Result<Self> {
        Ok(Self {
            materialization: LocalCacheMaterialization::Copy,
            reason: PlacementReason::UnsupportedPlatform,
        })
    }
}

/// Parses an explicit restoration override.
fn parse_override(value: &OsStr) -> bsmr_error::Result<LocalCacheMaterialization> {
    match value.to_str() {
        Some("copy") => Ok(LocalCacheMaterialization::Copy),
        Some("reflink") => Ok(LocalCacheMaterialization::Reflink),
        Some("hardlink") => Ok(LocalCacheMaterialization::Hardlink),
        _ => Err(LocalCacheError::UnsupportedMaterialization {
            value: value.to_owned(),
        }
        .into()),
    }
}
