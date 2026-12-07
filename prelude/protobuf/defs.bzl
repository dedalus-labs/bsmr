# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Defines protobuf libraries and the generators that turn their descriptor sets into source code.

load("@prelude//:paths.bzl", "paths")
load("@prelude//toolchains:protobuf.bzl", "BINARIES", "NODE_PLUGINS")
load("@prelude//typescript:defs.bzl", "TypescriptSourcesInfo")

ProtoInfo = provider(fields = {
    "descriptor_set": provider_field(Artifact),
    # Every `.proto` file an importer can name, keyed by import path: this library's and its dependencies'.
    "sources": provider_field(dict[str, Artifact]),
})

BufRegistryInfo = provider(fields = {
    # buf's module cache, holding every locked dependency after its digest was checked.
    "cache": provider_field(Artifact),
    "deps": provider_field(list[str]),
    "lock": provider_field(Artifact),
})

def _buf_registry_modules_impl(ctx: AnalysisContext) -> list[Provider]:
    """Downloads the modules `buf.lock` pins and keeps them as buf's module cache."""

    # buf fetches a workspace's dependencies when it compiles the workspace, and refuses a
    # module whose content does not match the digest in `buf.lock`. A workspace needs one file.
    workspace = ctx.actions.symlinked_dir("workspace", {
        "bsmr/placeholder.proto": ctx.actions.write("placeholder.proto", "syntax = \"proto3\";\npackage bsmr.placeholder;\n"),
        "buf.lock": ctx.attrs.lock,
        "buf.yaml": ctx.actions.write_json("buf.yaml", {"deps": ctx.attrs.deps, "version": "v2"}),
    })
    cache = ctx.actions.declare_output("cache", dir = True)
    probe = ctx.actions.declare_output("probe.binpb")

    # The download is the one step that reads the network, so it stays local. Its output is
    # verified content, so it is cached and shared like any other.
    ctx.actions.run(
        cmd_args(ctx.attrs._buf[RunInfo], "build", workspace, cmd_args(probe.as_output(), format = "--output={}")),
        env = {"BUF_CACHE_DIR": cache.as_output()},
        category = "buf_fetch",
        identifier = ctx.label.name,
        local_only = True,
        allow_cache_upload = True,
    )
    return [
        DefaultInfo(default_output = cache),
        BufRegistryInfo(cache = cache, deps = ctx.attrs.deps, lock = ctx.attrs.lock),
    ]

buf_registry_modules = rule(
    impl = _buf_registry_modules_impl,
    attrs = {
        "deps": attrs.list(attrs.string(), doc = "The Buf Schema Registry modules that `buf.yaml` depends on."),
        "lock": attrs.source(doc = "The `buf.lock` that pins each module by commit and digest."),
        "_buf": attrs.exec_dep(providers = [RunInfo], default = "toolchains//:buf"),
    },
    doc = "Fetches the modules `buf.lock` pins from the Buf Schema Registry, checked against their digests.",
)

def _import_path(ctx: AnalysisContext, src: Artifact) -> str:
    """Returns the path other `.proto` files import `src` by."""
    path = src.short_path
    strip = ctx.attrs.strip_import_prefix
    if strip:
        if not path.startswith(strip + "/"):
            fail("`{}` is outside `strip_import_prefix = \"{}\"`".format(path, strip))
        path = path[len(strip) + 1:]
    return paths.join(ctx.attrs.import_prefix, path) if ctx.attrs.import_prefix else path

# buf has no switch that forbids downloads, and it reaches the registry through the proxy its
# environment names. Nothing can listen on port 0, so no registry connection completes, and a
# module that the fetched directory lacks fails the compile instead of being downloaded during it.
_OFFLINE = {"HTTPS_PROXY": "http://127.0.0.1:0"}

