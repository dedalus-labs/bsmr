//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Translates `buf.yaml` and `buf.gen.yaml` into protobuf library and generator targets.

//! A directory that holds `buf.yaml` is a native package.
//!
//! Its modules become one `proto_library` named `proto`, because buf resolves imports across
//! every module of a workspace and nothing here parses `.proto` files to learn which module
//! imports which. Each `buf.gen.yaml` plugin entry becomes one generator target.

use std::collections::BTreeMap;

use bsmr_core::cells::cell_path::CellPath;
use bsmr_core::package::PackageLabel;
use bsmr_core::package::package_relative_path::PackageRelativePath;
use bsmr_fs::paths::forward_rel_path::ForwardRelativePath;
use dice::DiceComputations;
use yaml_rust2::Yaml;
use yaml_rust2::YamlLoader;

use crate::config::dice::HasConfigs;
use crate::config::key::BsmrconfigKeyRef;
use crate::dice::cells::HasCellResolver;
use crate::dice::data::HasIoProvider;
use crate::file_ops::dice::DiceFileComputations;
use crate::file_ops::error::FileReadErrorContext;
use crate::package_listing::listing::PackageListing;

/// The manifest that makes a directory a native protobuf package.
pub const BUF_YAML: &str = "buf.yaml";
const BUF_GEN_YAML: &str = "buf.gen.yaml";
const BUF_LOCK: &str = "buf.lock";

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
    #[error("`buf.yaml` depends on `{0}`, which `buf.lock` does not pin; run `buf dep update`")]
    UnlockedDependency(String),
    #[error("`buf.yaml` modules `{0}` and `{1}` overlap")]
    OverlappingModules(String, String),
    #[error("`buf.yaml` modules declare `{0}` twice")]
    DuplicateImport(String),
    #[error(
        "`[protobuf] breaking_against = {0}` is not a full commit id; a ref is not content, so pass `-c protobuf.breaking_against=$(git rev-parse {0})`"
    )]
    Baseline(String),
}

/// A generator the catalog pins, by its Buf Schema Registry reference and its program name.
pub struct Generator {
    remote: &'static str,
    /// The catalog tool, which is also the name a `local` entry uses.
    tool: &'static str,
    /// The Go package that `go run <package>@<version>` names for the same program.
    package: &'static str,
    rule: &'static str,
    /// What reads the output directory, when a native frontend does.
    consumer: Option<Consumer>,
}

/// What reads a generator's output directory.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Consumer {
    /// `bsmr go sync` overlays the directory into the Go module that contains `out`.
    GoModule,
    /// The rule places the directory in the pnpm package that contains `out`.
    PnpmPackage,
}

const GENERATORS: [Generator; 5] = [
    Generator {
        remote: "buf.build/protocolbuffers/go",
        tool: "protoc-gen-go",
        package: "google.golang.org/protobuf/cmd/protoc-gen-go",
        rule: "go_proto",
        consumer: Some(Consumer::GoModule),
    },
    Generator {
        remote: "buf.build/connectrpc/go",
        tool: "protoc-gen-connect-go",
        package: "connectrpc.com/connect/cmd/protoc-gen-connect-go",
        rule: "connect_go_proto",
        consumer: Some(Consumer::GoModule),
    },
    Generator {
        remote: "buf.build/community/sudorandom-connect-openapi",
        tool: "protoc-gen-connect-openapi",
        package: "github.com/sudorandom/protoc-gen-connect-openapi",
        rule: "connect_openapi_proto",
        consumer: None,
    },
    Generator {
        remote: "buf.build/grpc/go",
        tool: "protoc-gen-go-grpc",
        package: "google.golang.org/grpc/cmd/protoc-gen-go-grpc",
        rule: "go_grpc_proto",
        consumer: Some(Consumer::GoModule),
    },
    Generator {
        remote: "buf.build/bufbuild/es",
        tool: "protoc-gen-es",
        package: "",
        rule: "es_proto",
        consumer: Some(Consumer::PnpmPackage),
    },
];

