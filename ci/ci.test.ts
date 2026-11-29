//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Verifies the generated CI workflow contract.

import assert from "node:assert/strict";
import { globSync, readFileSync } from "node:fs";
import test from "node:test";

import { command, generateActionMetadata, runAction, type ScriptExec } from "@dedalus-labs/hollywood";

import { affectedForEvent, pullRequestFiles, rustAffected, rustAffectedAction, selfBuildAffected } from "./affected.ts";
import { ci } from "./ci.ts";
import { docs } from "./docs.ts";
import { typescriptCache } from "./typescript/cache.ts";
import ociTools from "../prelude/oci/tools.json" with { type: "json" };
import { ociCache } from "./oci/cache.ts";
import { releaseVersion } from "./release-version.ts";

const jobs = ci.jobs;

test("OCI qualification verifies its shared encoder pin before running mandatory image tests", () => {
	const steps = jobs.workflows.steps;
	const download = steps.findIndex((step) => step.name === "Download pinned OCI encoder");
	const verify = steps.findIndex((step) => step.name === "Verify OCI encoder");
	const execute = steps.findIndex((step) => step.name === "Check workflow source");
	assert.ok(download >= 0 && download < verify && verify < execute);
	const verification = steps[verify];
	assert.ok(verification && "uses" in verification);
	assert.deepEqual(verification.with, {
		path: "${{ format('{0}/oci-img', runner.temp) }}",
		expected: ociTools.img.assets["linux-amd64"].sha256,
	});
	const execution = steps[execute];
	assert.ok(execution && "env" in execution);
	assert.deepEqual(execution.env, { BSMR_OCI_IMG: "${{ format('{0}/oci-img', runner.temp) }}" });
	assert.match(ociTools.img.assets["linux-amd64"].url, /\/v0\.3\.22\/img_linux_amd64$/);
	assert.match(ociTools.img.assets["linux-amd64"].sha256, /^[0-9a-f]{64}$/);
});

test("native OCI cache qualification consumes the existing source-built Linux amd64 engine", async () => {
	const step = jobs.rust_self_host.steps.find((candidate) => "uses" in candidate && candidate.uses === "./.github/actions/oci/cache");
	assert.ok(step && "uses" in step && "if" in step);
	assert.equal(step.if, "${{ matrix.architecture == 'x64' }}");
	assert.deepEqual(step.with, { binary: "target/debug/bsmr", img: "${{ format('{0}/oci-img', runner.temp) }}", platform: "linux/amd64" });
	const download = jobs.rust_self_host.steps.find((candidate) => candidate.name === "Download pinned OCI encoder");
	assert.ok(download && "if" in download);
	assert.equal(download.if, step.if);
	const failure = new Error("OCI qualification failed");
	await assert.rejects(runAction(ociCache, {
		with: { binary: "test path/bsmr", img: "test path/img", platform: "linux/amd64" },
		exec: async (file, args) => {
			assert.equal(file, "node");
			assert.deepEqual(args, ["test/oci/cache.ts", "test path/bsmr", "test path/img", "prelude", "prelude/oci/operations.mjs",
				"--platform", "linux/amd64", "--engine-version", releaseVersion(process.cwd()), "--bundled-prelude"]);
			throw failure;
		},
		fs: { readText: async () => assert.fail("action delegates to the real fixture") },
		runner: { uidGid: "1000:1000" },
	}), failure);
});