def _proto_library_impl(ctx: AnalysisContext) -> list[Provider]:
    if not ctx.attrs.srcs:
        fail("`srcs` must name at least one `.proto` file")
    if type(ctx.attrs.srcs) == type([]):
        own = {_import_path(ctx, src): src for src in ctx.attrs.srcs}
    else:
        own = ctx.attrs.srcs
    sources = dict(own)
    for dep in ctx.attrs.deps:
        for path, src in dep[ProtoInfo].sources.items():
            if path in sources and sources[path] != src:
                fail("import path `{}` names two files: `{}` and `{}`".format(path, sources[path], src))
            sources[path] = src

    # buf resolves imports against one root, so the library and its dependencies share a tree.
    # The tree's own `buf.yaml` makes it the workspace, so buf adopts no `buf.yaml` from a
    # parent directory, which would move the import root to wherever that file lives.
    registry = ctx.attrs.registry[BufRegistryInfo] if ctx.attrs.registry else None
    workspace = dict(sources)
    workspace["buf.yaml"] = ctx.actions.write_json("buf.yaml", {"deps": registry.deps if registry else [], "version": "v2"})
    if registry:
        workspace["buf.lock"] = registry.lock
    tree = ctx.actions.symlinked_dir("__{}_protos__".format(ctx.label.name), workspace, has_content_based_path = True)
    descriptor_set = ctx.actions.declare_output(ctx.label.name + ".binpb", has_content_based_path = True)
    ctx.actions.run(
        cmd_args(
            ctx.attrs._buf[RunInfo],
            "build",
            tree,
            [cmd_args(tree, format = "--path={}/" + path) for path in own],
            cmd_args(descriptor_set.as_output(), format = "--output={}"),
        ),
        env = _OFFLINE | ({"BUF_CACHE_DIR": registry.cache} if registry else {}),
        category = "buf_build",
        identifier = ctx.label.name,
        allow_cache_upload = True,
    )
    checks = {"lint": _check(ctx, "lint", descriptor_set, [])}
    if ctx.attrs.breaking_against:
        checks["breaking"] = _check(ctx, "breaking", descriptor_set, ["--against", ctx.attrs.breaking_against])
    return [
        DefaultInfo(default_output = descriptor_set, sub_targets = checks),
        ProtoInfo(descriptor_set = descriptor_set, sources = sources),
    ]

def _check(ctx: AnalysisContext, check: str, descriptor_set: Artifact, args: list) -> list[Provider]:
    """Declares one fallible `buf` check of the descriptor set, outside the default output."""

    # buf writes findings to its standard output and has no report file. The declared output is
    # the cache directory it creates on every run, which stays empty for a descriptor set input.
    output = ctx.actions.declare_output(check, dir = True, has_content_based_path = True)
    config = cmd_args(ctx.attrs.config, format = "--config={}") if ctx.attrs.config else []
    ctx.actions.run(
        cmd_args(ctx.attrs._buf[RunInfo], check, descriptor_set, args, config),
        env = {"BUF_CACHE_DIR": output.as_output()},
        category = "buf_" + check,
        identifier = ctx.label.name,
        allow_cache_upload = True,
    )
    return [DefaultInfo(default_output = output)]

proto_library = rule(
    impl = _proto_library_impl,
    attrs = {
        "breaking_against": attrs.option(attrs.source(), default = None, doc = "The baseline descriptor set that `[breaking]` compares against."),
        "config": attrs.option(attrs.source(), default = None, doc = "The `buf.yaml` whose `lint` and `breaking` sections configure the checks."),
        "deps": attrs.list(attrs.dep(providers = [ProtoInfo]), default = [], doc = "Libraries whose files this library's sources import."),
        "import_prefix": attrs.string(default = "", doc = "Directory prepended to every source's import path."),
        "registry": attrs.option(attrs.dep(providers = [BufRegistryInfo]), default = None, doc = "The fetched Buf Schema Registry modules whose files the sources import."),
        "srcs": attrs.one_of(
            attrs.list(attrs.source()),
            attrs.dict(attrs.string(), attrs.source()),
            doc = "The `.proto` files this library compiles, optionally keyed by explicit import path.",
        ),
        "strip_import_prefix": attrs.string(default = "", doc = "Package-relative directory removed from every source's import path."),
        "_buf": attrs.exec_dep(providers = [RunInfo], default = "toolchains//:buf"),
    },
    doc = "Compiles `.proto` sources to one descriptor set that holds them and marks their imports.",
)

