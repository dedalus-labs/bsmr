# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Selects one pinned linker for each kind of link and declares it as a toolchain input.

load("@prelude//:prelude.bzl", "native")

PinnedLinkerInfo = provider(fields = {
    "backend": provider_field(str),
    "directory": provider_field(Artifact | None),
    "formats": provider_field(list[str]),
})

def _release(url: str, sha256: str, size: int, path: str) -> struct:
    return struct(url = url, sha256 = sha256, size = size, path = path)

_MOLD = "https://github.com/rui314/mold/releases/download/v3.0.0/mold-3.0.0-{}-linux.tar.gz"
_WILD = "https://github.com/wild-linker/wild/releases/download/0.11.0/wild-linker-0.11.0-{}-unknown-linux-gnu.tar.gz"
_LLVM = "https://github.com/llvm/llvm-project/releases/download/llvmorg-23.1.7/LLVM-23.1.7-Linux-{}.tar.xz"

# Each backend lists the object formats it links and, per execution host, the verified
# release archive that holds it. `ld-prime` ships inside the Xcode SDK that macOS links
# already depend on, so it has no archive of its own.
LINKERS = {
    "ld-prime": struct(formats = ["macho"], hosts = {}),
    "lld": struct(formats = ["elf", "elf_scripted"], hosts = {
        "linux-arm64": _release(_LLVM.format("ARM64"), "66cef051e42dd9b131130495079886549a51c6c03766636a7ec3d505c04ff153", 1828196644, "LLVM-23.1.7-Linux-ARM64/bin/ld.lld"),
        "linux-x86_64": _release(_LLVM.format("X64"), "18d3b71c62d87d2593e10fb8043b2c7484f3467fd2628c0055ff4629bfe48d78", 2014889512, "LLVM-23.1.7-Linux-X64/bin/ld.lld"),
    }),
    "mold": struct(formats = ["elf"], hosts = {
        "linux-arm64": _release(_MOLD.format("aarch64"), "52c759d3689babaea4c42af2f31062a74ab83e17ffb5a8090232534c67b70577", 13116959, "mold-3.0.0-aarch64-linux/bin/mold"),
        "linux-x86_64": _release(_MOLD.format("x86_64"), "6c90d4a474c7c0409dfb575be03a5345878ac14fdba18de8b40fa58c60121189", 14067330, "mold-3.0.0-x86_64-linux/bin/mold"),
    }),
    "wasm-ld": struct(formats = ["wasm"], hosts = {
        "linux-arm64": _release(_LLVM.format("ARM64"), "66cef051e42dd9b131130495079886549a51c6c03766636a7ec3d505c04ff153", 1828196644, "LLVM-23.1.7-Linux-ARM64/bin/wasm-ld"),
        "linux-x86_64": _release(_LLVM.format("X64"), "18d3b71c62d87d2593e10fb8043b2c7484f3467fd2628c0055ff4629bfe48d78", 2014889512, "LLVM-23.1.7-Linux-X64/bin/wasm-ld"),
    }),
    "wild": struct(formats = ["elf"], hosts = {
        "linux-arm64": _release(_WILD.format("aarch64"), "d8c77589f3024230bab58a7792abd4a3871cf097b2342004e1204850f1406071", 3444933, "wild-linker-0.11.0-aarch64-unknown-linux-gnu/wild"),
        "linux-x86_64": _release(_WILD.format("x86_64"), "25012a78de164686f552b7703b5d0223adab4829c79cd1fb351108221d61c7d8", 3874845, "wild-linker-0.11.0-x86_64-unknown-linux-gnu/wild"),
    }),
}

# The fastest backend that passes correctness checks for each kind of link. The measurements
# live in docs/users/languages/rust/toolchains.md. Wild links ELF faster than mold but fails
# `linker-diff`. `elf_scripted` covers GNU linker scripts with SECTIONS, OUTPUT_ARCH or AT()
# (kernels, firmware), which mold 3.0 and wild 0.11 reject. `.bsmr` overrides an entry, for
# example `[linker] linux_elf = wild`.
LINK_KINDS = {
    "linux_elf": struct(format = "elf", backend = "mold"),
    "linux_elf_scripted": struct(format = "elf_scripted", backend = "lld"),
    "linux_wasm": struct(format = "wasm", backend = "wasm-ld"),
    "macos_macho": struct(format = "macho", backend = "ld-prime"),
}

