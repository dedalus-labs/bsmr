//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Verifies the fallible [clippy] subtarget on Rust libraries and binaries.

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";

const run = promisify(execFile);
const binary = resolve(process.argv[2]!);
const prelude = process.argv[3];
const root = realpathSync(mkdtempSync(join(tmpdir(), "rust-clippy-subtarget-")));
const cwd = join(root, "workspace");
const env: NodeJS.ProcessEnv = { ...process.env, BSMR_LOCAL_CACHE_DIR: join(root, "cache") };
delete env["RUSTFLAGS"];
delete env["CARGO_ENCODED_RUSTFLAGS"];
const options = { cwd, env, timeout: 120_000, maxBuffer: 8 * 1024 * 1024 };

/** Return what-ran executor names for Clippy actions in a single build. */
async function clippyExecutors(target: string): Promise<string[]> {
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

const files: Record<string, string> = {
	"Cargo.toml": [
		"[workspace]",
		'members = ["crate-a", "crate-b"]',
		'resolver = "2"',
		"[workspace.lints.clippy]",
		'bool_comparison = "deny"',
		"",
	].join("\n"),
	"rust-toolchain.toml": '[toolchain]\nchannel = "1.97.1"\ncomponents = ["clippy"]\n',
	"crate-a/Cargo.toml": '[package]\nname = "crate-a"\nversion = "0.1.0"\nedition = "2024"\n[lints]\nworkspace = true\n',
	"crate-a/src/lib.rs": "pub fn answer(flag: bool) -> u32 {\n    if flag { 42 } else { 0 }\n}\n",
	"crate-b/Cargo.toml": '[package]\nname = "crate-b"\nversion = "0.1.0"\nedition = "2024"\n[dependencies]\ncrate-a = { path = "../crate-a" }\n[lints]\nworkspace = true\n',
	"crate-b/src/main.rs": 'fn main() {\n    println!("{}", crate_a::answer(true));\n}\n',
};

for (const [relative, content] of Object.entries(files)) {
	mkdirSync(resolve(cwd, relative, ".."), { recursive: true });
	writeFileSync(join(cwd, relative), content);
}

try {
	await run("rustup", ["run", "1.97.1", "cargo", "generate-lockfile", "--offline"], options);
	await run(binary, ["init"], options);
	let config = readFileSync(join(cwd, ".bsmr"), "utf8");
	if (prelude !== undefined) {
		cpSync(resolve(prelude), join(cwd, "prelude"), { recursive: true });
		config += "\n[external_cells]\nprelude = disabled\n";
	}
	config += "\n[bsmr]\ndefault_allow_cache_upload = true\n";
	writeFileSync(join(cwd, ".bsmr"), config);

	// Clean code passes [clippy] on both library and binary targets and caches after clean.
	assert.deepEqual(await clippyExecutors("crate-a:lib[clippy]"), ["Local"]);
	assert.deepEqual(await clippyExecutors("crate-b[clippy]"), ["Local"]);
	await run(binary, ["clean"], options);
	assert.deepEqual(await clippyExecutors("crate-a:lib[clippy]"), ["Cache"]);

	// Default target artifact of crate-b remains the runnable binary.
	const binBuild = await run(binary, ["build", "crate-b", "--show-output=json", "--console", "simple"], options);
	const binPath = Object.values(JSON.parse(binBuild.stdout) as Record<string, string>)[0]!;
	assert.equal((await run(binPath, [], options)).stdout.trim(), "42");

	// A denied Clippy lint fails [clippy] while [clippy.json] still reports diagnostics.
	const cleanLib = readFileSync(join(cwd, "crate-a/src/lib.rs"), "utf8");
	writeFileSync(join(cwd, "crate-a/src/lib.rs"), "pub fn answer(flag: bool) -> u32 {\n    if flag == true { 42 } else { 0 }\n}\n");
	await assert.rejects(run(binary, ["build", "crate-a:lib[clippy]", "--console", "simple"], options), /bool_comparison/);

	const diagBuild = await run(binary, ["build", "crate-a:lib[clippy.json]", "--show-output=json", "--console", "simple"], options);
	const diagPath = Object.values(JSON.parse(diagBuild.stdout) as Record<string, string>)[0]!;
	assert.ok(readFileSync(diagPath, "utf8").includes("bool_comparison"));

	// Restoring clean source hits cache again.
	writeFileSync(join(cwd, "crate-a/src/lib.rs"), cleanLib);
	assert.deepEqual(await clippyExecutors("crate-a:lib[clippy]"), ["Cache"]);

	console.log("ok: fallible [clippy] subtarget fails on violations, caches, and preserves default outputs");
} finally {
	await run(binary, ["kill"], { cwd, env }).catch(() => {});
	rmSync(root, { recursive: true, force: true });
}
