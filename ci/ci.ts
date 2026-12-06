//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Defines Bessemer's generated CI workflow.

import {
	GitHubJobResult, always, and, cancelled, command, eq, expr, format, github, job, needsOutput,
	needsResultIs, not, or, stepOutput, unsafeShell, uses, workflow,
	type GitHubJobResultValue,
} from "@dedalus-labs/hollywood";

import { rustAffectedAction } from "./affected.ts";
import { cliReferenceAction } from "./cli-reference.ts";
import { osvAuditAction } from "./osv-audit.ts";
import { verifySha256Action } from "./verify-sha256.ts";
import { typescriptCache } from "./typescript/cache.ts";
import { buildEnvironment, macRustPrelude, macRustSteps } from "./runner/build.ts";
import { setupUv } from "./uv.ts";
import ociTools from "../prelude/oci/tools.json" with { type: "json" };
import { ociCache } from "./oci/cache.ts";

const trustedCiRun = expr<boolean>(
	"github.repository == 'dedalus-labs/bsmr' && (github.event_name != 'pull_request' || github.event.pull_request.head.repo.full_name == github.repository)",
);
const saveRustCache = and(
	eq(github.eventName, "push"),
	eq(github.ref, "refs/heads/main"),
);
const osvScannerUrl =
	"https://github.com/google/osv-scanner/releases/download/v2.4.0/osv-scanner_linux_amd64";
const osvScannerSha256 =
	"15314940c10d26af9c6649f150b8a47c1262e8fc7e17b1d1029b0e479e8ed8a0";
const linuxPlatforms = [
	{
		architecture: "x64",
		testRunner: "blacksmith-16vcpu-ubuntu-2404",
		selfHostRunner: "blacksmith-8vcpu-ubuntu-2404",
	},
	{
		architecture: "arm64",
		testRunner: "blacksmith-16vcpu-ubuntu-2404-arm",
		selfHostRunner: "blacksmith-8vcpu-ubuntu-2404-arm",
	},
];
const firecrackerVersion = "1.16.1";
const firecrackerArchiveUrl = `https://github.com/firecracker-microvm/firecracker/releases/download/v${firecrackerVersion}/firecracker-v${firecrackerVersion}-x86_64.tgz`;
const firecrackerArchiveSha256 =
	"382a02a869e4d6d5cb14c40577f9545e8458021ea8b0b2d3fc10ec14d9c242e6";
const firecrackerKernelUrl =
	"https://s3.amazonaws.com/spec.ccfc.min/firecracker-ci/v1.15/x86_64/vmlinux-6.1.155";
const firecrackerKernelSha256 =
	"e20e46d0c36c55c0d1014eb20576171b3f3d922260d9f792017aeff53af3d4f2";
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
const setupGo = {
	name: "Set up Go",
	uses: "actions/setup-go@d8cbb8045d7f43706b9177cceb36c1f91a6644d5",
	with: { "go-version": "1.26.7", cache: false },
} as const;
const rustToolchain = "nightly-2026-04-11";
const installRust = {
	name: "Install pinned Rust toolchain",
	run: command({
		file: "rustup",
		args: [
			"toolchain",
			"install",
			rustToolchain,
			"--profile",
			"minimal",
			"--component",
			"clippy",
			"--component",
			"llvm-tools-preview",
			"--component",
			"rust-src",
			"--no-self-update",
		],
	}),
} as const;
const rustCache = (save: boolean | typeof saveRustCache, sharedKey = "rust") =>
	({
		name: "Restore Rust cache",
		uses: "Swatinem/rust-cache@e18b497796c12c097a38f9edb9d0641fb99eee32",
		with: {
			"prefix-key": "bsmr-v1",
			"save-if": save,
			"shared-key": sharedKey,
		},
	}) as const;
const rustEnvironment = {
	CARGO_INCREMENTAL: "0",
} as const;
const rustPermissions = {
	contents: "read",
} as const;
const rustLaneIds = [
	"rust_audit",
	"rust_quality",
	"rust_tests",
	"rust_self_host",
	"rust_sandbox",
	"rust_macos",
] as const;
const rustAffected = eq(needsOutput("affected", "rust"), "true");
const selfBuildAffected = eq(needsOutput("affected", "selfBuild"), "true");
const rustLanesHave = (result: GitHubJobResultValue) =>
	and(
		needsResultIs("rust_audit", result),
		needsResultIs("rust_quality", result),
		needsResultIs("rust_tests", result),
		needsResultIs("rust_self_host", result),
		needsResultIs("rust_sandbox", result),
	);
