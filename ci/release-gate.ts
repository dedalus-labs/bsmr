//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Defines the generated release gate that compares a candidate's self-build with the last release.

import {
	GitHubJobResult, and, cancelled, command, expr, format, github, job, needsResultIs, not, or, uses, workflow,
} from "@dedalus-labs/hollywood";

import { nativelinkSha256, nativelinkUrl } from "./remote-execution.ts";
import { installUv } from "./uv.ts";
import { verifySha256Action } from "./verify-sha256.ts";

const trustedCiRun = expr<boolean>(
	"github.repository == 'dedalus-labs/bsmr' && (github.event_name != 'pull_request' || github.event.pull_request.head.repo.full_name == github.repository)",
);
/** Release pull requests come from release-please's branch; pushes and dispatches are explicit gate runs. */
const gateRequested = expr<boolean>(
	"github.event_name != 'pull_request' || startsWith(github.head_ref, 'release-please--')",
);
const gatePaths = [".github/workflows/release-gate.yml", "ci/release-gate.ts", "test/fixtures/release-gate/**", "test/release/**"] as const;
const runnerTemp = expr<string>("runner.temp");
const nativelinkArchivePath = format("{0}/nativelink.tar.gz", runnerTemp);
const nativelinkBinPath = format("{0}/nativelink", runnerTemp);
const gateAccepted = or(
	needsResultIs("gate", GitHubJobResult.Success),
	needsResultIs("gate", GitHubJobResult.Skipped),
);

export const releaseGate = workflow({
	name: "Release gate",
	on: {
		pull_request: { types: ["opened", "synchronize", "reopened", "ready_for_review"] },
		// A branch that changes the gate runs it, since a dispatch only reaches workflows on main.
		push: { "branches-ignore": ["main"], paths: gatePaths },
		workflow_dispatch: {},
	},
	permissions: {},
	concurrency: {
		group: format("{0}-{1}", github.workflow, github.ref),
		"cancel-in-progress": true,
	},
	env: {
		FORCE_JAVASCRIPT_ACTIONS_TO_NODE24: true,
	},
	jobs: {
		gate: job({
			name: "Self-build against the last release",
			if: and(trustedCiRun, gateRequested),
			"runs-on": "blacksmith-32vcpu-ubuntu-2404",
			"timeout-minutes": 180,
			permissions: { contents: "read" },
			steps: [
				{
					name: "Checkout",
					uses: "actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1",
					with: { "persist-credentials": false, "fetch-depth": 0 },
				},
				{
					name: "Set up Node",
					uses: "actions/setup-node@249970729cb0ef3589644e2896645e5dc5ba9c38",
					with: { "node-version": "26.5.1" },
				},
				{
					name: "Build the candidate as a release",
					env: { CARGO_DIST_TARGET: "x86_64-unknown-linux-gnu", RUSTFLAGS: "--cfg tokio_unstable" },
					run: command({ file: "node", args: ["ci/distribute.mjs"] }),
				},
				{
					name: "Download pinned NativeLink",
					run: command({
						file: "curl",
						args: [
							"--proto", "=https", "--tlsv1.2", "--fail", "--location", "--silent", "--show-error",
							nativelinkUrl, "--output", nativelinkArchivePath,
						],
					}),
				},
				uses(verifySha256Action, {
					name: "Verify NativeLink",
					with: { path: nativelinkArchivePath, expected: nativelinkSha256 },
				}),
				{
					name: "Extract NativeLink",
					run: command({ file: "tar", args: ["-xzf", nativelinkArchivePath, "-C", runnerTemp] }),
				},
				uses(installUv, { name: "Set up uv" }),
				{
					name: "Check what the gate rejects",
					env: { BSMR_BINARY: "tools/release/bsmr", NATIVELINK_BINARY: nativelinkBinPath },
					run: command({ file: "uvx", args: ["pytest@9.0.2", "-q", "test/release/test_gate.py"] }),
				},
				{
					name: "Compare with the last release",
					env: { GH_TOKEN: expr<string>("github.token") },
					run: command({ file: "node", args: ["test/release/gate.ts", "tools/release/bsmr", nativelinkBinPath] }),
				},
			],
		}),
		release_gate: job({
			name: "Release gate",
			if: not(cancelled()),
			needs: "gate",
			"runs-on": "ubuntu-24.04",
			"timeout-minutes": 5,
			permissions: {},
			steps: [
				{
					name: "Accept the release gate",
					if: gateAccepted,
					run: command({ file: "true", args: [] }),
				},
				{
					name: "Reject the release gate",
					if: not(gateAccepted),
					run: command({ file: "false", args: [] }),
				},
			],
		}),
	},
});
