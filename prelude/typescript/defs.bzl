# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Defines cache-separable TypeScript source, typecheck, library, and test targets.

load("@prelude//rust:checkout.bzl", "CheckoutSources")
load("@prelude//toolchains/pnpm:defs.bzl", "PnpmInstallInfo")

TypescriptSourcesInfo = provider(fields = {
    "files": provider_field(dict[str, Artifact]),
})

def _validate_workspace_path(path: str) -> None:
    """Reject non-normalized and build-system-owned workspace paths."""
    components = path.replace("\\", "/").split("/")
    if path == "" or path.startswith("/") or (len(path) > 1 and path[1] == ":"):
        fail("TypeScript source path '{}' must be relative".format(path))
    if "" in components or "." in components or ".." in components:
        fail("TypeScript source path '{}' must be normalized".format(path))
    if components[0] == ".bsmr":
        fail("TypeScript sources may not use BSMR's reserved '.bsmr' path")

def _typescript_sources_impl(ctx: AnalysisContext) -> list[Provider]:
    """Merge one package and its exact workspace dependency closure."""
    for package, missing_path in ctx.attrs.missing_deps.items():
        if missing_path:
            fail(
                "target '{}' depends on missing workspace package '{}' at '{}'".format(
                    ctx.label.raw_target(),
                    package,
                    missing_path,
                ),
            )
        fail(
            "target '{}' depends on missing workspace package '{}'".format(
                ctx.label.raw_target(),
                package,
            ),
        )
    files = {}
    for dependency in ctx.attrs.deps:
        for path, source in dependency[TypescriptSourcesInfo].files.items():
            if path in files and files[path] != source:
                fail("TypeScript dependency closure contains conflicting path '{}'".format(path))
            files[path] = source
    for path, source in ctx.attrs.srcs.items():
        _validate_workspace_path(path)
        if path in files and files[path] != source:
            fail("TypeScript package source conflicts with dependency path '{}'".format(path))
        files[path] = source
    tree = ctx.actions.symlinked_dir(
        ctx.label.name,
        files,
        has_content_based_path = False,
    )
    return [
        DefaultInfo(default_output = tree),
        TypescriptSourcesInfo(files = files),
    ]

typescript_sources = rule(
    impl = _typescript_sources_impl,
    attrs = {
        "deps": attrs.list(attrs.dep(providers = [TypescriptSourcesInfo]), default = []),
        "missing_deps": attrs.dict(
            attrs.string(),
            attrs.string(),
            default = {},
            doc = "Workspace dependencies absent from disk, keyed by npm package name to workspace-relative path.",
        ),
        "srcs": attrs.dict(
            attrs.string(),
            attrs.source(allow_directory = True),
            doc = "Workspace-relative source paths and their owning artifacts.",
        ),
    },
    doc = "Defines one TypeScript package's transitive source closure without running a tool.",
)

def _require_declared_config(files: dict[str, Artifact], package_root: str, config: str) -> None:
    """Require the action's package manifest and selected tool configuration."""
    for path in [
        "package.json" if package_root == "." else "{}/package.json".format(package_root),
        config if package_root == "." else "{}/{}".format(package_root, config),
    ]:
        if path not in files:
            fail("TypeScript action source closure does not declare '{}'".format(path))

def _source_tree(ctx: AnalysisContext) -> Artifact:
    """Validate the package root and lay out its declared source closure."""
    if ctx.attrs.package_root != ".":
        _validate_workspace_path(ctx.attrs.package_root)
    return ctx.actions.symlinked_dir(
        "__{}_typescript_srcs__".format(ctx.label.name),
        ctx.attrs.sources[TypescriptSourcesInfo].files,
        has_content_based_path = False,
    )

def _run_typescript(ctx: AnalysisContext, mode: str, output: Artifact) -> None:
    """Register one TypeScript action over a frozen install and source closure."""
    _validate_workspace_path(ctx.attrs.config)
    _require_declared_config(
        ctx.attrs.sources[TypescriptSourcesInfo].files,
        ctx.attrs.package_root,
        ctx.attrs.config,
    )
    install = ctx.attrs.install[PnpmInstallInfo]
    command = cmd_args([
        install.node,
        ctx.attrs._runner,
        "--config",
        ctx.attrs.config,
        "--install",
        install.workspace,
        "--mode",
        mode,
        "--output",
        output.as_output(),
        "--package-root",
        ctx.attrs.package_root,
        "--source",
        _source_tree(ctx),
    ])
    ctx.actions.run(
        command,
        allow_cache_upload = True,
        category = "typescript_{}".format(mode),
        identifier = ctx.label.name,
    )