const rustResultsAccepted = and(
	needsResultIs("affected", GitHubJobResult.Success),
	or(
		rustLanesHave(GitHubJobResult.Success),
		rustLanesHave(GitHubJobResult.Skipped),
	),
	or(
		needsResultIs("rust_self_build", GitHubJobResult.Success),
		needsResultIs("rust_self_build", GitHubJobResult.Skipped),
	),
);
const runnerTemp = expr<string>("runner.temp");
const osvScannerPath = format("{0}/osv-scanner", runnerTemp);
const osvReportPath = format("{0}/osv.json", runnerTemp);
const imgPath = format("{0}/oci-img", runnerTemp);
const installOsvScanner = [
	{
		name: "Download pinned OSV Scanner",
		run: command({
			file: "curl",
			args: [
				"--proto",
				"=https",
				"--tlsv1.2",
				"--fail",
				"--location",
				"--silent",
				"--show-error",
				osvScannerUrl,
				"--output",
				osvScannerPath,
			],
		}),
	},
	uses(verifySha256Action, {
		name: "Verify OSV Scanner",
		with: { path: osvScannerPath, expected: osvScannerSha256 },
	}),
	{
		name: "Make OSV Scanner executable",
		run: command({ file: "chmod", args: ["500", osvScannerPath] }),
	},
] as const;
const installImg = [
	{
		name: "Download pinned OCI encoder",
		run: command({ file: "curl", args: [
			"--proto", "=https", "--tlsv1.2", "--fail", "--location", "--silent", "--show-error",
			ociTools.img.assets["linux-amd64"].url, "--output", imgPath,
		] }),
	},
	uses(verifySha256Action, {
		name: "Verify OCI encoder",
		with: { path: imgPath, expected: ociTools.img.assets["linux-amd64"].sha256 },
	}),
	{
		name: "Make OCI encoder executable",
		run: command({ file: "chmod", args: ["500", imgPath] }),
	},
] as const;

/**
 * Build the BSMR engine with Cargo and install its Cargo planner beside it.
 *
 * @param save - Whether the job writes the engine and planner caches.
 * @returns Steps that leave `target/debug/bsmr` and `target/debug/bsmr-cargo` ready.
 */
const buildEngine = (save: boolean | typeof saveRustCache) =>
	[
		checkout,
		installRust,
		{ ...rustCache(save, "engine"), env: buildEnvironment },
		{
			name: "Build BSMR",
			env: buildEnvironment,
			run: command({ file: "cargo", args: ["build", "--locked", "--bin", "bsmr"] }),
		},
		{
			name: "Install Cargo planner compiler",
			run: command({ file: "rustup", args: ["toolchain", "install", "1.98.0", "--profile", "minimal", "--component", "llvm-tools-preview", "--no-self-update"] }),
		},
		{
			name: "Restore Cargo planner cache",
			uses: "Swatinem/rust-cache@e18b497796c12c097a38f9edb9d0641fb99eee32",
			env: { RUSTUP_TOOLCHAIN: "1.98.0" },
			with: {
				"prefix-key": "bsmr-v1",
				"shared-key": "planner",
				workspaces: "tools/cargo -> target",
				"save-if": save,
			},
		},
		{
			name: "Build Cargo planner",
			run: command({ file: "rustup", args: ["run", "1.98.0", "cargo", "build", "--locked", "--manifest-path", "tools/cargo/Cargo.toml", "--target-dir", "tools/cargo/target", "-j", "2"] }),
		},
		{
			name: "Install Cargo planner",
			run: command({ file: "cp", args: ["tools/cargo/target/debug/bsmr-cargo", "target/debug/bsmr-cargo"] }),
		},
	] as const;