def _by_execution_host(values: dict, missing):
    """Selects per execution host, with `missing` where a backend publishes no build."""
    return select({
        "DEFAULT": missing,
        "config//os:linux": select({
            "DEFAULT": missing,
            "config//cpu:arm64": values.get("linux-arm64", missing),
            "config//cpu:x86_64": values.get("linux-x86_64", missing),
        }),
    })

def _pinned_linker_impl(ctx: AnalysisContext) -> list[Provider]:
    directory = None
    if ctx.attrs.archive:
        binary = ctx.attrs.archive[DefaultInfo].default_outputs[0].project(ctx.attrs.path)
        # Compiler drivers run `<dir>/ld` for any `-B<dir>`, whether gcc or clang.
        directory = ctx.actions.copied_dir("linker", {"ld": binary}, has_content_based_path = True)
    elif LINKERS[ctx.attrs.backend].hosts:
        fail("linker `{}` has no pinned build for this execution host".format(ctx.attrs.backend))
    return [
        DefaultInfo(default_outputs = [directory] if directory else []),
        PinnedLinkerInfo(backend = ctx.attrs.backend, directory = directory, formats = LINKERS[ctx.attrs.backend].formats),
    ]

_pinned_linker = rule(
    impl = _pinned_linker_impl,
    attrs = {
        "archive": attrs.option(attrs.dep(), default = None),
        "backend": attrs.string(),
        "path": attrs.option(attrs.string(), default = None),
    },
)

def pinned_linkers():
    """Declares `linker_<backend>` for every backend and `linker_<kind>` for every link kind."""
    for backend, linker in LINKERS.items():
        hosts = linker.hosts
        archive = None
        if hosts:
            native.http_archive(
                name = "linker_{}_archive".format(backend),
                sha256 = _by_execution_host({host: hosts[host].sha256 for host in hosts}, None),
                size_bytes = _by_execution_host({host: hosts[host].size for host in hosts}, None),
                urls = _by_execution_host({host: [hosts[host].url] for host in hosts}, []),
                target_compatible_with = ["config//os:linux"],
            )
            archive = _by_execution_host({host: ":linker_{}_archive".format(backend) for host in hosts}, None)
        _pinned_linker(
            name = "linker_" + backend,
            archive = archive,
            backend = backend,
            path = _by_execution_host({host: hosts[host].path for host in hosts}, None) if hosts else None,
            visibility = ["PUBLIC"],
        )
    for kind, default in LINK_KINDS.items():
        backend = read_root_config("linker", kind, default.backend)
        if backend not in LINKERS:
            fail("`[linker] {} = {}` names no pinned linker; choose one of {}".format(kind, backend, sorted(LINKERS)))
        if default.format not in LINKERS[backend].formats:
            fail("linker `{}` cannot link `{}`; it links {}".format(backend, kind, LINKERS[backend].formats))
        native.alias(name = "linker_" + kind, actual = ":linker_" + backend, visibility = ["PUBLIC"])

def pinned_linker_label(package: str, backend: str) -> str:
    """Names the pinned backend a Cargo `-C link-arg=-fuse-ld=<backend>` selects.

    Args:
        package: The package that called `pinned_linkers()`.
        backend: The backend Cargo's configuration names.
    """
    if backend not in LINKERS:
        fail("Cargo configures `-fuse-ld={}`, which names no pinned linker; choose one of {}".format(backend, sorted(LINKERS)))
    return "{}:linker_{}".format(package, backend)

def default_pinned_linker(package: str = ""):
    """Selects the link kind of the target being built: ELF on Linux, Mach-O on macOS.

    Args:
        package: The package that called `pinned_linkers()`, when it is not the caller's own.
    """
    return select({
        "DEFAULT": None,
        "config//os:linux": package + ":linker_linux_elf",
        "config//os:macos": package + ":linker_macos_macho",
    })
