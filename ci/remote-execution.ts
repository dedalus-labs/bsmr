//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Defines the generated remote execution qualification workflow.

import {
	command, eq, expr, format, github, job, uses, workflow,
} from "@dedalus-labs/hollywood";

import { buildEnvironment } from "./runner/build.ts";
import { verifySha256Action } from "./verify-sha256.ts";

const trustedCiRun = expr<boolean>(
	"github.repository == 'dedalus-labs/bsmr' && (github.event_name != 'pull_request' || github.event.pull_request.head.repo.full_name == github.repository)",
);
const reapiPaths = [
	".github/workflows/remote-execution.yml",
	"app/bsmr_execute/**",
	"app/bsmr_execute_impl/**",
	"app/bsmr_re_configuration/**",
	"ci/remote-execution.ts",
	"docs/users/remote_execution.md",
	"examples/remote_execution/**",
	"packages/rust/remote_execution/**",
	"test/remote-execution/**",
] as const;

const checkout = {
	name: "Checkout",
	uses: "actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1",
	with: { "persist-credentials": false },
} as const;
const setupNode = {
	name: "Set up Node",
	uses: "actions/setup-node@249970729cb0ef3589644e2896645e5dc5ba9c38",
	with: { "node-version": "26.5.1" },
} as const;
const downloadBsmr = [
	{
		name: "Download BSMR binary",
		uses: "actions/download-artifact@3e5f45b2cfb9172054b4087a40e8e0b5a5461e7c",
		with: { name: "bsmr-reapi-linux-x64", path: "target/debug" },
	},
	{
		name: "Make BSMR executable",
		run: command({ file: "chmod", args: ["755", "target/debug/bsmr"] }),
	},
] as const;

const runnerTemp = expr<string>("runner.temp");
const rustToolchain = "nightly-2026-04-11";

const nativelinkVersion = "v1.9.0";
export const nativelinkUrl = `https://github.com/TraceMachina/nativelink/releases/download/${nativelinkVersion}/nativelink-1.9.0-x86_64-unknown-linux-musl.tar.gz`;
export const nativelinkSha256 = "8ddf5f4de8c4488e8507c9f7b760a03f67902dbafea7a5bbaaac720e29e0be0f";
const nativelinkArchivePath = format("{0}/nativelink.tar.gz", runnerTemp);
const nativelinkBinPath = format("{0}/nativelink", runnerTemp);

const buildbuddyVersion = "v2.327.0";
const buildbuddyAppUrl = `https://github.com/buildbuddy-io/buildbuddy/releases/download/${buildbuddyVersion}/buildbuddy-enterprise-linux-amd64`;
const buildbuddyAppSha256 = "5187e420a12cfc48914d86c4bc0314fdb1471254f9ee93550d350854d0a3defd";
const buildbuddyAppPath = format("{0}/buildbuddy-enterprise", runnerTemp);
const buildbuddyExecUrl = `https://github.com/buildbuddy-io/buildbuddy/releases/download/${buildbuddyVersion}/executor-enterprise-linux-amd64`;
const buildbuddyExecSha256 = "8988146b7fe38a359d6c50ed45124869402464dfed25880edf2605e459c0eb59";
const buildbuddyExecPath = format("{0}/buildbuddy-executor", runnerTemp);

