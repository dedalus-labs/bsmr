//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Reads dependency checkouts and Git sources through git plumbing and a shared bare cache.

use std::path::Path;
use std::path::PathBuf;
use std::process::Output;
use std::sync::OnceLock;

use super::DependencySetError;
use super::newest_matching_tag;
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

/// Which repository a git command acts on.
#[derive(Clone, Copy)]
enum Repo<'a> {
    /// The repository that contains this working directory, found by git's discovery.
    WorkTree(&'a Path),
    /// This bare repository, named explicitly with `--git-dir`.
    Bare(&'a Path),
}

/// Outcome of reading a committed file at a Git revision relative to a project directory.
pub(super) enum CommittedFile {
    /// The file exists in the revision's tree.
    Present(String),
    /// The revision is valid (or `HEAD` is unborn in default mode) and holds no baseline file.
    Absent {
        /// Human-readable reason there is no baseline.
        reason: String,
    },
}

/// Returns whether `dir` or an ancestor contains a Git directory or bare repository marker.
pub(super) fn has_git_marker(dir: &Path) -> bool {
    dir.ancestors().any(|ancestor| {
        ancestor.join(".git").exists()
            || (ancestor.join("HEAD").is_file() && ancestor.join("objects").is_dir())
    })
}

/// Reads `filename` from `<rev>:./<filename>` in the Git work tree containing `dir`.
///
/// Fails closed with [`DependencySetError::Git`] on any Git failure (dubious ownership,
/// `GIT_CEILING_DIRECTORIES`, `core.bare=true`, missing revision, or non-repository).
/// Returns [`CommittedFile::Absent`] only when a named revision's tree has no `filename`,
/// or when `rev` is `None` and `HEAD` is unborn or has no `filename`.
pub(super) fn committed_file(
    dir: &Path,
    filename: &str,
    rev: Option<&str>,
) -> Result<CommittedFile, DependencySetError> {
    let repo = Repo::WorkTree(dir);
    let inside = git(repo, &["rev-parse", "--is-inside-work-tree"])?;
    if inside.trim() != "true" {
        return Err(failed(
            repo,
            &["rev-parse", "--is-inside-work-tree"],
            format!(
                "expected a Git work tree (`true`), got `{}` (check `core.bare`)",
                inside.trim()
            ),
        ));
    }
    let target_rev = match rev {
        Some(explicit) => {
            if explicit.trim().is_empty() || explicit.starts_with('-') {
                return Err(failed(
                    repo,
                    &["rev-parse", "--verify", explicit],
                    format!("invalid `--against` revision `{explicit}`"),
                ));
            }
            let tree_spec = format!("{explicit}^{{tree}}");
            let tree_oid = git(repo, &["rev-parse", "--verify", &tree_spec])?;
            drop(single_object(
                dir,
                &format!("rev-parse {tree_spec}"),
                &tree_oid,
            )?);
            explicit
        }
        None => {
            if git_probe(repo, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])?.is_none() {
                return Ok(CommittedFile::Absent {
                    reason: "unborn HEAD".to_owned(),
                });
            }
            "HEAD"
        }
    };
    let spec = format!("{target_rev}:./{filename}");
    let Some(oid) = git_probe(repo, &["rev-parse", "--verify", "--quiet", &spec])? else {
        return Ok(CommittedFile::Absent {
            reason: format!("no `{filename}` in `{target_rev}`"),
        });
    };
    let oid = single_object(dir, &format!("rev-parse {spec}"), &oid)?;
    git(repo, &["cat-file", "blob", &oid]).map(CommittedFile::Present)
}

/// Returns the 40-character lowercase hex `HEAD` commit SHA for a clean Git checkout at `dir`.
///
/// Fails closed with [`DependencySetError::DirtyWorkingTree`] if `git status` reports any
/// uncommitted or untracked changes under `dir`.
pub fn clean_head_commit(dir: &Path) -> Result<String, DependencySetError> {
    let checkout = read_checkout(dir)?;
    if checkout.dirty {
        return Err(DependencySetError::DirtyWorkingTree {
            dir: dir.display().to_string(),
        });
    }
    Ok(checkout.revision)
}

