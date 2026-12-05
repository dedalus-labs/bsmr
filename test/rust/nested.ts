//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Checks that a nested Cargo workspace uses its own manifests, profiles, lints, and cross-root path overrides.

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { promisify } from "node:util";

const run = promisify(execFile);
const binary = resolve(process.argv[2]!);
const toolchain = process.argv[3] ?? "1.97.1";
const base = realpathSync(mkdtempSync(join(tmpdir(), "rust-nested-")));
const root = join(base, "project");
mkdirSync(root);
const env: NodeJS.ProcessEnv = { ...process.env, BSMR_LOCAL_CACHE_DIR: join(base, "cache") };
delete env["RUSTFLAGS"];
delete env["CARGO_ENCODED_RUSTFLAGS"];
const options = { cwd: root, env, timeout: 180_000, maxBuffer: 8 * 1024 * 1024 };

const files: Record<string, string> = {
	"rust-toolchain.toml": `[toolchain]\nchannel=${JSON.stringify(toolchain)}\n`,
	".cargo/config.toml": "[target.'cfg(unix)']\nrustflags=[\"--cfg\", \"root_cfg\"]\n",
	"Cargo.toml": '[workspace]\nmembers=["root_app"]\nexclude=["nested", "dep"]\nresolver="2"\n[profile.release]\nopt-level=3\nlto=false\n',
	"root_app/Cargo.toml": '[package]\nname="root_app"\nversion="0.1.0"\nedition="2024"\n',
	"root_app/src/main.rs": 'fn main() { println!("root:{}", cfg!(root_cfg)); }\n',
	"dep/Cargo.toml": '[package]\nname="dep"\nversion="0.1.0"\nedition="2024"\n',
	"dep/src/lib.rs": "pub fn value() -> u32 { 1 }\n",
	"shared/Cargo.toml": '[package]\nname="shared"\nversion="0.1.0"\nedition="2024"\n',
	"shared/src/lib.rs": 'pub fn label() -> &\'static str { "shared-v1" }\n',
	"vendor/itoa/Cargo.toml": '[package]\nname="itoa"\nversion="1.0.15"\nedition="2021"\n',
	"vendor/itoa/src/lib.rs": 'pub fn patched() -> &\'static str { "patched-v1" }\n',
	"nested/.cargo/config.toml": "[target.'cfg(unix)']\nrustflags=[\"--cfg\", \"nested_cfg\"]\n",
	"nested/Cargo.toml": [
		"[workspace]",
		'members=["sub_app"]',
		'resolver="2"',
		"[workspace.dependencies]",
		'itoa="1.0.15"',
		"[workspace.lints.rust]",
		'dead_code="deny"',
		"[profile.release]",
		'opt-level="s"',
		"lto=true",
		"codegen-units=1",
		"[patch.crates-io]",
		'itoa={path="../vendor/itoa"}',
		"",
	].join("\n"),
	"nested/sub_app/Cargo.toml": [
		"[package]",
		'name="sub_app"',
		'version="0.1.0"',
		'edition="2024"',
		"[dependencies]",
		"itoa={workspace=true}",
		'shared={path="../../shared"}',
		"[lints]",
		"workspace=true",
		"",
	].join("\n"),
	"nested/sub_app/src/main.rs": [
		"fn main() {",
		'    println!("{}:{}:{}:{}:{}", itoa::patched(), shared::label(), cfg!(debug_assertions), cfg!(root_cfg), cfg!(nested_cfg));',
		"}",
		"",
	].join("\n"),
};

/** Build a target and return its stdout along with executed rustc action records. */
async function build(
	target: string,
	...extra: string[]
): Promise<{
	output: string;
	executions: Array<{ reproducer: { executor: string; details: { command?: string[] } } }>;
}> {
	const { stdout, stderr } = await run(
		binary,
		["build", target, ...extra, "--show-output=json", "--console", "simple"],
		options,
	);
	const executable = Object.values(JSON.parse(stdout) as Record<string, string>)[0]!;
	const output = (await run(executable, [], options)).stdout.trim();
	const trace = /Build ID: ([a-f0-9-]+)/.exec(stderr)?.[1];
	assert.ok(trace, stderr);
	const log = await run(
		binary,
		["log", "what-ran", "--trace-id", trace, "--format", "json", "--filter-category", "rustc.*", "--no-remote"],
		options,
	);
	const executions = log.stdout
		.trim()
		.split("\n")
		.filter(Boolean)
		.map((line) => JSON.parse(line) as { reproducer: { executor: string; details: { command?: string[] } } });
	return { output, executions };
}

