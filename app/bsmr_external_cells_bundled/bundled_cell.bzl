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

load("@prelude//utils:source_listing.bzl", "SourceListingInfo")

def _impl(ctx: AnalysisContext) -> list[Provider]:
    files = {}
    listing = []
    for path, art in ctx.attrs.source_listing[SourceListingInfo].sources.items():
        files["includes/" + path + "/__data"] = art
        listing.extend([path, art])

    # One action reads every executable bit. A process per file costs thousands of
    # spawns on each fresh daemon, and the result depends only on the listed sources.
    listing_file = ctx.actions.write("listing.txt", listing, with_inputs = True, has_content_based_path = False)
    contents = ctx.actions.declare_output("contents.rs", has_content_based_path = False)
    ctx.actions.run(
        cmd_args(ctx.attrs._processor[RunInfo], listing_file, contents.as_output()),
        category = "bundle_cell",
        allow_local_cache_upload = True,
    )
    files["contents.rs"] = contents

    out = ctx.actions.symlinked_dir("out", files, has_content_based_path = False)

    return [DefaultInfo(default_output = out)]

# This rule outputs a default info with a section of a Rust source file that
# contains a `&[BundledFile]`. It gets supplied as a `mapped_src`, immediately
# adjacent to the `include_from_file`.
_bundled_cell = rule(
    impl = _impl,
    attrs = {
        "include_from_file": attrs.source(),
        "source_listing": attrs.dep(),
        "_processor": attrs.exec_dep(),
    },
)

def bundled_cell(**kwargs):
    _bundled_cell(_processor = ":processor", **kwargs)
