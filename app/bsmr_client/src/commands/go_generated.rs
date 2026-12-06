//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Builds the Go code that `buf.gen.yaml` generates into a module and overlays it for `go list`.

//! A Go module commits no generated code, so its generated packages do not exist on disk.
//!
//! Synchronization builds the generator targets whose `out` lies inside the module and names
//! their files in a `go list -overlay` file, at the paths `buf generate` would have written.
//! The Go command then reports those packages like any other.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;

use bsmr_common::buf_workspace;
use bsmr_core::fs::output_path::BSMR_OUTPUT_ROOT;
use bsmr_fs::paths::file_name::FileName;
use bsmr_fs::paths::forward_rel_path::ForwardRelativePath;

use crate::commands::go::GoCommandError;
use crate::commands::go_graph::GeneratedTree;

/// Wraps a filesystem error with its operation and path.
fn io(operation: &'static str, path: &Path) -> impl Fn(std::io::Error) -> GoCommandError {
    move |error| GoCommandError::Io {
        operation,
        path: path.to_owned(),
        message: error.to_string(),
    }
}

/// Lists `directory` recursively as paths relative to it, sorted by name.
fn walk(
    directory: &Path,
    relative: &str,
    files: &mut BTreeMap<String, PathBuf>,
) -> bsmr_error::Result<()> {
    for entry in fs::read_dir(directory).map_err(io("read generated Go directory", directory))? {
        let path = entry
            .map_err(io("read generated Go directory", directory))?
            .path();
        let name = path.file_name().and_then(|name| name.to_str());
        let name = name.ok_or_else(|| GoCommandError::NonUtf8Entry(path.clone()))?;
        let relative = if relative.is_empty() {
            name.to_owned()
        } else {
            format!("{relative}/{name}")
        };
        if path.is_dir() {
            walk(&path, &relative, files)?;
        } else {
            files.insert(relative, path);
        }
    }
    Ok(())
}

/// Finds every Go generator target of the cell, as label and `out` directory.
///
/// The whole cell is searched because `buf.gen.yaml` need not sit in the module that holds its
/// `out`, and a module reaches another module's generated packages through `replace` or
/// `go.work`. `go list` reads only the overlaid files that its graph reaches.
fn discover(cell_root: &Path, cell_name: &str) -> bsmr_error::Result<Vec<(String, PathBuf)>> {
    let mut found = Vec::new();
    let mut pending = vec![cell_root.to_owned()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(&directory).map_err(io("read module directory", &directory))? {
            let path = entry
                .map_err(io("read module directory", &directory))?
                .path();
            let hidden = path
                .file_name()
                .is_none_or(|name| name.as_encoded_bytes().starts_with(b"."));
            if path.is_dir()
                && !hidden
                && path.file_name().is_some_and(|name| {
                    name != "vendor" && name != "node_modules" && name != BSMR_OUTPUT_ROOT
                })
            {
                pending.push(path);
            }
        }
        let generators = directory.join("buf.gen.yaml");
        if !directory.join(buf_workspace::BUF_YAML).is_file() || !generators.is_file() {
            continue;
        }
        let source = fs::read_to_string(&generators)
            .map_err(io("read generator configuration", &generators))?;
        let package = directory
            .strip_prefix(cell_root)
            .ok()
            .and_then(Path::to_str)
            .ok_or_else(|| GoCommandError::NonUtf8Entry(directory.clone()))?;
        // A file the adapter cannot read fails its own package, not every Go package beside it.
        let Ok(outputs) = buf_workspace::outputs(ForwardRelativePath::new(package)?, &source)
        else {
            continue;
        };
        for output in outputs {
            if output.consumer() == Some(buf_workspace::Consumer::GoModule) {
                let label = format!("{cell_name}//{package}:{}", output.name);
                found.push((label, cell_root.join(&output.out)));
            }
        }
    }
    found.sort();
    Ok(found)
}

