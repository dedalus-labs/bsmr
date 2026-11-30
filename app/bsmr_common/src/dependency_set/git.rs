//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Reads dependency checkouts and Git sources through git plumbing and a shared bare cache.

use std::path::Path;
use std::path::PathBuf;

use super::DependencySetError;
use super::validate_git_object;

/// A commit, its tree, and whether the working directory has uncommitted changes.
pub(super) struct Checkout {
    /// Commit.
    pub revision: String,
    /// Tree of the directory, or of the repository root for a Git source.
    pub tree: String,
    /// Whether `git status` reports changes under the directory.
    pub dirty: bool,
}

/// Reads a local checkout. `HEAD:./` is the directory's own tree.
pub(super) fn read_checkout(dir: &Path) -> Result<Checkout, DependencySetError> {
    let ids = git(dir, &["rev-parse", "HEAD", "HEAD:./"])?;
    let mut lines = ids.lines();
    let (Some(revision), Some(tree), None) = (lines.next(), lines.next(), lines.next()) else {
        return Err(unexpected(dir, "rev-parse HEAD HEAD:./", &ids));
    };
    validate_git_object(revision)?;
    validate_git_object(tree)?;
    let status = git(dir, &["status", "--porcelain=v1", "-z", "--", "."])?;
    Ok(Checkout {
        revision: revision.to_owned(),
        tree: tree.to_owned(),
        dirty: !status.is_empty(),
    })
}

/// One Git source's bare repository in the user's bsmr cache, shared across projects.
pub(super) struct GitCache {
    /// The bare repository.
    repo: PathBuf,
    /// The URL it fetches from.
    url: String,
}

impl GitCache {
    /// Opens or creates the cache for `url`.
    pub fn open(url: &str) -> Result<Self, DependencySetError> {
        let home =
            crate::invocation_roots::home_bsmr_dir().map_err(|err| DependencySetError::Io {
                operation: "locate the bsmr cache",
                path: "~/.bsmr".to_owned(),
                message: err.to_string(),
            })?;
        let key = super::sha256_prefixed(url.as_bytes());
        let repo = home
            .as_path()
            .join("git-v1")
            .join(&key["sha256:".len()..][..32]);
        if !repo.join("HEAD").is_file() {
            std::fs::create_dir_all(&repo).map_err(|err| DependencySetError::Io {
                operation: "create",
                path: repo.display().to_string(),
                message: err.to_string(),
            })?;
            git(&repo, &["init", "--bare", "-q"])?;
        }
        Ok(Self {
            repo,
            url: url.to_owned(),
        })
    }

    /// Returns the newest tag whose version satisfies `requirement`, with its version.
    pub fn newest_tag(
        &self,
        requirement: &semver::VersionReq,
    ) -> Result<Option<(String, semver::Version)>, DependencySetError> {
        let listing = git(&self.repo, &["ls-remote", "--tags", "--refs", &self.url])?;
        let mut newest: Option<(String, semver::Version)> = None;
        for line in listing.lines() {
            let Some(tag) = line
                .split('\t')
                .nth(1)
                .and_then(|r| r.strip_prefix("refs/tags/"))
            else {
                return Err(unexpected(&self.repo, "ls-remote --tags --refs", line));
            };
            // Tags that are not versions are not candidates. A leading `v` is the common spelling.
            let Ok(version) = semver::Version::parse(tag.strip_prefix('v').unwrap_or(tag)) else {
                continue;
            };
            let newer = newest.as_ref().is_none_or(|(_, best)| version > *best);
            if requirement.matches(&version) && newer {
                newest = Some((tag.to_owned(), version));
            }
        }
        Ok(newest)
    }

    /// Fetches `tag` and returns its commit and tree.
    pub fn fetch_tag(&self, tag: &str) -> Result<Checkout, DependencySetError> {
        let refspec = format!("+refs/tags/{tag}:refs/tags/{tag}");
        git(
            &self.repo,
            &["fetch", "-q", "--no-tags", &self.url, &refspec],
        )?;
        self.commit(&format!("refs/tags/{tag}"))
    }

    /// Returns `revision` and its tree, fetching exactly that commit when the cache lacks it.
    pub fn fetch_commit(&self, revision: &str) -> Result<Checkout, DependencySetError> {
        let object = format!("{revision}^{{commit}}");
        // `cat-file -e` exits nonzero exactly when the object is absent.
        if git(&self.repo, &["cat-file", "-e", &object]).is_err() {
            // A named ref keeps the commit through `git gc`.
            let refspec = format!("{revision}:refs/bsmr/{revision}");
            git(
                &self.repo,
                &["fetch", "-q", "--no-tags", &self.url, &refspec],
            )?;
        }
        self.commit(revision)
    }

    /// Reads `bsmr.toml` at `revision`, or `None` when the commit has none.
    pub fn manifest_text(&self, revision: &str) -> Result<Option<String>, DependencySetError> {
        let listed = git(
            &self.repo,
            &[
                "ls-tree",
                "--name-only",
                revision,
                "--",
                super::PROJECT_MANIFEST_FILE,
            ],
        )?;
        if listed.trim().is_empty() {
            return Ok(None);
        }
        let path = format!("{revision}:{}", super::PROJECT_MANIFEST_FILE);
        git(&self.repo, &["cat-file", "blob", &path]).map(Some)
    }

    /// Resolves `rev` to a commit and its tree.
    fn commit(&self, rev: &str) -> Result<Checkout, DependencySetError> {
        let commit = format!("{rev}^{{commit}}");
        let tree = format!("{rev}^{{tree}}");
        let ids = git(&self.repo, &["rev-parse", &commit, &tree])?;
        let mut lines = ids.lines();
        let (Some(revision), Some(tree), None) = (lines.next(), lines.next(), lines.next()) else {
            return Err(unexpected(&self.repo, "rev-parse", &ids));
        };
        validate_git_object(revision)?;
        validate_git_object(tree)?;
        Ok(Checkout {
            revision: revision.to_owned(),
            tree: tree.to_owned(),
            dirty: false,
        })
    }
}

/// Reports git output that does not have the shape its plumbing command promises.
fn unexpected(dir: &Path, args: &str, output: &str) -> DependencySetError {
    DependencySetError::Git {
        args: args.to_owned(),
        dir: dir.display().to_string(),
        message: format!("unexpected output {output:?}"),
    }
}

/// Runs `git` in `dir` and returns its stdout.
fn git(dir: &Path, args: &[&str]) -> Result<String, DependencySetError> {
    let failed = |message: String| DependencySetError::Git {
        args: args.join(" "),
        dir: dir.display().to_string(),
        message,
    };
    let output = bsmr_util::process::background_command("git")
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|err| failed(err.to_string()))?;
    if !output.status.success() {
        return Err(failed(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }
    String::from_utf8(output.stdout).map_err(|err| failed(err.to_string()))
}
