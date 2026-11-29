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

use std::sync::LazyLock;

use allocative::Allocative;
use bsmr_core::bsmr_env;
use bsmr_core::fs::project::ProjectRoot;
use bsmr_core::fs::project_rel_path::ProjectRelativePath;
use bsmr_core::fs::project_rel_path::ProjectRelativePathBuf;
use bsmr_error::BsmrErrorContext;
use bsmr_error::internal_error;
use bsmr_fs::error::IoResultExt;
use bsmr_fs::fs_util;
use bsmr_fs::paths::abs_norm_path::AbsNormPath;
use bsmr_fs::paths::abs_norm_path::AbsNormPathBuf;
use bsmr_fs::paths::abs_path::AbsPathBuf;
use bsmr_fs::paths::file_name::FileName;
use bsmr_fs::paths::RelativePath;
use bsmr_fs::paths::file_name::FileNameBuf;
use bsmr_fs::working_dir::AbsWorkingDir;
use sha2::Digest;
use sha2::Sha256;

use crate::invocation_paths::InvocationPaths;
use crate::invocation_paths_result::InvocationPathsResult;
use crate::legacy_configs::configs::LegacyBsmrConfig;
use crate::legacy_configs::file_ops::ConfigPath;
use crate::legacy_configs::file_ops::DefaultConfigParserFileOps;
use crate::legacy_configs::parser::LegacyConfigParser;

#[derive(Debug, bsmr_error::Error)]
enum BsmrCliError {
    #[error(
        "Couldn't find a Bessemer project root for directory `{}`. Expected .bsmr or Cargo.toml.", _0.path().display()
    )]
    #[bsmr(tag = NoBsmrRoot)]
    NoBsmrRoot(AbsWorkingDir),
}

#[derive(Clone, Allocative)]
pub struct InvocationRoots {
    pub project_root: ProjectRoot,
    pub cwd: ProjectRelativePathBuf,
}

impl InvocationRoots {
    pub fn common_bsmrd_dir(&self) -> bsmr_error::Result<AbsNormPathBuf> {
        Ok(home_bsmr_dir()?.join(FileName::unchecked_new("bsmrd")))
    }

    pub fn paranoid_info_path(&self) -> bsmr_error::Result<AbsPathBuf> {
        // Used in tests
        if let Some(p) = bsmr_env!("BSMR_PARANOID_PATH")? {
            return AbsPathBuf::try_from(p.to_owned());
        }

        Ok(self
            .common_bsmrd_dir()?
            .join(FileName::new("paranoid.info")?)
            .into_abs_path_buf())
    }
}

/// Finds the project root.
///
/// The nearest `.bsmr` is both config and root marker, unless an enclosing
/// `.bsmr` declares that directory as a cell and the nested `.bsmr` does not
/// explicitly declare `[project] root = .`.
fn get_roots(from: &AbsWorkingDir) -> bsmr_error::Result<Option<InvocationRoots>> {
    let home_dir = dirs::home_dir();
    let mut cargo = false;
    let mut candidates = Vec::new();
    for curr in from.path().ancestors() {
        // Never treat a user's home-level configuration as a project.
        if home_dir.as_ref().is_some_and(|home| home == curr.as_path()) {
            break;
        }
        let project_file = curr.join(FileName::unchecked_new(".bsmr"));
        cargo |= fs_util::try_exists(curr.join(FileName::unchecked_new("Cargo.toml")))?;
        if fs_util::try_exists(&project_file)? {
            candidates.push((curr.to_owned(), read_project_file(&project_file, curr)?));
        }
    }
    for (index, (curr, config)) in candidates.iter().enumerate() {
        if !has_project_marker(config) {
            let mut declared = false;
            for (parent, parent_config) in &candidates[index + 1..] {
                let relative = curr
                    .strip_prefix(parent)
                    .expect("candidates are ancestors of each other");
                declared |= declares_cell_path(parent_config, relative.as_str())?;
            }
            if declared {
                continue;
            }
        }
        let rel_cwd = from
            .path()
            .strip_prefix(curr)
            .expect("ancestor must prefix working directory")
            .into_owned();
        let output_root = checkout_output_root(curr)?;
        return Ok(Some(InvocationRoots {
            project_root: ProjectRoot::new_unchecked(curr.clone()).with_output_root(output_root),
            cwd: rel_cwd.into(),
        }));
    }
    if cargo {
        let root = AbsNormPathBuf::new(crate::rust_graph::project::root(from.path().as_path())?)?;
        let cwd = from.path().strip_prefix(&root)?.into_owned().into();
        let output_root = checkout_output_root(&root)?;
        return Ok(Some(InvocationRoots {
            project_root: ProjectRoot::new_unchecked(root).with_output_root(output_root),
            cwd,
        }));
    }
    Ok(None)
}