/// Builds one generator target and returns its output directory, or why it did not build.
fn build(
    label: &str,
    module: &Path,
    config_args: &[String],
    isolation: &FileName,
) -> bsmr_error::Result<Result<PathBuf, String>> {
    let executable =
        std::env::current_exe().map_err(|error| GoCommandError::CurrentExecutable {
            message: error.to_string(),
        })?;
    let output = Command::new(&executable)
        .arg("--isolation-dir")
        .arg(isolation.as_str())
        .args(["build", label, "--show-output=json", "--console=none"])
        .args(config_args)
        .env("BSMR_GO_SYNC_NESTED", "true")
        .current_dir(module)
        .output()
        .map_err(|error| GoCommandError::Spawn {
            executable,
            message: error.to_string(),
        })?;
    if !output.status.success() {
        return Ok(Err(String::from_utf8_lossy(&output.stderr)
            .trim()
            .to_owned()));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let outputs = stdout.lines().rev().find(|line| line.starts_with('{'));
    let outputs =
        outputs.and_then(|line| serde_json::from_str::<BTreeMap<String, PathBuf>>(line).ok());
    let directory = outputs.and_then(|mut outputs| outputs.remove(label));
    Ok(Ok(directory.ok_or_else(|| {
        GoCommandError::GeneratedOutput(label.to_owned())
    })?))
}

/// Builds the cell's Go generator targets from `module` and lists the files each one wrote.
///
/// A target that does not build is returned by label with its failure. The packages below its
/// `out` directory are then whatever the module holds on disk, so a module that commits its
/// generated code, or imports none of it, still synchronizes. Each target builds alone so that
/// one failure hides no other.
pub(crate) fn materialize(
    module: &Path,
    cell_root: &Path,
    cell_name: &str,
    config_args: &[String],
    isolation: &FileName,
) -> bsmr_error::Result<(Vec<GeneratedTree>, Vec<String>)> {
    let mut trees = Vec::new();
    let mut unavailable = Vec::new();
    let mut incomplete = BTreeSet::new();
    for (label, out) in discover(cell_root, cell_name)? {
        let directory = match build(&label, module, config_args, isolation)? {
            Ok(directory) => directory,
            Err(failure) => {
                unavailable.push(format!("`{label}`: {failure}"));
                incomplete.insert(out);
                continue;
            }
        };
        let mut files = BTreeMap::new();
        walk(&directory, "", &mut files)?;
        trees.push(GeneratedTree {
            label,
            out,
            directory,
            files,
        });
    }
    // A directory is generated only when every generator that writes it built. With one missing,
    // the files the module commits there are its sources, and no part of it is overlaid.
    trees.retain(|tree| !incomplete.contains(&tree.out));
    // One path has one writer. An overlay would otherwise keep whichever file it saw last.
    let mut writers = BTreeMap::new();
    for tree in &trees {
        for relative in tree.files.keys() {
            let path = tree.out.join(relative);
            if let Some(first) = writers.insert(path.clone(), &tree.label) {
                return Err(GoCommandError::GeneratedConflict {
                    path,
                    first: first.clone(),
                    second: tree.label.clone(),
                }
                .into());
            }
        }
    }
    Ok((trees, unavailable))
}

/// Names the generator targets that did not build beside a `go list` failure they may explain.
pub(super) fn explain(error: GoCommandError, unavailable: &[String]) -> GoCommandError {
    if unavailable.is_empty() {
        return error;
    }
    GoCommandError::GeneratedUnavailable {
        list: error.to_string(),
        unavailable: unavailable.join("\n"),
    }
}

/// Names the generator targets that did not build after a synchronization that held without them.
pub(super) fn report(unavailable: &[String]) -> bsmr_error::Result<()> {
    if unavailable.is_empty() {
        return Ok(());
    }
    bsmr_client_ctx::eprintln!(
        "These generator targets did not build, so the Go packages in their output directories come from the files the module commits there:\n{}",
        unavailable.join("\n")
    )
}

/// Writes the `go list -overlay` file that places every generated file at its module path.
pub(crate) fn write_overlay(
    trees: &[GeneratedTree],
    scratch: &Path,
) -> bsmr_error::Result<Option<PathBuf>> {
    if trees.is_empty() {
        return Ok(None);
    }
    let files = trees.iter().flat_map(|tree| {
        tree.files
            .iter()
            .map(|(relative, path)| (tree.out.join(relative), path))
    });
    let overlay = serde_json::json!({ "Replace": files.collect::<BTreeMap<_, _>>() });
    let path = scratch.join("overlay.json");
    fs::write(&path, overlay.to_string()).map_err(io("write Go overlay", &path))?;
    Ok(Some(path))
}
