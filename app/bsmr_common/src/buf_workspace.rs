//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Translates `buf.yaml` into a protobuf library target.

//! A directory that holds `buf.yaml` is a native package.
//!
//! Its modules become one `proto_library` named `proto`, because buf resolves imports across
//! every module of a workspace and nothing here parses `.proto` files to learn which module
//! imports which.

use std::collections::BTreeMap;

use bsmr_core::package::PackageLabel;
use bsmr_fs::paths::forward_rel_path::ForwardRelativePath;
use dice::DiceComputations;
use yaml_rust2::Yaml;
use yaml_rust2::YamlLoader;

use crate::file_ops::dice::DiceFileComputations;
use crate::file_ops::error::FileReadErrorContext;
use crate::package_listing::listing::PackageListing;

/// The manifest that makes a directory a native protobuf package.
pub const BUF_YAML: &str = "buf.yaml";

/// Configuration that cannot become targets, named by file and field.
#[derive(Debug, bsmr_error::Error)]
#[bsmr(tag = Input)]
enum BufWorkspaceError {
    #[error("`{file}` is not one YAML mapping: {message}")]
    Yaml { file: &'static str, message: String },
    #[error("`{0}` must declare `version: v2`; run `buf config migrate` to convert it")]
    Version(&'static str),
    #[error("`{file}` field `{field}` is not supported")]
    Unsupported { file: &'static str, field: String },
    #[error("`{file}` field `{field}` must be {expected}")]
    Invalid {
        file: &'static str,
        field: String,
        expected: &'static str,
    },
    #[error(
        "`buf.yaml` depends on `{0}` from the Buf Schema Registry, which is not supported; add its files as a module of this workspace"
    )]
    RegistryDependency(String),
    #[error("`buf.yaml` modules `{0}` and `{1}` overlap")]
    OverlappingModules(String, String),
    #[error("`buf.yaml` modules declare `{0}` twice")]
    DuplicateImport(String),
}

/// Reads `source` as one YAML mapping that declares `version: v2`.
fn document(file: &'static str, source: &str) -> Result<Yaml, BufWorkspaceError> {
    let yaml = |message: String| BufWorkspaceError::Yaml { file, message };
    let mut documents =
        YamlLoader::load_from_str(source).map_err(|error| yaml(error.to_string()))?;
    if documents.len() != 1 || documents[0].as_hash().is_none() {
        return Err(yaml(format!("found {} documents", documents.len())));
    }
    let document = documents.remove(0);
    if document["version"].as_str() != Some("v2") {
        return Err(BufWorkspaceError::Version(file));
    }
    Ok(document)
}

/// Rejects every key of `mapping` outside `supported`, naming it below `context`.
fn only(
    file: &'static str,
    context: &str,
    mapping: &Yaml,
    supported: &[&str],
) -> Result<(), BufWorkspaceError> {
    let invalid = || BufWorkspaceError::Invalid {
        file,
        field: context.to_owned(),
        expected: "a mapping",
    };
    for key in mapping.as_hash().ok_or_else(invalid)?.keys() {
        let key = key.as_str().ok_or_else(invalid)?;
        if !supported.contains(&key) {
            return Err(BufWorkspaceError::Unsupported {
                file,
                field: format!("{context}{key}"),
            });
        }
    }
    Ok(())
}

/// Returns each module's package-relative directory, with the workspace directory as `""`.
fn module_paths(config: &Yaml) -> Result<Vec<String>, BufWorkspaceError> {
    only(
        BUF_YAML,
        "",
        config,
        &["version", "modules", "deps", "lint", "breaking"],
    )?;
    if let Some(dependency) = config["deps"].as_vec().and_then(|deps| deps.first()) {
        let name = dependency.as_str().unwrap_or("deps").to_owned();
        return Err(BufWorkspaceError::RegistryDependency(name));
    }
    let Some(modules) = config["modules"].as_vec() else {
        return Ok(vec![String::new()]);
    };
    let mut paths = Vec::new();
    for (index, module) in modules.iter().enumerate() {
        let field = format!("modules[{index}].");
        only(BUF_YAML, &field, module, &["path", "name"])?;
        let path = module["path"]
            .as_str()
            .filter(|path| *path == "." || ForwardRelativePath::new(*path).is_ok());
        let path = path.ok_or_else(|| BufWorkspaceError::Invalid {
            file: BUF_YAML,
            field: field + "path",
            expected: "a directory below `buf.yaml`",
        })?;
        paths.push(if path == "." {
            String::new()
        } else {
            path.to_owned()
        });
    }
    paths.sort();
    // Sorting does not put a directory beside everything below it: `a-b` sorts between `a` and
    // `a/b`, so every pair is compared.
    for (index, outer) in paths.iter().enumerate() {
        for inner in &paths[index + 1..] {
            if outer.is_empty() || outer == inner || inner.starts_with(&format!("{outer}/")) {
                return Err(BufWorkspaceError::OverlappingModules(
                    outer.clone(),
                    inner.clone(),
                ));
            }
        }
    }
    Ok(paths)
}

/// Maps every module's `.proto` files from import path to package-relative path.
fn sources(
    listing: &PackageListing,
    modules: &[String],
) -> Result<BTreeMap<String, String>, BufWorkspaceError> {
    let mut sources = BTreeMap::new();
    for file in listing
        .files()
        .files()
        .filter(|file| file.as_str().ends_with(".proto"))
    {
        for module in modules {
            let import = match module.as_str() {
                "" => Some(file.as_str()),
                module => file
                    .as_str()
                    .strip_prefix(module)
                    .and_then(|rest| rest.strip_prefix('/')),
            };
            if let Some(import) = import
                && sources
                    .insert(import.to_owned(), file.as_str().to_owned())
                    .is_some()
            {
                return Err(BufWorkspaceError::DuplicateImport(import.to_owned()));
            }
        }
    }
    Ok(sources)
}

/// Quotes `value` as a Starlark string literal.
fn quote(value: &str) -> String {
    serde_json::Value::from(value).to_string()
}

/// Renders the library target of the `buf.yaml` package `package`.
pub async fn render(
    ctx: &mut DiceComputations<'_>,
    package: PackageLabel,
    listing: &PackageListing,
) -> bsmr_error::Result<String> {
    let path = |file| {
        package
            .to_cell_path()
            .join(ForwardRelativePath::unchecked_new(file))
    };
    let config = DiceFileComputations::read_file(ctx, path(BUF_YAML).as_ref())
        .await
        .with_package_context_information(package.to_string())?;
    let modules = module_paths(&document(BUF_YAML, &config)?)?;
    let mut rules = String::from(
        "load(\"@prelude//protobuf:defs.bzl\", \"proto_library\")\nproto_library(name = \"proto\", srcs = {\n",
    );
    for (import, file) in sources(listing, &modules)? {
        rules.push_str(&format!("    {}: {},\n", quote(&import), quote(&file)));
    }
    rules.push_str("}, visibility = [\"PUBLIC\"])\n");
    Ok(rules)
}
