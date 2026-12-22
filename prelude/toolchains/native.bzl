# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Declares the host tools and default system toolchains shared in `toolchains//`.

load("@prelude//:prelude.bzl", "native")
load("@prelude//tests:test_toolchain.bzl", "noop_test_toolchain")
load("@prelude//toolchains:cxx.bzl", "system_cxx_toolchain")
load("@prelude//toolchains:genrule.bzl", "system_genrule_toolchain")
load("@prelude//toolchains:linkers.bzl", "default_pinned_linker", "pinned_linkers")
load("@prelude//toolchains:protobuf.bzl", "protobuf_tools")
load("@prelude//toolchains:python.bzl", "system_python_bootstrap_toolchain", "system_python_toolchain", "system_python_wheel_toolchain")
load("@prelude//toolchains:remote_test_execution.bzl", "remote_test_execution_toolchain")
load("@prelude//toolchains:rust.bzl", "system_rust_toolchain")
load("@prelude//toolchains:zip_file.bzl", "zip_file_toolchain")
load("@prelude//toolchains/go:system_go_bootstrap_toolchain.bzl", "system_go_bootstrap_toolchain")
load("@prelude//toolchains/go:system_go_toolchain.bzl", "system_go_toolchain")

def native_tools(python_bootstrap: bool = True):
    """Declare the local bootstrap tools used by native frontends and custom recipes."""
    cxx = {"compiler": "gcc", "cxx_compiler": "g++", "compiler_type": "gcc", "linker": "g++"} if host_info().os.is_linux else {}
    pinned_linkers()
    protobuf_tools()
    system_cxx_toolchain(name = "cxx", pinned_linker = default_pinned_linker(), visibility = ["PUBLIC"], **cxx)
    if python_bootstrap:
        system_python_bootstrap_toolchain(name = "python_bootstrap", visibility = ["PUBLIC"])
    system_genrule_toolchain(name = "genrule", visibility = ["PUBLIC"])
    remote_test_execution_toolchain(name = "remote_test_execution", visibility = ["PUBLIC"])
    noop_test_toolchain(name = "test", visibility = ["PUBLIC"])

def default_toolchains(include_go: bool = True):
    """Declare the default system toolchains used when a project declares no toolchains cell."""
    native_tools()
    native.alias(
        name = "cxx_no_default_deps",
        actual = ":cxx",
        visibility = ["PUBLIC"],
    )
    if include_go:
        system_go_toolchain(
            name = "go",
            visibility = ["PUBLIC"],
        )
        system_go_bootstrap_toolchain(
            name = "go_bootstrap",
            visibility = ["PUBLIC"],
        )
    system_python_toolchain(
        name = "python",
        visibility = ["PUBLIC"],
    )
    system_python_wheel_toolchain(
        name = "python_wheel",
        visibility = ["PUBLIC"],
    )
    system_rust_toolchain(
        name = "rust",
        default_edition = "2021",
        verify_compiler = host_info().os.is_linux,
        visibility = ["PUBLIC"],
    )
    zip_file_toolchain(
        name = "zip_file",
        visibility = ["PUBLIC"],
    )
