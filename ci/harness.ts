//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Defines the generated workflow that runs the containerized fault-injection harness.

import { command, eq, expr, format, github, job, workflow } from "@dedalus-labs/hollywood";

const trustedCiRun = expr<boolean>(
	"github.repository == 'dedalus-labs/bsmr' && (github.event_name != 'pull_request' || github.event.pull_request.head.repo.full_name == github.repository)",
);
const harnessPaths = [".github/workflows/harness.yml", "ci/harness.ts", "test/harness/**"] as const;
// Seconds of workload before the driver pauses faults and checks every fault-free property.
const workloadSeconds = "600";

export const harness = workflow({
	name: "Harness",
	on: {
		pull_request: { paths: harnessPaths },
		schedule: [{ cron: "41 7 * * *" }],
		workflow_dispatch: {},
	},
	permissions: {},
	concurrency: {
		group: format("{0}-{1}", github.workflow, github.ref),
		"cancel-in-progress": eq(github.eventName, "pull_request"),
	},
	jobs: {
		harness: job({
			name: "Harness / properties",
			if: trustedCiRun,
			"runs-on": "blacksmith-16vcpu-ubuntu-2404",
			"timeout-minutes": 120,
			permissions: { contents: "read" },
			steps: [
				{
					name: "Checkout",
					uses: "actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1",
					with: { "persist-credentials": false },
				},
				{
					name: "Build harness images",
					env: { CARGO_BUILD_JOBS: "16" },
					run: command({ file: "test/harness/scripts/build.sh", args: [] }),
				},
				{
					name: "Run harness and check every property",
					run: command({ file: "test/harness/scripts/local-run.sh", args: [workloadSeconds] }),
				},
			],
		}),
	},
});