export const remoteExecution = workflow({
	name: "Remote execution",
	on: {
		push: { branches: ["main"], paths: reapiPaths },
		pull_request: { paths: reapiPaths },
		schedule: [{ cron: "17 6 * * *" }],
		workflow_dispatch: {},
	},
	permissions: {},
	concurrency: {
		group: format("{0}-{1}", github.workflow, github.ref),
		"cancel-in-progress": eq(github.eventName, "pull_request"),
	},
	env: {
		FORCE_JAVASCRIPT_ACTIONS_TO_NODE24: true,
	},
	jobs: {
		build: job({
			name: "Build BSMR",
			if: trustedCiRun,
			"runs-on": "blacksmith-8vcpu-ubuntu-2404",
			"timeout-minutes": 30,
			permissions: { contents: "read" },
			env: { CARGO_INCREMENTAL: "0" },
			steps: [
				checkout,
				{
					name: "Install pinned Rust toolchain",
					run: command({
						file: "rustup",
						args: [
							"toolchain",
							"install",
							rustToolchain,
							"--profile",
							"minimal",
							"--no-self-update",
						],
					}),
				},
				{
					name: "Restore Rust cache",
					uses: "Swatinem/rust-cache@e18b497796c12c097a38f9edb9d0641fb99eee32",
					env: buildEnvironment,
					with: {
						"prefix-key": "bsmr-v1",
						"save-if": false,
						"shared-key": "engine",
					},
				},
				{
					name: "Build BSMR",
					env: buildEnvironment,
					run: command({ file: "cargo", args: ["build", "--locked", "--bin", "bsmr"] }),
				},
				{
					name: "Upload BSMR binary",
					uses: "actions/upload-artifact@043fb46d1a93c77aae656e7c1c64a875d1fc6a0a",
					with: {
						name: "bsmr-reapi-linux-x64",
						path: "target/debug/bsmr",
						"retention-days": 1,
					},
				},
			],
		}),
		nativelink: job({
			name: "REAPI / NativeLink",
			needs: "build",
			if: trustedCiRun,
			"runs-on": "ubuntu-24.04",
			"timeout-minutes": 15,
			permissions: { contents: "read" },
			steps: [
				checkout,
				setupNode,
				...downloadBsmr,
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
				{
					name: "Verify NativeLink remote execution and cache",
					run: command({
						file: "node",
						args: ["test/remote-execution/verify.ts", "nativelink", "target/debug/bsmr", nativelinkBinPath],
					}),
				},
				{
					name: "Verify credential helper headers",
					run: command({ file: "node", args: ["test/remote-execution/credential-helper.ts", "target/debug/bsmr"] }),
				},
			],
		}),
		buildbarn: job({
			name: "REAPI / Buildbarn",
			needs: "build",
			if: trustedCiRun,
			"runs-on": "ubuntu-24.04",
			"timeout-minutes": 15,
			permissions: { contents: "read" },
			steps: [
				checkout,
				setupNode,
				...downloadBsmr,
				{
					name: "Verify Buildbarn remote execution and cache",
					run: command({
						file: "node",
						args: ["test/remote-execution/verify.ts", "buildbarn", "target/debug/bsmr"],
					}),
				},
			],
		}),
		buildbuddy: job({
			name: "REAPI / BuildBuddy",
			needs: "build",
			if: trustedCiRun,
			"runs-on": "ubuntu-24.04",
			"timeout-minutes": 15,
			permissions: { contents: "read" },
			steps: [
				checkout,
				setupNode,
				...downloadBsmr,
				{
					name: "Download pinned BuildBuddy server",
					run: command({
						file: "curl",
						args: [
							"--proto", "=https", "--tlsv1.2", "--fail", "--location", "--silent", "--show-error",
							buildbuddyAppUrl, "--output", buildbuddyAppPath,
						],
					}),
				},
				uses(verifySha256Action, {
					name: "Verify BuildBuddy server",
					with: { path: buildbuddyAppPath, expected: buildbuddyAppSha256 },
				}),
				{
					name: "Download pinned BuildBuddy executor",
					run: command({
						file: "curl",
						args: [
							"--proto", "=https", "--tlsv1.2", "--fail", "--location", "--silent", "--show-error",
							buildbuddyExecUrl, "--output", buildbuddyExecPath,
						],
					}),
				},
				uses(verifySha256Action, {
					name: "Verify BuildBuddy executor",
					with: { path: buildbuddyExecPath, expected: buildbuddyExecSha256 },
				}),
				{
					name: "Make BuildBuddy binaries executable",
					run: command({ file: "chmod", args: ["500", buildbuddyAppPath, buildbuddyExecPath] }),
				},
				{
					name: "Verify BuildBuddy remote execution and cache",
					run: command({
						file: "node",
						args: [
							"test/remote-execution/verify.ts",
							"buildbuddy",
							"target/debug/bsmr",
							buildbuddyAppPath,
							buildbuddyExecPath,
						],
					}),
				},
			],
		}),
		engflow: job({
			name: "REAPI / EngFlow",
			needs: "build",
			if: trustedCiRun,
			"runs-on": "ubuntu-24.04",
			"timeout-minutes": 10,
			permissions: { contents: "read" },
			steps: [
				checkout,
				setupNode,
				...downloadBsmr,
				{
					name: "Verify EngFlow example parsing and platform resolution",
					run: command({
						file: "node",
						args: ["test/remote-execution/verify.ts", "engflow", "target/debug/bsmr"],
					}),
				},
			],
		}),
	},
});
