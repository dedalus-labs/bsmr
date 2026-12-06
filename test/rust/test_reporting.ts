//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Verifies per-test result reporting and input-keyed local caching for Cargo Rust tests.

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";

const run = promisify(execFile);
const binary = resolve(process.argv[2]!);
const prelude = process.argv[3];
const root = realpathSync(mkdtempSync(join(tmpdir(), "rust-test-reporting-")));
const cwd = join(root, "workspace");
const env: NodeJS.ProcessEnv = { ...process.env, BSMR_LOCAL_CACHE_DIR: join(root, "cache") };
delete env["RUSTFLAGS"];
delete env["CARGO_ENCODED_RUSTFLAGS"];
const options = { cwd, env, timeout: 180_000, maxBuffer: 8 * 1024 * 1024 };

/** Parse the test summary counts emitted by `bsmr test`. */
function parseSummary(stderr: string): { pass: number; fail: number; skip: number } {
	const plain = stderr.replace(/\x1b\[[0-9;]*m/g, "");
	const match = /Tests finished:.*Pass (\d+)\.\s*Fail (\d+)\..*Skip (\d+)\./.exec(plain);
	assert.ok(match, `missing test summary in stderr:\n${plain}`);
	return {
		pass: Number(match[1]),
		fail: Number(match[2]),
		skip: Number(match[3]),
	};
}

/** Run `bsmr test crate-a` and return its raw output alongside parsed summary counts. */
async function runCrateTests() {
	const result = await run(binary, ["test", "crate-a", "--console", "simple"], options);
	return { ...result, summary: parseSummary(result.stderr) };
}

const files: Record<string, string> = {
	"Cargo.toml": '[workspace]\nmembers = ["crate-a"]\nresolver = "2"\n',
	"rust-toolchain.toml": '[toolchain]\nchannel = "1.97.1"\n',
	"crate-a/Cargo.toml": '[package]\nname = "crate-a"\nversion = "0.1.0"\nedition = "2024"\n',
	"crate-a/assets/greeting.txt": "hello",
	"crate-a/src/lib.rs": [
		"pub fn add(a: u32, b: u32) -> u32 { a + b }",
		"#[cfg(test)]",
		"mod tests {",
		"    use super::add;",
		"    #[test]",
		"    fn unit_alpha() { assert_eq!(add(1, 2), 3); }",
		"    #[test]",
		"    fn unit_beta() { assert_eq!(add(2, 3), 5); }",
		"    #[test]",
		"    fn unit_gamma() { assert_eq!(add(3, 4), 7); }",
		"    #[test]",
		'    #[ignore = "slow"]',
		'    fn unit_ignored() { panic!("should stay skipped"); }',
		"}",
		"",
	].join("\n"),
	"crate-a/tests/integration.rs": [
		"#[test]",
		"fn integration_one() {",
		'    assert_eq!(std::fs::read_to_string("assets/greeting.txt").unwrap().trim(), "hello");',
		"}",
		"#[test]",
		"fn integration_two() {",
		"    assert_eq!(crate_a::add(4, 5), 9);",
		"}",
		"",
	].join("\n"),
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

	// 1. Per-test reporting: 3 unit + 2 integration pass, 1 ignored skips.
	const baseline = await runCrateTests();
	assert.deepEqual(baseline.summary, { pass: 5, fail: 0, skip: 1 }, baseline.stderr);

	// 2. Unchanged inputs restore every test action from the local action cache.
	const repeat = await runCrateTests();
	assert.deepEqual(repeat.summary, { pass: 5, fail: 0, skip: 1 }, repeat.stderr);
	const repeatTrace = /Build ID: ([a-f0-9-]+)/.exec(repeat.stderr)?.[1];
	assert.ok(repeatTrace, repeat.stderr);
	const whatRan = await run(
		binary,
		["log", "what-ran", "--trace-id", repeatTrace, "--format", "json", "--no-remote"],
		options,
	);
	const executions = whatRan.stdout
		.trim()
		.split("\n")
		.filter(Boolean)
		.map((line) => JSON.parse(line) as { reproducer?: { executor?: string } })
		.filter((entry) => entry.reproducer?.executor !== undefined);
	assert.ok(
		executions.length > 0 && executions.every((entry) => entry.reproducer?.executor === "Cache"),
		`expected cached test executions on repeat run, got:\n${whatRan.stdout}`,
	);

	// 3. Input edit invalidates the cache and surfaces the failing test with non-zero exit.
	writeFileSync(join(cwd, "crate-a/assets/greeting.txt"), "changed");
	await assert.rejects(runCrateTests(), /integration_one|changed/);
	writeFileSync(join(cwd, "crate-a/assets/greeting.txt"), "hello");
	const recovered = await runCrateTests();
	assert.deepEqual(recovered.summary, { pass: 5, fail: 0, skip: 1 }, recovered.stderr);

	console.log("ok: native Rust tests report per test and cache on inputs");
} finally {
	await run(binary, ["kill"], { cwd, env }).catch(() => {});
	rmSync(root, { recursive: true, force: true });
}