test("TypeScript cache uses its nested action route and propagates failures", async () => {
	const step = jobs.rust_self_host?.steps.find(
		(step) => "uses" in step && step.uses === "./.github/actions/typescript/cache",
	);
	assert.ok(step && "uses" in step);
	assert.deepEqual(step.with, { binary: "target/debug/bsmr" });
	const failure = new Error("cache verification failed");
	await assert.rejects(runAction(typescriptCache, {
		with: { binary: "test path/bsmr" },
		exec: async (file, args) => {
			assert.equal(file, "node");
			assert.deepEqual(args, ["test/typescript/cache.ts", "test path/bsmr"]);
			throw failure;
		},
		fs: { readText: async () => assert.fail("action must delegate to the fixture") },
		runner: { uidGid: "1000:1000" },
	}), failure);
});
test("native qualification runs the output root CLI tests against the built engine", () => {
	const steps = jobs.rust_self_host.steps;
	const build = steps.findIndex((step) => step.name === "Build BSMR");
	const verify = steps.findIndex((step) => step.name === "Verify output root queries");
	assert.ok(build >= 0 && verify > build);
	const step = steps[verify];
	assert.ok(step && "run" in step && "env" in step);
	assert.deepEqual(step.env, { BSMR_BINARY: "target/debug/bsmr" });
	assert.deepEqual(step.run, command({ file: "pipx", args: ["run", "--spec", "pytest==9.0.2", "pytest", "-q", "test/output/test_root.py"] }));
	assert.equal(rustAffected(["test/output/test_root.py"]), true);
});
const rustLanes = [
	"rust_audit",
	"rust_quality",
	"rust_tests",
	"rust_self_host",
	"rust_sandbox",
] as const;
const trustedCiRun =
	"github.repository == 'dedalus-labs/bsmr' && (github.event_name != 'pull_request' || github.event.pull_request.head.repo.full_name == github.repository)";

function unsafeScript(name: string): string {
	const step = jobs.rust_sandbox?.steps.find((candidate) => candidate.name === name);
	assert.ok(step !== undefined && "run" in step);
	assert.equal(step.run.kind, "unsafe-shell");
	return step.run.kind === "unsafe-shell" ? step.run.script : "";
}

test("only pull requests cancel an in-progress run, so main runs save Rust caches", () => {
	assert.deepEqual(ci.concurrency, {
		group: "${{ format('{0}-{1}', github.workflow, github.ref) }}",
		"cancel-in-progress": "${{ github.event_name == 'pull_request' }}",
	});
});

