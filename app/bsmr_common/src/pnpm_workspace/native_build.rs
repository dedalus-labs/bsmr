//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Renders internal TypeScript rules from an authoritative pnpm workspace graph.

use std::collections::BTreeMap;
use std::fmt::Write;

use bsmr_core::cells::paths::CellRelativePathBuf;
use bsmr_core::package::package_relative_path::PackageRelativePath;

use super::WorkspaceGraph;
use super::toolchain::TOOLCHAIN_TARGET;
use super::toolchain::render_toolchain;
use crate::package_listing::listing::PackageListing;

const RAW_SOURCES_TARGET: &str = "__bsmr_raw_sources";
const SOURCES_TARGET: &str = "__bsmr_sources";
const INSTALL_TARGET: &str = "__bsmr_dependencies";
const TEST_TARGET: &str = "test";

/// Returns whether the root declares pnpm's authoritative frozen input.
#[must_use]
pub fn is_native_pnpm_workspace(listing: &PackageListing) -> bool {
    listing
        .get_file(PackageRelativePath::unchecked_new("pnpm-lock.yaml"))
        .is_some()
}

/// A native TypeScript package cannot be lowered without satisfying these invariants.
#[derive(Debug, bsmr_error::Error)]
#[bsmr(tag = Input)]
pub enum NativeTypeScriptBuildError {
    /// The path selector's inferred target must be a valid, unambiguous package name.
    #[error(
        "package `{0}` has no usable path component or npm package name for its default target"
    )]
    MissingTargetName(CellRelativePathBuf),
    /// BSMR's private target namespace must remain unavailable to ecosystem packages.
    #[error("package `{0}` conflicts with BSMR's reserved target name `{1}`")]
    ReservedTargetName(CellRelativePathBuf, String),
    /// A source package needs both semantic and emission configuration.
    #[error("TypeScript package `{0}` must contain tsconfig.json and tsdown.config.ts")]
    MissingCompilerConfig(CellRelativePathBuf),
    /// The workspace root owns the one frozen install action.
    #[error("pnpm workspace root is missing pnpm-lock.yaml")]
    MissingLockfile,
    /// Native builds require exact root toolchain requirements.
    #[error("workspace package.json must declare engines.node and packageManager")]
    MissingToolchain,
    /// The Node requirement must use npm's semver grammar.
    #[error("invalid engines.node requirement `{requirement}`: {error}")]
    InvalidNodeRequirement { requirement: String, error: String },
    /// pnpm's runtime setting must use an exact semantic version.
    #[error("invalid pnpm useNodeVersion `{version}`: {error}")]
    InvalidNodeRuntime { version: String, error: String },
    /// pnpm's exact runtime must remain inside the standard engine contract.
    #[error("pnpm useNodeVersion `{version}` does not satisfy engines.node `{requirement}`")]
    IncompatibleNodeRuntime {
        version: String,
        requirement: String,
    },
    /// pnpm's exact runtime must exist in the finite verified catalog.
    #[error("pnpm useNodeVersion `{version}` is not cataloged; available: {available}")]
    UnsupportedNodeRuntime { version: String, available: String },
    /// At least one cataloged Node runtime must satisfy the project requirement.
    #[error(
        "no cataloged Node runtime satisfies engines.node `{requirement}`; available: {available}"
    )]
    UnsupportedNodeRequirement {
        requirement: String,
        available: String,
    },
    /// Package-manager distributions are deliberately finite and digest-pinned.
    #[error("unsupported packageManager `{0}`; BSMR supports exact pnpm 10.30.3 and 11.20.0 pins")]
    UnsupportedPackageManager(String),
    /// Formatting internal Starlark into a string should be infallible.
    #[error("failed to render native TypeScript build graph")]
    Render(std::fmt::Error),
}

/// Renders the private Starlark bridge for an authoritative pnpm package.
///
/// Returns `None` when `package_root` is outside the workspace graph. This lets
/// polyglot repositories retain incidental `package.json` files without
/// turning them into native TypeScript packages.
pub fn render_typescript_build_file(
    graph: &WorkspaceGraph,
    package_root: CellRelativePathBuf,
    listing: &PackageListing,
) -> Result<Option<String>, NativeTypeScriptBuildError> {
    render_typescript_build_file_with_test_inputs(
        graph,
        package_root,
        listing,
        &BTreeMap::new(),
        &[],
    )
}

