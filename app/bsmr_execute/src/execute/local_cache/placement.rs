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
    /// Hard-linked objects are sealed with fs-verity, so no output can be written through.
    pub fs_verity: bool,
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
        if self.fs_verity {
            write!(f, ", fs-verity")?;
        }
        write!(f, ")")
    }
}

impl LocalCachePlacement {
    /// Selects restoration for outputs under `output_root` from a cache rooted at `cache_root`.
    ///
    /// Links and clones cannot cross filesystems, so separate filesystems copy.
    pub fn select(cache_root: &Path, output_root: &Path) -> bsmr_error::Result<Self> {
        for root in [cache_root, output_root] {
            std::fs::create_dir_all(root)
                .map_err(|error| io_error("create directory", root, error))?;
        }
        let mut placement = match std::env::var_os(OVERRIDE_VARIABLE) {
            Some(value) => Self {
                materialization: parse_override(&value)?,
                reason: PlacementReason::Override,
                fs_verity: false,
            },
            None => Self::select_for_platform(cache_root, output_root)?,
        };
        placement.fs_verity = placement.materialization == LocalCacheMaterialization::Hardlink
            && supports_fs_verity(cache_root)?;
        Ok(placement)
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
                fs_verity: false,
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
            fs_verity: false,
        })
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn select_for_platform(_cache_root: &Path, _output_root: &Path) -> bsmr_error::Result<Self> {
        Ok(Self {
            materialization: LocalCacheMaterialization::Copy,
            reason: PlacementReason::UnsupportedPlatform,
            fs_verity: false,
        })
    }
}

/// Reports whether the filesystem under `cache_root` has the verity feature, by sealing a probe.
///
/// ext4 enables verity per filesystem (`mkfs.ext4 -O verity`) and records it only in its
/// superblock, so a probe is the one unprivileged test. Any refusal other than "not supported"
/// is an error rather than an answer.
#[cfg(target_os = "linux")]
fn supports_fs_verity(cache_root: &Path) -> bsmr_error::Result<bool> {
    let probe = cache_root.join(format!(".fs-verity-probe.{}", std::process::id()));
    std::fs::write(&probe, b"probe").map_err(|error| io_error("write", &probe, error))?;
    let sealed =
        std::fs::File::open(&probe).and_then(|file| bsmr_fs::fs_util::enable_fs_verity(&file));
    std::fs::remove_file(&probe).map_err(|error| io_error("remove", &probe, error))?;
    match sealed.map_err(|error| io_error("probe fs-verity", &probe, error))? {
        bsmr_fs::fs_util::FsVeritySeal::Sealed => Ok(true),
        bsmr_fs::fs_util::FsVeritySeal::Unsupported => Ok(false),
    }
}

/// fs-verity is a Linux feature.
#[cfg(not(target_os = "linux"))]
fn supports_fs_verity(_cache_root: &Path) -> bsmr_error::Result<bool> {
    Ok(false)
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