/// Reads a local checkout. `HEAD:./` is the directory's own tree.
pub(super) fn read_checkout(dir: &Path) -> Result<Checkout, DependencySetError> {
    let repo = Repo::WorkTree(dir);
    let ids = git(repo, &["rev-parse", "--verify", "HEAD^{commit}"])?;
    let revision = single_object(dir, "rev-parse HEAD", &ids)?;
    let tree = single_object(
        dir,
        "rev-parse HEAD:./",
        &git(repo, &["rev-parse", "HEAD:./"])?,
    )?;
    let status = git(repo, &["status", "--porcelain=v1", "-z", "--", "."])?;
    Ok(Checkout {
        revision,
        tree,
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
    /// Opens the cache for `url`, creating it atomically on first use.
    pub fn open(url: &str) -> Result<Self, DependencySetError> {
        let home =
            crate::invocation_roots::home_bsmr_dir().map_err(|err| DependencySetError::Io {
                operation: "locate the bsmr cache",
                path: "~/.bsmr".to_owned(),
                message: err.to_string(),
            })?;
        let key = super::sha256_prefixed(url.as_bytes());
        let parent = home.as_path().join("git-v1");
        let repo = parent.join(&key["sha256:".len()..][..32]);
        if !repo.join("HEAD").is_file() {
            create(&parent, &repo)?;
        }
        Ok(Self {
            repo,
            url: url.to_owned(),
        })
    }

    /// Where this cache lives, for messages that tell the user to delete it.
    pub fn path(&self) -> &Path {
        &self.repo
    }

    /// Returns the newest tag whose version satisfies `requirement`, with its version.
    pub fn newest_tag(
        &self,
        requirement: &semver::VersionReq,
    ) -> Result<Option<(String, semver::Version)>, DependencySetError> {
        let repo = Repo::Bare(&self.repo);
        let listing = git(
            repo,
            &[
                "ls-remote",
                "--tags",
                "--refs",
                "--end-of-options",
                &self.url,
            ],
        )?;
        let mut tags = Vec::new();
        for line in listing.lines() {
            let Some(tag) = line
                .split('\t')
                .nth(1)
                .and_then(|r| r.strip_prefix("refs/tags/"))
            else {
                return Err(unexpected(&self.repo, "ls-remote --tags --refs", line));
            };
            tags.push(tag);
        }
        Ok(newest_matching_tag(tags, requirement))
    }

    /// Fetches `tag` and returns its commit and tree.
    pub fn fetch_tag(&self, tag: &str) -> Result<Checkout, DependencySetError> {
        self.fetch(tag)?;
        let Some(revision) = self.tag_commit(tag)? else {
            return Err(unexpected(
                &self.repo,
                "fetch",
                &format!("tag `{tag}` was not fetched"),
            ));
        };
        self.checkout(revision)
    }

    /// Returns the commit `tag` names in the cache, fetching the tag when the cache lacks it.
    ///
    /// A cached tag was checked when it was fetched, so verifying a lock needs no network.
    pub fn locked_tag(&self, tag: &str) -> Result<Checkout, DependencySetError> {
        if let Some(revision) = self.tag_commit(tag)? {
            return self.checkout(revision);
        }
        self.fetch_tag(tag)
    }

    /// Reads `bsmr.toml` at `revision`, or `None` when the commit has none.
    pub fn manifest_text(&self, revision: &str) -> Result<Option<String>, DependencySetError> {
        let repo = Repo::Bare(&self.repo);
        let file = super::PROJECT_MANIFEST_FILE;
        let listed = git(repo, &["ls-tree", "--name-only", revision, "--", file])?;
        if listed.trim().is_empty() {
            return Ok(None);
        }
        git(repo, &["cat-file", "blob", &format!("{revision}:{file}")]).map(Some)
    }

    /// Fetches one tag into the same-named ref.
    fn fetch(&self, tag: &str) -> Result<(), DependencySetError> {
        let refspec = format!("+refs/tags/{tag}:refs/tags/{tag}");
        let args = [
            "fetch",
            "-q",
            "--no-tags",
            "--end-of-options",
            &self.url,
            &refspec,
        ];
        match git(Repo::Bare(&self.repo), &args) {
            Ok(_) => Ok(()),
            // Two bsmr processes fetching one tag race for its ref lock. The loser's
            // fetch fails after the winner wrote the same ref, so the tag's presence
            // is the outcome that matters.
            Err(err) => match self.tag_commit(tag)? {
                Some(_) => Ok(()),
                None => Err(err),
            },
        }
    }

    /// Returns the commit `tag` names in the cache, or `None` when the cache has no such tag.
    fn tag_commit(&self, tag: &str) -> Result<Option<String>, DependencySetError> {
        let object = format!("refs/tags/{tag}^{{commit}}");
        let args = ["rev-parse", "--verify", "--quiet", &object];
        match git_probe(Repo::Bare(&self.repo), &args)? {
            Some(ids) => single_object(&self.repo, "rev-parse", &ids).map(Some),
            None => Ok(None),
        }
    }

    /// Returns `revision` and the tree of that exact commit.
    fn checkout(&self, revision: String) -> Result<Checkout, DependencySetError> {
        let tree_of = format!("{revision}^{{tree}}");
        let ids = git(Repo::Bare(&self.repo), &["rev-parse", "--verify", &tree_of])?;
        Ok(Checkout {
            tree: single_object(&self.repo, "rev-parse", &ids)?,
            revision,
            dirty: false,
        })
    }
}

/// Initializes a bare repository beside `repo` and renames it into place.
///
/// The rename is atomic, so a reader sees either no repository or a complete
/// one, and a killed `git init` leaves only a stray temporary directory. When
/// two processes race, the loser's rename fails and it uses the winner's.
fn create(parent: &Path, repo: &Path) -> Result<(), DependencySetError> {
    let io = |operation: &'static str, path: &Path, err: std::io::Error| DependencySetError::Io {
        operation,
        path: path.display().to_string(),
        message: err.to_string(),
    };
    std::fs::create_dir_all(parent).map_err(|e| io("create", parent, e))?;
    let staging = tempfile::Builder::new()
        .prefix(".init-")
        .tempdir_in(parent)
        .map_err(|e| io("create", parent, e))?;
    git(Repo::Bare(staging.path()), &["init", "--bare", "-q"])?;
    match std::fs::rename(staging.path(), repo) {
        Ok(()) => Ok(()),
        Err(_) if repo.join("HEAD").is_file() => Ok(()),
        Err(err) => Err(io("rename into place", repo, err)),
    }
}

/// Parses output that holds exactly one Git object ID.
fn single_object(dir: &Path, args: &str, output: &str) -> Result<String, DependencySetError> {
    let mut lines = output.lines();
    let (Some(id), None) = (lines.next(), lines.next()) else {
        return Err(unexpected(dir, args, output));
    };
    validate_git_object(id)?;
    Ok(id.to_owned())
}

/// Reports git output that does not have the shape its plumbing command promises.
fn unexpected(dir: &Path, args: &str, output: &str) -> DependencySetError {
    DependencySetError::Git {
        args: args.to_owned(),
        dir: dir.display().to_string(),
        message: format!("unexpected output {output:?}"),
    }
}

/// Runs `git` and returns its stdout, failing on any nonzero exit.
fn git(repo: Repo<'_>, args: &[&str]) -> Result<String, DependencySetError> {
    let output = run(repo, args)?;
    if !output.status.success() {
        return Err(failed(repo, args, stderr(&output)));
    }
    stdout(repo, args, output)
}

/// Runs a `--verify --quiet` query. Exit 1 with no stderr means the object is absent.
fn git_probe(repo: Repo<'_>, args: &[&str]) -> Result<Option<String>, DependencySetError> {
    let output = run(repo, args)?;
    if output.status.code() == Some(1) && output.stderr.is_empty() {
        return Ok(None);
    }
    if !output.status.success() {
        return Err(failed(repo, args, stderr(&output)));
    }
    stdout(repo, args, output).map(Some)
}

/// Runs `git` with no inherited repository variables and no terminal prompts.
///
/// Inside a git hook, `GIT_DIR` and `GIT_INDEX_FILE` point at the user's
/// repository, and a long-lived daemon keeps the environment it started with.
/// Clearing every variable `git rev-parse --local-env-vars` lists makes each
/// command act only on the repository named here.
fn run(repo: Repo<'_>, args: &[&str]) -> Result<Output, DependencySetError> {
    let mut command = bsmr_util::process::background_command("git");
    for name in local_env_vars(repo)? {
        command.env_remove(name);
    }
    command.env("GIT_TERMINAL_PROMPT", "0");
    match repo {
        Repo::WorkTree(dir) => command.current_dir(dir),
        Repo::Bare(path) => command
            .arg(format!("--git-dir={}", path.display()))
            .current_dir(path),
    };
    command
        .args(args)
        .output()
        .map_err(|err| failed(repo, args, err.to_string()))
}

/// Lists the variables that select a repository, as this git reports them.
fn local_env_vars(repo: Repo<'_>) -> Result<&'static [String], DependencySetError> {
    static VARS: OnceLock<Result<Vec<String>, String>> = OnceLock::new();
    let vars = VARS.get_or_init(|| {
        let output = bsmr_util::process::background_command("git")
            .args(["rev-parse", "--local-env-vars"])
            .output()
            .map_err(|err| err.to_string())?;
        if !output.status.success() {
            return Err(stderr(&output));
        }
        let text = String::from_utf8(output.stdout).map_err(|err| err.to_string())?;
        Ok(text.lines().map(str::to_owned).collect())
    });
    vars.as_deref()
        .map_err(|message| failed(repo, &["rev-parse", "--local-env-vars"], message.clone()))
}

/// Decodes stdout as UTF-8.
fn stdout(repo: Repo<'_>, args: &[&str], output: Output) -> Result<String, DependencySetError> {
    String::from_utf8(output.stdout).map_err(|err| failed(repo, args, err.to_string()))
}

/// Returns trimmed stderr.
fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).trim().to_owned()
}

/// Builds the error for a failed git command.
fn failed(repo: Repo<'_>, args: &[&str], message: String) -> DependencySetError {
    let dir = match repo {
        Repo::WorkTree(dir) | Repo::Bare(dir) => dir,
    };
    DependencySetError::Git {
        args: args.join(" "),
        dir: dir.display().to_string(),
        message,
    }
}