/// Renders the private Starlark bridge for an authoritative pnpm package with optional test inputs.
///
/// `generated` pairs a workspace path with the label of the target that generates sources
/// there. The deepest package that contains the path depends on the target.
pub fn render_typescript_build_file_with_test_inputs(
    graph: &WorkspaceGraph,
    package_root: CellRelativePathBuf,
    listing: &PackageListing,
    extra_test_sources: &BTreeMap<String, (String, Vec<String>)>,
    generated: &[(String, String)],
) -> Result<Option<String>, NativeTypeScriptBuildError> {
    let Some(package_name) = graph.package_name_at_root(&package_root) else {
        return Ok(None);
    };
    let target_name = default_target_name(&package_root, package_name)
        .ok_or_else(|| NativeTypeScriptBuildError::MissingTargetName(package_root.clone()))?;
    let target_name = target_name.to_owned();
    let project = graph
        .package(package_name)
        .expect("package indexed by root");
    let package_files = package_files(graph, &package_root, listing);
    let has_tsconfig = package_files.contains(&"tsconfig.json");
    let has_tsdown = package_files.contains(&"tsdown.config.ts");
    let build_dist = !has_tsdown && !package_root.is_empty() && project.builds_dist_via_script();
    // The root's vitest is workspace-wide tooling, and its package shares names such as
    // `:test` with the native toolchains.
    let test = (project.declares_vitest() && !package_root.is_empty()).then_some(TEST_TARGET);
    if matches!(
        target_name.as_str(),
        RAW_SOURCES_TARGET | SOURCES_TARGET | INSTALL_TARGET | "typecheck"
    ) || ((has_tsdown || build_dist) && test == Some(target_name.as_str()))
    {
        return Err(NativeTypeScriptBuildError::ReservedTargetName(
            package_root,
            target_name.clone(),
        ));
    }
    if has_tsdown && !has_tsconfig {
        return Err(NativeTypeScriptBuildError::MissingCompilerConfig(
            package_root,
        ));
    }

    let mut output = String::new();
    if package_root.is_empty() {
        render_install(graph, listing, &mut output)?;
    }
    if build_dist {
        writeln!(
            output,
            "load(\"@prelude//toolchains/pnpm:defs.bzl\", \"pnpm_task\")"
        )
        .map_err(NativeTypeScriptBuildError::Render)?;
    }

    writeln!(
        output,
        "load(\"@prelude//typescript:defs.bzl\", \"typescript_library\", \"typescript_sources\", \"typescript_test\", \"typescript_typecheck\")"
    )
    .map_err(NativeTypeScriptBuildError::Render)?;
    writeln!(output).map_err(NativeTypeScriptBuildError::Render)?;
    let raw_sources_name = if build_dist {
        RAW_SOURCES_TARGET
    } else {
        SOURCES_TARGET
    };
    writeln!(output, "typescript_sources(").map_err(NativeTypeScriptBuildError::Render)?;
    writeln!(output, "    name = {raw_sources_name:?},")
        .map_err(NativeTypeScriptBuildError::Render)?;
    writeln!(output, "    srcs = {{").map_err(NativeTypeScriptBuildError::Render)?;
    for file in &package_files {
        let workspace_path = workspace_path(&package_root, file);
        writeln!(output, "        {workspace_path:?}: {file:?},")
            .map_err(NativeTypeScriptBuildError::Render)?;
    }
    writeln!(output, "    }},").map_err(NativeTypeScriptBuildError::Render)?;
    writeln!(output, "    deps = [").map_err(NativeTypeScriptBuildError::Render)?;
    for dependency in project.dependencies() {
        let root = graph
            .package(dependency)
            .expect("workspace dependency was validated")
            .root();
        writeln!(
            output,
            "        {:?},",
            format!("root//{}:{SOURCES_TARGET}", root)
        )
        .map_err(NativeTypeScriptBuildError::Render)?;
    }
    for (path, label) in generated {
        let contains =
            |root: &CellRelativePathBuf| root.is_empty() || path.starts_with(&format!("{root}/"));
        let roots = graph.packages.values().map(|project| &project.root);
        let owner = roots
            .filter(|root| contains(root))
            .max_by_key(|root| root.as_str().len());
        if owner == Some(&package_root) {
            writeln!(output, "        {label:?},").map_err(NativeTypeScriptBuildError::Render)?;
        }
    }
    writeln!(output, "    ],").map_err(NativeTypeScriptBuildError::Render)?;
    writeln!(output, "    visibility = [\"PUBLIC\"],")
        .map_err(NativeTypeScriptBuildError::Render)?;
    writeln!(output, ")\n").map_err(NativeTypeScriptBuildError::Render)?;

    let package_root_arg = if package_root.is_empty() {
        "."
    } else {
        package_root.as_str()
    };
    if build_dist {
        writeln!(output, "pnpm_task(").map_err(NativeTypeScriptBuildError::Render)?;
        writeln!(output, "    name = {target_name:?},")
            .map_err(NativeTypeScriptBuildError::Render)?;
        writeln!(output, "    install = \"root//:{INSTALL_TARGET}\",")
            .map_err(NativeTypeScriptBuildError::Render)?;
        writeln!(output, "    outputs = {{\"dist\": \"directory\"}},")
            .map_err(NativeTypeScriptBuildError::Render)?;
        writeln!(output, "    package_root = {package_root_arg:?},")
            .map_err(NativeTypeScriptBuildError::Render)?;
        writeln!(output, "    script = \"build\",").map_err(NativeTypeScriptBuildError::Render)?;
        writeln!(output, "    source = \":{RAW_SOURCES_TARGET}\",")
            .map_err(NativeTypeScriptBuildError::Render)?;
        writeln!(output, "    visibility = [\"PUBLIC\"],")
            .map_err(NativeTypeScriptBuildError::Render)?;
        writeln!(output, ")\n").map_err(NativeTypeScriptBuildError::Render)?;

        let dist_workspace_path = workspace_path(&package_root, "dist");
        let dist_target = format!(":{target_name}[dist]");
        writeln!(output, "typescript_sources(").map_err(NativeTypeScriptBuildError::Render)?;
        writeln!(output, "    name = {SOURCES_TARGET:?},")
            .map_err(NativeTypeScriptBuildError::Render)?;
        writeln!(output, "    deps = [\":{RAW_SOURCES_TARGET}\"],")
            .map_err(NativeTypeScriptBuildError::Render)?;
        writeln!(
            output,
            "    srcs = {{{dist_workspace_path:?}: {dist_target:?}}},"
        )
        .map_err(NativeTypeScriptBuildError::Render)?;
        writeln!(output, "    visibility = [\"PUBLIC\"],")
            .map_err(NativeTypeScriptBuildError::Render)?;
        writeln!(output, ")\n").map_err(NativeTypeScriptBuildError::Render)?;
    }

    let mut rules = Vec::new();
    if has_tsdown {
        rules.push(("typescript_library", target_name.as_str(), test));
        rules.push(("typescript_typecheck", "typecheck", None));
    }
    if let Some(test) = test {
        rules.push(("typescript_test", test, None));
    }
    for (rule, name, tests) in rules {
        writeln!(output, "{rule}(").map_err(NativeTypeScriptBuildError::Render)?;
        writeln!(output, "    name = {name:?},").map_err(NativeTypeScriptBuildError::Render)?;
        if let Some(test) = tests {
            writeln!(output, "    tests = [\":{test}\"],")
                .map_err(NativeTypeScriptBuildError::Render)?;
        }
        if rule == "typescript_test" && !extra_test_sources.is_empty() {
            writeln!(output, "    extra_sources = {{")
                .map_err(NativeTypeScriptBuildError::Render)?;
            for (prefix, (owner_label, patterns)) in extra_test_sources {
                writeln!(
                    output,
                    "        {prefix:?}: ({owner_label:?}, {patterns:?}),"
                )
                .map_err(NativeTypeScriptBuildError::Render)?;
            }
            writeln!(output, "    }},").map_err(NativeTypeScriptBuildError::Render)?;
        }
        writeln!(output, "    install = \"root//:{INSTALL_TARGET}\",")
            .map_err(NativeTypeScriptBuildError::Render)?;
        writeln!(output, "    package_root = {package_root_arg:?},")
            .map_err(NativeTypeScriptBuildError::Render)?;
        writeln!(output, "    sources = \":{SOURCES_TARGET}\",")
            .map_err(NativeTypeScriptBuildError::Render)?;
        writeln!(output, ")\n").map_err(NativeTypeScriptBuildError::Render)?;
    }
    Ok(Some(output))
}

