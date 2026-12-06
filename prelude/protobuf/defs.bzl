# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Defines protobuf libraries that compile `.proto` sources to descriptor sets with buf.

load("@prelude//:paths.bzl", "paths")

ProtoInfo = provider(fields = {
    "descriptor_set": provider_field(Artifact),
    # Every `.proto` file an importer can name, keyed by import path: this library's and its dependencies'.
    "sources": provider_field(dict[str, Artifact]),
})

# Naming the source tree as the only module stops buf from adopting a `buf.yaml` in a parent
# directory, which would move the import root to wherever that file lives.
_MODULE = '--config={"version":"v2","modules":[{"path":"{}"}]}'

def _import_path(ctx: AnalysisContext, src: Artifact) -> str:
    """Returns the path other `.proto` files import `src` by."""
    path = src.short_path
    strip = ctx.attrs.strip_import_prefix
    if strip:
        if not path.startswith(strip + "/"):
            fail("`{}` is outside `strip_import_prefix = \"{}\"`".format(path, strip))
        path = path[len(strip) + 1:]
    return paths.join(ctx.attrs.import_prefix, path) if ctx.attrs.import_prefix else path

def _proto_library_impl(ctx: AnalysisContext) -> list[Provider]:
    if not ctx.attrs.srcs:
        fail("`srcs` must name at least one `.proto` file")
    own = {_import_path(ctx, src): src for src in ctx.attrs.srcs}
    sources = dict(own)
    for dep in ctx.attrs.deps:
        for path, src in dep[ProtoInfo].sources.items():
            if path in sources and sources[path] != src:
                fail("import path `{}` names two files: `{}` and `{}`".format(path, sources[path], src))
            sources[path] = src

    # buf resolves imports against one root, so the library and its dependencies share a tree.
    tree = ctx.actions.symlinked_dir("__{}_protos__".format(ctx.label.name), sources, has_content_based_path = True)
    descriptor_set = ctx.actions.declare_output(ctx.label.name + ".binpb", has_content_based_path = True)
    ctx.actions.run(
        cmd_args(
            ctx.attrs._buf[RunInfo],
            "build",
            tree,
            cmd_args(tree, format = _MODULE),
            [cmd_args(tree, format = "--path={}/" + path) for path in own],
            cmd_args(descriptor_set.as_output(), format = "--output={}"),
        ),
        category = "buf_build",
        identifier = ctx.label.name,
        allow_cache_upload = True,
    )
    return [
        DefaultInfo(default_output = descriptor_set),
        ProtoInfo(descriptor_set = descriptor_set, sources = sources),
    ]

proto_library = rule(
    impl = _proto_library_impl,
    attrs = {
        "deps": attrs.list(attrs.dep(providers = [ProtoInfo]), default = [], doc = "Libraries whose files this library's sources import."),
        "import_prefix": attrs.string(default = "", doc = "Directory prepended to every source's import path."),
        "srcs": attrs.list(attrs.source(), doc = "The `.proto` files this library compiles."),
        "strip_import_prefix": attrs.string(default = "", doc = "Package-relative directory removed from every source's import path."),
        "_buf": attrs.exec_dep(providers = [RunInfo], default = "toolchains//:buf"),
    },
    doc = "Compiles `.proto` sources to one descriptor set that holds them and marks their imports.",
)
