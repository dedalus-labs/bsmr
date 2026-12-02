# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Downloads images pinned in bsmr.lock as OCI layouts that oci_import consumes.

def _oci_pull_impl(ctx: AnalysisContext) -> list[Provider]:
    """Download one platform of the locked digest; the reference is part of the action key."""
    layout = ctx.actions.download_image("layout", reference = ctx.attrs.reference, platform = ctx.attrs.platform)
    return [DefaultInfo(default_output = layout)]

_oci_pull = rule(impl = _oci_pull_impl, attrs = {
    "platform": attrs.string(),
    "reference": attrs.string(),
})

def oci_pull(name: str, image: str, platform: str, **kwargs):
    """Downloads the `bsmr.lock` pin of the `image` dependency for `platform` as an OCI layout.

    Args:
        name: Target name.
        image: Name of an `image` dependency in `bsmr.toml`.
        platform: `<os>/<architecture>`, such as `linux/arm64`.
        **kwargs: Common rule attributes, such as `visibility`.
    """
    reference = read_root_config("deps", image)
    if reference == None:
        fail("`{}` has no pin in bsmr.lock; declare it as an `image` dependency in bsmr.toml and run `bsmr deps update`".format(image))
    _oci_pull(name = name, reference = reference, platform = platform, **kwargs)
