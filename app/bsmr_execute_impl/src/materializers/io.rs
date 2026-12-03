//===----------------------------------------------------------------------===//
// Upstream-Source: facebook/buck2@1560aca2002865cd73d7cafb22c705cfb640b2bc
// Modifications Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is dual-licensed under either the MIT license found in the
 * LICENSE-MIT file in the root directory of this source tree or the Apache
 * License, Version 2.0 found in the LICENSE-APACHE file in the root directory
 * of this source tree. You may select, at your option, one of the
 * above-listed licenses.
 */

use std::io;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use bsmr_core::fs::project::ProjectRoot;
use bsmr_core::fs::project_rel_path::ProjectRelativePathBuf;
use bsmr_directory::directory::directory::Directory;
use bsmr_directory::directory::entry::DirectoryEntry;
use bsmr_execute::directory::ActionDirectory;
use bsmr_execute::directory::ActionDirectoryEntry;
use bsmr_execute::directory::ActionDirectoryMember;
use bsmr_execute::directory::ActionDirectoryRef;
use bsmr_execute::directory::ActionSharedDirectory;
use bsmr_execute::execute::blocking::IoRequest;
use bsmr_execute::materialize::materializer::CopiedFileMode;
use bsmr_fs::error::IoError;
use bsmr_fs::error::IoErrorSource;
use bsmr_fs::error::IoResultExt;
use bsmr_fs::fs_util;
use bsmr_fs::paths::abs_norm_path::AbsNormPath;
use bsmr_fs::paths::abs_norm_path::AbsNormPathBuf;
use bsmr_hash::StdBsmrHashMap;

/// Typed errors returned when a content-addressed output cannot be hard-linked.
#[derive(Debug, bsmr_error::Error)]
#[bsmr(tag = Environment)]
enum HardLinkMaterializationError {
    #[error(
        "Cannot hard-link content-addressed output `{src}` to `{dest}` because they are on different filesystems; keep the build output root on a single filesystem"
    )]
    CrossDevice {
        src: AbsNormPathBuf,
        dest: AbsNormPathBuf,
    },
    #[error(
        "Cannot hard-link content-addressed output `{src}` to `{dest}` because the filesystem does not support hard links ({source}); place the build output root on a filesystem that supports hard links"
    )]
    Unsupported {
        src: AbsNormPathBuf,
        dest: AbsNormPathBuf,
        #[source]
        source: io::Error,
    },
    #[error("Cannot hard-link `{src}` to `{dest}` because the source is not a regular file")]
    NotRegularFile {
        src: AbsNormPathBuf,
        dest: AbsNormPathBuf,
    },
    #[error("Cannot hard-link `{src}` to `{dest}` because the destination has no parent directory")]
    MissingParent {
        src: AbsNormPathBuf,
        dest: AbsNormPathBuf,
    },
}

pub struct MaterializeTreeStructure {
    pub path: ProjectRelativePathBuf,
    pub entry: ActionDirectoryEntry<ActionSharedDirectory>,
}

impl IoRequest for MaterializeTreeStructure {
    fn execute(self: Box<Self>, project_fs: &ProjectRoot) -> bsmr_error::Result<()> {
        materialize_dirs_and_syms(self.entry.as_ref(), project_fs, &self.path)?;

        Ok(())
    }
}

/// Materializes the entry at `dest`.
///
/// - `materialize_dirs_and_syms`: if `true`, materializes directories and
///   symlinks.
/// - `file_src`: takes the destination path of a file, and returns its
///   source path (where it should be copied from). If it returns [`None`],
///   the file is not materialized.
fn materialize<F, D>(
    entry: DirectoryEntry<&D, &ActionDirectoryMember>,
    dest: &AbsNormPath,
    logical_context: Option<(&ProjectRoot, ProjectRelativePathBuf)>,
    materialize_dirs_and_syms: bool,
    mut file_src: F,
    mode: CopiedFileMode,
) -> bsmr_error::Result<()>
where
    F: FnMut(&AbsNormPath) -> Option<AbsNormPathBuf>,
    D: ActionDirectory,
{
    let mut dest = dest.to_owned();
    let mut logical_context = logical_context;
    if materialize_dirs_and_syms {
        // create the directory where we'll materialize the entry
        if let Some(parent) = dest.parent() {
            fs_util::create_dir_all(parent)?;
        }
    }
    materialize_recursively(
        entry.map_dir(|d| Directory::as_ref(d)),
        &mut dest,
        &mut logical_context,
        materialize_dirs_and_syms,
        &mut file_src,
        mode,
    )
}

/// Materializes the directories and symlinks of an entry at `logical_dest`. Files
/// are not materialized.
pub(crate) fn materialize_dirs_and_syms<D>(
    entry: DirectoryEntry<&D, &ActionDirectoryMember>,
    project_fs: &ProjectRoot,
    logical_dest: &ProjectRelativePathBuf,
) -> bsmr_error::Result<()>
where
    D: ActionDirectory,
{
    let dest = project_fs.resolve(logical_dest);
    materialize(
        entry,
        &dest,
        Some((project_fs, logical_dest.clone())),
        true,
        |_: &AbsNormPath| None,
        CopiedFileMode::Copy {
            executable_bit_override: None,
        },
    )
}

