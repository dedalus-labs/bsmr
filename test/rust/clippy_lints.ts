//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Verifies toolchain clippy_deny_lints and clippy_allow_lints appended after upstream lint order.

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";

const run = promisify(execFile);
const binary = resolve(process.argv[2]!);
const prelude = process.argv[3];
const root = realpathSync(mkdtempSync(join(tmpdir(), "rust-clippy-lints-")));
const cwd = join(root, "workspace");
const env: NodeJS.ProcessEnv = { ...process.env, BSMR_LOCAL_CACHE_DIR: join(root, "cache") };
delete env["RUSTFLAGS"];
delete env["CARGO_ENCODED_RUSTFLAGS"];
const options = { cwd, env, timeout: 120_000, maxBuffer: 8 * 1024 * 1024 };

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
		'    allow_lints = ["dead_code"],',
		'    deny_lints = ["dead_code"],',
		'    clippy_deny_lints = ["clippy::all"],',
		'    clippy_allow_lints = ["clippy::bool_comparison"],',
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
		'    visibility = ["PUBLIC"],',
		")",
		"",
	].join("\n"),
	"crate-a/src/lib.rs": "pub fn check(flag: bool) -> bool {\n    flag == true\n}\n",
};

for (const [relative, content] of Object.entries(files)) {
	mkdirSync(resolve(cwd, relative, ".."), { recursive: true });
	writeFileSync(join(cwd, relative), content);
}

try {
	await run(binary, ["init"], options);
	const externalCells = ["toolchains = disabled"];
	if (prelude !== undefined) {
		cpSync(resolve(prelude), join(cwd, "prelude"), { recursive: true });
		externalCells.push("prelude = disabled");
	}
	const config = readFileSync(join(cwd, ".bsmr"), "utf8");
	writeFileSync(
		join(cwd, ".bsmr"),
		`${config}\n[cells]\ntoolchains = toolchains\n[external_cells]\n${externalCells.join("\n")}\n`,
	);

	// clippy_allow_lints overrides clippy_deny_lints (clippy::all).
	await run(binary, ["build", "//crate-a:crate-a[clippy]", "--console", "simple"], options);

	// Non-allowed clippy::all lint fails [clippy] but still compiles under normal rustc.
	writeFileSync(join(cwd, "crate-a/src/lib.rs"), "pub fn pi() -> f64 {\n    3.141592653589793\n}\n");
	await assert.rejects(
		run(binary, ["build", "//crate-a:crate-a[clippy]", "--console", "simple"], options),
		/approx_constant/,
	);
	await run(binary, ["build", "//crate-a:crate-a", "--console", "simple"], options);

	// Upstream allow -> deny order remains intact (deny_lints overrides allow_lints).
	writeFileSync(join(cwd, "crate-a/src/lib.rs"), "fn unused() {}\npub fn ok() {}\n");
	await assert.rejects(
		run(binary, ["build", "//crate-a:crate-a[clippy]", "--console", "simple"], options),
		/dead[-_]code/,
	);

	console.log("ok: toolchain clippy lint levels append after upstream allow/deny/warn order");
} finally {
	await run(binary, ["kill"], { cwd, env }).catch(() => {});
	rmSync(root, { recursive: true, force: true });
}