/// Returns the target inferred by BSMR's relaxed path selector.
fn default_target_name<'a>(
    root: &'a CellRelativePathBuf,
    package_name: &'a str,
) -> Option<&'a str> {
    root.file_name().map(|name| name.as_str()).or_else(|| {
        package_name
            .rsplit('/')
            .next()
            .filter(|name| !name.is_empty())
    })
}

/// Selects this package's files while excluding nested workspace packages.
fn package_files<'a>(
    graph: &WorkspaceGraph,
    package_root: &CellRelativePathBuf,
    listing: &'a PackageListing,
) -> Vec<&'a str> {
    listing
        .files()
        .files()
        .map(PackageRelativePath::as_str)
        .filter(|file| {
            !graph.packages.values().any(|project| {
                if project.root == *package_root {
                    return false;
                }
                let nested_root = if package_root.is_empty() {
                    Some(project.root.as_str())
                } else {
                    project
                        .root
                        .as_str()
                        .strip_prefix(package_root.as_str())
                        .and_then(|suffix| suffix.strip_prefix('/'))
                };
                nested_root.is_some_and(|root| {
                    !root.is_empty()
                        && (*file == root
                            || file
                                .strip_prefix(root)
                                .is_some_and(|suffix| suffix.starts_with('/')))
                })
            })
        })
        .filter(|file| !is_generated_path(file))
        .collect()
}

