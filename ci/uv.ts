//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Installs the pinned uv that every Python check and `bsmr init` use.

/** Installs the pinned uv. */
export const setupUv = {
	name: "Set up uv",
	uses: "astral-sh/setup-uv@1db35dd8eee11c5894872e0b383ae6c406cf738d",
	with: { version: "0.13.10", "enable-cache": false },
} as const;
