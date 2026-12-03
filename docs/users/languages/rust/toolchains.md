---
id: rust_toolchains
title: Rust Toolchains
---
<!-- ===----------------------------------------------------------------------=== -->
<!-- Copyright (c) 2026 Dedalus Labs, Inc. and its contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- ===----------------------------------------------------------------------=== -->

<!-- Documents explicit Rust compiler and linker toolchain configuration. -->

# Rust Toolchains

Bessemer builds explicitly declared Rust targets with `rust_library`,
`rust_binary`, and `rust_test`. It schedules each compiler and linker action in
the build graph, so their declared inputs and outputs participate in Bessemer's
content-addressed cache.

```python
rust_library(
    name = "library",
    srcs = glob(["src/**/*.rs"]),
)

rust_binary(
    name = "app",
    srcs = ["src/main.rs"],
    deps = [":library"],
)

rust_test(
    name = "test",
    srcs = ["tests/test.rs"],
    deps = [":library"],
)
```

Build, run, and test those targets through the standard command interface:

```console
$ bsmr build //path/to/package:app
$ bsmr run //path/to/package:app -- --application-argument
$ bsmr test //path/to/package:test
```

These rules do not currently translate a Cargo workspace automatically. A
Cargo-first repository must generate or maintain equivalent Bessemer targets
before Bessemer can replace `cargo build` for that repository.

## Release Channels

The system Rust toolchain defaults to the stable release channel:

```python
load("@prelude//toolchains:rust.bzl", "system_rust_toolchain")

system_rust_toolchain(
    name = "rust",
    default_edition = "2024",
    visibility = ["PUBLIC"],
)
```

`system_rust_toolchain` uses `rustc`, `rustdoc`, and `clippy-driver` from the
action environment. It does not download or pin the latest stable toolchain and
is therefore intended for bootstrapping and local evaluation rather than
hermetic production builds.

Set `verify_compiler = True` to observe a Linux rustup compiler before reusing
build results. With `system_demo_toolchains`, use `verify_rust_compiler = True`.
Both default to false, preserving existing uncached system-toolchain behavior on
all platforms. An unsupported compiler in verified mode fails explicitly.

Discovery resolves `rustc` from `PATH` and hashes its runtime files. Overlapping
commands share one observation. The next command after they finish refreshes it
before graph or action-cache reuse. Unchanged identity bytes preserve reuse.
Each command first reads every runtime file's device, inode, size, and modification
and change times. It hashes the files again only when one of these differs or was
set within the last two seconds. Every write or replacement updates the change time,
so compiler and library changes invalidate results without restarting the daemon,
even when size and modification time stay the same. Verified compiles are eligible
for local cache uploads when their target also enables `verify_inputs`.

Verified mode supports the official Linux rustup layout and copies of it. It hashes
`bin/rustc`, all files directly in `lib`, and host/target trees under `lib/rustlib`.
It records content, names, symlink resolutions, and `rustc -vV`. The ELF loader must
resolve compiler dependencies to hashed files, except for named OS runtime libraries
in system directories. Escaping symlinks, loader overrides, missing dependencies,
and unsupported layouts fail explicitly. macOS and Windows verification are not supported.

The toolchain must stay unchanged while commands run. Observation is not an immutable
snapshot. Allowlisted OS runtime libraries, loader configuration, SDK, and native
linker must remain unchanged while reusing results. Rustdoc and Clippy are outside
this identity.

Features that depend on unstable compiler behavior must declare the nightly
channel explicitly. Bessemer rejects nightly-only features under stable rather
than silently selecting another compiler:

```python
system_rust_toolchain(
    name = "rust",
    default_edition = "2024",
    nightly_features = True,
    release_channel = "nightly",
    visibility = ["PUBLIC"],
)
```

## Code Generation Backends

Nightly toolchains may provide a platform-specific rustc code generation
backend artifact. The artifact is an explicit compiler action input, so its
digest participates in the action key:

```python
system_rust_toolchain(
    name = "rust_cranelift",
    codegen_backend = select({
        "config//os:linux": "//toolchains/rust:cranelift_linux",
        "config//os:macos": "//toolchains/rust:cranelift_macos",
    }),
    default_edition = "2024",
    release_channel = "nightly",
    visibility = ["PUBLIC"],
)
```

The interface is backend-agnostic. It can host Cranelift, the GCC codegen
backend, or another rustc-compatible backend without adding backend-specific
logic to Rust rules. Compatibility, panic strategy, standard-library support,
and target coverage remain properties of the selected backend and compiler
version.

## Linkers

Native Rust and C++ toolchains link with one pinned linker, chosen from the kind of link the
target needs. The linker binary is a verified release archive, so it is an input of every link
action and a different linker never reuses a cached binary. Bessemer never looks for a linker
on `PATH`.

| Kind | Default | Also available |
| --- | --- | --- |
| `linux_elf` | mold 3.0.0 | wild 0.11.0, lld 23.1.7 |
| `linux_elf_scripted` | lld 23.1.7 | |
| `linux_wasm` | wasm-ld 23.1.7 | |
| `macos_macho` | Apple ld from the Xcode SDK | |

Override a kind in `.bsmr`:

```ini
[linker]
linux_elf = wild
```

An unknown backend, or a backend that cannot link that kind, fails when the toolchains load, with an
error that names both.

### Why these defaults

The `bsmr` binary itself, linked from identical inputs on 128-core x86_64 Linux, with the output
deleted before each run, median of 9:

| Linker | Link time | Output size |
| --- | --- | --- |
| wild 0.11.0 | 156 ms | 478 MiB |
| mold 3.0.0 | 320 ms | 708 MiB |
| lld 23.1.7 | 1,247 ms | 488 MiB |

Wild is fastest, but Wild's own `linker-diff` comparison against lld and mold fails on the same
link: 1.33 million relocation differences, including 75 thread-local `R_X86_64_TPOFF32`
relocations and 26 missing debug-info units. mold is therefore the default and wild stays
available by override. mold's larger output is a larger symbol and string table. Its `.text`
section matches lld's within 0.1%.

`linux_elf_scripted` exists because mold 3.0 rejects `OUTPUT_ARCH` and `SECTIONS` and wild 0.11
rejects `AT(ADDR(...))` and the `elf_i386` emulation, all of which the Linux kernel's linker
scripts use. lld links and boots the kernel, with a final `vmlinux` link 24% faster than GNU ld.