def _proto_baseline_impl(ctx: AnalysisContext) -> list[Provider]:
    descriptor_set = ctx.actions.declare_output(ctx.label.name + ".binpb", has_content_based_path = True)
    source = "{}/.git#ref={}".format(ctx.attrs.repository, ctx.attrs.commit)
    if ctx.attrs.directory:
        # buf rejects an empty `subdir`, which is what a `buf.yaml` at the repository root has.
        source += ",subdir=" + ctx.attrs.directory

    # buf reads the commit through the host `git`, so the action stays local and out of shared
    # caches. The commit names the content, so the action reruns only when the commit changes.
    ctx.actions.run(
        cmd_args(ctx.attrs._buf[RunInfo], "build", source, cmd_args(descriptor_set.as_output(), format = "--output={}")),
        category = "buf_baseline",
        identifier = ctx.attrs.commit,
        local_only = True,
        allow_cache_upload = False,
    )
    return [DefaultInfo(default_output = descriptor_set)]

proto_baseline = rule(
    impl = _proto_baseline_impl,
    attrs = {
        "commit": attrs.string(doc = "The full id of the commit whose `.proto` files are the baseline."),
        "directory": attrs.string(doc = "The `buf.yaml` directory, relative to the repository root."),
        "repository": attrs.string(doc = "The absolute path of the Git repository."),
        "_buf": attrs.exec_dep(providers = [RunInfo], default = "toolchains//:buf"),
    },
    doc = "Compiles the `.proto` files of one commit to the descriptor set that `[breaking]` compares against.",
)

def _generate(ctx: AnalysisContext) -> Artifact:
    """Runs one generator over the libraries' own files and returns the directory it wrote."""
    if not ctx.attrs.protos:
        fail("`protos` must name at least one `proto_library`")
    # An option that names a file reads it as an input, at the path the action sees.
    option_files = dict(ctx.attrs.option_files)
    for key, (name, content) in ctx.attrs.option_contents.items():
        option_files[key] = ctx.actions.write("__{}_options__/{}/{}".format(ctx.label.name, key, name), content)
    files = [cmd_args(key, "=", file, delimiter = "") for key, file in option_files.items()]
    plugin = {"local": ctx.attrs.plugin[RunInfo].args, "opt": ctx.attrs.opts + files, "out": "."}
    if ctx.attrs.strategy:
        plugin["strategy"] = ctx.attrs.strategy
    if ctx.attrs.types:
        plugin["types"] = ctx.attrs.types
    template = ctx.actions.write_json(
        "buf.gen.json",
        {
            "inputs": [{"binary_image": proto[ProtoInfo].descriptor_set} for proto in ctx.attrs.protos],
            "plugins": [plugin],
            "version": "v2",
        },
        with_inputs = True,
    )
    output = ctx.actions.declare_output(ctx.label.name, dir = True, has_content_based_path = True)
    ctx.actions.run(
        cmd_args(ctx.attrs._buf[RunInfo], "generate", "--template", template, cmd_args(output.as_output(), format = "--output={}")),
        category = "buf_generate",
        identifier = ctx.label.name,
        allow_cache_upload = True,
    )
    return output

def _generated_impl(ctx: AnalysisContext) -> list[Provider]:
    return [DefaultInfo(default_output = _generate(ctx))]

