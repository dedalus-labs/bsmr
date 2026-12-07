# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Pins buf and its code generators by digest and declares them as execution tools.

load("@prelude//:prelude.bzl", "native")

_GITHUB = "https://github.com/{}/releases/download/v{{version}}/{}"
_NPM = "https://registry.npmjs.org/{}/-/{}.tgz"

# Each tool lists its default version, or None when its releases span major versions, its release URL, the asset suffix per execution host,
# the executable's path inside the archive (None for a bare binary), and the SHA-256 and
# byte length of every pinned asset. `.bsmr` selects another default, for example
# `[protobuf] protoc-gen-go = 1.36.11`.
BINARIES = {
    "buf": struct(
        default = "1.76.0",
        url = _GITHUB.format("bufbuild/buf", "buf-{host}"),
        hosts = {"linux-arm64": "Linux-aarch64", "linux-x86_64": "Linux-x86_64", "macos-arm64": "Darwin-arm64", "macos-x86_64": "Darwin-x86_64"},
        path = None,
        versions = {
            "1.76.0": {
                "linux-arm64": ("fdb1d5ab6aedbc5b87974e6266ac45c34335fc68675682809871185d0df8ed49", 47644832),
                "linux-x86_64": ("a5207dc47826c273d84ce310b803e802c44d5de7d00e999ab3f240905696a0b8", 50593952),
                "macos-arm64": ("e911a56bc976944429e4435e754a7bcd2431354e797be622eeed891611f2664c", 49293218),
                "macos-x86_64": ("53ebb24b13a1d9073c1b0880d4becf506409188d5a7292c1b093c5fc51e2c4a6", 51972816),
            },
        },
    ),
    "protoc-gen-connect-go": struct(
        # Version 2 generates code against another import path, so neither major is implied.
        default = None,
        url = _GITHUB.format("connectrpc/connect-go", "protoc-gen-connect-go-v{version}-{host}.tar.gz"),
        hosts = {"linux-arm64": "Linux-aarch64", "linux-x86_64": "Linux-x86_64", "macos-arm64": "Darwin-arm64", "macos-x86_64": "Darwin-x86_64"},
        path = "protoc-gen-connect-go",
        versions = {
            "1.21.1": {
                "linux-arm64": ("11fda185a7dcebc5ac5b0838ec96ff143cc2a67b76c7d0f74479c98bb69cff4b", 3579088),
                "linux-x86_64": ("5c34eedc4ee9970a6349c69d494fbeff650a4b3e411a63cc52304eec3f16aef8", 3972644),
                "macos-arm64": ("ea7d230e13d9b48e0c5b9903fdf1dad04a2940e07fdf15821b0daf23d8740cbb", 3718741),
                "macos-x86_64": ("fb205d8c9f661b0b4d4c1062402b67c115beedc544ac489e526a5971b93801bc", 4034883),
            },
            "2.0.2": {
                "linux-arm64": ("92bedab6eacb9c1c1a79cdb824bf08023c86ee176ac53e35067a9db769bbf370", 2784039),
                "linux-x86_64": ("634e69b58b0239276244647df3230cda15fc98af8b780c9638f59479d8b7f57d", 3105054),
                "macos-arm64": ("be8a055fa3b972ac3420af544ea19ae32c5d45ca6528ebeac8ff90fdae3806a4", 2915072),
                "macos-x86_64": ("baf74d4cb92ce47934d9d6d430ec165d0f82ab2bc93b06be19d42039d45aff64", 3172695),
            },
        },
    ),
    "protoc-gen-connect-openapi": struct(
        default = "0.19.1",
        url = _GITHUB.format("sudorandom/protoc-gen-connect-openapi", "protoc-gen-connect-openapi_{version}_{host}.tar.gz"),
        hosts = {"linux-arm64": "linux_arm64", "linux-x86_64": "linux_amd64", "macos-arm64": "darwin_all", "macos-x86_64": "darwin_all"},
        path = "protoc-gen-connect-openapi",
        versions = {
            "0.19.1": {
                "linux-arm64": ("feaa8957331fefe881609c000315cb5b91de8cee4a47319f897ec0bbadfc5844", 4199824),
                "linux-x86_64": ("8ef2bb4f027e5a09f0cf83761208e1e1c00d5dffbcc93111cc78ccd89cb43417", 4566369),
                "macos-arm64": ("cf07d3aae3540ee4884701914d354eede2dbbe5d0036fcd6af9c01891e0b8a35", 9127208),
                "macos-x86_64": ("cf07d3aae3540ee4884701914d354eede2dbbe5d0036fcd6af9c01891e0b8a35", 9127208),
            },
        },
    ),
    "protoc-gen-go-grpc": struct(
        default = "1.5.1",
        # The generator is released from a module below the repository root, under its own tag.
        url = "https://github.com/grpc/grpc-go/releases/download/cmd/protoc-gen-go-grpc/v{version}/protoc-gen-go-grpc.v{version}.{host}.tar.gz",
        hosts = {"linux-arm64": "linux.arm64", "linux-x86_64": "linux.amd64", "macos-arm64": "darwin.arm64", "macos-x86_64": "darwin.amd64"},
        path = "protoc-gen-go-grpc",
        versions = {
            "1.5.1": {
                "linux-arm64": ("370a7cfa5786e61e6fdc5aa8f689e35c2d27d036a49caac7aa25f962c89a01e8", 4531412),
                "linux-x86_64": ("a6cac4ea731e54aea304ad44d704a69d1cdc82997084b33637e21a89dc9229d6", 4859466),
                "macos-arm64": ("d6083feb51dcfe59f26793e99ef01ef5eac68b64294ec2546711f614ac5878f3", 4565944),
                "macos-x86_64": ("c12c259d59c8b451f24b6abdad6d055fd0884c5268b7247fd7e5ec9d2432d1f1", 4774796),
            },
        },
    ),
    "protoc-gen-go": struct(
        default = "1.36.12",
        url = _GITHUB.format("protocolbuffers/protobuf-go", "protoc-gen-go.v{version}.{host}.tar.gz"),
        hosts = {"linux-arm64": "linux.arm64", "linux-x86_64": "linux.amd64", "macos-arm64": "darwin.arm64", "macos-x86_64": "darwin.amd64"},
        path = "protoc-gen-go",
        versions = {
            "1.36.11": {
                "linux-arm64": ("8760755b06cbfe6e64478bbe16b60e518d89d059ccaf667df05398d19636cbad", 2211402),
                "linux-x86_64": ("6ad8f8fc11b96dc4deb176f7ee84af40e15d32e4608594bcc3534b7824a3dc71", 2442217),
                "macos-arm64": ("31a1c65833213a925f6771dd84b749ac5b3f4de30be3694d8ec19e23fc44acbf", 2298288),
                "macos-x86_64": ("e41b9fc3e6b80a943caee6736f8f764e1059fb6ff9ef4f423b62645a9abc8f9f", 2480380),
            },
            "1.36.12": {
                "linux-arm64": ("bf385e22e18661b044f7b96ec28384f3f76aa6da10e956b450ffb949306768de", 1877626),
                "linux-x86_64": ("14abe70d1557026d3dce6676b7a44d3ada91d79902c71cb075fbb8d315943320", 2070180),
                "macos-arm64": ("951d1d2558bbbc8c6680dcb6d302263fa35302cb6e1fccad297a50d21d827f2b", 1957915),
                "macos-x86_64": ("1df5af4a047a54fb15b1f9c4a174562a692f55cab13e94b8fbf274e766800314", 2107399),
            },
        },
    ),
}