/// Parses one `.bsmr` with the project's own config parser, without following includes.
fn read_project_file(
    file: &AbsNormPath,
    dir: &AbsNormPath,
) -> bsmr_error::Result<LegacyBsmrConfig> {
    let mut parser = LegacyConfigParser::new();
    let mut file_ops = DefaultConfigParserFileOps {
        project_fs: ProjectRoot::new_unchecked(dir.to_owned()),
    };
    futures::executor::block_on(parser.parse_file(
        &ConfigPath::Global(file.to_owned().into_abs_path_buf()),
        None,
        false,
        &mut file_ops,
    ))?;
    parser.finish()
}

/// Returns whether a `.bsmr` declares a cell at `relative_path`.
fn declares_cell_path(config: &LegacyBsmrConfig, relative_path: &str) -> bsmr_error::Result<bool> {
    let Some(cells) = config
        .get_section("cells")
        .or_else(|| config.get_section("repositories"))
    else {
        return Ok(false);
    };
    for (_, path) in cells.iter() {
        let path = ProjectRelativePath::empty()
            .join_normalized(RelativePath::unchecked_new(path.as_str()))?;
        if path.as_str() == relative_path {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Recognizes the explicit `[project] root = .` marker.
fn has_project_marker(config: &LegacyBsmrConfig) -> bool {
    config
        .get_section("project")
        .and_then(|section| section.get("root"))
        .is_some_and(|root| root.as_str() == ".")
}

pub fn find_invocation_roots(from: &AbsWorkingDir) -> bsmr_error::Result<InvocationRoots> {
    get_roots(from)?.ok_or_else(|| BsmrCliError::NoBsmrRoot(from.to_owned()).into())
}

pub fn get_invocation_paths_result(
    from: &AbsWorkingDir,
    isolation: FileNameBuf,
) -> InvocationPathsResult {
    match get_roots(from) {
        Ok(Some(roots)) => InvocationPathsResult::Paths(InvocationPaths { roots, isolation }),
        Ok(None) => {
            InvocationPathsResult::OutsideOfRepo(BsmrCliError::NoBsmrRoot(from.to_owned()).into())
        }
        Err(e) => InvocationPathsResult::OtherError(e),
    }
}

/// Returns the absolute per-user state root `~/.bsmr` without creating it.
/// TODO(cjhopman): We currently place all bsmrd info into a directory owned by the user.
/// This is broken when multiple users try to share the same checkout.
///
/// **This is different than the behavior of legacy.**
///
/// In legacy, the bsmr daemon is shared across users. Due to the fact that `bsmr run`
/// will run whatever command is returned by the daemon, legacy has a privilege escalation
/// vulnerability.
///
/// There's a couple ways we could resolve this:
///
/// 1. Use a shared .bsmrd information directory and have the client verify the identity of
///    the server before doing anything with it. If the identity is different, kill it and
///    start a new one.
///
/// 2. Keep user-owned .bsmrd directory, use some other mechanism to move ownership of
///    output directories between different bsmrd instances.
pub fn home_bsmr_dir() -> bsmr_error::Result<&'static AbsNormPath> {
    fn find_dir() -> bsmr_error::Result<AbsNormPathBuf> {
        let home = dirs::home_dir()
            .ok_or_else(|| internal_error!("Expected a HOME directory to be available"))?;
        let home =
            AbsNormPathBuf::new(home).bsmr_error_context("Expected an absolute HOME directory")?;
        let home = if fs_util::try_exists(&home)? {
            fs_util::canonicalize(&home).categorize_internal()?
        } else {
            home
        };
        Ok(home.join(FileName::new(".bsmr")?))
    }

    static DIR: LazyLock<bsmr_error::Result<AbsNormPathBuf>> = LazyLock::new(find_dir);

    Ok(LazyLock::force(&DIR).as_ref().map_err(dupe::Dupe::dupe)?)
}

/// Returns a deterministic 32-hex-character key identifying a canonical project root.
pub fn project_state_key(project_root: &AbsNormPath) -> String {
    let mut hasher = Sha256::new();
    hasher.update(project_root.as_path().as_os_str().as_encoded_bytes());
    let digest = hex::encode(hasher.finalize());
    digest[..32].to_owned()
}

/// Returns the user-root directory backing `bsmr-out` for `project_root` without creating it.
pub fn checkout_output_root(project_root: &AbsNormPath) -> bsmr_error::Result<AbsNormPathBuf> {
    let key = project_state_key(project_root);
    Ok(home_bsmr_dir()?
        .join(FileName::unchecked_new("checkouts"))
        .join(FileName::unchecked_new(&key)))
}

/// Returns the per-isolation execution view directory for local host actions in `project_root`.
pub fn checkout_exec_root(
    project_root: &AbsNormPath,
    isolation: &FileName,
) -> bsmr_error::Result<AbsNormPathBuf> {
    Ok(checkout_output_root(project_root)?
        .join(FileName::unchecked_new(".execroot"))
        .join(isolation))
}

#[cfg(test)]
mod tests {
    use bsmr_fs::fs_util::uncategorized as fs_util;

    use super::*;

    /// A working directory without its own config inherits the nearest project root.
    #[test]
    fn nearest_unified_config_defines_project_root() -> bsmr_error::Result<()> {
        let temp = tempfile::tempdir()?;
        let project = AbsNormPathBuf::new(temp.path().canonicalize()?)?;
        let nested = project.join(FileName::unchecked_new("nested"));
        fs_util::create_dir_all(&nested)?;
        fs_util::write(project.join(FileName::unchecked_new(".bsmr")), "")?;

        let roots = find_invocation_roots(&AbsWorkingDir::unchecked_new(nested))?;

        assert_eq!(roots.project_root.root(), &*project);
        assert_eq!(
            roots.cwd,
            ProjectRelativePathBuf::unchecked_new("nested".to_owned())
        );
        Ok(())
    }

    /// A nested cell config cannot silently replace the enclosing project root.
    #[test]
    fn cell_config_without_project_marker_is_not_a_root() -> bsmr_error::Result<()> {
        let temp = tempfile::tempdir()?;
        let project = AbsNormPathBuf::new(temp.path().canonicalize()?)?;
        let cell = project.join(FileName::unchecked_new("cell"));
        fs_util::create_dir_all(&cell)?;
        fs_util::write(
            project.join(FileName::unchecked_new(".bsmr")),
            "[cells]\nroot = .\nnested = cell\n",
        )?;
        fs_util::write(
            cell.join(FileName::unchecked_new(".bsmr")),
            "[cell]\nname = nested\n",
        )?;

        let roots = find_invocation_roots(&AbsWorkingDir::unchecked_new(cell))?;

        assert_eq!(roots.project_root.root(), &*project);
        assert_eq!(
            roots.cwd,
            ProjectRelativePathBuf::unchecked_new("cell".to_owned())
        );
        Ok(())
    }

    /// Legacy marker files must not silently create a second project-discovery mode.
    #[test]
    fn legacy_root_files_are_not_project_markers() -> bsmr_error::Result<()> {
        let temp = tempfile::tempdir()?;
        let project = AbsNormPathBuf::new(temp.path().canonicalize()?)?;
        fs_util::write(
            project.join(FileName::unchecked_new(".bsmrconfig")),
            "[cells]\nroot = .\n",
        )?;
        fs_util::write(project.join(FileName::unchecked_new(".bsmrroot")), "")?;

        let result = find_invocation_roots(&AbsWorkingDir::unchecked_new(project));

        assert!(result.is_err());
        Ok(())
    }
}
