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

//!
//! Defines utilities to obtain the basic paths for bsmr client and the daemon.

use std::borrow::Cow;

use allocative::Allocative;
use bsmr_core::fs::output_path::BSMR_OUTPUT_ROOT;
use bsmr_core::fs::project::ProjectRoot;
use bsmr_core::fs::project_rel_path::ProjectRelativePath;
use bsmr_core::fs::project_rel_path::ProjectRelativePathBuf;
use bsmr_fs::paths::abs_norm_path::AbsNormPath;
use bsmr_fs::paths::abs_norm_path::AbsNormPathBuf;
use bsmr_fs::paths::file_name::FileName;
use bsmr_fs::paths::file_name::FileNameBuf;
use bsmr_fs::paths::forward_rel_path::ForwardRelativePath;

use crate::daemon_dir::DaemonDir;
use crate::invocation_roots::InvocationRoots;

#[derive(Clone, Allocative)]
pub struct InvocationPaths {
    pub roots: InvocationRoots,

    /// The isolation dir is a dir relative path used to create unique directories for
    /// all on-disk state relating to a daemon. This allows multiple daemons to run in
    /// the same project root.
    ///
    /// The daemon metadata directory is post-fixed with the isolation prefix
    /// (i.e `$HOME/.bsmr/bsmrd/<projectroot>/<isolationdir>`).
    /// The output path is `<projectroot>/bsmr-out/<isolationdir>/`.
    ///
    /// Any on-disk state from the daemon (including build outputs and similar) should only
    /// be written or read from directories that include this component.
    ///
    /// This form of isolation is currently supported primarily for two uses:
    ///
    /// 1. testing - it allows us to run isolated daemons on a project for tests. This is
    ///    particularly useful to allow a test in a project to recursively invoke bsmr, but also
    ///    useful to write tests against a project's macros and rules and using a project's real
    ///    configuration.
    ///
    /// 2. generally to support recursive bsmr invocations. while our ideal may be that these
    ///    eventually are not allowed, the most pragmatic approach currently is to support them
    ///    but push them into isolated, temporary daemons.
    pub isolation: FileNameBuf,
}

/// Returns `<bsmrd_dir>/<project root>`, the parent of every isolation's daemon directory.
pub fn daemon_root_dir(
    bsmrd_dir: &AbsNormPath,
    project_root: &AbsNormPath,
) -> bsmr_error::Result<AbsNormPathBuf> {
    #[cfg(windows)]
    let root_relative: Cow<ForwardRelativePath> = {
        use bsmr_fs::paths::forward_rel_path::ForwardRelativePathNormalizer;

        // Get drive letter, network share name, etc.
        // Network share contains '\' therefore it needs to be normalized.
        let prefix = project_root.windows_prefix()?;
        let stripped_path =
            ForwardRelativePathNormalizer::normalize_path(project_root.strip_windows_prefix()?)?;
        Cow::Owned(ForwardRelativePathNormalizer::normalize_path(&prefix)?.join(stripped_path))
    };
    #[cfg(not(windows))]
    let root_relative: Cow<ForwardRelativePath> =
        project_root.strip_prefix(AbsNormPath::new("/")?)?;

    Ok(bsmrd_dir.join(root_relative.as_ref()))
}

impl InvocationPaths {
    pub fn daemon_dir(&self) -> bsmr_error::Result<DaemonDir> {
        let path = daemon_root_dir(
            &self.roots.common_bsmrd_dir()?,
            self.roots.project_root.root(),
        )?
        .join(&self.isolation);

        Ok(DaemonDir { path })
    }

    pub fn project_root(&self) -> &ProjectRoot {
        &self.roots.project_root
    }

    pub fn log_dir(&self) -> AbsNormPathBuf {
        self.output_path()
            .join(ForwardRelativePath::unchecked_new("log"))
    }

    pub fn tmp_dir(&self) -> AbsNormPathBuf {
        self.output_path()
            .join(ForwardRelativePath::unchecked_new("tmp"))
    }

    pub fn re_logs_dir(&self) -> AbsNormPathBuf {
        self.output_path()
            .join(ForwardRelativePath::unchecked_new("re_logs"))
    }

    pub fn build_count_dir(&self) -> AbsNormPathBuf {
        self.output_path()
            .join(ForwardRelativePath::unchecked_new("build_count"))
    }

