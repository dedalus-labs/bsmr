//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Verifies focused test filtering and native coverage instrumentation for Rust tests.

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";

const run = promisify(execFile);
const binary = resolve(process.argv[2]!);
const prelude = process.argv[3];
const root = realpathSync(mkdtempSync(join(tmpdir(), "rust-test-focus-coverage-")));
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
	"crate-a/Cargo.toml": '[package]\nname = "crate-a"\nversion = "0.1.0"\nedition = "2024"\n',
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
	if (prelude !== undefined) {
		cpSync(resolve(prelude), join(cwd, "prelude"), { recursive: true });
		const config = readFileSync(join(cwd, ".bsmr"), "utf8");
		writeFileSync(join(cwd, ".bsmr"), `${config}\n[external_cells]\nprelude = disabled\n`);
	}

	// 1. Focused filtering selects only matching tests.
	const focused = await runCrateTests(["-c", "rust.test_filter=unit_beta"]);
	assert.deepEqual(focused.summary, { pass: 1, fail: 0, skip: 0 }, focused.stderr);

	// 2. Coverage instrumentation builds and runs natively; invalid values fail closed.
	const coverage = await runCrateTests(["-c", "rust.coverage=true", "-c", "rust.test_filter=unit_alpha"]);
	assert.deepEqual(coverage.summary, { pass: 1, fail: 0, skip: 0 }, coverage.stderr);
	await assert.rejects(runCrateTests(["-c", "rust.coverage=maybe"]), /rust\.coverage/);

	console.log("ok: Rust tests support focused filtering and native coverage instrumentation");
} finally {
	await run(binary, ["kill"], { cwd, env }).catch(() => {});
	rmSync(root, { recursive: true, force: true });
}
