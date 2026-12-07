//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Lowers official Go package metadata into deterministic Bessemer graph input.

//! Normalizes the package graph selected by the official Go SDK.
//!
//! Go owns package-selection semantics; this module owns the trust boundary after
//! `go list`. It validates repo-local and `go.sum`-verified external module inputs,
//! preserves distinct internal and external test packages, and orders nodes for
//! stable manifest output.

mod build_info;
mod metadata;

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::path::Path;
use std::path::PathBuf;

use bsmr_common::go_manifests::VIRTUAL_MODULE_PREFIX;
use bsmr_common::go_modules::GoSum;
use bsmr_common::go_modules::short_key_hash;
use metadata::ListedPackage;
use metadata::base_packages;
use metadata::deserialize_packages;
use metadata::reject_package_errors;

use crate::commands::go_graph_error::GoGraphError;

/// Verified external-module context supplied when lowering non-vendored Go graphs.
pub(crate) struct ExternalModuleContext<'a> {
    pub(crate) module_scope: &'a str,
    pub(crate) go_sum: &'a GoSum,
    pub(crate) zip_urls: &'a BTreeMap<(String, String), String>,
}

/// One external Go package lowered inside its module's virtual package manifest.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ExternalGoPackage {
    pub(crate) target_name: String,
    pub(crate) import_path: String,
    pub(crate) is_main: bool,
    pub(crate) package_root: String,
    pub(crate) srcs: Vec<String>,
    pub(crate) embed_srcs: Vec<String>,
    pub(crate) dependencies: Vec<String>,
    pub(crate) modules: Vec<String>,
}

/// One `go.sum`-verified external Go module and the packages compiled from it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ExternalGoModule {
    pub(crate) relative_dir: PathBuf,
    pub(crate) module: String,
    pub(crate) version: String,
    pub(crate) h1: String,
    pub(crate) url: String,
    pub(crate) files: BTreeMap<String, String>,
    pub(crate) packages: Vec<ExternalGoPackage>,
}

/// One generator output whose files `go list` saw through an overlay.
#[derive(Debug)]
pub(crate) struct GeneratedTree {
    /// Names the generator target.
    pub(crate) label: String,
    /// Locates the directory in the module where `buf generate` would write the output.
    pub(crate) out: PathBuf,
    /// Locates the materialized output, whose content keys the module's graph.
    pub(crate) directory: PathBuf,
    /// Maps each generated file, relative to `out`, to its materialized path.
    pub(crate) files: BTreeMap<String, PathBuf>,
}

/// One generated Go package, compiled from files that generator targets write.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct GeneratedGoModule {
    pub(crate) relative_dir: PathBuf,
    /// Maps each sub-target key to a generator target and a file inside its output.
    pub(crate) files: BTreeMap<String, (String, String)>,
    pub(crate) packages: Vec<ExternalGoPackage>,
}

/// A package in the normalized, repository-local Go graph.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct GoPackage {
    /// Chooses the manifest destination without exposing an absolute host path.
    relative_dir: PathBuf,
    /// Names this package's target the way its consumers' `deps` name it.
    label: String,
    /// Preserves Go's canonical package identity for compiler import configuration.
    import_path: String,
    /// Gives every package a predictable `:lib` or `:bin` Bessemer label.
    target_name: &'static str,
    /// Contains every production input selected by the SDK, including cgo inputs.
    sources: Vec<String>,
    /// Carries direct local, vendored, or verified external edges into compile action keys.
    dependencies: Vec<String>,
    /// Adds imports used only by tests compiled inside the package under test.
    test_dependencies: Vec<String>,
    /// Contains SDK-selected `package foo` test sources.
    test_files: Vec<String>,
    /// Adds imports used by the separately compiled `package foo_test` target.
    external_test_dependencies: Vec<String>,
    /// Contains SDK-selected `package foo_test` sources.
    external_test_files: Vec<String>,
    /// Makes production `go:embed` content explicit action inputs.
    embed_files: Vec<String>,
    /// Makes internal-test `go:embed` content explicit action inputs.
    test_embed_files: Vec<String>,
    /// Makes external-test `go:embed` content explicit action inputs.
    external_test_embed_files: Vec<String>,
    /// Carries an executable's `debug.BuildInfo` module lines into its link action.
    modules: Vec<String>,
}

