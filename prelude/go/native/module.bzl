# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Downloads and extracts a go.sum-verified Go module archive into build output.

def _go_module_archive_impl(ctx: AnalysisContext) -> list[Provider]:
    """Downloads a module zip keyed by its go.sum h1 hash and extracts it in-process."""
    output = ctx.actions.download_file(
        "src",
        ctx.attrs.url,
        go_h1 = ctx.attrs.h1,
        extract_zip_prefix = ctx.attrs.module + "@" + ctx.attrs.version + "/",
    )
    sub_targets = {
        key: [DefaultInfo(default_output = output.project(rel))]
        for key, rel in ctx.attrs.files.items()
    }
    return [
        DefaultInfo(
            default_output = output,
            sub_targets = sub_targets,
        ),
    ]

go_module_archive = rule(
    impl = _go_module_archive_impl,
    attrs = {
        "files": attrs.dict(attrs.string(), attrs.string(), default = {}),
        "h1": attrs.string(),
        "module": attrs.string(),
        "url": attrs.string(),
        "version": attrs.string(),
    },
)
