//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Configures the web package's bundle.

export default {
  entry: ["src/index.ts"],
  format: ["esm"],
  dts: false,
  target: "node26",
  noExternal: [/.*/],
};