impl GoPackage {
    /// Returns the package directory relative to the synchronization root.
    pub(crate) fn relative_dir(&self) -> &Path {
        &self.relative_dir
    }

    /// Returns the canonical Go import path supplied by the SDK.
    pub(crate) fn import_path(&self) -> &str {
        &self.import_path
    }

    /// Returns the stable Bessemer target name for this package kind.
    pub(crate) fn target_name(&self) -> &str {
        self.target_name
    }

    /// Returns source files selected by the exact Go SDK.
    pub(crate) fn sources(&self) -> &[String] {
        &self.sources
    }

    /// Returns direct compilation dependencies.
    pub(crate) fn dependencies(&self) -> &[String] {
        &self.dependencies
    }

    /// Returns direct test-only dependencies.
    pub(crate) fn test_dependencies(&self) -> &[String] {
        &self.test_dependencies
    }

    /// Returns test source files selected by the exact Go SDK.
    pub(crate) fn test_files(&self) -> &[String] {
        &self.test_files
    }

    /// Returns direct dependencies of the external test package.
    pub(crate) fn external_test_dependencies(&self) -> &[String] {
        &self.external_test_dependencies
    }

    /// Returns external-package test sources selected by the exact Go SDK.
    pub(crate) fn external_test_files(&self) -> &[String] {
        &self.external_test_files
    }

    /// Returns files selected for package embed directives.
    pub(crate) fn embed_files(&self) -> &[String] {
        &self.embed_files
    }

    /// Returns files selected for test embed directives.
    pub(crate) fn test_embed_files(&self) -> &[String] {
        &self.test_embed_files
    }

    /// Returns files selected for external test embed directives.
    pub(crate) fn external_test_embed_files(&self) -> &[String] {
        &self.external_test_embed_files
    }

    /// Returns the `debug.BuildInfo` module lines of an executable package.
    pub(crate) fn modules(&self) -> &[String] {
        &self.modules
    }
}

/// A validated, topologically ordered Go package graph.
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct GoGraph {
    /// Stores repo-local packages with dependencies before consumers.
    packages: Vec<GoPackage>,
    /// Stores verified external modules rendered as virtual package manifests.
    external_modules: Vec<ExternalGoModule>,
    /// Stores generated source trees rendered as virtual package manifests.
    generated_modules: Vec<GeneratedGoModule>,
}

impl GoGraph {
    /// Parses concatenated `go list -deps -json -test` objects for repo-local/vendored graphs.
    #[cfg(test)]
    pub(crate) fn from_go_list(
        bytes: &[u8],
        root: &Path,
        root_package: &str,
    ) -> Result<Self, GoGraphError> {
        Self::from_go_list_with_modules(bytes, root, root_package, None, &[])
    }

    /// Parses `go list` output, lowering repo-local packages, optional `go.sum`-verified external
    /// modules, and the packages of the `generated` trees that the listing saw through an overlay.
    pub(crate) fn from_go_list_with_modules(
        bytes: &[u8],
        root: &Path,
        root_package: &str,
        external: Option<&ExternalModuleContext<'_>>,
        generated: &[GeneratedTree],
    ) -> Result<Self, GoGraphError> {
        let listed = deserialize_packages(bytes)?;
        reject_package_errors(&listed)?;
        let base = base_packages(listed)?;
        let (mut external_labels, grouped) = assign_external_labels(&base, root, external)?;
        let generated_groups =
            assign_generated_labels(&base, root, generated, &mut external_labels)?;
        let sync_root = SyncRoot {
            root,
            root_package,
            external_labels: &external_labels,
        };
        let local = lower_packages(&base, &sync_root)?;
        let external_modules = lower_external_modules(&base, &sync_root, external, grouped)?;
        let generated_modules =
            lower_generated_modules(&base, &sync_root, generated, generated_groups)?;
        Ok(Self {
            packages: topological_order(local, &external_modules, &generated_modules)?,
            external_modules,
            generated_modules,
        })
    }

