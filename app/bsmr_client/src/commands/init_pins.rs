//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Discovers native language frontends and writes exact toolchain pins during `bsmr init`.

use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::process::Stdio;

use bsmr_common::native_toolchains::go_sdk_metadata_directory;
use bsmr_common::python_project::python_init_metadata;
use bsmr_util::process::background_command;
use walkdir::WalkDir;

use crate::commands::go_toolchain;
use crate::commands::go_toolchain::GoToolchainError;

const SKIP_DIRS: &[&str] = &[
    ".bsmr",
    ".git",
    ".venv",
    "__pycache__",
    "bsmr-out",
    "node_modules",
    "target",
    "vendor",
];

/// Fail-closed errors raised while pinning discovered native frontends in `bsmr init`.
#[derive(Debug, bsmr_error::Error)]
#[bsmr(tag = Input)]
pub(crate) enum InitPinError {
    #[error(
        "missing required toolchain `{0}` on PATH (needed for `{1}`); install `{0}` and re-run `bsmr init`"
    )]
    MissingToolchain(&'static str, String),
    #[error("`{0}` failed: {1}")]
    CommandFailed(&'static str, String),
    #[error("could not parse an exact version from `{0}` output: {1}")]
    InvalidVersion(&'static str, String),
    #[error("`{0}` requires a newer Go version than `go` on PATH ({1}); upgrade Go or edit `{0}`")]
    GoVersionTooOld(String, String),
    #[error("invalid `{0}`: {1}")]
    InvalidManifest(String, String),
    #[error("failed to access `{}`: {1}", .0.display())]
    Io(PathBuf, String),
    #[error("`{}` is outside the project root `{}`", .0.display(), .1.display())]
    OutsideRoot(PathBuf, PathBuf),
}

/// Scans `repo_root` for native frontends and writes any missing exact pins.
pub(crate) async fn pin_project(
    repo_root: &Path,
    written: &mut Vec<String>,
) -> bsmr_error::Result<()> {
    let frontends = discover_frontends(repo_root)?;
    pin_rust(repo_root, &frontends.cargo, written)?;
    pin_go(repo_root, &frontends.go, written).await?;
    pin_python(repo_root, &frontends.python, written)?;
    Ok(())
}

/// Project-relative directories that hold each native frontend's root manifest.
struct Frontends {
    /// Cargo workspace roots, outermost only.
    cargo: Vec<PathBuf>,
    /// Go modules not covered by a `go.work`.
    go: Vec<PathBuf>,
    /// Directories holding a `pyproject.toml`.
    python: Vec<PathBuf>,
}

/// Walks `repo_root` deterministically to find Cargo, Go, and Python manifests.
fn discover_frontends(
    repo_root: &Path,
) -> Result<Frontends, InitPinError> {
    let (mut cargo, mut go, mut go_work, mut python) = (
        BTreeSet::new(),
        BTreeSet::new(),
        BTreeSet::new(),
        BTreeSet::new(),
    );
    let walker = WalkDir::new(repo_root)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|e| {
            e.depth() == 0
                || !e.file_type().is_dir()
                || !SKIP_DIRS.contains(&e.file_name().to_string_lossy().as_ref())
        });
    for entry in walker {
        let entry = entry.map_err(|e| {
            InitPinError::Io(e.path().unwrap_or(repo_root).to_owned(), e.to_string())
        })?;
        let Some(parent) = entry
            .file_type()
            .is_file()
            .then(|| entry.path().parent())
            .flatten()
        else {
            continue;
        };
        let rel = parent
            .strip_prefix(repo_root)
            .map_err(|_| InitPinError::OutsideRoot(parent.to_owned(), repo_root.to_owned()))?
            .to_owned();
        match entry.file_name().to_str() {
            Some("Cargo.toml") if !parent.join("reindeer.toml").is_file() => {
                cargo.insert(rel);
            }
            Some("go.mod") => {
                go.insert(rel);
            }
            Some("go.work") => {
                go_work.insert(rel);
            }
            Some("pyproject.toml") => {
                python.insert(rel);
            }
            _ => {}
        }
    }
    let covers = |a: &PathBuf, d: &Path| a.as_os_str().is_empty() || d.starts_with(a);
    let mut cargo_roots: Vec<PathBuf> = Vec::new();
    for dir in cargo {
        if !cargo_roots.iter().any(|r| covers(r, &dir)) {
            cargo_roots.push(dir);
        }
    }
    let go_roots = go
        .into_iter()
        .filter(|d| !go_work.iter().any(|w| covers(w, d)))
        .collect();
    Ok(Frontends {
        cargo: cargo_roots,
        go: go_roots,
        python: python.into_iter().collect(),
    })
}

/// Writes `rust-toolchain.toml` and missing `Cargo.lock` files for discovered Cargo workspaces.
fn pin_rust(
    repo_root: &Path,
    workspaces: &[PathBuf],
    written: &mut Vec<String>,
) -> Result<(), InitPinError> {
    if let Some(ws) = workspaces
        .iter()
        .find(|ws| !has_ancestor_file(repo_root, ws, "rust-toolchain.toml"))
    {
        let needed = display_rel(ws, "Cargo.toml");
        let channel = rustc_channel(repo_root, &needed)?;
        let path = repo_root.join("rust-toolchain.toml");
        std::fs::write(&path, format!("[toolchain]\nchannel = \"{channel}\"\n"))
            .map_err(|e| InitPinError::Io(path, e.to_string()))?;
        written.push("rust-toolchain.toml".to_owned());
    }
    for ws in workspaces {
        let dir = join_rel(repo_root, ws);
        if dir.join("Cargo.lock").is_file() {
            continue;
        }
        let manifest = dir.join("Cargo.toml").to_string_lossy().into_owned();
        run_tool(
            "cargo",
            &["generate-lockfile", "--manifest-path", &manifest],
            &dir,
            None,
            &display_rel(ws, "Cargo.toml"),
        )?;
        written.push(display_rel(ws, "Cargo.lock"));
    }
    Ok(())
}

/// Inserts an exact `toolchain go1.X.Y` pin into unpinned `go.mod` files and records SDK metadata.
async fn pin_go(
    repo_root: &Path,
    modules: &[PathBuf],
    written: &mut Vec<String>,
) -> bsmr_error::Result<()> {
    let mut detected: Option<String> = None;
    for module in modules {
        let dir = join_rel(repo_root, module);
        match go_toolchain::module_pin(&dir) {
            Ok(_) => continue,
            Err(GoToolchainError::ModulePin(_)) => {}
            Err(error) => return Err(error.into()),
        }
        let needed = display_rel(module, "go.mod");
        let version = match &detected {
            Some(v) => v.clone(),
            None => {
                let found = go_version(repo_root, &needed)?;
                detected = Some(found.clone());
                found
            }
        };
        run_tool("go", &["mod", "edit", &format!("-toolchain=go{version}")], &dir, None, &needed)?;
        match go_toolchain::module_pin(&dir) {
            Ok(_) => {}
            Err(GoToolchainError::ModulePin(_)) => {
                return Err(InitPinError::GoVersionTooOld(needed, version).into());
            }
            Err(error) => return Err(error.into()),
        }
        written.push(needed);
        go_toolchain::select_metadata(&go_sdk_metadata_directory()?, &version).await?;
    }
    Ok(())
}

/// Pins `requires-python` / `[build-system]` where missing and exports root `pylock*.toml`.
fn pin_python(
    repo_root: &Path,
    packages: &[PathBuf],
    written: &mut Vec<String>,
) -> Result<(), InitPinError> {
    if packages.is_empty() {
        return Ok(());
    }
    let (mut detected, mut project_paths, mut build_reqs) =
        (None::<String>, Vec::new(), BTreeSet::new());
    for pkg in packages {
        let path = join_rel(repo_root, pkg).join("pyproject.toml");
        let rel = display_rel(pkg, "pyproject.toml");
        let source = std::fs::read_to_string(&path)
            .map_err(|e| InitPinError::Io(path.clone(), e.to_string()))?;
        let meta = python_init_metadata(&source)
            .map_err(|e| InitPinError::InvalidManifest(rel.clone(), e.to_string()))?;
        build_reqs.extend(meta.build_requirements);
        if meta.has_project {
            project_paths.push(path.to_string_lossy().into_owned());
        }
        let mut doc: toml_edit::DocumentMut = source
            .parse()
            .map_err(|e: toml_edit::TomlError| InitPinError::InvalidManifest(rel.clone(), e.to_string()))?;
        let mut changed = false;
        if meta.needs_requires_python {
            let series = match &detected {
                Some(s) => s.clone(),
                None => {
                    let found = python_series(repo_root, &rel)?;
                    detected = Some(found.clone());
                    found
                }
            };
            doc["project"]["requires-python"] = toml_edit::value(format!(">={series}"));
            changed = true;
        }
        if meta.needs_build_system {
            let mut build_system = toml_edit::Table::new();
            build_system["requires"] = toml_edit::value(toml_edit::Array::from_iter(["setuptools"]));
            build_system["build-backend"] = toml_edit::value("setuptools.build_meta");
            doc["build-system"] = toml_edit::Item::Table(build_system);
            changed = true;
        }
        let source = doc.to_string();
        if changed {
            std::fs::write(&path, &source).map_err(|e| InitPinError::Io(path, e.to_string()))?;
            written.push(rel);
        }
    }
    let needed = display_rel(&packages[0], "pyproject.toml");
    let pylock = repo_root.join("pylock.toml");
    if !pylock.is_file() {
        let out = pylock.to_string_lossy().into_owned();
        let fallback: Vec<String> = packages
            .iter()
            .map(|p| {
                join_rel(repo_root, p)
                    .join("pyproject.toml")
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        let mut args = if repo_root.join("uv.lock").is_file() {
            vec![
                "export",
                "--locked",
                "--no-default-groups",
                "--no-emit-workspace",
            ]
        } else {
            let mut v = vec!["pip", "compile", "--universal"];
            v.extend(
                if project_paths.is_empty() {
                    &fallback
                } else {
                    &project_paths
                }
                .iter()
                .map(String::as_str),
            );
            v
        };
        args.extend([
            "--format",
            "pylock.toml",
            "--no-header",
            "--output-file",
            &out,
        ]);
        run_tool("uv", &args, repo_root, None, &needed)?;
        written.push("pylock.toml".to_owned());
    }
    let build_lock = repo_root.join("pylock.build.toml");
    if !build_lock.is_file() {
        let out = build_lock.to_string_lossy().into_owned();
        if build_reqs.is_empty() {
            build_reqs.insert("setuptools".to_owned());
        }
        let stdin = build_reqs.into_iter().collect::<Vec<_>>().join("\n") + "\n";
        let args = [
            "pip",
            "compile",
            "-",
            "--universal",
            "--format",
            "pylock.toml",
            "--no-header",
            "--output-file",
            &out,
        ];
        run_tool("uv", &args, repo_root, Some(stdin.as_bytes()), &needed)?;
        written.push("pylock.build.toml".to_owned());
    }
    Ok(())
}

/// Reads the exact channel of the `rustc` on PATH for `rust-toolchain.toml`.
fn rustc_channel(cwd: &Path, needed: &str) -> Result<String, InitPinError> {
    let verbose = run_tool("rustc", &["-vV"], cwd, None, needed)?;
    let release = verbose
        .lines()
        .find_map(|line| line.strip_prefix("release: "))
        .ok_or_else(|| InitPinError::InvalidVersion("rustc", verbose.trim().to_owned()))?;
    let version = semver::Version::parse(release.trim())
        .map_err(|_| InitPinError::InvalidVersion("rustc", release.to_owned()))?;
    if version.pre.is_empty() {
        return Ok(version.to_string());
    }
    // A nightly's channel is a date that only rustup reports.
    let active = run_tool("rustup", &["show", "active-toolchain"], cwd, None, needed)?;
    active
        .split_whitespace()
        .next()
        .and_then(nightly_channel)
        .ok_or_else(|| InitPinError::InvalidVersion("rustup", active.trim().to_owned()))
}

/// Returns `nightly-YYYY-MM-DD` from a rustup toolchain name such as `nightly-2026-04-11-x86_64-unknown-linux-gnu`.
fn nightly_channel(toolchain: &str) -> Option<String> {
    let date = toolchain.strip_prefix("nightly-")?.get(..10)?;
    let mut parts = date.split('-');
    let is_date = matches!(
        (parts.next(), parts.next(), parts.next()),
        (Some(y), Some(m), Some(d)) if y.len() == 4 && m.len() == 2 && d.len() == 2
            && [y, m, d].iter().all(|p| p.bytes().all(|b| b.is_ascii_digit()))
    );
    is_date.then(|| format!("nightly-{date}"))
}

/// Reads the exact `X.Y.Z` release of the `go` on PATH.
fn go_version(cwd: &Path, needed: &str) -> Result<String, InitPinError> {
    let reported = run_tool("go", &["env", "GOVERSION"], cwd, None, needed)?;
    let version = reported
        .trim()
        .strip_prefix("go")
        .and_then(|v| semver::Version::parse(v).ok())
        .ok_or_else(|| InitPinError::InvalidVersion("go", reported.trim().to_owned()))?;
    Ok(version.to_string())
}

/// Reports the interpreter's version as JSON, so no version text is parsed here.
const PYTHON_VERSION_SCRIPT: &str = include_str!("init_pins/python_version.py");

/// The version `init_pins/python_version.py` prints.
#[derive(serde::Deserialize)]
struct PythonVersion {
    /// `sys.version_info.major`.
    major: u32,
    /// `sys.version_info.minor`.
    minor: u32,
}

/// Reads the `major.minor` series of the `python3` on PATH.
fn python_series(cwd: &Path, needed: &str) -> Result<String, InitPinError> {
    let script = PYTHON_VERSION_SCRIPT.as_bytes();
    let output = run_tool("python3", &["-I", "-"], cwd, Some(script), needed)?;
    let version: PythonVersion = serde_json::from_str(&output)
        .map_err(|e| InitPinError::InvalidVersion("python3", e.to_string()))?;
    Ok(format!("{}.{}", version.major, version.minor))
}

/// Returns whether `file_name` exists in `rel` or any ancestor up to `repo_root`.
fn has_ancestor_file(repo_root: &Path, rel: &Path, file_name: &str) -> bool {
    let mut cur = Some(rel);
    while let Some(dir) = cur {
        if join_rel(repo_root, dir).join(file_name).is_file() {
            return true;
        }
        cur = (!dir.as_os_str().is_empty())
            .then(|| dir.parent())
            .flatten();
    }
    false
}

/// Joins an optional relative directory path onto `root`.
fn join_rel(root: &Path, rel: &Path) -> PathBuf {
    if rel.as_os_str().is_empty() {
        root.to_owned()
    } else {
        root.join(rel)
    }
}

/// Formats a project-relative display path with forward slashes.
fn display_rel(dir: &Path, file: &str) -> String {
    if dir.as_os_str().is_empty() {
        file.to_owned()
    } else {
        format!(
            "{}/{file}",
            dir.to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/")
        )
    }
}

/// Runs a toolchain executable on PATH with optional piped stdin and returns its stdout.
fn run_tool(
    tool: &'static str,
    args: &[&str],
    cwd: &Path,
    stdin_bytes: Option<&[u8]>,
    needed: &str,
) -> Result<String, InitPinError> {
    let mut cmd = background_command(tool);
    cmd.args(args)
        .current_dir(cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if stdin_bytes.is_some() {
        cmd.stdin(Stdio::piped());
    }
    let mut child = cmd.spawn().map_err(|e| match e.kind() {
        ErrorKind::NotFound => InitPinError::MissingToolchain(tool, needed.to_owned()),
        _ => InitPinError::CommandFailed(tool, e.to_string()),
    })?;
    if let (Some(bytes), Some(mut stdin)) = (stdin_bytes, child.stdin.take()) {
        stdin
            .write_all(bytes)
            .map_err(|e| InitPinError::CommandFailed(tool, e.to_string()))?;
    }
    let out = child
        .wait_with_output()
        .map_err(|e| InitPinError::CommandFailed(tool, e.to_string()))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        let detail = if err.is_empty() {
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        } else {
            err
        };
        return Err(InitPinError::CommandFailed(tool, detail));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}
