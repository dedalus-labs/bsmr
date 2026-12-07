//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Verifies that _clippy_wrapper forwards arguments cleanly to a multi-argument clippy_driver.

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";

const run = promisify(execFile);
const binary = resolve(process.argv[2]!);
const prelude = process.argv[3];
const root = realpathSync(mkdtempSync(join(tmpdir(), "rust-clippy-wrapper-")));
const cwd = join(root, "workspace");
const env: NodeJS.ProcessEnv = { ...process.env, BSMR_LOCAL_CACHE_DIR: join(root, "cache") };
delete env["RUSTFLAGS"];
delete env["CARGO_ENCODED_RUSTFLAGS"];
const options = { cwd, env, timeout: 120_000, maxBuffer: 8 * 1024 * 1024 };

const files: Record<string, string> = {
	"Cargo.toml": '[workspace]\nmembers = ["crate-a"]\nresolver = "2"\n',
	"rust-toolchain.toml": '[toolchain]\nchannel = "1.97.1"\ncomponents = ["clippy"]\n',
	"crate-a/Cargo.toml": '[package]\nname = "crate-a"\nversion = "0.1.0"\nedition = "2024"\n',
	"crate-a/src/lib.rs": "pub fn check(flag: bool) -> u32 {\n    if flag == true { 1 } else { 0 }\n}\n",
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

	const txtBuild = await run(
		binary,
		["build", "crate-a:lib[clippy.txt]", "--show-output=json", "--console", "simple"],
		options,
	);
	const txtPath = Object.values(JSON.parse(txtBuild.stdout) as Record<string, string>)[0]!;
	const txt = readFileSync(txtPath, "utf8");
	assert.ok(txt.includes("bool_comparison"), `expected clippy diagnostic in clippy.txt:\n${txt}`);

	const jsonBuild = await run(
		binary,
		["build", "crate-a:lib[clippy.json]", "--show-output=json", "--console", "simple"],
		options,
	);
	const jsonPath = Object.values(JSON.parse(jsonBuild.stdout) as Record<string, string>)[0]!;
	const json = readFileSync(jsonPath, "utf8");
	assert.ok(json.includes("bool_comparison"), `expected clippy diagnostic in clippy.json:\n${json}`);

	console.log("ok: multi-argument clippy_driver wrapper emits clippy.txt and clippy.json");
} finally {
	await run(binary, ["kill"], { cwd, env }).catch(() => {});
	rmSync(root, { recursive: true, force: true });
}
