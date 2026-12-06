//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Verifies that building Cargo crates under Go modules with different Go pins does not load or conflict on Go SDKs.

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";

const run = promisify(execFile);
const binary = resolve(process.argv[2]!);
const toolchain = process.argv[3] ?? "1.97.1";
const base = realpathSync(mkdtempSync(join(tmpdir(), "rust-go-pin-scope-")));
const root = join(base, "project");
mkdirSync(root);
const env: NodeJS.ProcessEnv = { ...process.env, BSMR_LOCAL_CACHE_DIR: join(base, "cache") };
delete env["RUSTFLAGS"];
delete env["CARGO_ENCODED_RUSTFLAGS"];
delete env["CARGO_TARGET_DIR"];
const options = { cwd: root, env, timeout: 180_000, maxBuffer: 8 * 1024 * 1024 };

const files: Record<string, string> = {
	"rust-toolchain.toml": `[toolchain]\nchannel=${JSON.stringify(toolchain)}\n`,
	"Cargo.toml": '[workspace]\nmembers=["a/one", "b/two"]\nresolver="3"\n',
	"a/go.mod": "module example.com/a\n\ngo 1.26.7\n",
	"a/one/Cargo.toml": '[package]\nname="one"\nversion="0.1.0"\nedition="2024"\n',
	"a/one/src/lib.rs": "pub fn answer() -> u32 { 42 }\n",
	"b/go.mod": "module example.com/b\n\ngo 1.26.0\n",
	"b/two/Cargo.toml": '[package]\nname="two"\nversion="0.1.0"\nedition="2024"\n',
	"b/two/src/lib.rs": "pub fn answer() -> u32 { 42 }\n",
};

try {
	for (const [path, source] of Object.entries(files)) {
		mkdirSync(resolve(root, path, ".."), { recursive: true });
		writeFileSync(join(root, path), source);
	}
	const cargo = (await run("rustup", ["which", "--toolchain", toolchain, "cargo"])).stdout.trim();
	const cargoEnv = { ...env, RUSTC: resolve(cargo, "../rustc") };
	await run(cargo, ["generate-lockfile", "--offline"], { ...options, env: cargoEnv });
	await run(binary, ["init"], options);

	// Building both Cargo crates by directory or target pattern must not load or conflict on the enclosing Go modules.
	for (const args of [
		["build", "a/one", "b/two", "--console", "simple"],
		["build", "//a/one:", "//b/two:", "--console", "simple"],
		["build", "//a/one/...", "//b/two/...", "--console", "simple"],
	]) {
		await run(binary, args, options);
	}

	// Requesting Go packages from both Go modules must still report the conflicting nested Go SDK pins.
	writeFileSync(join(root, "a/pkg.go"), "package a\n");
	writeFileSync(join(root, "b/pkg.go"), "package b\n");
	await assert.rejects(
		run(binary, ["build", "//a:", "//b:", "--console", "simple"], options),
		/conflicting nested Go SDK pins|Go SDK metadata/,
	);

	console.log("ok: Cargo builds under Go modules with different pins skip Go SDK loading while conflicting Go builds still fail");
} finally {
	await run(binary, ["kill"], options);
	rmSync(base, { recursive: true });
}