def _typescript_typecheck_impl(ctx: AnalysisContext) -> list[Provider]:
    """Run the package-local locked TypeScript compiler without emission."""
    output = ctx.actions.declare_output("{}.typecheck".format(ctx.label.name))
    _run_typescript(ctx, "typecheck", output)
    return [DefaultInfo(default_output = output)]

def _typescript_library_impl(ctx: AnalysisContext) -> list[Provider]:
    """Run the package-local locked tsdown compiler into a cached directory."""
    output = ctx.actions.declare_output(ctx.label.name, dir = True, has_content_based_path = True)
    _run_typescript(ctx, "library", output)
    return [DefaultInfo(default_output = output)]

def _test_source_tree(ctx: AnalysisContext) -> Artifact:
    """Lay out declared package sources plus any explicit cross-package test inputs."""
    if ctx.attrs.package_root != ".":
        _validate_workspace_path(ctx.attrs.package_root)
    files = dict(ctx.attrs.sources[TypescriptSourcesInfo].files)
    for prefix, (dep, patterns) in ctx.attrs.extra_sources.items():
        if prefix != "":
            _validate_workspace_path(prefix)
        declared = dep[CheckoutSources].files
        for pattern in patterns:
            _validate_workspace_path(pattern)
            matched = False
            for rel_path, artifact in declared.items():
                if rel_path == pattern or rel_path.startswith(pattern + "/"):
                    matched = True
                    workspace_path = "{}/{}".format(prefix, rel_path) if prefix else rel_path
                    if workspace_path not in files:
                        files[workspace_path] = artifact
            if not matched:
                fail("TypeScript test input '{}' matched no files in package '{}'".format(pattern, prefix or "."))
    return ctx.actions.symlinked_dir(
        "__{}_typescript_srcs__".format(ctx.label.name),
        files,
        has_content_based_path = False,
    )

def _typescript_test_impl(ctx: AnalysisContext) -> list[Provider]:
    """Expose the package-local locked vitest suite through BSMR's test protocol."""
    install = ctx.attrs.install[PnpmInstallInfo]
    source_tree = _test_source_tree(ctx)
    command = cmd_args([
        install.node,
        ctx.attrs._runner,
        "--install",
        install.workspace,
        "--mode",
        "test",
        "--package-root",
        ctx.attrs.package_root,
        "--source",
        source_tree,
        "--",
    ])
    test = ExternalRunnerTestInfo(
        type = "vitest",
        command = [command],
        contacts = [],
        labels = [],
        run_from_project_root = True,
        supports_test_execution_caching = True,
    )
    return [
        test,
        RunInfo(args = test.command),
        DefaultInfo(other_outputs = [source_tree, install.workspace]),
    ]

def _typescript_action_attrs(default_config: str | None = None) -> dict:
    """Return the shared closed attribute schema for TypeScript actions."""
    result = {
        "install": attrs.dep(providers = [PnpmInstallInfo]),
        "package_root": attrs.string(),
        "sources": attrs.dep(providers = [TypescriptSourcesInfo]),
        "_runner": attrs.source(default = "prelude//typescript:runner"),
    }
    if default_config != None:
        result["config"] = attrs.string(default = default_config)
    return result

typescript_typecheck = rule(
    impl = _typescript_typecheck_impl,
    attrs = _typescript_action_attrs("tsconfig.json"),
    doc = "Typechecks one pnpm workspace package with its exact locked TypeScript compiler.",
)

typescript_library = rule(
    impl = _typescript_library_impl,
    attrs = _typescript_action_attrs("tsdown.config.ts"),
    doc = "Emits one pnpm workspace package with its exact locked tsdown compiler.",
)

typescript_test = rule(
    impl = _typescript_test_impl,
    attrs = _typescript_action_attrs() | {
        "extra_sources": attrs.dict(
            attrs.string(),
            attrs.tuple(attrs.dep(providers = [CheckoutSources]), attrs.list(attrs.string())),
            default = {},
            doc = "Additional workspace files owned by other packages, keyed by package root prefix.",
        ),
    },
    doc = "Runs one pnpm workspace package's tests with its exact locked vitest.",
)
