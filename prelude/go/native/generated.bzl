# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Projects the Go files that generator targets write into one source tree of sub-targets.

def _go_generated_sources_impl(ctx: AnalysisContext) -> list[Provider]:
    """Lays the named files of each generator output out as they sit in the Go module."""
    output = ctx.actions.symlinked_dir(
        "src",
        {path: tree[DefaultInfo].default_outputs[0].project(path) for tree, path in ctx.attrs.files.values()},
    )
    sub_targets = {
        key: [DefaultInfo(default_output = output.project(path))]
        for key, (_, path) in ctx.attrs.files.items()
    }
    return [DefaultInfo(default_output = output, sub_targets = sub_targets)]

go_generated_sources = rule(
    impl = _go_generated_sources_impl,
    attrs = {
        "files": attrs.dict(
            attrs.string(),
            attrs.tuple(attrs.dep(), attrs.string()),
            doc = "Sub-target keys mapped to a generator target and a file inside its output directory.",
        ),
    },
)