# A Node generator is the npm packages its entry point loads, each pinned by tarball digest,
# and the Node release that runs them. No package manager runs.
NODE_PLUGINS = {
    "protoc-gen-es": struct(
        default = "2.17.0",
        entry = "@bufbuild/protoc-gen-es/bin/protoc-gen-es",
        versions = {
            "2.17.0": struct(node = "24.19.0", packages = {
                "@bufbuild/protobuf": ("protobuf-2.17.0", "3a630d8050f699f16588c1286cc7f22a1c8e2610969f5be69bd3cf97967d92ab", 254167),
                "@bufbuild/protoc-gen-es": ("protoc-gen-es-2.17.0", "354d0144122459531090010dc79293b90a2e1f384970f29b3a9b41b927563013", 11587),
                "@bufbuild/protoplugin": ("protoplugin-2.17.0", "b7a7a63c6e900f7fb9bcdc58a8b2e9a727a6c0c3788fef9365fac450e6dddd06", 30223),
                "@typescript/vfs": ("vfs-1.6.6", "8940ce2f642cb791f3cb9d3ed79df715422546201df8a6bb50b728adeab0df80", 59679),
                "debug": ("debug-4.4.3", "89c1ac9c946ee8905a875837114528e97eeae35e03be3190584b2216af43e4a7", 13449),
                "ms": ("ms-2.1.3", "f6616e15e530ed552f9daa2d3ce71963947c6bc7c98c9b64fd3e673fd02622c6", 2967),
                "typescript": ("typescript-5.4.5", "154fae77169f04155ac52d521ac59abb07c9be29ea3744732adbf9f14abb2440", 5825770),
            }),
        },
    ),
}

NODE = {
    "24.19.0": {
        "linux-arm64": ("linux-arm64", "d28c8a5bf0a808f0ed434a1dce8c54ae98f0371c0bd86ac58abc613f73e6643f"),
        "linux-x86_64": ("linux-x64", "f625d97cd707df4ff96254916fbc5ff014f09c09effe5a1e0ca8f6d41a8789d4"),
        "macos-arm64": ("darwin-arm64", "8294b7aa9b03997481c06babf1e8b270c859358f27da57a11509afe537ac381d"),
        "macos-x86_64": ("darwin-x64", "d1b5e999db158c62fe8f7267a4476b035d8bd93b1a605bac24a3f0dd166e3316"),
    },
}