/// One `buf.gen.yaml` plugin entry.
pub struct Output {
    /// The target's name within the `buf.yaml` package.
    pub name: String,
    /// The pinned generator and its exact version, or why the entry cannot be built.
    pub generator: Result<(&'static Generator, Option<String>), String>,
    opts: Vec<String>,
    /// How buf batches files for the generator: `directory` or `all`.
    strategy: Option<String>,
    /// The fully qualified names the generator is limited to.
    types: Vec<String>,
    /// The output directory relative to the cell root.
    pub out: String,
}

impl Output {
    /// Returns what consumes this entry's output, or `None` when the entry cannot be built.
    pub fn consumer(&self) -> Option<Consumer> {
        let generator = self.generator.as_ref().ok();
        generator.and_then(|(generator, _)| generator.consumer)
    }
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

/// Names the generator of one plugin entry: the pinned one, or the reason none is pinned.
fn generator(entry: &Yaml) -> (String, Result<(&'static Generator, Option<String>), String>) {
    let program = match (&entry["remote"], &entry["local"]) {
        (Yaml::String(remote), Yaml::BadValue) => remote.clone(),
        (Yaml::BadValue, Yaml::String(local)) => local.clone(),
        (Yaml::BadValue, Yaml::Array(command)) => {
            let words = command.iter().filter_map(Yaml::as_str);
            words.collect::<Vec<_>>().join(" ")
        }
        _ => entry["protoc_builtin"]
            .as_str()
            .unwrap_or("plugin")
            .to_owned(),
    };
    // `owner/plugin:v1.2.3` and `module/cmd@v1.2.3` both end in an exact version.
    let (reference, version) = match program.rsplit_once([':', '@']) {
        Some((reference, version)) if !version.contains(['/', ' ']) => (reference, Some(version)),
        _ => (program.as_str(), None),
    };
    let keys = entry.as_hash().into_iter().flat_map(|entry| entry.keys());
    let unsupported = keys
        .filter_map(Yaml::as_str)
        .find(|key| !["remote", "local", "out", "opt", "strategy", "types"].contains(key));
    for pinned in &GENERATORS {
        // `go run <package>@<version>` names the same program as the release that is pinned.
        let ran = reference.strip_prefix("go run ");
        if reference == pinned.remote || reference == pinned.tool || ran == Some(pinned.package) {
            let name = pinned.tool.trim_start_matches("protoc-gen-").to_owned();
            let version = version.map(|version| version.trim_start_matches('v').to_owned());
            return match unsupported {
                Some(key) => (name, Err(format!("`{key}` is not supported"))),
                None => (name, Ok((pinned, version))),
            };
        }
    }
    let name = reference.rsplit([' ', '/']).next().unwrap_or(reference);
    let reason = format!("no pinned generator matches `{program}`");
    (
        name.trim_start_matches("protoc-gen-").to_owned(),
        Err(reason),
    )
}

/// Reads the plugin entries of a `buf.gen.yaml` that sits in `directory`, relative to the cell root.
pub fn outputs(directory: &ForwardRelativePath, source: &str) -> bsmr_error::Result<Vec<Output>> {
    let config = document(BUF_GEN_YAML, source)?;
    only(BUF_GEN_YAML, "", &config, &["version", "clean", "plugins"])?;
    let mut outputs = Vec::new();
    let mut repeated = BTreeMap::<String, usize>::new();
    for (index, entry) in config["plugins"].as_vec().into_iter().flatten().enumerate() {
        let invalid = |field: &str, expected| BufWorkspaceError::Invalid {
            file: BUF_GEN_YAML,
            field: format!("plugins[{index}].{field}"),
            expected,
        };
        let out = entry["out"]
            .as_str()
            .ok_or_else(|| invalid("out", "a directory"))?;
        let out = directory
            .join_normalized(out)
            .map_err(|_| invalid("out", "a directory inside the project"))?;
        let strings = |field: &str| match &entry[field] {
            Yaml::BadValue => Ok(Vec::new()),
            Yaml::String(value) => Ok(vec![value.clone()]),
            Yaml::Array(values) => values
                .iter()
                .map(|value| value.as_str().map(str::to_owned))
                .collect::<Option<_>>()
                .ok_or_else(|| invalid(field, "a string or a list of strings")),
            _ => Err(invalid(field, "a string or a list of strings")),
        };
        let opts = strings("opt")?;
        let (name, generator) = generator(entry);
        // A repeated generator keeps one target per entry: `go`, then `go-2`.
        let repeats = repeated.entry(name.clone()).or_insert(0);
        *repeats += 1;
        let name = if *repeats == 1 {
            name
        } else {
            format!("{name}-{repeats}")
        };
        outputs.push(Output {
            name,
            generator,
            opts,
            strategy: strings("strategy")?.pop(),
            types: strings("types")?,
            out: out.as_str().to_owned(),
        });
    }
    Ok(outputs)
}

/// Quotes `value` as a Starlark string literal.
fn quote(value: &str) -> String {
    serde_json::Value::from(value).to_string()
}

/// Generator options, split by how the action receives them.
#[derive(Default)]
struct Options {
    plain: Vec<String>,
    /// Options whose value is a file of the package, which the action reads as a source.
    sources: BTreeMap<String, String>,
    /// Options whose value is a file elsewhere in the project, as its name and content.
    contents: BTreeMap<String, (String, String)>,
}

/// Splits generator options into plain ones and ones whose value is a file the action reads.
///
/// A path is relative to the `buf.gen.yaml` directory, as it is for `buf generate`. A package
/// cannot name another package's file as a source, so a file outside this one is read here and
/// carried by content. The read is tracked, so an edit renders the package again.
async fn options(
    ctx: &mut DiceComputations<'_>,
    package: PackageLabel,
    listing: &PackageListing,
    opts: &[String],
) -> bsmr_error::Result<Result<Options, String>> {
    let mut options = Options::default();
    for opt in opts {
        let listed = opt.split_once('=').filter(|(_, value)| {
            let path = PackageRelativePath::new(*value).ok();
            path.is_some_and(|path| listing.get_file(path).is_some())
        });
        if let Some((key, file)) = listed {
            options.sources.insert(key.to_owned(), file.to_owned());
            continue;
        }
        let Some((key, value)) = opt
            .split_once('=')
            .filter(|(_, value)| value.starts_with("../"))
        else {
            options.plain.push(opt.clone());
            continue;
        };
        let directory = package.cell_relative_path().as_forward_relative_path();
        let Ok(path) = directory.join_normalized(value) else {
            return Ok(Err(format!(
                "option `{key}` names `{value}`, which is outside the project"
            )));
        };
        let path = CellPath::new(package.cell_name(), path.into());
        let Some(content) = DiceFileComputations::read_file_if_exists(ctx, path.as_ref()).await?
        else {
            return Ok(Err(format!(
                "option `{key}` names `{value}`, which is not a file"
            )));
        };
        let name = value.rsplit('/').next().unwrap_or(value).to_owned();
        options.contents.insert(key.to_owned(), (name, content));
    }
    Ok(Ok(options))
}

/// Renders one rule call per plugin entry, each over the workspace library.
async fn render_outputs(
    ctx: &mut DiceComputations<'_>,
    package: PackageLabel,
    listing: &PackageListing,
    outputs: Vec<Output>,
) -> bsmr_error::Result<String> {
    let mut rules = String::from(
        "load(\"@prelude//protobuf:defs.bzl\", \"connect_go_proto\", \"connect_openapi_proto\", \"es_proto\", \"go_grpc_proto\", \"go_proto\", \"pinned_protobuf_tool\", \"unsupported_proto_output\")\n",
    );
    for output in outputs {
        let name = quote(&output.name);
        let options = options(ctx, package, listing, &output.opts).await?;
        match output.generator.and_then(|pinned| Ok((pinned, options?))) {
            Ok(((generator, version), options)) => {
                let version = version.map_or("None".to_owned(), |version| quote(&version));
                let mut extra = String::new();
                if generator.consumer == Some(Consumer::PnpmPackage) {
                    extra.push_str(&format!(", out = {}", quote(&output.out)));
                }
                if let Some(strategy) = &output.strategy {
                    extra.push_str(&format!(", strategy = {}", quote(strategy)));
                }
                if !options.contents.is_empty() {
                    let contents = options.contents.iter().map(|(key, (name, content))| {
                        format!("{}: ({}, {})", quote(key), quote(name), quote(content))
                    });
                    let contents = contents.collect::<Vec<_>>().join(", ");
                    extra.push_str(&format!(", option_contents = {{{contents}}}"));
                }
                rules.push_str(&format!(
                    "{}(name = {name}, option_files = {}, opts = {}, plugin = pinned_protobuf_tool({}, {version}), protos = [\":proto\"], types = {}, visibility = [\"PUBLIC\"]{extra})\n",
                    generator.rule,
                    serde_json::to_string(&options.sources)?,
                    serde_json::to_string(&options.plain)?,
                    quote(generator.tool),
                    serde_json::to_string(&output.types)?,
                ));
            }
            Err(reason) => rules.push_str(&format!(
                "unsupported_proto_output(name = {name}, reason = {})\n",
                quote(&format!(
                    "`{BUF_GEN_YAML}` plugin `{}` cannot be built: {reason}",
                    output.name
                )),
            )),
        }
    }
    Ok(rules)
}

/// Renders the baseline target that `[protobuf] breaking_against` names and the attribute that
/// points the library at it, or nothing when the option is unset.
async fn baseline(
    ctx: &mut DiceComputations<'_>,
    package: PackageLabel,
) -> bsmr_error::Result<String> {
    let key = BsmrconfigKeyRef {
        section: "protobuf",
        property: "breaking_against",
    };
    let Some(commit) = ctx.get_config_property(package.cell_name(), key).await? else {
        return Ok(String::new());
    };
    let hex = |digit: char| digit.is_ascii_digit() || ('a'..='f').contains(&digit);
    if ![40, 64].contains(&commit.len()) || !commit.chars().all(hex) {
        return Err(BufWorkspaceError::Baseline(commit.to_string()).into());
    }
    let directory = ctx
        .get_cell_resolver()
        .await?
        .resolve_path(package.as_cell_path())?;
    let repository = ctx
        .global_data()
        .get_io_provider()
        .project_root()
        .root()
        .to_string();
    Ok(format!(
        ", breaking_against = \":__bsmr_proto_baseline\")\nproto_baseline(name = \"__bsmr_proto_baseline\", commit = {}, directory = {}, repository = {}",
        quote(&commit),
        quote(directory.as_str()),
        quote(&repository),
    ))
}

/// Renders the library and generator targets of the `buf.yaml` package `package`.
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
    let config = document(BUF_YAML, &config)?;
    let modules = module_paths(&config)?;
    let mut rules = String::from(
        "load(\"@prelude//protobuf:defs.bzl\", \"buf_registry_modules\", \"proto_baseline\", \"proto_library\", \"unsupported_proto_output\")\n",
    );
    let deps = config["deps"].as_vec().into_iter().flatten();
    let deps = deps.filter_map(Yaml::as_str).collect::<Vec<_>>();
    // `buf.lock` pins each dependency by commit and digest. One it does not name has no pin, so
    // the library says so by name, before any action asks the registry for it.
    let lock = DiceFileComputations::read_file_if_exists(ctx, path(BUF_LOCK).as_ref()).await?;
    let lock = lock.map(|lock| document(BUF_LOCK, &lock)).transpose()?;
    let pins = lock.iter().filter_map(|lock| lock["deps"].as_vec());
    let pins = pins.flatten().filter_map(|pin| pin["name"].as_str());
    let pins = pins.collect::<Vec<_>>();
    let pinned = |dependency: &str| {
        // `owner/module:ref` names a label or a commit of the module.
        let module = match dependency.rsplit_once(':') {
            Some((module, reference)) if !reference.contains('/') => module,
            _ => dependency,
        };
        pins.contains(&module)
    };
    if let Some(dependency) = deps.iter().find(|dependency| !pinned(dependency)) {
        // The package still loads. Its library fails when requested, and so does every output
        // over it, so nothing beside the workspace breaks.
        rules.push_str(&format!(
            "unsupported_proto_output(name = \"proto\", reason = {}, visibility = [\"PUBLIC\"])\n",
            quote(&BufWorkspaceError::UnlockedDependency((*dependency).to_owned()).to_string()),
        ));
    } else {
        let mut registry = String::new();
        if !deps.is_empty() {
            rules.push_str(&format!(
                "buf_registry_modules(name = \"__bsmr_buf_registry\", deps = {}, lock = \"{BUF_LOCK}\")\n",
                serde_json::to_string(&deps)?,
            ));
            registry.push_str(", registry = \":__bsmr_buf_registry\"");
        }
        rules.push_str("proto_library(name = \"proto\", config = \"buf.yaml\", srcs = {\n");
        for (import, file) in sources(listing, &modules)? {
            rules.push_str(&format!("    {}: {},\n", quote(&import), quote(&file)));
        }
        rules.push_str(&format!(
            "}}, visibility = [\"PUBLIC\"]{registry}{})\n",
            baseline(ctx, package).await?
        ));
    }
    if let Some(source) =
        DiceFileComputations::read_file_if_exists(ctx, path(BUF_GEN_YAML).as_ref()).await?
    {
        let directory = package.cell_relative_path().as_forward_relative_path();
        let outputs = outputs(directory, &source)?;
        rules.push_str(&render_outputs(ctx, package, listing, outputs).await?);
    }
    Ok(rules)
}

/// Returns the workspace path and label of each output that a `buf.gen.yaml` in `listing`, the
/// listing of the cell root `root`, places in a consumer's source tree.
pub async fn placed_outputs(
    ctx: &mut DiceComputations<'_>,
    root: PackageLabel,
    listing: &PackageListing,
) -> bsmr_error::Result<Vec<(String, String)>> {
    let mut placed = Vec::new();
    for file in listing.files().files() {
        let directory = match file.as_str().strip_suffix(BUF_GEN_YAML) {
            Some("") => "",
            Some(directory) if directory.ends_with('/') => directory.trim_end_matches('/'),
            _ => continue,
        };
        // Only a `buf.yaml` package declares the output targets.
        let directory = ForwardRelativePath::new(directory)?;
        let manifest = directory.join(ForwardRelativePath::unchecked_new(BUF_YAML));
        if listing
            .get_file(PackageRelativePath::new(manifest.as_str())?)
            .is_none()
        {
            continue;
        }
        let path = root.to_cell_path().join(file.as_forward_rel_path());
        let source = DiceFileComputations::read_file(ctx, path.as_ref())
            .await
            .with_package_context_information(root.to_string())?;
        // A file this adapter cannot read fails its own package, not every package beside it.
        let Ok(outputs) = outputs(directory, &source) else {
            continue;
        };
        for output in outputs {
            if output.consumer() == Some(Consumer::PnpmPackage) {
                let label = format!("{}//{directory}:{}", root.cell_name(), output.name);
                placed.push((output.out, label));
            }
        }
    }
    Ok(placed)
}
