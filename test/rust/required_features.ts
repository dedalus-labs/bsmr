//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Verifies that pattern selections omit disabled required-features targets while explicit requests enforce them.

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";

const run = promisify(execFile);
const binary = resolve(process.argv[2]!);
const toolchain = process.argv[3] ?? "1.97.1";
const base = realpathSync(mkdtempSync(join(tmpdir(), "rust-required-features-")));
const root = join(base, "project");
mkdirSync(root);
const env: NodeJS.ProcessEnv = { ...process.env, BSMR_LOCAL_CACHE_DIR: join(base, "cache") };
delete env["RUSTFLAGS"];
delete env["CARGO_ENCODED_RUSTFLAGS"];
delete env["CARGO_TARGET_DIR"];
const options = { cwd: root, env, timeout: 180_000, maxBuffer: 8 * 1024 * 1024 };

const files: Record<string, string> = {
	"rust-toolchain.toml": `[toolchain]\nchannel=${JSON.stringify(toolchain)}\n`,
	"Cargo.toml": '[workspace]\nmembers=["crate-a", "crate-b"]\nresolver="2"\n',
	"crate-a/Cargo.toml": [
		"[package]",
		'name="crate-a"',
		'version="0.1.0"',
		'edition="2024"',
		"[features]",
		"extra=[]",
		"[[bin]]",
		'name="helper"',
		'path="src/bin/helper.rs"',
		'required-features=["extra"]',
		"[[test]]",
		'name="gated_it"',
		'path="tests/gated_it.rs"',
		'required-features=["extra"]',
		"[[example]]",
		'name="demo"',
		'path="examples/demo.rs"',
		'required-features=["extra"]',
		"",
	].join("\n"),
	"crate-a/src/lib.rs": "pub fn answer() -> u32 { 42 }\n#[test] fn unit_ok() { assert_eq!(answer(), 42); }\n",
	"crate-a/src/bin/helper.rs": 'fn main() { println!("helper:{}", crate_a::answer()); }\n',
	"crate-a/tests/gated_it.rs": "#[test] fn gated_ok() { assert_eq!(crate_a::answer(), 42); }\n",
	"crate-a/examples/demo.rs": 'fn main() { println!("demo:{}", crate_a::answer()); }\n',
	"crate-b/Cargo.toml": '[package]\nname="crate-b"\nversion="0.1.0"\nedition="2024"\n[dependencies]\ncrate-a={path="../crate-a"}\n',
	"crate-b/src/main.rs": 'fn main() { println!("b:{}", crate_a::answer()); }\n',
};

/** Build target patterns and return parsed --show-output=json output paths. */
async function buildJson(...args: string[]): Promise<Record<string, string>> {
	const { stdout } = await run(binary, ["build", ...args, "--show-output=json", "--console", "simple"], options);
	return JSON.parse(stdout) as Record<string, string>;
}

try {
	for (const [path, source] of Object.entries(files)) {
		mkdirSync(resolve(root, path, ".."), { recursive: true });
		writeFileSync(join(root, path), source);
	}
	const cargo = (await run("rustup", ["which", "--toolchain", toolchain, "cargo"])).stdout.trim();
	const cargoEnv = { ...env, RUSTC: resolve(cargo, "../rustc") };
	await run(cargo, ["generate-lockfile", "--offline"], { ...options, env: cargoEnv });
	await run(binary, ["init"], options);

	// Recursive and package patterns omit disabled required-features targets and build the rest.
	const allOutputs = await buildJson("//...");
	assert.ok(allOutputs["root//crate-b:crate-b"], "crate-b binary must build under //...");
	assert.equal((await run(allOutputs["root//crate-b:crate-b"]!, [], options)).stdout.trim(), "b:42");
	assert.ok(!allOutputs["root//crate-a:helper"], "disabled required-features bin must produce no output under //...");

	const pkgOutputs = await buildJson("//crate-a:");
	assert.ok(pkgOutputs["root//crate-a:lib"], "crate-a lib must build under //crate-a:");
	assert.ok(!pkgOutputs["root//crate-a:helper"], "disabled required-features bin must produce no output under //crate-a:");

	// Indirect test selection via :lib or //... omits disabled required-features integration tests.
	const libTests = await run(binary, ["test", "//crate-a:lib", "--console", "simple"], options);
	assert.match(libTests.stderr, /Pass 1/);

	// Explicit selection of the gated binary without its feature reports Cargo's missing-feature error.
	await assert.rejects(
		run(binary, ["build", "//crate-a:helper", "--console", "simple"], options),
		/requires the features: `extra`/,
	);

	// Enabling the required feature makes the gated binary and integration test reachable.
	const enabled = await buildJson("//crate-a:helper", "-c", "rust.features=crate-a/extra");
	assert.ok(enabled["root//crate-a:helper"], "enabled required-features bin must build");
	assert.equal((await run(enabled["root//crate-a:helper"]!, [], options)).stdout.trim(), "helper:42");

	const enabledAll = await buildJson("//...", "-c", "rust.features=crate-a/extra");
	assert.ok(enabledAll["root//crate-a:helper"], "enabled required-features bin must build under //...");

	const enabledTests = await run(binary, ["test", "//crate-a:lib", "-c", "rust.features=crate-a/extra", "--console", "simple"], options);
	assert.match(enabledTests.stderr, /Pass 2/);

	console.log("ok: required-features targets omitted under patterns and reachable when features are enabled");
} finally {
	await run(binary, ["kill"], options);
	rmSync(base, { recursive: true });
}
