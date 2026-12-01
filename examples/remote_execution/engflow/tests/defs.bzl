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

def _tests(ctx):
    # Deterministic seed artifact so repeat runs hit the remote action cache.
    stage0 = ctx.actions.write("stage0", "reapi-roundtrip-payload\n")

    # Upload input and execute remotely.
    stage1 = ctx.actions.declare_output("stage1", has_content_based_path = False)
    ctx.actions.run(["sh", "-c", 'cat "$1" "$1" > "$2"', "--", stage0, stage1.as_output()], category = "stage1")

    # Chain one remote output into another remote action.
    stage2 = ctx.actions.declare_output("stage2", has_content_based_path = False)
    ctx.actions.run(["sh", "-c", 'cat "$1" "$1" > "$2"', "--", stage1, stage2.as_output()], category = "stage2")

    # Download remote output and consume it locally.
    stage3 = ctx.actions.declare_output("stage3", has_content_based_path = False)
    ctx.actions.run(
        ["sh", "-c", 'cat "$1" "$1" > "$2"', "--", stage2, stage3.as_output()],
        category = "stage3",
        local_only = True,
    )

    # Re-upload local output and verify remotely.
    stage4 = ctx.actions.declare_output("stage4", has_content_based_path = False)
    ctx.actions.run(
        [
            "sh",
            "-c",
            'cat "$1" "$1" "$1" "$1" "$1" "$1" "$1" "$1" > "$3" && diff "$2" "$3"',
            "--",
            stage0,
            stage3,
            stage4.as_output(),
        ],
        category = "stage4",
    )

    return [DefaultInfo(stage4)]

tests = rule(attrs = {}, impl = _tests)