test("Rust aggregates completed runs without surviving workflow cancellation", () => {
	assert.equal(jobs.rust?.name, "Rust");
	assert.equal(jobs.rust?.["runs-on"], "ubuntu-24.04");
	assert.equal(jobs.rust?.if, `\${{ !cancelled() && ${trustedCiRun} }}`);
	assert.deepEqual(jobs.rust?.needs, ["affected", ...rustLanes, "rust_self_build"]);
	const steps = jobs.rust?.steps ?? [];
	assert.deepEqual(steps.map((step) => ("run" in step ? step.run : null)), [
		command({ file: "true", args: [] }),
		command({ file: "false", args: [] }),
	]);
	assert.match(steps[1]?.if ?? "", /!\(needs\.affected\.result == 'success'/);
	assert.match(steps[0]?.if ?? "", /\(needs\.rust_self_build\.result == 'success' \|\| needs\.rust_self_build\.result == 'skipped'\)/);
});

test("Rust lanes run only for trusted affected changes", () => {
	assert.equal(jobs.affected?.["runs-on"], "ubuntu-24.04");
	assert.equal(jobs.affected?.if, `\${{ ${trustedCiRun} }}`);
	assert.equal(jobs.affected?.outputs?.rust, "${{ steps.check.outputs.rust }}");
	const checkout = jobs.affected?.steps[0];
	assert.ok(checkout !== undefined && "with" in checkout);
	assert.deepEqual(checkout.with, {
		"persist-credentials": false,
		"fetch-depth": 0,
		"sparse-checkout": ".github/actions/ci/rust-affected",
	});
	const check = jobs.affected?.steps.at(-1);
	assert.ok(check !== undefined && "uses" in check);
	assert.equal(check.uses, "./.github/actions/ci/rust-affected");
	assert.equal(check.with?.["merge-group-base-sha"], "${{ github.event.merge_group.base_sha }}");
	assert.equal(check.with?.["before-sha"], "${{ github.event.before }}");
	assert.equal(check.with?.["head-sha"], "${{ github.event.pull_request.head.sha || github.sha }}");
	for (const id of rustLanes) {
		assert.equal(jobs[id]?.needs, "affected");
		assert.equal(
			jobs[id]?.if,
			`\${{ ${trustedCiRun} && needs.affected.outputs.rust == 'true' }}`,
		);
	}
});

test("Rust affected paths fail closed", () => {
	assert.equal(rustAffected([".github/dependabot.yml"]), false);
	assert.equal(rustAffected(["docs/users/getting_started.md"]), false);
	assert.equal(rustAffected(["README.md", ".github/CODEOWNERS"]), false);
	assert.equal(rustAffected(["docs/users/getting_started.md", "mkdocs.yml"]), false);
	assert.equal(rustAffected([".agents/skills/release/SKILL.md"]), false);
	assert.equal(rustAffected(["docs/mkdocs.yml", "app/.agents/notes.md"]), true);
	assert.equal(rustAffected(["Cargo.lock"]), true);
	assert.equal(rustAffected(["app/bsmr/src/main.rs"]), true);
	assert.equal(rustAffected(["app/bsmr_core/src/pattern/target_pattern.md"]), true);
	assert.equal(rustAffected(["prelude/rust/rust_binary.bzl"]), true);
	assert.equal(rustAffected(["ci/ci.ts"]), true);
	assert.equal(rustAffected(["test/materializer/test_presence.py"]), true);
	assert.equal(rustAffected(["test/watcher/overflow.py"]), true);
	assert.equal(rustAffected(["test/stores/test_user.py"]), true);
	assert.equal(rustAffected(["test/stores/test_cargo.py"]), true);
	assert.equal(rustAffected(["test/stores/test_workers.py"]), true);
	assert.equal(rustAffected(["test/output/test_clean_checkout.py"]), true);
	assert.equal(rustAffected(["test/go/pin.py"]), true);
	assert.equal(rustAffected([]), true);
});

test("Self-build paths select the build inputs only the self-build checks", () => {
	assert.equal(selfBuildAffected(["docs/users/getting_started.md", "README.md"]), false);
	assert.equal(selfBuildAffected(["app/bsmr/src/main.rs", "app/bsmr_build_api/src/lib.rs"]), false);
	assert.equal(selfBuildAffected(["ci/ci.ts", "test/native-rust-build.ts"]), false);
	assert.equal(selfBuildAffected(["Cargo.lock"]), true);
	assert.equal(selfBuildAffected(["app/bsmr_build_api/BUILD.bsmr"]), true);
	assert.equal(selfBuildAffected(["prelude/rust/rust_binary.bzl"]), true);
	assert.equal(selfBuildAffected(["ci/rust-build-dependencies.ts"]), true);
	assert.equal(selfBuildAffected([".github/workflows/ci.yml"]), true);
	assert.equal(selfBuildAffected(["ci/affected.ts"]), true);
	assert.equal(selfBuildAffected([]), true);
});

test("Pull requests and merge groups run the self-build only for build-input changes", async () => {
	const changes = (file: string): ScriptExec => async (_file, args) => ({
		exitCode: 0, stderr: "", stdout: args[0] === "merge-base" ? "c".repeat(40) : `${file}\0`,
	});
	const pullRequest = { eventName: "pull_request", baseSha: "a".repeat(40), mergeGroupBaseSha: "", beforeSha: "", headSha: "b".repeat(40) } as const;
	const mergeGroup = { ...pullRequest, eventName: "merge_group", baseSha: "", mergeGroupBaseSha: "a".repeat(40) } as const;
	for (const input of [pullRequest, mergeGroup]) {
		const outputs = (file: string) => runAction(rustAffectedAction, {
			with: input,
			exec: changes(file),
			fs: { readText: async () => assert.fail("the action reads git, not files") },
			runner: { uidGid: "1000:1000" },
		});
		assert.deepEqual(await outputs("app/bsmr/src/main.rs"), { rust: "true", selfBuild: "false" });
		for (const file of ["app/bsmr_build_api/Cargo.toml", "tools/build/third-party/rust/reindeer.toml", "tools/cargo/src/main.rs"]) {
			assert.deepEqual(await outputs(file), { rust: "true", selfBuild: "true" });
		}
	}
});

test("Pull request paths preserve both sides of a rename", async () => {
	const base = "a".repeat(40);
	const head = "b".repeat(40);
	const mergeBase = "c".repeat(40);
	const calls: string[][] = [];
	const exec: ScriptExec = async (file, args) => {
		calls.push([file, ...args]);
		return {
			exitCode: 0,
			stderr: "",
			stdout:
				args[0] === "merge-base"
					? mergeBase
					: "app/bsmr/src/renamed.rs\0docs/renamed.md\0",
		};
	};
	const files = await pullRequestFiles(exec, base, head);
	assert.equal(rustAffected(files), true);
	assert.deepEqual(calls, [
		["git", "merge-base", base, head],
		["git", "diff", "--name-only", "--no-renames", "-z", mergeBase, head],
	]);
});

test("Pull request paths require immutable commit IDs", async () => {
	const fail: ScriptExec = async () => assert.fail("exec must not run");
	await assert.rejects(pullRequestFiles(fail, "main", "b".repeat(40)), /base SHA/);
});

test("Merge-group paths classify the exact candidate against its base", async () => {
	const base = "a".repeat(40);
	const head = "b".repeat(40);
	const calls: string[][] = [];
	const exec: ScriptExec = async (file, args) => {
		calls.push([file, ...args]);
		return { exitCode: 0, stderr: "", stdout: "docs/users/getting_started.md\0" };
	};
	assert.deepEqual(
		await affectedForEvent(exec, {
			eventName: "merge_group",
			baseSha: "",
			mergeGroupBaseSha: base,
			beforeSha: "",
			headSha: head,
		}),
		{ rust: false, selfBuild: false },
	);
	assert.deepEqual(calls, [["git", "diff", "--name-only", "--no-renames", "-z", base, head]]);
});

test("Push paths classify the pushed head against its previous commit", async () => {
	const before = "a".repeat(40);
	const head = "b".repeat(40);
	const calls: string[][] = [];
	const exec: ScriptExec = async (file, args) => {
		calls.push([file, ...args]);
		return { exitCode: 0, stderr: "", stdout: "docs/users/getting_started.md\0mkdocs.yml\0" };
	};
	const push = { eventName: "push", baseSha: "", mergeGroupBaseSha: "", beforeSha: before, headSha: head } as const;
	assert.deepEqual(await affectedForEvent(exec, push), { rust: false, selfBuild: true });
	assert.deepEqual(calls, [["git", "diff", "--name-only", "--no-renames", "-z", before, head]]);
	const fail: ScriptExec = async () => assert.fail("exec must not run");
	await assert.rejects(affectedForEvent(fail, { ...push, beforeSha: "" }), /push base SHA/);
});

test("A push that creates a ref runs Rust CI without a comparison", async () => {
	const fail: ScriptExec = async () => assert.fail("exec must not run");
	assert.deepEqual(
		await affectedForEvent(fail, {
			eventName: "push",
			baseSha: "",
			mergeGroupBaseSha: "",
			beforeSha: "0".repeat(40),
			headSha: "b".repeat(40),
		}),
		{ rust: true, selfBuild: true },
	);
});

test("Rust compilation uses sized Blacksmith runners", () => {
	assert.equal(jobs.rust_quality?.["runs-on"], "blacksmith-8vcpu-ubuntu-2404");
	for (const id of ["rust_tests", "rust_self_host"] as const) {
		assert.equal(jobs[id].strategy?.["fail-fast"], false);
		const matrix = jobs[id].strategy?.matrix;
		assert.ok(matrix !== undefined && typeof matrix === "object");
		assert.deepEqual(matrix.include?.map(({ architecture, testRunner, selfHostRunner }) => ({ architecture, testRunner, selfHostRunner })), [
			{ architecture: "x64", testRunner: "blacksmith-16vcpu-ubuntu-2404", selfHostRunner: "blacksmith-8vcpu-ubuntu-2404" },
			{ architecture: "arm64", testRunner: "blacksmith-16vcpu-ubuntu-2404-arm", selfHostRunner: "blacksmith-8vcpu-ubuntu-2404-arm" },
		]);
	}
	assert.equal(jobs.rust_tests?.["runs-on"], "${{ matrix.testRunner }}");
	assert.equal(jobs.rust_self_host?.["runs-on"], "${{ matrix.selfHostRunner }}");
	assert.equal(jobs.rust_sandbox?.["runs-on"], "ubuntu-24.04");
	const kvm = unsafeScript("Initialize nested KVM");
	assert.match(kvm, /if ! test -c \/dev\/kvm/);
	assert.match(kvm, /setfacl -m "u:\$\(id -un\):rw" \/dev\/kvm/);
	assert.match(kvm, /sudo modprobe kvm_intel/);
	assert.match(kvm, /sudo modprobe kvm_amd/);
	assert.match(kvm, /test -w \/dev\/kvm/);
	assert.match(
		unsafeScript("Build sandbox components"),
		/sandbox_probe\.rs -o "\$RUNNER_TEMP\/sandbox-probe"/,
	);
	assert.ok(
		jobs.rust_self_host?.steps.some(
			(step) =>
				"run" in step &&
				step.run.kind === "command" &&
				step.run.args.includes("--lint-starlark-only"),
		),
	);
});

test("Firecracker cleanup is gated by acquired resources", () => {
	const steps = jobs.rust_sandbox?.steps ?? [];
	const stop = steps.find((step) => step.name === "Stop isolated launcher");
	const verify = steps.find(
		(step) => step.name === "Verify complete sandbox cleanup",
	);
	const remove = steps.find((step) => step.name === "Remove host sentinel");

	assert.match(stop?.if ?? "", /steps\.sandbox_launcher\.outputs\.started == 'true'/);
	assert.equal(stop?.if, verify?.if);
	assert.match(remove?.if ?? "", /steps\.host_sentinel\.outputs\.created == 'true'/);
});

test("Firecracker installs its bundle beneath the immutable system prefix", () => {
	const steps = jobs.rust_sandbox?.steps ?? [];
	const assemble = steps.find(
		(step) => step.name === "Assemble pinned execution bundle",
	);
	const launcher = steps.find((step) => step.name === "Start isolated launcher");

	assert.ok(assemble !== undefined && "run" in assemble);
	assert.equal(assemble.run.kind, "unsafe-shell");
	assert.match(unsafeScript("Assemble pinned execution bundle"), /\/usr\/local\/share\/bsmr\/firecracker/);
	assert.ok(launcher !== undefined && "run" in launcher);
	assert.equal(launcher.run.kind, "unsafe-shell");
	assert.match(unsafeScript("Start isolated launcher"), /\/usr\/local\/share\/bsmr\/firecracker/);
});

test("self-hosting keeps the CLI reference derived from clap", () => {
	assert.ok(
		jobs.rust_self_host?.steps.some(
			(step) =>
				"uses" in step && step.uses === "./.github/actions/ci/cli-reference",
		),
	);
});

test("the self-build runs only when its declared gate output says so", () => {
	const selfBuild = jobs.rust_self_build;
	assert.equal(selfBuild.needs, "affected");
	assert.equal(selfBuild.if, `\${{ ${trustedCiRun} && needs.affected.outputs.selfBuild == 'true' }}`);
	assert.equal(jobs.affected?.outputs?.selfBuild, "${{ steps.check.outputs.self-build }}");
	assert.deepEqual(selfBuild.steps.at(-1), {
		name: "Build BSMR with BSMR",
		run: command({ file: "target/debug/bsmr", args: ["--isolation-dir=ci", "build", "//:bsmr"] }),
	});
	const declared = Object.keys(generateActionMetadata(rustAffectedAction).outputs ?? {});
	for (const output of Object.values(jobs.affected?.outputs ?? {})) {
		const [, name] = /^\$\{\{ steps\.check\.outputs\.([\w-]+) \}\}$/.exec(output) ?? [];
		assert.ok(name !== undefined && declared.includes(name), `${output} reads an output the action never sets`);
	}
	for (const cache of selfBuild.steps.filter((candidate) => "uses" in candidate && candidate.uses.startsWith("Swatinem/rust-cache@"))) {
		assert.ok("with" in cache && "save-if" in cache.with);
		assert.equal(cache.with["save-if"], false);
	}
});

test("workflow checks retain the provenance boundary", () => {
	const workflowCheckout = jobs.workflows?.steps[0];
	assert.ok(workflowCheckout !== undefined && "with" in workflowCheckout);
	assert.ok("fetch-depth" in workflowCheckout.with);
	assert.equal(workflowCheckout.with["fetch-depth"], 0);
});

test("public workflows cannot receive repository administration credentials", () => {
	const workflows = globSync(".github/workflows/*.yml")
		.map((path) => readFileSync(path, "utf8"))
		.join("\n");

	assert.doesNotMatch(workflows, /CIND_BOT_APP_PRIVATE_KEY/);
	assert.doesNotMatch(workflows, /permission-administration:\s*write/);
});

test("each Rust profile has one trusted cache writer", () => {
	for (const id of ["rust_quality", "rust_tests", "rust_self_host"] as const) {
		const cache = jobs[id].steps.find(
			(step) => "uses" in step && step.uses.startsWith("Swatinem/rust-cache@"),
		);

		assert.ok(cache !== undefined);
		assert.ok("with" in cache);
		assert.ok("shared-key" in cache.with);
		assert.equal(cache.with["shared-key"], id === "rust_self_host" ? "engine" : "rust");
		assert.equal(
			cache.with["save-if"],
			id !== "rust_quality"
				? "${{ github.event_name == 'push' && github.ref == 'refs/heads/main' }}"
				: false,
		);
	}
});

test("engine compiler settings cannot change consumer qualification", () => {
	assert.ok(!Object.hasOwn(jobs.rust_self_host.env, "CARGO_PROFILE_DEV_DEBUG"));
	for (const step of jobs.rust_self_host.steps) {
		const engine = step.name === "Build BSMR" || step.name === "Restore Rust cache";
		const environment = "env" in step ? step.env : undefined;
		const profile = Object.entries(environment ?? {}).filter(([key]) => key.startsWith("CARGO_PROFILE_"));
		assert.deepEqual(profile, engine ? [["CARGO_PROFILE_DEV_DEBUG", "0"]] : []);
	}
});

test("the Cargo planner has a main-owned cache for its compiler and output directory", () => {
	const steps = jobs.rust_self_host.steps;
	const cacheIndex = steps.findIndex((step) => step.name === "Restore Cargo planner cache");
	assert.ok(cacheIndex > steps.findIndex((step) => step.name === "Install Cargo planner compiler"));
	const cache = steps[cacheIndex];
	assert.deepEqual(cache, {
		name: "Restore Cargo planner cache",
		uses: "Swatinem/rust-cache@e18b497796c12c097a38f9edb9d0641fb99eee32",
		env: { RUSTUP_TOOLCHAIN: "1.98.0" },
		with: {
			"prefix-key": "bsmr-v1", "shared-key": "planner", workspaces: "tools/cargo -> target",
			"save-if": "${{ github.event_name == 'push' && github.ref == 'refs/heads/main' }}",
		},
	});
	const build = steps[cacheIndex + 1];
	const install = steps[cacheIndex + 2];
	assert.ok(build && "run" in build && install && "run" in install);
	assert.deepEqual(build.run, command({
		file: "rustup",
		args: ["run", "1.98.0", "cargo", "build", "--locked", "--manifest-path", "tools/cargo/Cargo.toml", "--target-dir", "tools/cargo/target", "-j", "2"],
	}));
	assert.deepEqual(install.run, command({
		file: "cp", args: ["tools/cargo/target/debug/bsmr-cargo", "target/debug/bsmr-cargo"],
	}));
});

test("docs deploy only from a trusted main build", () => {
	assert.deepEqual(docs.on.pull_request, {
		branches: ["main"],
		paths: [
			".github/workflows/docs.yml",
			"ci/docs.test.ts",
			"ci/docs.ts",
			"docs/**",
			"mkdocs.yml",
			"README.md",
		],
	});
	assert.equal(docs.jobs.build?.if, `\${{ ${trustedCiRun} }}`);
	assert.equal(
		docs.jobs.deploy?.if,
		"github.event_name == 'push' && github.ref == 'refs/heads/main'",
	);
	assert.equal(docs.jobs.deploy?.needs, "build");
	assert.deepEqual(docs.jobs.deploy?.permissions, {
		pages: "write",
		"id-token": "write",
	});
});