/// Excludes mutable dependency and compiler output trees from action inputs.
fn is_generated_path(path: &str) -> bool {
    [".bsmr", ".git", "dist", "node_modules"]
        .into_iter()
        .any(|root| path == root || path.starts_with(&format!("{root}/")))
}

/// Joins a package-local file to its workspace-relative path.
fn workspace_path(package_root: &CellRelativePathBuf, file: &str) -> String {
    if package_root.is_empty() {
        file.to_owned()
    } else {
        format!("{package_root}/{file}")
    }
}

/// Renders the workspace's single frozen pnpm installation target.
fn render_install(
    graph: &WorkspaceGraph,
    listing: &PackageListing,
    output: &mut String,
) -> Result<(), NativeTypeScriptBuildError> {
    let files = listing
        .files()
        .files()
        .map(PackageRelativePath::as_str)
        .collect::<Vec<_>>();
    if !files.contains(&"pnpm-lock.yaml") {
        return Err(NativeTypeScriptBuildError::MissingLockfile);
    }
    render_toolchain(graph, output)?;
    writeln!(
        output,
        "load(\"@prelude//toolchains/pnpm:defs.bzl\", \"pnpm_install\")\n"
    )
    .map_err(NativeTypeScriptBuildError::Render)?;
    writeln!(output, "pnpm_install(").map_err(NativeTypeScriptBuildError::Render)?;
    writeln!(output, "    name = {INSTALL_TARGET:?},")
        .map_err(NativeTypeScriptBuildError::Render)?;
    writeln!(output, "    package_json = \"package.json\",")
        .map_err(NativeTypeScriptBuildError::Render)?;
    writeln!(output, "    pnpm_lock = \"pnpm-lock.yaml\",")
        .map_err(NativeTypeScriptBuildError::Render)?;
    writeln!(output, "    toolchain = \":{TOOLCHAIN_TARGET}\",")
        .map_err(NativeTypeScriptBuildError::Render)?;
    writeln!(output, "    srcs = {{").map_err(NativeTypeScriptBuildError::Render)?;
    for file in files
        .into_iter()
        .filter(|file| is_install_input(graph, file))
    {
        writeln!(output, "        {file:?}: {file:?},")
            .map_err(NativeTypeScriptBuildError::Render)?;
    }
    writeln!(output, "    }},").map_err(NativeTypeScriptBuildError::Render)?;
    writeln!(output, "    visibility = [\"PUBLIC\"],")
        .map_err(NativeTypeScriptBuildError::Render)?;
    writeln!(output, ")\n").map_err(NativeTypeScriptBuildError::Render)?;
    Ok(())
}