    /// Returns repo-local packages with every dependency before its consumers.
    pub(crate) fn packages(&self) -> &[GoPackage] {
        &self.packages
    }

    /// Returns verified external Go modules lowered into virtual manifests.
    pub(crate) fn external_modules(&self) -> &[ExternalGoModule] {
        &self.external_modules
    }

    /// Returns generated source trees lowered into virtual manifests.
    pub(crate) fn generated_modules(&self) -> &[GeneratedGoModule] {
        &self.generated_modules
    }

    /// Returns total packages across repo-local, external and generated modules.
    pub(crate) fn total_packages(&self) -> usize {
        let external = self.external_modules.iter().map(|m| m.packages.len());
        let generated = self.generated_modules.iter().map(|m| m.packages.len());
        self.packages.len() + external.sum::<usize>() + generated.sum::<usize>()
    }
}

/// Locates the synchronization root on disk and in the cell's package namespace.
struct SyncRoot<'a> {
    /// Bounds which SDK packages are repository-local.
    root: &'a Path,
    /// Prefixes every generated label; empty when the root is the cell root.
    root_package: &'a str,
    /// Maps external Go import paths to verified virtual target labels.
    external_labels: &'a BTreeMap<String, ExternalLabel>,
}

/// Resolved virtual package location for one external Go package.
struct ExternalLabel {
    subpath: String,
    target_name: String,
    full_label: String,
}

type GroupedModules<'a> = BTreeMap<(String, String), (PathBuf, Vec<&'a ListedPackage>)>;

/// Assigns deterministic virtual labels to every external package validated against `go.sum`.
fn assign_external_labels<'a>(
    listed: &'a BTreeMap<String, ListedPackage>,
    root: &Path,
    external: Option<&ExternalModuleContext<'_>>,
) -> Result<(BTreeMap<String, ExternalLabel>, GroupedModules<'a>), GoGraphError> {
    let Some(ext) = external else {
        return Ok((BTreeMap::new(), BTreeMap::new()));
    };
    let mut by_module: BTreeMap<(String, String), Vec<(&ListedPackage, String)>> = BTreeMap::new();
    for package in listed
        .values()
        .filter(|p| !p.standard && !p.dir.starts_with(root))
    {
        let unverified = || GoGraphError::UnverifiedExternalDependency {
            package: package.import_path.clone(),
            dependency: package.import_path.clone(),
        };
        let module = package
            .module
            .as_ref()
            .map(|m| m.effective())
            .filter(|m| !m.version.is_empty() && !m.dir.as_os_str().is_empty())
            .ok_or_else(unverified)?;
        let key = (module.path.clone(), module.version.clone());
        if ext.go_sum.zip_hash(&module.path, &module.version).is_none()
            || !ext.zip_urls.contains_key(&key)
        {
            return Err(GoGraphError::MissingGoSumEntry {
                package: package.import_path.clone(),
                module: module.path.clone(),
                version: module.version.clone(),
            });
        }
        let rel = package
            .dir
            .strip_prefix(&module.dir)
            .map_err(|_| unverified())?;
        let subpath = rel
            .to_str()
            .ok_or_else(|| GoGraphError::NonUtf8Directory(rel.to_owned()))?
            .replace(std::path::MAIN_SEPARATOR, "/");
        by_module.entry(key).or_default().push((package, subpath));
    }

    let mut labels = BTreeMap::new();
    let mut grouped = BTreeMap::new();
    for ((mod_path, mod_ver), pkgs) in by_module {
        let virtual_dir = external_module_dir(ext.module_scope, &mod_path, &mod_ver)?;
        let mod_pkgs = label_packages(&virtual_dir, pkgs, &mut labels);
        grouped.insert((mod_path, mod_ver), (virtual_dir, mod_pkgs));
    }
    Ok((labels, grouped))
}