/** Expand @argfiles in local rustc action commands into one searchable string. */
function expandCommands(
	executions: Array<{ reproducer: { executor: string; details: { command?: string[] } } }>,
	outputRoot: string,
): string {
	return executions
		.filter((action) => action.reproducer.executor === "Local")
		.flatMap((action) => {
			const command = action.reproducer.details.command;
			assert.ok(command, JSON.stringify(action));
			return command.map((argument) => {
				if (!argument.startsWith("@")) return argument;
				const rel = argument.slice(1);
				const file = rel.startsWith("bsmr-out/")
					? join(dirname(outputRoot), rel.slice("bsmr-out/".length))
					: resolve(root, rel);
				return readFileSync(file, "utf8");
			});
		})
		.join("\n");
}

try {
	for (const [path, source] of Object.entries(files)) {
		mkdirSync(resolve(root, path, ".."), { recursive: true });
		writeFileSync(join(root, path), source);
	}
	const cargo = (await run("rustup", ["which", "--toolchain", toolchain, "cargo"])).stdout.trim();
	const cargoEnv = { ...env, RUSTC: resolve(cargo, "../rustc") };
	await run(cargo, ["generate-lockfile", "--offline"], { ...options, env: cargoEnv });
	await run(cargo, ["generate-lockfile", "--offline", "--manifest-path", "nested/Cargo.toml"], { ...options, env: cargoEnv });
	const rootLock = readFileSync(join(root, "Cargo.lock"));
	const nestedLock = readFileSync(join(root, "nested/Cargo.lock"));
	const cargoRef = await run(
		cargo,
		["run", "--locked", "--offline", "--release", "-p", "sub_app"],
		{ ...options, cwd: join(root, "nested"), env: cargoEnv },
	);
	const expected = cargoRef.stdout.trim();
	assert.equal(expected, "patched-v1:shared-v1:false:true:true");

	await run(binary, ["init"], options);
	const outputRoot = (await run(binary, ["root", "--kind=output"], options)).stdout.trim();
	const rootBuild = await build("root_app");
	assert.equal(rootBuild.output, "root:true");

	const cold = await build("nested/sub_app", "-c", "rust.profile=release");
	assert.equal(cold.output, expected);
	const combinedActions = expandCommands(cold.executions, outputRoot);
	assert.ok(combinedActions.includes("-Copt-level=s"), "nested workspace release opt-level must reach rustc");
	assert.ok(combinedActions.includes("-Clto=fat"), "nested workspace release LTO must reach rustc");
	assert.ok(combinedActions.includes("-Ccodegen-units=1"), "nested workspace release codegen-units must reach rustc");

	const warm = await build("nested/sub_app", "-c", "rust.profile=release");
	assert.equal(warm.output, expected);
	assert.deepEqual(warm.executions, [], "unchanged nested build must execute no compiler actions");

	const workspaceBuild = await build("nested", "-c", "rust.profile=release");
	assert.equal(workspaceBuild.output, expected);
	assert.deepEqual(workspaceBuild.executions, [], "nested workspace directory must reuse member build");

	writeFileSync(join(root, "vendor/itoa/src/lib.rs"), 'pub fn patched() -> &\'static str { "patched-v2" }\n');
	const patchEdit = await build("nested/sub_app", "-c", "rust.profile=release");
	assert.equal(patchEdit.output, "patched-v2:shared-v1:false:true:true");
	assert.ok(patchEdit.executions.length > 0, "patched external crate edit must invalidate nested build");

	writeFileSync(join(root, "shared/src/lib.rs"), 'pub fn label() -> &\'static str { "shared-v2" }\n');
	const sharedEdit = await build("nested/sub_app", "-c", "rust.profile=release");
	assert.equal(sharedEdit.output, "patched-v2:shared-v2:false:true:true");
	assert.ok(sharedEdit.executions.length > 0, "external path dependency edit must invalidate nested build");

	writeFileSync(join(root, "nested/sub_app/src/main.rs"), files["nested/sub_app/src/main.rs"]! + "fn unused() {}\n");
	await assert.rejects(
		run(binary, ["build", "nested/sub_app"], options),
		/never used|dead_code/,
		"nested workspace lints must reach rustc",
	);
	writeFileSync(join(root, "nested/sub_app/src/main.rs"), files["nested/sub_app/src/main.rs"]!);

	await assert.rejects(
		run(binary, ["build", "dep"], options),
		/Cargo directory `root\/\/dep` is not a workspace member/,
		"excluded non-workspace packages must remain rejected",
	);

	assert.deepEqual(readFileSync(join(root, "Cargo.lock")), rootLock);
	assert.deepEqual(readFileSync(join(root, "nested/Cargo.lock")), nestedLock);
	console.log("ok: nested Cargo workspace profiles, lints, external path deps, and patch overrides");
} finally {
	await run(binary, ["kill"], options);
	rmSync(base, { recursive: true });
}
