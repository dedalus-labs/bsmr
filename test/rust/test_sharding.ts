//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Verifies feature selection, test-thread limits, and nextest-style partitioning for Rust tests.

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";

const run = promisify(execFile);
const binary = resolve(process.argv[2]!);
const prelude = process.argv[3];
const root = realpathSync(mkdtempSync(join(tmpdir(), "rust-test-sharding-")));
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

/** Run `bsmr test crate-a` with additional flags and parse summary counts. */
async function runCrateTests(extraArgs: string[] = []) {
	const result = await run(binary, ["test", "crate-a", ...extraArgs, "--console", "simple"], options);
	return { ...result, summary: parseSummary(result.stderr) };
}

const files: Record<string, string> = {
	"Cargo.toml": '[workspace]\nmembers = ["crate-a"]\nresolver = "2"\n',
	"rust-toolchain.toml": '[toolchain]\nchannel = "1.97.1"\n',
	"crate-a/Cargo.toml": [
		"[package]",
		'name = "crate-a"',
		'version = "0.1.0"',
		'edition = "2024"',
		"[features]",
		"extra = []",
		"",
	].join("\n"),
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
		'    #[cfg(feature = "extra")]',
		"    #[test]",
		"    fn unit_extra_feature() { assert_eq!(add(10, 20), 30); }",
		"}",
		"",
	].join("\n"),
	"crate-a/tests/integration.rs": [
		"#[test]",
		"fn integration_one() { assert_eq!(crate_a::add(4, 5), 9); }",
		"#[test]",
		"fn integration_two() { assert_eq!(crate_a::add(6, 7), 13); }",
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
	if (prelude !== undefined) {
		cpSync(resolve(prelude), join(cwd, "prelude"), { recursive: true });
		const config = readFileSync(join(cwd, ".bsmr"), "utf8");
		writeFileSync(join(cwd, ".bsmr"), `${config}\n[external_cells]\nprelude = disabled\n`);
	}

	// 1. Feature selection enables feature-gated tests.
	const withFeature = await runCrateTests(["-c", "rust.features=crate-a/extra"]);
	assert.deepEqual(withFeature.summary, { pass: 6, fail: 0, skip: 1 }, withFeature.stderr);

	// 2. Thread limit passes through and invalid values fail closed.
	const singleThread = await runCrateTests(["-c", "rust.test_threads=1"]);
	assert.deepEqual(singleThread.summary, { pass: 5, fail: 0, skip: 1 }, singleThread.stderr);
	await assert.rejects(runCrateTests(["-c", "rust.test_threads=0"]), /rust\.test_threads/);

	// 3. Nextest-style count and hash partitioning cover every test exactly once across shards.
	for (const strategy of ["count", "hash"]) {
		const shard1 = await runCrateTests(["-c", `rust.partition=${strategy}:1/2`]);
		const shard2 = await runCrateTests(["-c", `rust.partition=${strategy}:2/2`]);
		assert.equal(shard1.summary.pass + shard2.summary.pass, 5, `${strategy} pass sum`);
		assert.equal(shard1.summary.skip + shard2.summary.skip, 1, `${strategy} skip sum`);
		assert.ok(shard1.summary.pass + shard1.summary.skip > 0, `${strategy} shard 1 non-empty`);
		assert.ok(shard2.summary.pass + shard2.summary.skip > 0, `${strategy} shard 2 non-empty`);
	}
	await assert.rejects(runCrateTests(["-c", "rust.partition=count:3/2"]), /rust\.partition/);
	await assert.rejects(runCrateTests(["-c", "rust.partition=bad:1/2"]), /rust\.partition/);

	console.log("ok: Rust tests support features, test_threads, and nextest-style partitioning");
} finally {
	await run(binary, ["kill"], { cwd, env }).catch(() => {});
	rmSync(root, { recursive: true, force: true });
}