/// Names each package of one virtual manifest after its subpath and records its label.
fn label_packages<'a>(
    virtual_dir: &Path,
    packages: Vec<(&'a ListedPackage, String)>,
    labels: &mut BTreeMap<String, ExternalLabel>,
) -> Vec<&'a ListedPackage> {
    let dir_str = virtual_dir.to_string_lossy().replace('\\', "/");
    let mut used_names = BTreeSet::from(["module".to_owned()]);
    let mut listed = Vec::with_capacity(packages.len());
    for (package, subpath) in packages {
        let base = external_target_name(&subpath, package.name == "main");
        let target_name = if used_names.insert(base.clone()) {
            base
        } else {
            let disambiguated = format!("{base}_{}", short_key_hash(&subpath));
            used_names.insert(disambiguated.clone());
            disambiguated
        };
        labels.insert(
            package.import_path.clone(),
            ExternalLabel {
                subpath,
                full_label: format!("//{dir_str}:{target_name}"),
                target_name,
            },
        );
        listed.push(package);
    }
    listed
}

/// One generated package's virtual manifest path and generator `out` directory, by package directory.
type GeneratedGroups<'a> = BTreeMap<PathBuf, (PathBuf, PathBuf, &'a ListedPackage)>;

/// Assigns a virtual label to every listed package below a generator `out` directory.
///
/// Each package gets its own manifest beside its `out` directory. The manifest depends on nothing
/// but the package, so every module that reaches it, through `replace` or `go.work`, renders the
/// same file at the same label.
fn assign_generated_labels<'a>(
    listed: &'a BTreeMap<String, ListedPackage>,
    root: &Path,
    generated: &[GeneratedTree],
    labels: &mut BTreeMap<String, ExternalLabel>,
) -> Result<GeneratedGroups<'a>, GoGraphError> {
    let relative = |path: &Path, base: &Path| {
        let relative = path.strip_prefix(base).ok().and_then(Path::to_str);
        let relative = relative.ok_or_else(|| GoGraphError::NonUtf8Directory(path.to_owned()))?;
        Ok::<_, GoGraphError>(relative.replace(std::path::MAIN_SEPARATOR, "/"))
    };
    let mut groups = BTreeMap::new();
    for package in listed.values() {
        let mut outs = generated.iter().map(|tree| &tree.out);
        let Some(out) = outs.find(|out| package.dir.starts_with(out)) else {
            continue;
        };
        // A virtual package needs a parent that exists, and the `out` directory itself does not.
        let parent = out.parent().unwrap_or(root);
        let directory = relative(&package.dir, root)?;
        let virtual_dir = external_module_dir(&relative(parent, root)?, &directory, "generated")?;
        label_packages(
            &virtual_dir,
            vec![(package, relative(&package.dir, out)?)],
            labels,
        );
        groups.insert(package.dir.clone(), (virtual_dir, out.clone(), package));
    }
    Ok(groups)
}