def _by_execution_host(values: dict):
    """Selects one value per execution host. A host without a pinned build matches nothing."""
    return select({
        "config//os:linux": select({"config//cpu:arm64": values["linux-arm64"], "config//cpu:x86_64": values["linux-x86_64"]}),
        "config//os:macos": select({"config//cpu:arm64": values["macos-arm64"], "config//cpu:x86_64": values["macos-x86_64"]}),
    })

def _tool_impl(ctx: AnalysisContext) -> list[Provider]:
    binary = ctx.attrs.source.project(ctx.attrs.path) if ctx.attrs.path else ctx.attrs.source
    return [DefaultInfo(default_output = binary), RunInfo(args = [binary])]

_tool = rule(
    impl = _tool_impl,
    attrs = {
        "path": attrs.option(attrs.string(), default = None),
        "source": attrs.source(allow_directory = True),
    },
)

def _node_plugin_impl(ctx: AnalysisContext) -> list[Provider]:
    modules = ctx.actions.symlinked_dir("node_modules", ctx.attrs.packages, has_content_based_path = True)

    # Node resolves a symlinked package from its real path, where its dependencies are not siblings.
    command = cmd_args(
        ctx.attrs.node.project("bin/node"),
        "--preserve-symlinks",
        "--preserve-symlinks-main",
        cmd_args(modules, format = "{}/" + ctx.attrs.entry),
    )
    return [DefaultInfo(default_output = modules), RunInfo(args = command)]

_node_plugin = rule(
    impl = _node_plugin_impl,
    attrs = {
        "entry": attrs.string(),
        "node": attrs.source(allow_directory = True),
        "packages": attrs.dict(attrs.string(), attrs.source(allow_directory = True)),
    },
)

def _unselected_impl(ctx: AnalysisContext) -> list[Provider]:
    fail(ctx.attrs.reason)

_unselected = rule(impl = _unselected_impl, attrs = {"reason": attrs.string()})

def _default(tool: str, catalog: struct):
    """Aliases `tool` to the version `.bsmr` selects, or to the catalog default.

    A tool without a catalog default gets a target that fails when requested, so a generator
    that names no version is an error for that generator alone.
    """
    version = read_root_config("protobuf", tool, catalog.default)
    if version == None:
        reason = "{} has no default version, because its pinned releases {} generate incompatible code; name one where the generator is selected, or set `[protobuf] {} = <version>` in `.bsmr`"
        _unselected(name = tool, reason = reason.format(tool, sorted(catalog.versions), tool), visibility = ["PUBLIC"])
        return
    if version not in catalog.versions:
        fail("`[protobuf] {} = {}` is not a pinned version; choose one of {}".format(tool, version, sorted(catalog.versions)))
    native.alias(name = tool, actual = ":{}-{}".format(tool, version), visibility = ["PUBLIC"])

def protobuf_tools():
    """Declares `<tool>-<version>` for every pinned release and `<tool>` for each default."""
    for tool, catalog in BINARIES.items():
        for version, hosts in catalog.versions.items():
            name = "{}-{}".format(tool, version)
            download = native.http_archive if catalog.path else native.http_file
            download(
                name = name + "-download",
                sha256 = _by_execution_host({host: hosts[host][0] for host in hosts}),
                size_bytes = _by_execution_host({host: hosts[host][1] for host in hosts}),
                urls = _by_execution_host({host: [catalog.url.format(version = version, host = catalog.hosts[host])] for host in hosts}),
                **({} if catalog.path else {"executable": True})
            )
            _tool(name = name, path = catalog.path, source = ":{}-download".format(name), visibility = ["PUBLIC"])
        _default(tool, catalog)
    for version, hosts in NODE.items():
        native.http_archive(
            name = "protobuf-node-" + version,
            sha256 = _by_execution_host({host: hosts[host][1] for host in hosts}),
            strip_prefix = _by_execution_host({host: "node-v{}-{}".format(version, hosts[host][0]) for host in hosts}),
            urls = _by_execution_host({host: ["https://nodejs.org/dist/v{0}/node-v{0}-{1}.tar.gz".format(version, hosts[host][0])] for host in hosts}),
        )
    for tool, catalog in NODE_PLUGINS.items():
        for version, release in catalog.versions.items():
            name = "{}-{}".format(tool, version)
            packages = {}
            for package, (file, sha256, size) in release.packages.items():
                packages[package] = ":{}-{}".format(name, file)
                native.http_archive(name = "{}-{}".format(name, file), sha256 = sha256, size_bytes = size, strip_prefix = "package", urls = [_NPM.format(package, file)])
            _node_plugin(name = name, entry = catalog.entry, node = ":protobuf-node-" + release.node, packages = packages, visibility = ["PUBLIC"])
        _default(tool, catalog)