/// Selects only files pnpm may read with lifecycle scripts disabled.
fn is_install_input(graph: &WorkspaceGraph, path: &str) -> bool {
    path == "pnpm-workspace.yaml"
        || path == ".npmrc"
        || path == ".pnpmfile.cjs"
        || path.starts_with("patches/")
        || path.strip_suffix("/package.json").is_some_and(|dir| {
            graph
                .packages
                .values()
                .any(|project| project.root.as_str() == dir)
        })
}

#[cfg(test)]
mod tests {
    use bsmr_core::cells::paths::CellRelativePathBuf;

    use super::is_native_pnpm_workspace;
    use super::render_typescript_build_file;
    use crate::package_listing::listing::PackageListing;
    use crate::package_listing::listing::testing::PackageListingExt;
    use crate::pnpm_workspace::WorkspaceGraph;
    use crate::pnpm_workspace::WorkspacePackage;

    /// Parses one workspace package fixture.
    fn package(root: &str, manifest: &str) -> WorkspacePackage {
        WorkspacePackage::parse(
            CellRelativePathBuf::try_from(root.to_owned()).unwrap(),
            manifest,
        )
        .unwrap()
    }

    #[test]
    fn invariant_incidental_package_json_does_not_activate_pnpm() {
        let listing = PackageListing::testing_files(&["package.json", "pyproject.toml"]);

        assert!(!is_native_pnpm_workspace(&listing));
    }