/// Replaces non-identifier characters in a Go path segment for safe virtual package/target names.
fn sanitize_segment(segment: &str) -> String {
    segment
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Builds the cell-relative virtual package path for one external Go module.
fn external_module_dir(scope: &str, module: &str, version: &str) -> Result<PathBuf, GoGraphError> {
    let raw_tail = module
        .rsplit('/')
        .next()
        .filter(|segment| !segment.is_empty())
        .ok_or_else(|| GoGraphError::InvalidModulePath(module.to_owned()))?;
    let leaf = format!(
        "{VIRTUAL_MODULE_PREFIX}{}_{}",
        sanitize_segment(raw_tail),
        short_key_hash(&format!("{module}@{version}"))
    );
    Ok(if scope.is_empty() {
        PathBuf::from(leaf)
    } else {
        Path::new(scope).join(leaf)
    })
}

/// Builds a readable single-component target name for a package inside an external module.
fn external_target_name(subpath: &str, is_main: bool) -> String {
    if subpath.is_empty() {
        return if is_main { "bin" } else { "lib" }.to_owned();
    }
    let prefix = if is_main { "bin" } else { "pkg" };
    format!("{prefix}_{}", sanitize_segment(subpath))
}

/// Filters out the standard library and validates every package under `root`.
fn lower_packages(
    listed: &BTreeMap<String, ListedPackage>,
    root: &SyncRoot<'_>,
) -> Result<BTreeMap<String, GoPackage>, GoGraphError> {
    let mut lowered = BTreeMap::new();
    for package in listed
        .values()
        .filter(|package| !package.standard && package.dir.starts_with(root.root))
        .filter(|package| !root.external_labels.contains_key(&package.import_path))
    {
        lowered.insert(
            package.import_path.clone(),
            lower_package(package, listed, root)?,
        );
    }
    Ok(lowered)
}

/// Converts one SDK package into a validated Bessemer package.
fn lower_package(
    package: &ListedPackage,
    listed: &BTreeMap<String, ListedPackage>,
    root: &SyncRoot<'_>,
) -> Result<GoPackage, GoGraphError> {
    reject_unsupported_sources(package)?;
    let relative_dir = relative_package_directory(package, root.root)?;
    let sources = package_sources(package);
    validate_package_sources(package, &sources)?;
    let modules = build_info::module_lines(package);
    Ok(GoPackage {
        relative_dir,
        label: target_label(&package.dir, &package.name, root)?,
        import_path: package.import_path.clone(),
        target_name: if package.name == "main" { "bin" } else { "lib" },
        sources,
        dependencies: dependency_labels(package, &package.imports, listed, root)?,
        test_dependencies: if package.dep_only {
            Vec::new()
        } else {
            dependency_labels(package, &package.test_imports, listed, root)?
        },
        test_files: selected_files(package, &package.test_go_files),
        external_test_dependencies: if package.dep_only {
            Vec::new()
        } else {
            dependency_labels(package, &package.x_test_imports, listed, root)?
        },
        external_test_files: selected_files(package, &package.x_test_go_files),
        embed_files: package.embed_files.clone(),
        test_embed_files: selected_files(package, &package.test_embed_files),
        external_test_embed_files: selected_files(package, &package.x_test_embed_files),
        modules,
    })
}

/// Groups verified external packages by module and assigns archive sub-target keys.
fn lower_external_modules(
    listed: &BTreeMap<String, ListedPackage>,
    root: &SyncRoot<'_>,
    external: Option<&ExternalModuleContext<'_>>,
    grouped: GroupedModules<'_>,
) -> Result<Vec<ExternalGoModule>, GoGraphError> {
    let Some(ext) = external else {
        return Ok(Vec::new());
    };
    let mut modules = Vec::with_capacity(grouped.len());
    for ((mod_path, mod_ver), (virtual_dir, pkg_list)) in grouped {
        let missing = || GoGraphError::MissingGoSumEntry {
            package: mod_path.clone(),
            module: mod_path.clone(),
            version: mod_ver.clone(),
        };
        let key = (mod_path.clone(), mod_ver.clone());
        let h1 = ext
            .go_sum
            .zip_hash(&mod_path, &mod_ver)
            .ok_or_else(missing)?
            .to_owned();
        let url = ext.zip_urls.get(&key).ok_or_else(missing)?.clone();
        let (files, packages) = lower_virtual_packages(listed, root, pkg_list)?;
        modules.push(ExternalGoModule {
            relative_dir: virtual_dir,
            module: mod_path,
            version: mod_ver,
            h1,
            url,
            files,
            packages,
        });
    }
    Ok(modules)
}

/// Lowers each generated package, sourcing every file from the generator target that wrote it.
fn lower_generated_modules(
    listed: &BTreeMap<String, ListedPackage>,
    root: &SyncRoot<'_>,
    generated: &[GeneratedTree],
    groups: GeneratedGroups<'_>,
) -> Result<Vec<GeneratedGoModule>, GoGraphError> {
    let mut modules = Vec::with_capacity(groups.len());
    for (relative_dir, out, package) in groups.into_values() {
        let (keyed, packages) = lower_virtual_packages(listed, root, vec![package])?;
        let mut files = BTreeMap::new();
        for (key, path) in keyed {
            let owns = |tree: &&GeneratedTree| tree.out == out && tree.files.contains_key(&path);
            let tree = generated.iter().find(owns);
            let tree = tree.ok_or_else(|| GoGraphError::UnownedGeneratedSource {
                directory: out.clone(),
                path: path.clone(),
            })?;
            files.insert(key, (tree.label.clone(), path));
        }
        modules.push(GeneratedGoModule {
            relative_dir,
            files,
            packages,
        });
    }
    Ok(modules)
}

/// Lowers the packages of one virtual manifest and keys every file they compile.
fn lower_virtual_packages(
    listed: &BTreeMap<String, ListedPackage>,
    root: &SyncRoot<'_>,
    pkg_list: Vec<&ListedPackage>,
) -> Result<(BTreeMap<String, String>, Vec<ExternalGoPackage>), GoGraphError> {
    let mut all_rel_paths = BTreeSet::new();
    let mut prepared = Vec::with_capacity(pkg_list.len());
    for package in pkg_list {
        let ext_label = &root.external_labels[&package.import_path];
        reject_unsupported_sources(package)?;
        let sources = package_sources(package);
        validate_package_sources(package, &sources)?;
        let map_rels = |files: &[String]| -> Vec<String> {
            files
                .iter()
                .map(|f| join_module_rel(&ext_label.subpath, f))
                .collect()
        };
        let src_rels = map_rels(&sources);
        let embed_rels = map_rels(&package.embed_files);
        all_rel_paths.extend(src_rels.iter().chain(&embed_rels).cloned());
        let deps = dependency_labels(package, &package.imports, listed, root)?;
        prepared.push((package, ext_label, src_rels, embed_rels, deps));
    }

    let mut path_to_key = BTreeMap::new();
    let mut files = BTreeMap::new();
    for (index, rel) in all_rel_paths.into_iter().enumerate() {
        let key = format!("f{index}");
        path_to_key.insert(rel.clone(), key.clone());
        files.insert(key, rel);
    }

    let subtarget_refs = |rels: &[String]| {
        rels.iter()
            .map(|r| format!(":module[{}]", path_to_key[r]))
            .collect()
    };
    let packages = prepared
        .into_iter()
        .map(
            |(package, ext_label, src_rels, embed_rels, dependencies)| ExternalGoPackage {
                target_name: ext_label.target_name.clone(),
                import_path: package.import_path.clone(),
                is_main: package.name == "main",
                package_root: join_module_rel("src", &ext_label.subpath),
                srcs: subtarget_refs(&src_rels),
                embed_srcs: subtarget_refs(&embed_rels),
                dependencies,
                modules: build_info::module_lines(package),
            },
        )
        .collect();
    Ok((files, packages))
}

/// Joins a non-empty prefix with a relative path component.
fn join_module_rel(prefix: &str, suffix: &str) -> String {
    match (prefix.is_empty(), suffix.is_empty()) {
        (true, _) => suffix.to_owned(),
        (_, true) => prefix.to_owned(),
        (false, false) => format!("{prefix}/{suffix}"),
    }
}

/// Rejects source classes that Bessemer's Go rules cannot compile correctly.
fn reject_unsupported_sources(package: &ListedPackage) -> Result<(), GoGraphError> {
    let unsupported = package
        .m_files
        .iter()
        .chain(&package.f_files)
        .chain(&package.swig_files)
        .chain(&package.swig_cxx_files)
        .cloned()
        .collect::<Vec<_>>();
    if !unsupported.is_empty() {
        return Err(GoGraphError::UnsupportedSources {
            package: package.import_path.clone(),
            files: unsupported,
        });
    }
    Ok(())
}

/// Converts one SDK directory to a UTF-8 repository-relative package path.
fn relative_package_directory(
    package: &ListedPackage,
    root: &Path,
) -> Result<PathBuf, GoGraphError> {
    let relative_dir =
        package
            .dir
            .strip_prefix(root)
            .map_err(|_| GoGraphError::PackageOutsideRoot {
                package: package.dir.clone(),
                root: root.to_owned(),
            })?;
    relative_dir
        .to_str()
        .ok_or_else(|| GoGraphError::NonUtf8Directory(relative_dir.to_owned()))?;
    Ok(relative_dir.to_owned())
}

/// Validates every SDK-selected file class before manifest rendering.
fn validate_package_sources(
    package: &ListedPackage,
    sources: &[String],
) -> Result<(), GoGraphError> {
    validate_source_paths(package, "source", sources)?;
    validate_source_paths(package, "test source", &package.test_go_files)?;
    validate_source_paths(package, "external test source", &package.x_test_go_files)?;
    validate_source_paths(package, "embed source", &package.embed_files)?;
    validate_source_paths(package, "test embed source", &package.test_embed_files)?;
    validate_source_paths(
        package,
        "external test embed source",
        &package.x_test_embed_files,
    )?;
    Ok(())
}

/// Omits tests for dependency-only packages that the SDK did not select for testing.
fn selected_files(package: &ListedPackage, files: &[String]) -> Vec<String> {
    if package.dep_only {
        Vec::new()
    } else {
        files.to_owned()
    }
}

/// Ensures SDK metadata cannot escape the package directory in generated manifests.
fn validate_source_paths(
    package: &ListedPackage,
    kind: &'static str,
    paths: &[String],
) -> Result<(), GoGraphError> {
    for source in paths {
        let path = Path::new(source);
        if path.is_absolute()
            || path.components().any(|component| {
                matches!(
                    component,
                    std::path::Component::ParentDir | std::path::Component::RootDir
                )
            })
        {
            return Err(GoGraphError::UnsafeSourcePath {
                package: package.import_path.clone(),
                kind,
                path: source.clone(),
            });
        }
    }
    Ok(())
}

/// Collects every source class understood by Bessemer's Go rules.
fn package_sources(package: &ListedPackage) -> Vec<String> {
    let mut sources = BTreeSet::new();
    for source in package
        .go_files
        .iter()
        .chain(&package.cgo_files)
        .chain(&package.c_files)
        .chain(&package.cxx_files)
        .chain(&package.h_files)
        .chain(&package.s_files)
        .chain(&package.syso_files)
    {
        sources.insert(source.clone());
    }
    sources.into_iter().collect()
}

/// Maps Go imports to stable local or verified external labels.
fn dependency_labels(
    package: &ListedPackage,
    imports: &[String],
    listed: &BTreeMap<String, ListedPackage>,
    root: &SyncRoot<'_>,
) -> Result<Vec<String>, GoGraphError> {
    let mut labels = BTreeSet::new();
    for import in imports.iter().filter(|import| import.as_str() != "C") {
        let dependency = listed
            .get(import)
            .ok_or_else(|| GoGraphError::MissingDependency {
                package: package.import_path.clone(),
                dependency: import.clone(),
            })?;
        if dependency.standard {
            continue;
        }
        if let Some(ext) = root.external_labels.get(import) {
            labels.insert(ext.full_label.clone());
        } else if dependency.dir.starts_with(root.root) {
            labels.insert(target_label(&dependency.dir, &dependency.name, root)?);
        } else {
            return Err(GoGraphError::UnverifiedExternalDependency {
                package: package.import_path.clone(),
                dependency: import.clone(),
            });
        }
    }
    Ok(labels.into_iter().collect())
}

/// Constructs the conventional cell-relative `//package:lib` or `//package:bin` label.
fn target_label(dir: &Path, name: &str, root: &SyncRoot<'_>) -> Result<String, GoGraphError> {
    let relative = dir
        .strip_prefix(root.root)
        .map_err(|_| GoGraphError::PackageOutsideRoot {
            package: dir.to_owned(),
            root: root.root.to_owned(),
        })?;
    let relative = relative
        .to_str()
        .ok_or_else(|| GoGraphError::NonUtf8Directory(relative.to_owned()))?
        .replace(std::path::MAIN_SEPARATOR, "/");
    let path = [root.root_package, relative.as_str()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("/");
    let target = if name == "main" { "bin" } else { "lib" };
    Ok(format!("//{path}:{target}"))
}

/// Orders repo-local packages with Kahn's algorithm and rejects cycles across local and external nodes.
fn topological_order(
    packages: BTreeMap<String, GoPackage>,
    external_modules: &[ExternalGoModule],
    generated_modules: &[GeneratedGoModule],
) -> Result<Vec<GoPackage>, GoGraphError> {
    let mut label_to_import: BTreeMap<String, String> = packages
        .iter()
        .map(|(import, package)| (package.label.clone(), import.clone()))
        .collect();
    let mut deps_by_import: BTreeMap<String, &[String]> = packages
        .iter()
        .map(|(import, package)| (import.clone(), package.dependencies.as_slice()))
        .collect();
    let external = external_modules
        .iter()
        .map(|m| (&m.relative_dir, &m.packages));
    let generated = generated_modules
        .iter()
        .map(|m| (&m.relative_dir, &m.packages));
    for (relative_dir, virtual_packages) in external.chain(generated) {
        let dir = relative_dir.to_string_lossy().replace('\\', "/");
        for pkg in virtual_packages {
            label_to_import.insert(
                format!("//{dir}:{}", pkg.target_name),
                pkg.import_path.clone(),
            );
            deps_by_import.insert(pkg.import_path.clone(), pkg.dependencies.as_slice());
        }
    }
    let mut incoming: BTreeMap<String, usize> =
        deps_by_import.keys().map(|i| (i.clone(), 0)).collect();
    let mut consumers = BTreeMap::<String, BTreeSet<String>>::new();
    for (consumer, deps) in &deps_by_import {
        for dependency in *deps {
            let Some(dependency) = label_to_import.get(dependency) else {
                continue;
            };
            *incoming
                .get_mut(consumer)
                .ok_or_else(|| GoGraphError::MissingNode(consumer.clone()))? += 1;
            consumers
                .entry(dependency.clone())
                .or_default()
                .insert(consumer.clone());
        }
    }
    let mut ready = incoming
        .iter()
        .filter(|(_, count)| **count == 0)
        .map(|(import, _)| import.clone())
        .collect::<BTreeSet<_>>();
    let mut ordered = Vec::with_capacity(packages.len());
    let mut visited = 0usize;
    while let Some(import) = ready.pop_first() {
        visited += 1;
        if let Some(pkg) = packages.get(&import) {
            ordered.push(pkg.clone());
        }
        for consumer in consumers.get(&import).into_iter().flatten() {
            let count = incoming
                .get_mut(consumer)
                .ok_or_else(|| GoGraphError::MissingNode(consumer.clone()))?;
            *count -= 1;
            if *count == 0 {
                ready.insert(consumer.clone());
            }
        }
    }
    if visited != deps_by_import.len() {
        let cycle = incoming
            .into_iter()
            .filter(|(_, count)| *count > 0)
            .map(|(import, _)| import)
            .collect::<Vec<_>>()
            .join(", ");
        return Err(GoGraphError::Cycle(cycle));
    }
    Ok(ordered)
}