/// Materializes the files of an entry rooted at `dest`.
///
/// Files are copied or hard-linked from `src` according to `mode`. In other words, if a
/// file would be materialized at `dest/p`, its source is `src/p`.
pub(crate) fn materialize_files<P, D>(
    entry: DirectoryEntry<&D, &ActionDirectoryMember>,
    src: P,
    dest: P,
    mode: CopiedFileMode,
) -> bsmr_error::Result<()>
where
    P: AsRef<AbsNormPath>,
    D: ActionDirectory,
{
    let src = src.as_ref();
    let dest = dest.as_ref();
    let file_src = |d: &AbsNormPath| {
        // It's safe to unwrap because `materialize_impl` always gives us a
        // path inside `dest`.
        let subpath = d.strip_prefix(dest).unwrap();
        if subpath.as_str().is_empty() {
            // `dest` itself is a file
            Some(src.to_buf())
        } else {
            Some(src.join(subpath))
        }
    };
    materialize(entry, dest, None, false, file_src, mode)
}

/// Materializes the files of an entry rooted at `dest`.
///
/// For a file at path `file_dest` in the entry, if `file_dest` exists in
/// `srcs` with value `file_src`, the file is copied from `file_src` to
/// `file_dest`. It's then removed from `srcs`.
fn _materialize_files_from_map<P, D>(
    entry: DirectoryEntry<&D, &ActionDirectoryMember>,
    srcs: &mut StdBsmrHashMap<AbsNormPathBuf, AbsNormPathBuf>,
    dest: P,
) -> bsmr_error::Result<()>
where
    P: AsRef<AbsNormPath>,
    D: ActionDirectory,
{
    let file_src = |d: &AbsNormPath| srcs.remove(d);
    materialize(
        entry,
        dest.as_ref(),
        None,
        false,
        file_src,
        CopiedFileMode::Copy {
            executable_bit_override: None,
        },
    )
}

fn materialize_recursively<'a, F, D>(
    entry: DirectoryEntry<D, &ActionDirectoryMember>,
    dest: &mut AbsNormPathBuf,
    logical_context: &mut Option<(&ProjectRoot, ProjectRelativePathBuf)>,
    materialize_dirs_and_syms: bool,
    file_src: &mut F,
    mode: CopiedFileMode,
) -> bsmr_error::Result<()>
where
    F: FnMut(&AbsNormPath) -> Option<AbsNormPathBuf>,
    D: ActionDirectoryRef<'a>,
{
    match entry {
        DirectoryEntry::Dir(d) => {
            if materialize_dirs_and_syms {
                fs_util::create_dir_all(&dest)?;
            }
            for (name, entry) in d.entries() {
                dest.push(name);
                if let Some((_, logical_dest)) = logical_context.as_mut() {
                    logical_dest.push(name);
                }
                materialize_recursively(
                    entry,
                    dest,
                    logical_context,
                    materialize_dirs_and_syms,
                    file_src,
                    mode,
                )?;
                dest.pop();
                if let Some((_, logical_dest)) = logical_context.as_mut() {
                    logical_dest.pop();
                }
            }
            Ok(())
        }
        DirectoryEntry::Leaf(ActionDirectoryMember::File(_)) => {
            if let Some(src) = file_src(dest) {
                match mode {
                    CopiedFileMode::Copy {
                        executable_bit_override,
                    } => {
                        fs_util::copy(src, &dest).categorize_internal()?;
                        if let Some(executable_bit_override) = executable_bit_override {
                            fs_util::set_executable(&dest, executable_bit_override)
                                .categorize_internal()?;
                        }
                    }
                    CopiedFileMode::HardLinkReadOnly => {
                        hard_link_read_only_file(&src, dest)?;
                    }
                    CopiedFileMode::Clone {
                        executable_bit_override,
                    } => {
                        replace_file(dest, |temporary| {
                            reflink_copy::reflink(src.as_path(), temporary)
                        })
                        .map_err(|error| {
                            bsmr_fs::error::IoError::new_with_path("clone", &src, error)
                        })
                        .categorize_internal()?;
                        if let Some(executable_bit_override) = executable_bit_override {
                            fs_util::set_executable(&dest, executable_bit_override)
                                .categorize_internal()?;
                        }
                    }
                }
            }
            Ok(())
        }
        DirectoryEntry::Leaf(ActionDirectoryMember::Symlink(s)) => {
            if materialize_dirs_and_syms
                && fs_util::symlink_metadata(&dest)
                    .categorize_internal()
                    .is_err()
            {
                let target = match logical_context.as_ref() {
                    Some((project_fs, logical_dest)) => {
                        project_fs.resolve_symlink_target(logical_dest, s.target())
                    }
                    None => std::path::PathBuf::from(s.target().as_str()),
                };
                fs_util::symlink(target, dest).categorize_internal()?;
            }
            Ok(())
        }
        DirectoryEntry::Leaf(ActionDirectoryMember::ExternalSymlink(s)) => {
            if materialize_dirs_and_syms
                && fs_util::symlink_metadata(&dest)
                    .categorize_internal()
                    .is_err()
            {
                fs_util::symlink(s.target(), dest).categorize_internal()?;
            }
            Ok(())
        }
    }
}

