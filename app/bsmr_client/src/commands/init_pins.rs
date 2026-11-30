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

use bsmr_common::native_toolchains::GoPinParseError;
use bsmr_common::native_toolchains::go_sdk_metadata_directory;
use bsmr_common::native_toolchains::parse_go_pin;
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
const BUILD_SYSTEM: &str =
    "\n[build-system]\nrequires = [\"setuptools\"]\nbuild-backend = \"setuptools.build_meta\"\n";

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
}

/// Scans `repo_root` for native frontends and writes any missing exact pins.
pub(crate) async fn pin_project(
    repo_root: &Path,
    written: &mut Vec<String>,
) -> bsmr_error::Result<()> {
    let (cargo, go, python) = discover_frontends(repo_root)?;
    pin_rust(repo_root, &cargo, written)?;
    pin_go(repo_root, &go, written).await?;
    pin_python(repo_root, &python, written)?;
    Ok(())
}

/// Walks `repo_root` deterministically to find Cargo, Go, and Python manifests.
fn discover_frontends(
    repo_root: &Path,
) -> Result<(Vec<PathBuf>, Vec<PathBuf>, Vec<PathBuf>), InitPinError> {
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
            .unwrap_or(Path::new(""))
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
    Ok((cargo_roots, go_roots, python.into_iter().collect()))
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
        let channel = parse_rustc_channel(
            &run_tool("rustc", &["--version"], repo_root, None, &needed)?,
            repo_root,
            &needed,
        )?;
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
                let parsed =
                    parse_go_version(&run_tool("go", &["version"], repo_root, None, &needed)?)?;
                detected = Some(parsed.clone());
                parsed
            }
        };
        let path = dir.join("go.mod");
        let source = std::fs::read_to_string(&path)
            .map_err(|e| InitPinError::Io(path.clone(), e.to_string()))?;
        let updated = insert_after(&source, &format!("toolchain go{version}"), true, |l| {
            l.trim_start().starts_with("go ") || l.trim_start().starts_with("go\t")
        });
        match parse_go_pin(&updated) {
            Ok(Some(p)) if p == version => {}
            Ok(_) | Err(GoPinParseError::InvalidPin) => {
                return Err(InitPinError::GoVersionTooOld(needed, version).into());
            }
            Err(GoPinParseError::Syntax(msg)) => {
                return Err(InitPinError::InvalidManifest(needed, msg).into());
            }
        }
        std::fs::write(&path, &updated).map_err(|e| InitPinError::Io(path, e.to_string()))?;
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
        let mut source = std::fs::read_to_string(&path)
            .map_err(|e| InitPinError::Io(path.clone(), e.to_string()))?;
        let meta = python_init_metadata(&source)
            .map_err(|e| InitPinError::InvalidManifest(rel.clone(), e.to_string()))?;
        build_reqs.extend(meta.build_requirements);
        if meta.has_project {
            project_paths.push(path.to_string_lossy().into_owned());
        }
        let mut changed = false;
        if meta.needs_requires_python {
            let series = match &detected {
                Some(s) => s.clone(),
                None => {
                    let parsed = parse_python_series(&run_tool(
                        "python3",
                        &["--version"],
                        repo_root,
                        None,
                        &rel,
                    )?)?;
                    detected = Some(parsed.clone());
                    parsed
                }
            };
            source = insert_after(
                &source,
                &format!("requires-python = \">={series}\""),
                false,
                |l| l.trim() == "[project]",
            );
            changed = true;
        }
        if meta.needs_build_system {
            if !source.ends_with('\n') {
                source.push('\n');
            }
            source.push_str(BUILD_SYSTEM);
            changed = true;
        }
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

/// Parses an exact rustup channel from `rustc --version` output.
fn parse_rustc_channel(output: &str, cwd: &Path, needed: &str) -> Result<String, InitPinError> {
    let mut parts = output.split_whitespace();
    if let (Some("rustc"), Some(ver)) = (parts.next(), parts.next()) {
        if is_three_part(ver) {
            return Ok(ver.to_owned());
        }
        if ver.ends_with("-nightly") {
            let active = run_tool("rustup", &["show", "active-toolchain"], cwd, None, needed)?;
            let date: String = active
                .split_whitespace()
                .next()
                .and_then(|t| t.strip_prefix("nightly-"))
                .map(|s| s.chars().take(10).collect())
                .unwrap_or_default();
            if date.len() == 10 && date.as_bytes()[4] == b'-' && date.as_bytes()[7] == b'-' {
                return Ok(format!("nightly-{date}"));
            }
        }
    }
    Err(InitPinError::InvalidVersion(
        "rustc",
        output.trim().to_owned(),
    ))
}

/// Parses an exact `1.X.Y` Go release from `go version` output.
fn parse_go_version(output: &str) -> Result<String, InitPinError> {
    output
        .split_whitespace()
        .find_map(|p| {
            p.strip_prefix("go")
                .filter(|v| v.starts_with("1.") && is_three_part(v))
        })
        .map(ToOwned::to_owned)
        .ok_or_else(|| InitPinError::InvalidVersion("go", output.trim().to_owned()))
}

/// Parses `major.minor` from `python3 --version` output.
fn parse_python_series(output: &str) -> Result<String, InitPinError> {
    let mut nums = output
        .split_whitespace()
        .nth(1)
        .unwrap_or_default()
        .split('.');
    if let (Some(maj), Some(min)) = (nums.next(), nums.next())
        && maj.parse::<u64>().is_ok()
        && min.parse::<u64>().is_ok()
    {
        return Ok(format!("{maj}.{min}"));
    }
    Err(InitPinError::InvalidVersion(
        "python3",
        output.trim().to_owned(),
    ))
}

/// Returns whether `version` is three canonical dot-separated decimal integers.
fn is_three_part(version: &str) -> bool {
    let mut p = version.split('.');
    matches!((p.next(), p.next(), p.next(), p.next()), (Some(a), Some(b), Some(c), None) if [a, b, c].into_iter().all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())))
}

/// Inserts `addition` right after the first line matching `anchor`, optionally appending at EOF.
fn insert_after(
    source: &str,
    addition: &str,
    append: bool,
    anchor: impl Fn(&str) -> bool,
) -> String {
    let mut out = String::with_capacity(source.len() + addition.len() + 2);
    let mut inserted = false;
    for line in source.lines() {
        out.push_str(line);
        out.push('\n');
        if !inserted && anchor(line) {
            out.push_str(addition);
            out.push('\n');
            inserted = true;
        }
    }
    if !inserted && append {
        out.push_str(addition);
        out.push('\n');
    }
    out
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
