# ===----------------------------------------------------------------------===
# Upstream-Source: facebook/buck2@1560aca2002865cd73d7cafb22c705cfb640b2bc
# Modifications Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Copyright (c) Meta Platforms, Inc. and affiliates.
#
# This source code is dual-licensed under either the MIT license found in the
# LICENSE-MIT file in the root directory of this source tree or the Apache
# License, Version 2.0 found in the LICENSE-APACHE file in the root directory
# of this source tree. You may select, at your option, one of the
# above-listed licenses.

load(
    "@prelude//rust:rust_toolchain.bzl",
    "PanicRuntime",
    "RustReleaseChannel",
    "RustToolchainInfo",
    "rust_toolchain_configuration_error",
)

_DEFAULT_TRIPLE = select({
    "prelude//os:linux": select({
        "prelude//cpu:arm64": "aarch64-unknown-linux-gnu",
        "prelude//cpu:riscv64": "riscv64gc-unknown-linux-gnu",
        "prelude//cpu:x86_64": "x86_64-unknown-linux-gnu",
    }),
    "prelude//os:macos": select({
        "prelude//cpu:arm64": "aarch64-apple-darwin",
        "prelude//cpu:x86_64": "x86_64-apple-darwin",
    }),
    "prelude//os:windows": select({
        "prelude//cpu:arm64": select({
            # Rustup's default ABI for the host on Windows is MSVC, not GNU.
            # When you do `rustup install stable` that's the one you get. It
            # makes you opt in to GNU by `rustup install stable-gnu`.
            "DEFAULT": "aarch64-pc-windows-msvc",
            "prelude//abi:gnu": "aarch64-pc-windows-gnu",
            "prelude//abi:msvc": "aarch64-pc-windows-msvc",
        }),
        "prelude//cpu:x86_64": select({
            "DEFAULT": "x86_64-pc-windows-msvc",
            "prelude//abi:gnu": "x86_64-pc-windows-gnu",
            "prelude//abi:msvc": "x86_64-pc-windows-msvc",
        }),
    }),
})

def _system_rust_toolchain_impl(ctx):
    release_channel = RustReleaseChannel(ctx.attrs.release_channel)
    configuration_error = rust_toolchain_configuration_error(
        release_channel,
        ctx.attrs.nightly_features,
        ctx.attrs.codegen_backend != None,
    )
    if configuration_error:
        fail(configuration_error)

    compiler = RunInfo(args = ["rustc"])
    clippy_driver = RunInfo(args = ["clippy-driver"])
    if ctx.attrs.verify_compiler:
        # The stamp runs before every command; unchanged stamp bytes let DICE keep the
        # recorded identity, so file contents are hashed only after a file changes.
        stamp = ctx.actions.declare_output("rustc-stamp.json")
        ctx.actions.run(
            cmd_args(ctx.attrs._compiler_identity[RunInfo], "stamp", "--target", ctx.attrs.rustc_target_triple, stamp.as_output()),
            category = "rustc_stamp",
            local_only = True,
            always_run = True,
        )
        identity = ctx.actions.declare_output("rustc-identity.json")
        ctx.actions.run(
            cmd_args(ctx.attrs._compiler_identity[RunInfo], "record", "--target", ctx.attrs.rustc_target_triple, identity.as_output(), hidden = stamp),
            category = "rustc_identity",
            local_only = True,
        )
        compiler = RunInfo(args = cmd_args(ctx.attrs._compiler_identity[RunInfo], "run", identity))
        clippy_driver = RunInfo(args = cmd_args(ctx.attrs._compiler_identity[RunInfo], "run-clippy", identity))

    return [
        DefaultInfo(),
        RustToolchainInfo(
            allow_lints = ctx.attrs.allow_lints,
            allow_local_cache_upload = ctx.attrs.verify_compiler,
            clippy_allow_lints = ctx.attrs.clippy_allow_lints,
            clippy_deny_lints = ctx.attrs.clippy_deny_lints,
            clippy_driver = clippy_driver,
            clippy_toml = ctx.attrs.clippy_toml[DefaultInfo].default_outputs[0] if ctx.attrs.clippy_toml else None,
            codegen_backend = ctx.attrs.codegen_backend,
            compiler = compiler,
            default_edition = ctx.attrs.default_edition,
            panic_runtime = PanicRuntime("unwind"),
            deny_lints = ctx.attrs.deny_lints,
            doctests = ctx.attrs.doctests,
            nightly_features = ctx.attrs.nightly_features,
            release_channel = release_channel.value,
            report_unused_deps = ctx.attrs.report_unused_deps,
            rustc_binary_flags = ctx.attrs.rustc_binary_flags,
            rustc_flags = ctx.attrs.rustc_flags,
            rustc_target_triple = ctx.attrs.rustc_target_triple,
            rustc_test_flags = ctx.attrs.rustc_test_flags,
            rustdoc = RunInfo(args = ["rustdoc"]),
            rustdoc_flags = ctx.attrs.rustdoc_flags,
            warn_lints = ctx.attrs.warn_lints,
        ),
    ]

system_rust_toolchain = rule(
    impl = _system_rust_toolchain_impl,
    attrs = {
        "allow_lints": attrs.list(attrs.string(), default = []),
        "clippy_allow_lints": attrs.list(attrs.string(), default = []),
        "clippy_deny_lints": attrs.list(attrs.string(), default = []),
        "clippy_toml": attrs.option(attrs.dep(providers = [DefaultInfo]), default = None),
        "codegen_backend": attrs.option(attrs.source(), default = None),
        "default_edition": attrs.option(attrs.string(), default = None),
        "deny_lints": attrs.list(attrs.string(), default = []),
        "doctests": attrs.bool(default = False),
        "nightly_features": attrs.bool(default = False),
        "release_channel": attrs.enum(RustReleaseChannel.values(), default = "stable"),
        "report_unused_deps": attrs.bool(default = False),
        "rustc_binary_flags": attrs.list(attrs.arg(), default = []),
        "rustc_flags": attrs.list(attrs.arg(), default = []),
        "rustc_target_triple": attrs.string(default = _DEFAULT_TRIPLE),
        "rustc_test_flags": attrs.list(attrs.arg(), default = []),
        "rustdoc_flags": attrs.list(attrs.arg(), default = []),
        "warn_lints": attrs.list(attrs.string(), default = []),
        "verify_compiler": attrs.bool(default = False),
        "_compiler_identity": attrs.exec_dep(providers = [RunInfo], default = "prelude//rust/tools:compiler_identity"),
    },
    is_toolchain_rule = True,
)