    #[test]
    fn invariant_package_json_outside_the_workspace_is_not_a_typescript_package() {
        let graph =
            WorkspaceGraph::build([package("packages/api", r#"{"name":"@acme/api"}"#)]).unwrap();
        let listing = PackageListing::testing_files(&["package.json"]);

        let build = render_typescript_build_file(
            &graph,
            CellRelativePathBuf::unchecked_new(".github/actions/src".to_owned()),
            &listing,
        )
        .unwrap();

        assert_eq!(build, None);
    }

    #[test]
    fn invariant_native_package_uses_path_api_and_exact_dependency_sources() {
        let graph = WorkspaceGraph::build([
            package(
                "apps/api",
                r#"{"name":"@acme/api","dependencies":{"@acme/core":"workspace:*"}}"#,
            ),
            package("packages/core", r#"{"name":"@acme/core"}"#),
        ])
        .unwrap();
        let listing = PackageListing::testing_files(&[
            "package.json",
            "src/index.ts",
            "tsconfig.json",
            "tsdown.config.ts",
        ]);

        let build = render_typescript_build_file(
            &graph,
            CellRelativePathBuf::unchecked_new("apps/api".to_owned()),
            &listing,
        )
        .unwrap()
        .unwrap();

        assert!(build.contains("name = \"api\""));
        assert!(build.contains("\"root//packages/core:__bsmr_sources\""));
        assert!(build.contains("\"apps/api/src/index.ts\": \"src/index.ts\""));
        assert!(!build.contains(":lib"));
    }

    #[test]
    fn invariant_config_only_workspace_packages_export_their_files() {
        let graph = WorkspaceGraph::build([package(
            "packages/tsconfig",
            r#"{"name":"@acme/tsconfig","main":"base.json"}"#,
        )])
        .unwrap();
        let listing = PackageListing::testing_files(&["base.json", "package.json"]);

        let build = render_typescript_build_file(
            &graph,
            CellRelativePathBuf::unchecked_new("packages/tsconfig".to_owned()),
            &listing,
        )
        .unwrap()
        .unwrap();

        assert!(build.contains("typescript_sources("));
        assert!(build.contains("\"packages/tsconfig/base.json\": \"base.json\""));
        assert!(!build.contains("typescript_library("));
        assert!(!build.contains("typescript_typecheck("));
    }

    #[test]
    fn invariant_nested_workspace_package_is_not_an_input_of_its_parent() {
        let graph = WorkspaceGraph::build([
            package("apps/api", r#"{"name":"@acme/api"}"#),
            package("apps/api/plugins/auth", r#"{"name":"@acme/auth-plugin"}"#),
        ])
        .unwrap();
        let listing = PackageListing::testing_files(&[
            "package.json",
            "src/index.ts",
            "tsconfig.json",
            "tsdown.config.ts",
            "plugins/auth/package.json",
            "plugins/auth/src/index.ts",
        ]);

        let build = render_typescript_build_file(
            &graph,
            CellRelativePathBuf::unchecked_new("apps/api".to_owned()),
            &listing,
        )
        .unwrap()
        .unwrap();

        assert!(!build.contains("plugins/auth/package.json"));
        assert!(!build.contains("plugins/auth/src/index.ts"));
    }

    #[test]
    fn invariant_workspace_install_uses_manifests_not_source_tree() {
        let graph = WorkspaceGraph::build([
            package(
                "",
                r#"{
                    "name":"@acme/root",
                    "engines":{"node":"26.5.1"},
                    "packageManager":"pnpm@11.20.0+sha512.9a6f330a95b66446ea088faf1521405a8a01f07fde7124cc9958dfed52d4bb436737e65b08f85f37b46fcba375092558ac51262b816844b22f63406ed166bfee"
                }"#,
            ),
            package("packages/api", r#"{"name":"@acme/api"}"#),
        ])
        .unwrap();
        let listing = PackageListing::testing_files(&[
            "package.json",
            "pnpm-lock.yaml",
            "pnpm-workspace.yaml",
            "packages/api/package.json",
            "packages/api/dist/package.json",
            "packages/api/src/index.ts",
            "vendor/pkg/package.json",
        ]);

        let build = render_typescript_build_file(
            &graph,
            CellRelativePathBuf::unchecked_new(String::new()),
            &listing,
        )
        .unwrap()
        .unwrap();

        let (install, _) = build
            .split_once("typescript_sources(")
            .expect("root build renders pnpm_install before typescript_sources");
        assert!(install.contains("name = \"__bsmr_dependencies\""));
        assert!(install.contains("name = \"__bsmr_pnpm_toolchain\""));
        assert!(install.contains("node-v26.5.1-linux-arm64.tar.gz"));
        assert!(install.contains("pnpm-11.20.0.tgz"));
        assert!(install.contains("\"packages/api/package.json\""));
        assert!(!install.contains("packages/api/dist/package.json"));
        assert!(!install.contains("packages/api/src/index.ts"));
        assert!(!install.contains("vendor/pkg/package.json"));
    }

    /// Tooling scripts do not turn a workspace root into an emitted package.
    #[test]
    fn invariant_workspace_root_without_tsdown_is_not_an_emitted_package() {
        let graph = WorkspaceGraph::build([package(
            "",
            r#"{"name":"@acme/root","engines":{"node":">=26"},"packageManager":"pnpm@11.20.0+sha512.9a6f330a95b66446ea088faf1521405a8a01f07fde7124cc9958dfed52d4bb436737e65b08f85f37b46fcba375092558ac51262b816844b22f63406ed166bfee"}"#,
        )])
        .unwrap();
        let listing = PackageListing::testing_files(&[
            "Cargo.toml",
            "ci/action.ts",
            "package.json",
            "pnpm-lock.yaml",
            "tsconfig.json",
            "types.d.ts",
        ]);

        let build = render_typescript_build_file(
            &graph,
            CellRelativePathBuf::unchecked_new(String::new()),
            &listing,
        )
        .unwrap()
        .unwrap();

        assert!(build.contains("pnpm_install("));
        assert!(!build.contains("typescript_library("));
    }

    #[test]
    fn invariant_pnpm_10_accepts_a_compatible_node_range() {
        let graph = WorkspaceGraph::build([package(
            "",
            r#"{
                "name":"@acme/root",
                "engines":{"node":">=24.0.0"},
                "packageManager":"pnpm@10.30.3+sha512.c961d1e0a2d8e354ecaa5166b822516668b7f44cb5bd95122d590dd81922f606f5473b6d23ec4a5be05e7fcd18e8488d47d978bbe981872f1145d06e9a740017"
            }"#,
        )])
        .unwrap();
        let listing = PackageListing::testing_files(&[
            "package.json",
            "pnpm-lock.yaml",
            "pnpm-workspace.yaml",
        ]);

        let build = render_typescript_build_file(
            &graph,
            CellRelativePathBuf::unchecked_new(String::new()),
            &listing,
        )
        .unwrap()
        .unwrap();

        assert!(build.contains("pnpm-10.30.3.tgz"));
        assert!(build.contains("node_requirement = \">=24.0.0\""));
    }

    #[test]
    fn invariant_native_toolchain_rejects_unsupported_versions() {
        let graph = WorkspaceGraph::build([package(
            "",
            r#"{
                "name":"@acme/root",
                "engines":{"node":">=27.0.0"},
                "packageManager":"pnpm@12.0.0"
            }"#,
        )])
        .unwrap();
        let listing = PackageListing::testing_files(&["package.json", "pnpm-lock.yaml"]);

        let error = render_typescript_build_file(
            &graph,
            CellRelativePathBuf::unchecked_new(String::new()),
            &listing,
        )
        .unwrap_err();

        assert_eq!(
            error.to_string(),
            "no cataloged Node runtime satisfies engines.node `>=27.0.0`; available: 22.23.1, 24.18.0, 24.19.0, 26.5.1, 26.7.0"
        );

        let graph = WorkspaceGraph::build([package(
            "",
            r#"{
                "name":"@acme/root",
                "engines":{"node":"26.5.1"},
                "packageManager":"pnpm@12.0.0"
            }"#,
        )])
        .unwrap();
        let error = render_typescript_build_file(
            &graph,
            CellRelativePathBuf::unchecked_new(String::new()),
            &listing,
        )
        .unwrap_err();

        assert_eq!(
            error.to_string(),
            "unsupported packageManager `pnpm@12.0.0`; BSMR supports exact pnpm 10.30.3 and 11.20.0 pins"
        );
    }

    /// Only a package that receives a `:test` target can collide with it.
    #[test]
    fn invariant_test_name_is_reserved_only_where_a_test_target_is_emitted() {
        let graph = WorkspaceGraph::build([
            package(
                "",
                r#"{"name":"@acme/test","engines":{"node":"26.5.1"},"packageManager":"pnpm@11.20.0+sha512.9a6f330a95b66446ea088faf1521405a8a01f07fde7124cc9958dfed52d4bb436737e65b08f85f37b46fcba375092558ac51262b816844b22f63406ed166bfee","devDependencies":{"vitest":"4.0.0"}}"#,
            ),
            package(
                "packages/test",
                r#"{"name":"@acme/nested","devDependencies":{"vitest":"4.0.0"}}"#,
            ),
        ])
        .unwrap();
        let listing = PackageListing::testing_files(&[
            "package.json",
            "pnpm-lock.yaml",
            "src/index.ts",
            "tsconfig.json",
            "tsdown.config.ts",
        ]);

        let build = render_typescript_build_file(
            &graph,
            CellRelativePathBuf::unchecked_new(String::new()),
            &listing,
        )
        .unwrap()
        .unwrap();
        assert!(build.contains("name = \"test\""));
        assert!(!build.contains("typescript_test("));

        let error = render_typescript_build_file(
            &graph,
            CellRelativePathBuf::unchecked_new("packages/test".to_owned()),
            &listing,
        )
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "package `packages/test` conflicts with BSMR's reserved target name `test`"
        );
    }
}
