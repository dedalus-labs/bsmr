# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Declares a Cargo binary target with an explicit feature set and optional profile.

load("@prelude//:rules.bzl", __rules__ = "rules")
load("@prelude//rust:checkout.bzl", "checkout_files")

_ALLOWED_CHARS = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_./:?+,- "

def _encode(value: str, field: str) -> str:
    """Encodes a Cargo profile, feature, or binary name into a safe descriptor segment."""
    for ch in value.elems():
        if ch not in _ALLOWED_CHARS:
            fail("cargo_binary: invalid character {!r} in {} {!r}".format(ch, field, value))
    return value.replace("_", "__").replace("/", "_s").replace(":", "_c").replace("?", "_q").replace("+", "_u").replace(",", "_m").replace(" ", "_w")

def _resolve_crate(crate: str | None) -> (str, bool):
    """Resolves `crate` to a cell-qualified package prefix and whether it is the current package."""
    current_cell, current_pkg = get_cell_name(), package_name()
    current_full = "{}//{}".format(current_cell, current_pkg)
    if crate == None or crate == "" or crate == ".":
        return current_full, True
    if ":" in crate:
        fail("cargo_binary: `crate` must be a package path without `:target`, got {!r}".format(crate))
    cell, rel = crate.split("//", 1) if "//" in crate else (current_cell, crate)
    rel = rel.strip("/")
    if ".." in rel.split("/"):
        fail("cargo_binary: `crate` must not contain `..`, got {!r}".format(crate))
    full = "{}//{}".format(cell or current_cell, rel)
    return full, full == current_full

def cargo_binary(
        name: str,
        crate: str | None = None,
        bin: str | None = None,
        features: list[str] = [],
        default_features: bool = True,
        all_features: bool = False,
        profile: str | None = None,
        visibility: list[str] = []):
    """Declares a Cargo binary target planned with an explicit feature set and optional profile."""
    if not isinstance(features, list):
        fail("cargo_binary: `features` must be a list of strings")
    encoded_features = [_encode(f, "features") if isinstance(f, str) and f else fail("cargo_binary: each feature must be a non-empty string") for f in features]
    if profile != None and (not isinstance(profile, str) or not profile):
        fail("cargo_binary: `profile` must be a non-empty string when specified")
    if bin != None and (not isinstance(bin, str) or not bin):
        fail("cargo_binary: `bin` must be a non-empty string when specified")
    leaf = "__bsmr_cargo_sel_d{}_A{}_P{}_F{}_B{}".format(
        1 if default_features else 0,
        1 if all_features else 0,
        _encode(profile, "profile") if profile != None else "",
        "_X".join(encoded_features),
        _encode(bin, "bin") if bin != None else "",
    )
    if len(leaf) > 240:
        fail("cargo_binary: encoded selection descriptor exceeds 240 bytes: {}".format(len(leaf)))
    pkg, is_current = _resolve_crate(crate)
    if is_current and not rule_exists("__bsmr_checkout_sources"):
        checkout_files(
            name = "__bsmr_checkout_sources",
            srcs = glob(["**"], exclude = ["BUILD.bsmr", "target/**", "bsmr-out/**", ".git/**"]),
            visibility = ["PUBLIC"],
        )
    actual = "{}{}:root".format(pkg if pkg.endswith("//") else pkg + "/", leaf)
    __rules__["alias"](name = name, actual = actual, visibility = visibility)
