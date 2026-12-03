//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Validates self-build receipt coverage without running builds.

import { readFileSync } from "node:fs";

export const scenarios = ["cold", "hot", "remote-hit", "restart"] as const;
export const rounds = 3;

/** Require a complete set of interleaved samples before evaluating a receipt. */
export function report(samples: Map<string, unknown[]>): void {
	for (const scenario of scenarios) {
		for (const subject of ["release", "candidate"]) {
			if (samples.get(`${subject}/${scenario}`)?.length !== rounds) throw new Error("expected three samples");
		}
	}
}

if (import.meta.main) report(new Map(JSON.parse(readFileSync(0, "utf8")).samples));