    pub fn output_dir_prefix() -> &'static ProjectRelativePath {
        ProjectRelativePath::unchecked_new(BSMR_OUTPUT_ROOT)
    }

    pub fn output_dir(&self) -> ProjectRelativePathBuf {
        Self::output_dir_prefix().join(&self.isolation)
    }

    pub fn output_path(&self) -> AbsNormPathBuf {
        self.roots.project_root.resolve(self.output_dir())
    }

    /// Directory containing on-disk cache
    pub fn cache_dir(&self) -> ProjectRelativePathBuf {
        self.output_dir()
            .join(ForwardRelativePath::unchecked_new("cache"))
    }

    /// Temporary directory for paranoid downloads.
    pub fn paranoid_cache_dir(&self) -> ProjectRelativePathBuf {
        self.output_dir()
            .join(ForwardRelativePath::unchecked_new("paranoid"))
    }

    pub fn cache_dir_path(&self) -> AbsNormPathBuf {
        self.roots.project_root.resolve(self.cache_dir())
    }

    /// Subdirectory of `cache_dir` responsible for storing materializer state
    pub fn materializer_state_path(&self) -> AbsNormPathBuf {
        self.cache_dir_path()
            .join(self.materializer_state_dir_name())
    }

    /// Subdirectory of `cache_dir` responsible for storing content-based incremental path state
    pub fn incremental_state_path(&self) -> AbsNormPathBuf {
        self.cache_dir_path()
            .join(self.incremental_state_dir_name())
    }

    /// This is used by the forkserver to write the miniperf wrapper binary (if used), as well as
    /// temporary files used by miniperf. We put this in bsmr-out because that directory gets
    /// allowlisted for execution (because we write lots of tools there).
    pub fn forkserver_state_dir(&self) -> AbsNormPathBuf {
        self.output_path()
            .join(ForwardRelativePath::unchecked_new("forkserver"))
    }

    fn materializer_state_dir_name(&self) -> &FileName {
        FileName::unchecked_new("materializer_state")
    }

    fn incremental_state_dir_name(&self) -> &FileName {
        FileName::unchecked_new("incremental_state")
    }

    pub fn valid_cache_dirs(&self) -> Vec<&FileName> {
        vec![
            self.materializer_state_dir_name(),
            self.incremental_state_dir_name(),
        ]
    }

    /// This is used by the health check server and client to preserve states across runs, and for temporary files.
    pub fn health_check_state_dir(&self) -> AbsNormPathBuf {
        self.output_path()
            .join(ForwardRelativePath::unchecked_new("health_check"))
    }

    /// Trash directory for background clean operations.
    /// Files moved here can be deleted asynchronously without blocking the main clean operation.
    /// This points to `tmp/stale-bsmr-out` under the checkout's output root.
    pub fn trash_dir(&self) -> AbsNormPathBuf {
        self.roots.project_root.resolve(
            Self::output_dir_prefix()
                .join(ForwardRelativePath::unchecked_new("tmp/stale-bsmr-out")),
        )
    }

    /// Per-isolation execution view directory for local host actions when outputs live outside the project tree.
    pub fn exec_root(&self) -> bsmr_error::Result<AbsNormPathBuf> {
        crate::invocation_roots::checkout_exec_root(self.roots.project_root.root(), &self.isolation)
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use bsmr_core::fs::project::ProjectRoot;
    use bsmr_core::fs::project_rel_path::ProjectRelativePath;
    use bsmr_core::fs::project_rel_path::ProjectRelativePathBuf;
    use bsmr_fs::paths::abs_norm_path::AbsNormPath;
    use bsmr_fs::paths::abs_norm_path::AbsNormPathBuf;
    use bsmr_fs::paths::file_name::FileNameBuf;
    use bsmr_fs::paths::forward_rel_path::ForwardRelativePath;

    use crate::invocation_paths::InvocationPaths;
    use crate::invocation_roots::InvocationRoots;

    #[test]
    fn test_paths() {
        let project_root = if cfg!(windows) {
            "C:\\my\\project"
        } else {
            "/my/project"
        };
        let paths = InvocationPaths {
            roots: InvocationRoots {
                project_root: ProjectRoot::new_unchecked(
                    AbsNormPathBuf::try_from(project_root.to_owned()).unwrap(),
                ),
                cwd: ProjectRelativePath::empty().to_buf(),
            },
            isolation: FileNameBuf::unchecked_new("isolation"),
        };

        let expected_path = if cfg!(windows) {
            ".bsmr\\bsmrd\\C\\my\\project\\isolation"
        } else {
            ".bsmr/bsmrd/my/project/isolation"
        };
        assert_eq!(
            paths.daemon_dir().unwrap().path.as_os_str(),
            AbsNormPathBuf::try_from(
                dirs::home_dir().expect("Expected a HOME directory to be available")
            )
            .expect("Expected an absolute HOME directory")
            .join(ForwardRelativePath::unchecked_new(expected_path))
            .as_os_str()
        );

        let expected_path = if cfg!(windows) {
            "C:\\my\\project"
        } else {
            "/my/project"
        };
        assert_eq!(
            paths.project_root().root().as_os_str(),
            AbsNormPath::new(expected_path).unwrap().as_os_str()
        );

        assert_eq!(
            paths.output_dir(),
            ProjectRelativePathBuf::unchecked_new("bsmr-out/isolation".to_owned())
        );
        let expected_path = if cfg!(windows) {
            "C:\\my\\project\\bsmr-out\\isolation"
        } else {
            "/my/project/bsmr-out/isolation"
        };
        assert_eq!(paths.output_path().as_os_str(), OsStr::new(expected_path));

        let expected_path = if cfg!(windows) {
            "C:\\my\\project\\bsmr-out\\isolation\\log"
        } else {
            "/my/project/bsmr-out/isolation/log"
        };
        assert_eq!(paths.log_dir().as_os_str(), OsStr::new(expected_path));

        assert_eq!(
            paths.cache_dir(),
            ProjectRelativePathBuf::unchecked_new("bsmr-out/isolation/cache".to_owned())
        );

        let expected_path = if cfg!(windows) {
            "C:\\my\\project\\bsmr-out\\isolation\\cache\\materializer_state"
        } else {
            "/my/project/bsmr-out/isolation/cache/materializer_state"
        };
        assert_eq!(
            paths.materializer_state_path().as_os_str(),
            OsStr::new(expected_path),
        );

        let expected_path = if cfg!(windows) {
            "C:\\my\\project\\bsmr-out\\isolation\\health_check"
        } else {
            "/my/project/bsmr-out/isolation/health_check"
        };
        assert_eq!(
            paths.health_check_state_dir().as_os_str(),
            OsStr::new(expected_path),
        );
    }

    #[test]
    fn test_paths_with_external_output_root() {
        let (
            project_root,
            external_out,
            expected_out,
            expected_log,
            expected_cache,
            expected_trash,
        ) = if cfg!(windows) {
            (
                "C:\\my\\project",
                "C:\\state\\checkouts\\abc",
                "C:\\state\\checkouts\\abc\\isolation",
                "C:\\state\\checkouts\\abc\\isolation\\log",
                "C:\\state\\checkouts\\abc\\isolation\\cache",
                "C:\\state\\checkouts\\abc\\tmp\\stale-bsmr-out",
            )
        } else {
            (
                "/my/project",
                "/state/checkouts/abc",
                "/state/checkouts/abc/isolation",
                "/state/checkouts/abc/isolation/log",
                "/state/checkouts/abc/isolation/cache",
                "/state/checkouts/abc/tmp/stale-bsmr-out",
            )
        };
        let paths = InvocationPaths {
            roots: InvocationRoots {
                project_root: ProjectRoot::new_unchecked(
                    AbsNormPathBuf::try_from(project_root.to_owned()).unwrap(),
                )
                .with_output_root(AbsNormPathBuf::try_from(external_out.to_owned()).unwrap()),
                cwd: ProjectRelativePath::empty().to_buf(),
            },
            isolation: FileNameBuf::unchecked_new("isolation"),
        };

        assert_eq!(
            paths.output_dir(),
            ProjectRelativePathBuf::unchecked_new("bsmr-out/isolation".to_owned())
        );
        assert_eq!(paths.output_path().as_os_str(), OsStr::new(expected_out));
        assert_eq!(paths.log_dir().as_os_str(), OsStr::new(expected_log));
        assert_eq!(
            paths.cache_dir_path().as_os_str(),
            OsStr::new(expected_cache)
        );
        assert_eq!(paths.trash_dir().as_os_str(), OsStr::new(expected_trash));
    }
}
