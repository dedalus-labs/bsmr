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
    "@prelude//platforms/apple/meta_only:build_mode.bzl",
    _APPLE_BUILD_MODES = "APPLE_BUILD_MODES",
    _BUILD_MODE = "BUILD_MODE",
    _REMAPPED_BUILD_MODES = "REMAPPED_BUILD_MODES",
    _get_build_mode = "get_build_mode",
    _get_build_mode_debug = "get_build_mode_debug",
    _get_build_mode_release = "get_build_mode_release",

BUILD_MODE_DEBUG = "debug"
BUILD_MODE_PROFILE = "profile"
BUILD_MODE_RELEASE = "release"

APPLE_BUILD_MODES = [BUILD_MODE_DEBUG, BUILD_MODE_PROFILE, BUILD_MODE_RELEASE]

# 1:1 mapping of build mode to canonical (supported/default) apple build modes
REMAPPED_BUILD_MODES = {}

BUILD_MODE = struct(
    DEBUG = BUILD_MODE_DEBUG,
    PROFILE = BUILD_MODE_PROFILE,
    RELEASE = BUILD_MODE_RELEASE,
)

CONSTRAINT_PACKAGE = "prelude//platforms/apple/constraints"

def get_build_mode():
    return read_root_config("apple", "build_mode", BUILD_MODE_DEBUG)

def get_build_mode_debug():
    return BUILD_MODE.DEBUG

def get_build_mode_release():
    return BUILD_MODE.RELEASE