def _generator_attrs(plugin: str) -> dict:
    """Returns the attributes every generator rule shares, with `plugin` as its pinned default."""
    return {
        "option_contents": attrs.dict(attrs.string(), attrs.tuple(attrs.string(), attrs.string()), default = {}, doc = "Options whose value is a file outside the package, keyed by option name, as the file's name and content."),
        "option_files": attrs.dict(attrs.string(), attrs.source(), default = {}, doc = "Options whose value is a file the generator reads, keyed by option name."),
        "opts": attrs.list(attrs.string(), default = [], doc = "Options passed to the generator, such as `paths=source_relative`."),
        "plugin": attrs.exec_dep(providers = [RunInfo], default = plugin, doc = "The executable that speaks the protoc plugin protocol."),
        "protos": attrs.list(attrs.dep(providers = [ProtoInfo]), doc = "Libraries whose own files are generated. Imports are not."),
        "strategy": attrs.option(attrs.enum(["directory", "all"]), default = None, doc = "How buf batches files for the generator. The generator's default when unset."),
        "types": attrs.list(attrs.string(), default = [], doc = "Fully qualified names the generator is limited to. Everything when empty."),
        "_buf": attrs.exec_dep(providers = [RunInfo], default = "toolchains//:buf"),
    }

go_proto = rule(
    impl = _generated_impl,
    attrs = _generator_attrs("toolchains//:protoc-gen-go"),
    doc = "Generates Go message code (`*.pb.go`) into one directory.",
)

connect_openapi_proto = rule(
    impl = _generated_impl,
    attrs = _generator_attrs("toolchains//:protoc-gen-connect-openapi"),
    doc = "Generates an OpenAPI description of Connect services into one directory.",
)

connect_go_proto = rule(
    impl = _generated_impl,
    attrs = _generator_attrs("toolchains//:protoc-gen-connect-go"),
    doc = "Generates Connect clients and handlers for Go (`*.connect.go`) into one directory.",
)

go_grpc_proto = rule(
    impl = _generated_impl,
    attrs = _generator_attrs("toolchains//:protoc-gen-go-grpc"),
    doc = "Generates gRPC clients and servers for Go (`*_grpc.pb.go`) into one directory.",
)

def _es_proto_impl(ctx: AnalysisContext) -> list[Provider]:
    output = _generate(ctx)

    # A TypeScript package sees the directory at `out`, where `buf generate` would write it.
    return [DefaultInfo(default_output = output), TypescriptSourcesInfo(files = {ctx.attrs.out: output})]

es_proto = rule(
    impl = _es_proto_impl,
    attrs = _generator_attrs("toolchains//:protoc-gen-es") | {
        "out": attrs.string(doc = "Workspace-relative directory where TypeScript packages read the generated files."),
    },
    doc = "Generates TypeScript messages and service descriptors (`*_pb.ts`) as sources of a TypeScript package.",
)

def _unsupported_proto_output_impl(ctx: AnalysisContext) -> list[Provider]:
    fail(ctx.attrs.reason)

unsupported_proto_output = rule(
    impl = _unsupported_proto_output_impl,
    attrs = {"reason": attrs.string()},
    doc = "Stands in for a library or generator entry that cannot be built, and fails with the reason when requested.",
)

def pinned_protobuf_tool(tool: str, version: str | None) -> str:
    """Names the pinned release of `tool`: `version` when given, otherwise the default.

    A version that is not pinned names a target in the calling package that fails when
    requested, so the package loads and only the outputs that need that release fail.
    """
    if version == None:
        return "toolchains//:" + tool
    versions = (BINARIES.get(tool) or NODE_PLUGINS[tool]).versions
    if version in versions:
        return "toolchains//:{}-{}".format(tool, version)
    name = "__bsmr_unpinned_{}_{}".format(tool, version)
    if not rule_exists(name):
        unsupported_proto_output(
            name = name,
            reason = "{} {} is not a pinned version; choose one of {}".format(tool, version, sorted(versions)),
        )
    return ":" + name