/// Creates a file beside `dest` with `create`, then renames it over `dest`.
///
/// Links and clones refuse an existing destination, while a byte copy replaces it, so this keeps
/// every materialization mode free to overwrite a stale output.
fn replace_file(
    dest: &AbsNormPath,
    create: impl FnOnce(&std::path::Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let mut temporary = dest.as_path().as_os_str().to_owned();
    temporary.push(".bsmr-place");
    let temporary = std::path::PathBuf::from(temporary);
    match std::fs::remove_file(&temporary) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    create(&temporary)?;
    std::fs::rename(&temporary, dest.as_path())
}

/// Hard-links a regular file onto the same filesystem after clearing its write permissions.
fn hard_link_read_only_file(src: &AbsNormPath, dest: &AbsNormPath) -> bsmr_error::Result<()> {
    let src_meta = fs_util::symlink_metadata(src).categorize_internal()?;
    if !src_meta.file_type().is_file() {
        return Err(HardLinkMaterializationError::NotRegularFile {
            src: src.to_buf(),
            dest: dest.to_buf(),
        }
        .into());
    }

    let dest_parent = dest
        .parent()
        .ok_or_else(|| HardLinkMaterializationError::MissingParent {
            src: src.to_buf(),
            dest: dest.to_buf(),
        })?;
    #[cfg(unix)]
    {
        let dest_parent_meta = fs_util::metadata(dest_parent).categorize_internal()?;
        if src_meta.dev() != dest_parent_meta.dev() {
            return Err(HardLinkMaterializationError::CrossDevice {
                src: src.to_buf(),
                dest: dest.to_buf(),
            }
            .into());
        }
    }
    #[cfg(not(unix))]
    let _ = dest_parent;

    // Strip write bits before linking so neither path can mutate the shared content-addressed inode.
    #[cfg(unix)]
    {
        let mut perms = src_meta.permissions();
        let mode = perms.mode();
        let read_only = mode & !0o222;
        if read_only != mode {
            perms.set_mode(read_only);
            fs_util::set_permissions(src, perms).categorize_internal()?;
        }
    }
    #[cfg(not(unix))]
    {
        let mut perms = src_meta.permissions();
        if !perms.readonly() {
            perms.set_readonly(true);
            fs_util::set_permissions(src, perms).categorize_internal()?;
        }
    }

    replace_file(dest, |temporary| {
        std::fs::hard_link(src.as_path(), temporary)
    })
    .map_err(|error| {
        classify_hard_link_error(
            bsmr_fs::error::IoError::new_with_path("hard_link", dest, error),
            src,
            dest,
        )
    })
}

/// Maps cross-device and unsupported hard-link I/O failures into typed errors.
fn classify_hard_link_error(
    err: IoError,
    src: &AbsNormPath,
    dest: &AbsNormPath,
) -> bsmr_error::Error {
    if let Some(io_err) = err.io_error() {
        if is_cross_device_error(io_err) {
            return HardLinkMaterializationError::CrossDevice {
                src: src.to_buf(),
                dest: dest.to_buf(),
            }
            .into();
        }
        if is_unsupported_hard_link_error(io_err) {
            let IoErrorSource::Io(source) = err.inner_error() else {
                unreachable!("io_error() returned Some only for IoErrorSource::Io");
            };
            return HardLinkMaterializationError::Unsupported {
                src: src.to_buf(),
                dest: dest.to_buf(),
                source,
            }
            .into();
        }
    }
    err.categorize_internal()
}

/// Returns whether an OS error indicates `src` and `dest` live on different filesystems.
fn is_cross_device_error(err: &io::Error) -> bool {
    if err.kind() == io::ErrorKind::CrossesDevices {
        return true;
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if err.raw_os_error() == Some(nix::errno::Errno::EXDEV as i32) {
        return true;
    }
    #[cfg(windows)]
    if err.raw_os_error() == Some(17) {
        // ERROR_NOT_SAME_DEVICE
        return true;
    }
    false
}

/// Returns whether an OS error indicates the filesystem cannot create hard links here.
fn is_unsupported_hard_link_error(err: &io::Error) -> bool {
    if matches!(
        err.kind(),
        io::ErrorKind::Unsupported | io::ErrorKind::TooManyLinks
    ) {
        return true;
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let Some(code) = err.raw_os_error() {
        let errno = nix::errno::Errno::from_raw(code);
        if errno == nix::errno::Errno::EOPNOTSUPP
            || errno == nix::errno::Errno::ENOTSUP
            || errno == nix::errno::Errno::ENOSYS
            || errno == nix::errno::Errno::EPERM
            || errno == nix::errno::Errno::EMLINK
        {
            return true;
        }
    }
    #[cfg(windows)]
    if matches!(err.raw_os_error(), Some(1 | 50 | 1142)) {
        // ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED, ERROR_TOO_MANY_LINKS
        return true;
    }
    false
}
