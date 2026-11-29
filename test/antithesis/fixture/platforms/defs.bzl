# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Defines the Linux x86_64 execution platform connecting Bessemer to NativeLink.

load("@prelude//cfg/exec_platform:marker.bzl", "get_exec_platform_marker")

def _platforms(ctx):
    constraints = dict()
    constraints.update(ctx.attrs.cpu_configuration[ConfigurationInfo].constraints)
    constraints.update(ctx.attrs.os_configuration[ConfigurationInfo].constraints)
    configuration = ConfigurationInfo(
        constraints = constraints,
        values = {},
    )

    name = ctx.label.raw_target()
    platform = ExecutionPlatformInfo(
        label = name,
        configuration = configuration,
        executor_config = CommandExecutorConfig(
            local_enabled = True,
            remote_enabled = True,
            remote_cache_enabled = True,
            allow_cache_uploads = True,
            use_limited_hybrid = True,
            remote_execution_properties = {
                "OSFamily": "linux",
            },
            remote_execution_use_case = "bsmr-antithesis",
            remote_output_paths = "output_paths",
        ),
    )

    return [
        DefaultInfo(),
        platform,
        PlatformInfo(label = str(name), configuration = configuration),
        ExecutionPlatformRegistrationInfo(
            platforms = [platform],
            exec_marker_constraint = get_exec_platform_marker(),
        ),
    ]

platforms = rule(
    impl = _platforms,
    attrs = {
        "cpu_configuration": attrs.default_only(attrs.dep(default = "prelude//cpu:x86_64", providers = [ConfigurationInfo])),
        "os_configuration": attrs.default_only(attrs.dep(default = "prelude//os:linux", providers = [ConfigurationInfo])),
    },
)
