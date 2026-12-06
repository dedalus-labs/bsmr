//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Verifies local action caching and working-directory isolation for Clippy actions.

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";

const run = promisify(execFile);
const binary = resolve(process.argv[2]!);
const prelude = process.argv[3];
const root = realpathSync(mkdtempSync(join(tmpdir(), "rust-clippy-cache-")));
const cacheDir = join(root, "cache");
const env: NodeJS.ProcessEnv = { ...process.env, BSMR_LOCAL_CACHE_DIR: cacheDir };
delete env["RUSTFLAGS"];
delete env["CARGO_ENCODED_RUSTFLAGS"];
const checkouts: string[] = [];

/** Return what-ran executor names for Clippy actions in a single build. */
async function clippyExecutors(cwd: string, target: string): Promise<string[]> {
	const options = { cwd, env, timeout: 120_000, maxBuffer: 8 * 1024 * 1024 };
	const { stderr } = await run(binary, ["build", target, "--console", "simple"], options);
	const trace = /Build ID: ([a-f0-9-]+)/.exec(stderr)?.[1];
	assert.ok(trace, stderr);
	const log = await run(
		binary,
		["log", "what-ran", "--trace-id", trace, "--format", "json", "--filter-category", "clippy.*", "--no-remote"],
		options,
	);
	return log.stdout
		.trim()
		.split("\n")
		.filter(Boolean)
		.map((line) => (JSON.parse(line) as { reproducer: { executor: string } }).reproducer.executor);
}

/** Initialize a fixture checkout with optional prelude override and cache upload enabled. */
async function initProject(cwd: string, useLocalToolchains = false): Promise<void> {
	const options = { cwd, env, timeout: 120_000, maxBuffer: 8 * 1024 * 1024 };
	await run(binary, ["init"], options);
	checkouts.push(cwd);
	let config = readFileSync(join(cwd, ".bsmr"), "utf8");
	const externalCells: string[] = [];
	if (useLocalToolchains) {
		config += "\n[cells]\ntoolchains = toolchains\n";
		externalCells.push("toolchains = disabled");
	}
	if (prelude !== undefined) {
		cpSync(resolve(prelude), join(cwd, "prelude"), { recursive: true });
		externalCells.push("prelude = disabled");
	}
	if (externalCells.length > 0) {
		config += `\n[external_cells]\n${externalCells.join("\n")}\n`;
	}
	config += "\n[bsmr]\ndefault_allow_cache_upload = true\n";
	writeFileSync(join(cwd, ".bsmr"), config);
}

/** Verify Cargo-imported Clippy actions upload to and restore from the local action cache. */
async function testCargoClippyCache(): Promise<void> {
	const cwd = join(root, "cargo");
	const options = { cwd, env, timeout: 120_000, maxBuffer: 8 * 1024 * 1024 };
	const files: Record<string, string> = {
		"Cargo.toml": '[workspace]\nmembers = ["crate-a"]\nresolver = "2"\n',
		"rust-toolchain.toml": '[toolchain]\nchannel = "1.97.1"\ncomponents = ["clippy"]\n',
		"crate-a/Cargo.toml": '[package]\nname = "crate-a"\nversion = "0.1.0"\nedition = "2024"\n',
		"crate-a/src/lib.rs": "pub fn answer(flag: bool) -> u32 {\n    if flag { 42 } else { 0 }\n}\n",
	};
	for (const [relative, content] of Object.entries(files)) {
		mkdirSync(resolve(cwd, relative, ".."), { recursive: true });
		writeFileSync(join(cwd, relative), content);
	}
	await run("rustup", ["run", "1.97.1", "cargo", "generate-lockfile", "--offline"], options);
	await initProject(cwd, false);

	const cold = await clippyExecutors(cwd, "crate-a:lib[clippy.json]");
	assert.deepEqual(cold, ["Local"], `expected cold local clippy execution, got ${JSON.stringify(cold)}`);

	await run(binary, ["clean"], options);
	const warm = await clippyExecutors(cwd, "crate-a:lib[clippy.json]");
	assert.deepEqual(warm, ["Cache"], `expected cached clippy restoration after clean, got ${JSON.stringify(warm)}`);
}

/** Verify explicit rust_library Clippy isolates undeclared root Cargo.toml under verify_inputs. */
async function testExplicitClippyIsolationAndCache(): Promise<void> {
	const cwd = join(root, "explicit");
	const options = { cwd, env, timeout: 120_000, maxBuffer: 8 * 1024 * 1024 };
	const verifyCompiler = process.platform === "linux" ? "True" : "False";
	const files: Record<string, string> = {
		"toolchains/BUILD.bsmr": [
			'load("@prelude//toolchains:cxx.bzl", "system_cxx_toolchain")',
			'load("@prelude//toolchains:python.bzl", "system_python_bootstrap_toolchain")',
			'load("@prelude//toolchains:rust.bzl", "system_rust_toolchain")',
			'system_cxx_toolchain(name = "cxx", visibility = ["PUBLIC"])',
			'system_python_bootstrap_toolchain(name = "python_bootstrap", visibility = ["PUBLIC"])',
			"system_rust_toolchain(",
			'    name = "rust",',
			'    default_edition = "2024",',
			`    verify_compiler = ${verifyCompiler},`,
			'    visibility = ["PUBLIC"],',
			")",
			"",
		].join("\n"),
		"crate-a/BUILD.bsmr": [
			"rust_library(",
			'    name = "crate-a",',
			'    srcs = ["src/lib.rs"],',
			'    crate_root = "src/lib.rs",',
			'    edition = "2024",',
			"    verify_inputs = True,",
			'    visibility = ["PUBLIC"],',
			")",
			"",
		].join("\n"),
		"crate-a/src/lib.rs": "pub fn answer(flag: bool) -> u32 {\n    if flag { 42 } else { 0 }\n}\n",
	};
	for (const [relative, content] of Object.entries(files)) {
		mkdirSync(resolve(cwd, relative, ".."), { recursive: true });
		writeFileSync(join(cwd, relative), content);
	}
	await initProject(cwd, true);
	// Undeclared root Cargo.toml must not be read by clippy-driver under verify_inputs.
	writeFileSync(join(cwd, "Cargo.toml"), '[workspace]\nmembers = []\n');

	const cold = await clippyExecutors(cwd, "//crate-a:crate-a[clippy.json]");
	assert.deepEqual(cold, ["Local"], `expected cold explicit clippy execution, got ${JSON.stringify(cold)}`);

	if (process.platform === "linux") {
		await run(binary, ["clean"], options);
		const warm = await clippyExecutors(cwd, "//crate-a:crate-a[clippy.json]");
		assert.deepEqual(warm, ["Cache"], `expected cached explicit clippy hit, got ${JSON.stringify(warm)}`);
	}
}

try {
	await testCargoClippyCache();
	await testExplicitClippyIsolationAndCache();
	console.log("ok: Clippy actions cache locally and isolate undeclared root manifests");
} finally {
	await Promise.all(checkouts.map((directory) => run(binary, ["kill"], { cwd: directory, env }).catch(() => {})));
	rmSync(root, { recursive: true, force: true });
}