export const ci = workflow({
	name: "CI",
	on: {
		push: { branches: ["main"] },
		pull_request: { types: ["opened", "synchronize", "reopened", "ready_for_review"] },
		merge_group: { types: ["checks_requested"] },
		workflow_dispatch: {},
	},
	permissions: {},
	concurrency: {
		group: format("{0}-{1}", github.workflow, github.ref),
		// Only a completed push run on main saves Rust caches, so only pull requests cancel.
		"cancel-in-progress": eq(github.eventName, "pull_request"),
	},
	env: {
		FORCE_JAVASCRIPT_ACTIONS_TO_NODE24: true,
	},
	jobs: {
		affected: job({
			name: "Affected paths",
			if: trustedCiRun,
			"runs-on": "ubuntu-24.04",
			"timeout-minutes": 5,
			permissions: rustPermissions,
			outputs: {
				rust: stepOutput<string>("check", "rust"),
				selfBuild: stepOutput<string>("check", "self-build"),
			},
			steps: [
				{
					...checkout,
					with: {
						...checkout.with,
						"fetch-depth": 0,
						"sparse-checkout": ".github/actions/ci/rust-affected",
					},
				},
				uses(rustAffectedAction, {
					id: "check",
					with: {
						eventName: github.eventName,
						baseSha: expr<string>("github.event.pull_request.base.sha"),
						mergeGroupBaseSha: expr<string>("github.event.merge_group.base_sha"),
						beforeSha: expr<string>("github.event.before"),
						headSha: expr<string>("github.event.pull_request.head.sha || github.sha"),
					},
				}),
			],
		}),
		dependencies: job({
			name: "Dependency review",
			if: and(trustedCiRun, eq(github.eventName, "pull_request")),
			"runs-on": "ubuntu-24.04",
			"timeout-minutes": 10,
			permissions: { contents: "read" },
			steps: [
				{
					name: "Checkout",
					uses: "actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1",
					with: { "persist-credentials": false },
				},
				{
					name: "Review dependencies",
					uses: "actions/dependency-review-action@a1d282b36b6f3519aa1f3fc636f609c47dddb294",
					with: { "fail-on-severity": "high" },
				},
			],
		}),
		workflows: job({
			name: "Generated workflows",
			if: trustedCiRun,
			"runs-on": "ubuntu-24.04",
			"timeout-minutes": 10,
			permissions: { contents: "read" },
			env: { RUSTUP_TOOLCHAIN: rustToolchain, RUSTUP_AUTO_INSTALL: "0" },
			steps: [
				{
					...checkout,
					with: { ...checkout.with, "fetch-depth": 0 },
				},
				{
					name: "Install Cargo metadata toolchain",
					run: command({
						file: "rustup",
						args: ["toolchain", "install", rustToolchain, "--profile", "minimal", "--no-self-update"],
					}),
				},
				setupNode,
				{
					name: "Set up pnpm",
					run: command({ file: "npm", args: ["install", "--global", "pnpm@10.30.3"] }),
				},
				{
					name: "Install dependencies",
					run: command({
						file: "pnpm",
						args: ["install", "--frozen-lockfile", "--ignore-scripts"],
					}),
				},
				{
					name: "Audit dependencies",
					run: command({ file: "pnpm", args: ["audit", "--audit-level", "high"] }),
				},
				...installImg,
				{
					name: "Check workflow source",
					env: { BSMR_OCI_IMG: imgPath },
					run: command({ file: "pnpm", args: ["run", "ci", "check"] }),
				},
			],
		}),
		rust_audit: job({
			name: "Rust / Dependencies",
			needs: "affected",
			if: and(trustedCiRun, rustAffected),
			"runs-on": "ubuntu-24.04",
			"timeout-minutes": 10,
			permissions: rustPermissions,
			steps: [
				checkout,
				...installOsvScanner,
				uses(osvAuditAction, {
					name: "Audit Rust dependencies",
					with: { scanner: osvScannerPath, report: osvReportPath },
				}),
			],
		}),
		rust_quality: job({
			name: "Rust / Quality",
			needs: "affected",
			if: and(trustedCiRun, rustAffected),
			"runs-on": "blacksmith-8vcpu-ubuntu-2404",
			"timeout-minutes": 30,
			permissions: rustPermissions,
			env: rustEnvironment,
			steps: [
				checkout,
				installRust,
				rustCache(false),
				{
					name: "Lint Rust",
					run: command({ file: "python3", args: ["test.py", "--ci", "--git", "--lint-rust-only"] }),
				},
				{
					name: "Check Rust documentation",
					run: command({ file: "python3", args: ["test.py", "--ci", "--git", "--rustdoc-only"] }),
				},
			],
		}),
		rust_tests: job({
			name: format("Rust / Tests / {0}", expr<string>("matrix.architecture")),
			needs: "affected",
			if: and(trustedCiRun, rustAffected),
			"runs-on": expr<string>("matrix.testRunner"),
			strategy: { "fail-fast": false, matrix: { include: linuxPlatforms } },
			"timeout-minutes": 30,
			permissions: rustPermissions,
			env: rustEnvironment,
			steps: [
				checkout,
				installRust,
				rustCache(saveRustCache),
				{
					name: "Run Rust tests",
					run: command({ file: "python3", args: ["test.py", "--ci", "--git", "--test-only"] }),
				},
			],
		}),
		rust_self_host: job({
			name: format("Rust / Self-host / {0}", expr<string>("matrix.architecture")),
			needs: "affected",
			if: and(trustedCiRun, rustAffected),
			"runs-on": expr<string>("matrix.selfHostRunner"),
			strategy: { "fail-fast": false, matrix: { include: linuxPlatforms } },
			"timeout-minutes": 30,
			permissions: rustPermissions,
			env: rustEnvironment,
			steps: [
				...buildEngine(saveRustCache),
				setupUv,
				{
					name: "Verify materializer behavior",
					env: { BSMR_BINARY: "target/debug/bsmr" },
					run: command({ file: "uv", args: ["run", "--python", "3.12", "--with", "pytest==9.0.2", "pytest", "-q", "test/materializer/test_presence.py", "test/materializer/test_copy.py"] }),
				},
				{
					name: "Verify shared user stores",
					env: { BSMR_BINARY: "target/debug/bsmr" },
					run: command({ file: "uvx", args: ["pytest@9.0.2", "-q", "test/stores/test_user.py"] }),
				},
				{
					name: "Verify persistent worker logs",
					env: { BSMR_BINARY: "target/debug/bsmr" },
					run: command({ file: "uv", args: ["run", "--python", "3.12", "--with", "pytest==9.0.2", "--with", "grpcio==1.76.0", "--with", "grpcio-tools==1.76.0", "pytest", "-q", "test/stores/test_workers.py"] }),
				},
				{
					name: "Verify Cargo user store",
					env: { BSMR_BINARY: "target/debug/bsmr" },
					run: command({ file: "uvx", args: ["pytest@9.0.2", "-q", "test/stores/test_cargo.py"] }),
				},
				{
					name: "Verify clean checkout outputs",
					env: { BSMR_BINARY: "target/debug/bsmr" },
					run: command({ file: "uvx", args: ["pytest@9.0.2", "-q", "test/output/test_clean_checkout.py"] }),
				},
				setupGo,
				{
					name: "Verify first-run init builds",
					run: command({ file: "python3", args: ["test/init/first_run.py", "target/debug/bsmr"] }),
				},
				setupNode,
				setupUv,
				{
					name: "Verify native architecture",
					run: command({ file: "node", args: ["-e", "require('node:assert/strict').equal(process.arch, process.argv[1])", expr<string>("matrix.architecture")] }),
				},
				{
					name: "Verify native Rust graph",
					run: command({ file: "node", args: ["test/native-rust-build.ts", "target/debug/bsmr"] }),
				},
				{
					name: "Install stable Rust test toolchain",
					run: command({ file: "rustup", args: ["toolchain", "install", "1.97.1", "1.100.1", "--profile", "minimal", "--no-self-update"] }),
				},
				{
					name: "Verify stable Rust feature gates",
					run: command({ file: "node", args: ["test/rust/stable.ts", "target/debug/bsmr"] }),
				},
				{
					name: "Verify system Rust compile cache",
					run: command({ file: "python3", args: ["test/rust/system.py", "target/debug/bsmr", "1.98.0", "1.97.1"] }),
				},
				{
					name: "Verify Rust tool contracts",
					run: command({ file: "node", args: ["test/rust/tools.ts"] }),
				},
				{
					name: "Verify compiler archive metadata",
					run: command({ file: "python3", args: ["test/rust/catalog.py", "target/debug/bsmr"] }),
				},
				{
					name: "Verify literal Rust inputs",
					run: command({ file: "node", args: ["test/rust/literals.ts", "target/debug/bsmr"] }),
				},
				{
					name: "Verify configured Cargo builds",
					run: command({ file: "node", args: ["test/rust/configured.ts", "target/debug/bsmr"] }),
				},
				{
					name: "Verify Cargo build selections",
					run: command({ file: "node", args: ["test/rust/selection.ts", "target/debug/bsmr"] }),
				},
				{
					name: "Verify joint Cargo selections",
					run: command({ file: "python3", args: ["test/rust/roots.py", "target/debug/bsmr"] }),
				},
				{
					name: "Verify Rust link-time optimization",
					run: command({ file: "node", args: ["test/rust/lto.ts", "target/debug/bsmr"] }),
				},
				{
					name: "Verify Rust library formats",
					run: command({ file: "node", args: ["test/rust/libraries.ts", "target/debug/bsmr"] }),
				},
				{
					name: "Verify Cargo integration tests",
					run: command({ file: "python3", args: ["test/rust/tests.py", "target/debug/bsmr"] }),
				},
				{
					name: "Verify stale daemon records",
					run: command({ file: "python3", args: ["test/daemon/stale.py", "target/debug/bsmr"] }),
				},
				{
					name: "Verify daemon exits on replaced executable",
					run: command({ file: "python3", args: ["test/daemon/replaced_executable.py", "target/debug/bsmr"] }),
				},
				{
					name: "Verify file watcher overflow",
					run: command({ file: "python3", args: ["test/watcher/overflow.py", "target/debug/bsmr"] }),
				},
				{
					name: "Verify DependencySet lockfiles",
					run: command({ file: "python3", args: ["test/deps/dependency_set.py", "target/debug/bsmr"] }),
				},
				{
					name: "Verify output root queries",
					env: { BSMR_BINARY: "target/debug/bsmr" },
					run: command({ file: "uvx", args: ["pytest@9.0.2", "-q", "test/output/test_root.py"] }),
				},
				{
					name: "Verify build report output paths",
					env: { BSMR_BINARY: "target/debug/bsmr" },
					run: command({ file: "uvx", args: ["pytest@9.0.2", "-q", "test/output/test_build_report.py"] }),
				},
				{
					name: "Verify external Rust dependencies",
					run: command({ file: "node", args: ["test/rust/dependencies.ts", "target/debug/bsmr", "1.100.1"] }),
				},
				{
					name: "Verify pinned Git sources",
					run: command({ file: "python3", args: ["-B", "-m", "unittest", "discover", "-s", "prelude/git/tools/tests", "-p", "*_test.py"] }),
				},
				uses(typescriptCache, { with: { binary: "target/debug/bsmr" } }),
				{
					name: "Verify exact Go toolchain pins",
					env: { BSMR_BINARY: "target/debug/bsmr" },
					run: command({ file: "uvx", args: ["pytest@9.0.2", "-q", "test/go/pin.py"] }),
				},
				{
					name: "Verify native Go build",
					run: command({ file: "node", args: ["test/native-go-build.ts", "target/debug/bsmr"] }),
				},
				{
					name: "Verify pinned protobuf tools",
					run: command({ file: "node", args: ["test/protobuf/toolchain.ts", "target/debug/bsmr"] }),
				},
				{
					name: "Verify protobuf libraries",
					run: command({ file: "node", args: ["test/protobuf/library.ts", "target/debug/bsmr"] }),
				},
				{
					name: "Verify generated Go and Connect-Go code",
					run: command({ file: "node", args: ["test/protobuf/go.ts", "target/debug/bsmr"] }),
				},
				{
					name: "Verify generated TypeScript code",
					run: command({ file: "node", args: ["test/protobuf/es.ts", "target/debug/bsmr"] }),
				},
				{
					name: "Verify native protobuf import",
					run: command({ file: "node", args: ["test/protobuf/native.ts", "target/debug/bsmr"] }),
				},
				{
					name: "Verify the Connect OpenAPI generator",
					run: command({ file: "node", args: ["test/protobuf/openapi.ts", "target/debug/bsmr"] }),
				},
				{
					name: "Verify Buf Schema Registry dependencies",
					run: command({ file: "node", args: ["test/protobuf/registry.ts", "target/debug/bsmr"] }),
				},
				{
					name: "Verify generated TypeScript in a pnpm package",
					run: command({ file: "node", args: ["test/protobuf/web.ts", "target/debug/bsmr"] }),
				},
				{
					name: "Verify generated Go in a Go module",
					run: command({ file: "node", args: ["test/protobuf/go-module.ts", "target/debug/bsmr"] }),
				},
				{
					name: "Verify committed Go code beside an unbuildable protobuf workspace",
					run: command({ file: "node", args: ["test/protobuf/committed.ts", "target/debug/bsmr"] }),
				},
				{
					name: "Verify generated Go across modules",
					run: command({ file: "node", args: ["test/protobuf/go-modules.ts", "target/debug/bsmr"] }),
				},
				{
					name: "Verify protobuf lint and breaking checks",
					run: command({ file: "node", args: ["test/protobuf/checks.ts", "target/debug/bsmr"] }),
				},
				{
					name: "Verify the Connect microservices example",
					run: command({ file: "node", args: ["test/protobuf/example.ts", "target/debug/bsmr"] }),
				},
				...installImg.map((step) => ({ ...step, if: eq(expr<string>("matrix.architecture"), "x64") })),
				uses(ociCache, {
					if: eq(expr<string>("matrix.architecture"), "x64"),
					with: { binary: "target/debug/bsmr", img: imgPath, platform: "linux/amd64" },
				}),
				{
					name: "Check Starlark",
					run: command({
						file: "python3",
						args: ["test.py", "--ci", "--git", "--bsmr=target/debug/bsmr", "--lint-starlark-only"],
					}),
				},
				{
					name: "Validate application graph",
					run: command({
						file: "target/debug/bsmr",
						args: ["--isolation-dir=ci", "query", "deps(//app/...)"],
					}),
				},
				{
					name: "Validate build-support graph",
					run: command({
						file: "target/debug/bsmr",
						args: ["--isolation-dir=ci", "targets", "bsmr_build//..."],
					}),
				},
				uses(cliReferenceAction, {
					name: "Check CLI reference",
					with: { bsmr: "target/debug/bsmr", expected: "docs/reference/cli.md" },
				}),
			],
		}),
		rust_self_build: job({
			name: "Rust / Self-build",
			needs: "affected",
			if: and(trustedCiRun, selfBuildAffected),
			"runs-on": expr<string>("matrix.selfHostRunner"),
			strategy: { matrix: { include: linuxPlatforms.filter(({ architecture }) => architecture === "x64") } },
			"timeout-minutes": 60,
			permissions: rustPermissions,
			env: rustEnvironment,
			steps: [
				...buildEngine(false),
				setupNode,
				{
					name: "Build BSMR with BSMR",
					run: command({
						file: "target/debug/bsmr",
						args: ["--isolation-dir=ci", "build", "//:bsmr"],
					}),
				},
			],
		}),
		rust_sandbox: job({
			name: "Rust / Firecracker sandbox",
			needs: "affected",
			if: and(trustedCiRun, rustAffected),
			"runs-on": "ubuntu-24.04",
			"timeout-minutes": 20,
			permissions: rustPermissions,
			env: rustEnvironment,
			steps: [
				checkout,
				installRust,
				rustCache(false),
				{
					name: "Initialize nested KVM",
					run: unsafeShell([
						'if ! test -c /dev/kvm; then sudo modprobe kvm; if grep -qw vmx /proc/cpuinfo; then sudo modprobe kvm_intel; elif grep -qw svm /proc/cpuinfo; then sudo modprobe kvm_amd; else echo "x86_64 CPU exposes neither VMX nor SVM" >&2; exit 1; fi; fi',
						'sudo setfacl -m "u:$(id -un):rw" /dev/kvm',
						"test -c /dev/kvm",
						"test -r /dev/kvm",
						"test -w /dev/kvm",
					].join("\n")),
				},
				{
					name: "Build sandbox components",
					run: unsafeShell([
						"rustup target add x86_64-unknown-linux-musl",
						"cargo build --locked -p bsmr_sandbox --bin bsmr-sandboxd --bin bsmr-sandbox-bundle",
						"cargo build --locked -p bsmr_sandbox --bin bsmr-sandbox-guest --target x86_64-unknown-linux-musl",
						'rustc --target x86_64-unknown-linux-musl test/fixtures/sandbox_probe.rs -o "$RUNNER_TEMP/sandbox-probe"',
					].join("\n")),
				},
				{
					name: "Assemble pinned execution bundle",
					run: unsafeShell([
						'mkdir -p "$RUNNER_TEMP/firecracker-release" "$RUNNER_TEMP/firecracker-bundle" "$RUNNER_TEMP/firecracker-rootfs/dev" "$RUNNER_TEMP/firecracker-rootfs/proc" "$RUNNER_TEMP/firecracker-rootfs/sbin" "$RUNNER_TEMP/firecracker-rootfs/workspace"',
						`curl --proto '=https' --tlsv1.2 --fail --location --silent --show-error ${firecrackerArchiveUrl} --output "$RUNNER_TEMP/firecracker.tgz"`,
						`echo "${firecrackerArchiveSha256}  $RUNNER_TEMP/firecracker.tgz" | sha256sum --check`,
						'tar -xzf "$RUNNER_TEMP/firecracker.tgz" -C "$RUNNER_TEMP/firecracker-release"',
						`install -m 0555 "$RUNNER_TEMP/firecracker-release/release-v${firecrackerVersion}-x86_64/firecracker-v${firecrackerVersion}-x86_64" "$RUNNER_TEMP/firecracker-bundle/firecracker"`,
						`install -m 0555 "$RUNNER_TEMP/firecracker-release/release-v${firecrackerVersion}-x86_64/jailer-v${firecrackerVersion}-x86_64" "$RUNNER_TEMP/firecracker-bundle/jailer"`,
						`curl --proto '=https' --tlsv1.2 --fail --location --silent --show-error ${firecrackerKernelUrl} --output "$RUNNER_TEMP/firecracker-bundle/kernel"`,
						`echo "${firecrackerKernelSha256}  $RUNNER_TEMP/firecracker-bundle/kernel" | sha256sum --check`,
						'install -m 0555 target/x86_64-unknown-linux-musl/debug/bsmr-sandbox-guest "$RUNNER_TEMP/firecracker-rootfs/sbin/bsmr-sandbox-guest"',
						'truncate --size 64M "$RUNNER_TEMP/firecracker-bundle/rootfs"',
						'mkfs.ext4 -q -F -d "$RUNNER_TEMP/firecracker-rootfs" "$RUNNER_TEMP/firecracker-bundle/rootfs"',
						`target/debug/bsmr-sandbox-bundle --directory "$RUNNER_TEMP/firecracker-bundle" --firecracker-version ${firecrackerVersion} --architecture x86_64`,
						'sudo install -d -o root -g root -m 0755 /usr/local/share/bsmr/firecracker /usr/local/libexec',
						'sudo install -o root -g root -m 0444 "$RUNNER_TEMP/firecracker-bundle/manifest.json" "$RUNNER_TEMP/firecracker-bundle/kernel" "$RUNNER_TEMP/firecracker-bundle/rootfs" /usr/local/share/bsmr/firecracker/',
						'sudo install -o root -g root -m 0555 "$RUNNER_TEMP/firecracker-bundle/firecracker" "$RUNNER_TEMP/firecracker-bundle/jailer" /usr/local/share/bsmr/firecracker/',
						"sudo install -o root -g root -m 0555 target/debug/bsmr-sandboxd /usr/local/libexec/bsmr-sandboxd",
					].join("\n")),
				},
				{
					name: "Create host sentinel",
					id: "host_sentinel",
					run: unsafeShell([
						"! getent passwd 61000",
						"! getent group 61000",
						"sudo install -o root -g root -m 0400 /dev/null /bsmr-host-sentinel",
						'echo "created=true" >> "$GITHUB_OUTPUT"',
					].join("\n")),
				},
				{
					name: "Start isolated launcher",
					id: "sandbox_launcher",
					run: unsafeShell([
						'sudo systemd-run --unit=bsmr-sandboxd --property=KillMode=control-group -- /usr/local/libexec/bsmr-sandboxd --bundle /usr/local/share/bsmr/firecracker/manifest.json --socket /run/bsmr/sandboxd.sock --jail-root /var/lib/bsmr/jailer --uid-base 61000 --gid-base 61000 --socket-gid "$(id -g)" --max-vms 4',
						'echo "started=true" >> "$GITHUB_OUTPUT"',
					].join("\n")),
				},
				{
					name: "Run real-microVM conformance corpus",
					env: {
						BSMR_SANDBOX_BUNDLE: "/usr/local/share/bsmr/firecracker/manifest.json",
						BSMR_SANDBOX_PROBE: format("{0}/sandbox-probe", runnerTemp),
						BSMR_SANDBOX_SOCKET: "/run/bsmr/sandboxd.sock",
					},
					run: command({
						file: "cargo",
						args: [
							"test",
							"--locked",
							"-p",
							"bsmr_sandbox",
							"--test",
							"firecracker",
							"firecracker_conformance",
							"--",
							"--ignored",
							"--exact",
							"--nocapture",
						],
					}),
				},
				{
					name: "Stop isolated launcher",
					if: and(always(), eq(stepOutput("sandbox_launcher", "started"), "true")),
					run: command({
						file: "sudo",
						args: ["systemctl", "stop", "bsmr-sandboxd.service"],
					}),
				},
				{
					name: "Verify complete sandbox cleanup",
					if: and(always(), eq(stepOutput("sandbox_launcher", "started"), "true")),
					run: unsafeShell([
						"sudo journalctl --unit=bsmr-sandboxd.service --no-pager",
						'test -z "$(sudo find /var/lib/bsmr/jailer -mindepth 2 -print -quit)"',
						'if test -d /sys/fs/cgroup/bsmr; then test -z "$(sudo find /sys/fs/cgroup/bsmr -mindepth 1 -type d -print -quit)"; fi',
					].join("\n")),
				},
				{
					name: "Remove host sentinel",
					if: and(always(), eq(stepOutput("host_sentinel", "created"), "true")),
					run: command({ file: "sudo", args: ["unlink", "/bsmr-host-sentinel"] }),
				},
			],
		}),
		rust_macos: job({
			name: "Rust / macOS",
			needs: "affected",
			if: and(trustedCiRun, rustAffected),
			// An ephemeral hosted VM, never the self-hosted Mac fleet: pull requests run here.
			"runs-on": "blacksmith-12vcpu-macos-15",
			"timeout-minutes": 60,
			permissions: rustPermissions,
			steps: [checkout, ...macRustPrelude, ...macRustSteps(expr<boolean>("false"))],
		}),
		golden_path: job({
			name: "Golden path",
			if: trustedCiRun,
			"runs-on": linuxPlatforms[0]!.selfHostRunner,
			"timeout-minutes": 20,
			permissions: rustPermissions,
			env: rustEnvironment,
			steps: [
				...buildEngine(false),
				setupNode,
				{
					name: "Run golden path verification",
					run: command({ file: "node", args: ["test/golden/run.ts", "target/debug/bsmr"] }),
				},
			],
		}),
		rust: job({
			name: "Rust",
			if: and(not(cancelled()), trustedCiRun),
			needs: ["affected", ...rustLaneIds, "rust_self_build"],
			"runs-on": "ubuntu-24.04",
			"timeout-minutes": 5,
			permissions: {},
			steps: [
				{
					name: "Accept complete Rust CI",
					if: rustResultsAccepted,
					run: command({ file: "true", args: [] }),
				},
				{
					name: "Reject incomplete Rust CI",
					if: not(rustResultsAccepted),
					run: command({ file: "false", args: [] }),
				},
			],
		}),
	},
});
