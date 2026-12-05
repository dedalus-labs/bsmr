//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Checks that cargo_binary declares explicit feature sets with Cargo-matched unification and cache sharing.

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";

const run = promisify(execFile);
const binary = resolve(process.argv[2]!);
const toolchain = process.argv[3] ?? "1.97.1";
const base = realpathSync(mkdtempSync(join(tmpdir(), "rust-features-")));
const root = join(base, "project");
mkdirSync(root);
const env: NodeJS.ProcessEnv = { ...process.env, BSMR_LOCAL_CACHE_DIR: join(base, "cache") };
delete env["RUSTFLAGS"];
delete env["CARGO_ENCODED_RUSTFLAGS"];
const options = { cwd: root, env, timeout: 180_000, maxBuffer: 8 * 1024 * 1024 };

const files: Record<string, string> = {
	"rust-toolchain.toml": `[toolchain]\nchannel=${JSON.stringify(toolchain)}\n`,
	"Cargo.toml": '[workspace]\nmembers=["app", "dep"]\nresolver="2"\n',
	"dep/Cargo.toml": '[package]\nname="dep"\nversion="0.1.0"\nedition="2024"\n[features]\ndefault=["def"]\ndef=[]\nalpha=[]\nbeta=[]\ngamma=[]\n',
	"dep/src/lib.rs": 'pub fn flags() -> String { format!("{}{}{}{}", u8::from(cfg!(feature="def")), u8::from(cfg!(feature="alpha")), u8::from(cfg!(feature="beta")), u8::from(cfg!(feature="gamma"))) }\n',
	"app/Cargo.toml": '[package]\nname="app"\nversion="0.1.0"\nedition="2024"\ndefault-run="main_bin"\n[[bin]]\nname="main_bin"\npath="src/main.rs"\n[[bin]]\nname="aux_bin"\npath="src/main.rs"\n[dependencies]\ndep={path="../dep", default-features=false}\n[features]\ndefault=["legacy"]\nlegacy=["dep/def"]\na=["dep/alpha"]\nb=["dep/beta"]\nc=["dep/gamma"]\n',
	"app/src/main.rs": 'fn main() { println!("{}:{}:{}:{}:{}:{}", cfg!(feature="legacy"), cfg!(feature="a"), cfg!(feature="b"), cfg!(feature="c"), dep::flags(), cfg!(debug_assertions)); }\n',
	"targets/BUILD.bsmr": 'cargo_binary(name="ab_release", crate="root//app", default_features=False, features=["a", "b"], profile="release")\ncargo_binary(name="ac_dev", crate="root//app", bin="aux_bin", default_features=False, features=["a", "c"])\n',
};

/** Build targets and return target-keyed stdout plus rustc execution records. */
async function build(targets: string[], cwd = root) {
	const context = { ...options, cwd };
	const { stdout, stderr } = await run(binary, ["build", ...targets, "--show-output=json", "--console", "simple"], context);
	const outputs: Record<string, string> = {};
	for (const [label, exe] of Object.entries(JSON.parse(stdout) as Record<string, string>)) {
		outputs[label] = (await run(exe, [], context)).stdout.trim();
	}
	const trace = /Build ID: ([a-f0-9-]+)/.exec(stderr)?.[1];
	assert.ok(trace, stderr);
	const log = await run(binary, ["log", "what-ran", "--trace-id", trace, "--format", "json", "--filter-category", "rustc.*"], context);
	const executions = log.stdout.trim().split("\n").filter(Boolean).map((line) => JSON.parse(line) as { reproducer: { executor: string } });
	return { outputs, executions };
}

try {
	for (const [path, source] of Object.entries(files)) {
		mkdirSync(resolve(root, path, ".."), { recursive: true });
		writeFileSync(join(root, path), source);
	}
	const cargo = (await run("rustup", ["which", "--toolchain", toolchain, "cargo"])).stdout.trim();
	const cargoEnv = { ...env, RUSTC: resolve(cargo, "../rustc") };
	await run(cargo, ["generate-lockfile", "--offline"], { ...options, env: cargoEnv });
	const expectedAb = (await run(cargo, ["run", "--locked", "--offline", "--release", "-p", "app", "--bin", "main_bin", "--no-default-features", "--features", "a,b"], { ...options, env: cargoEnv })).stdout.trim();
	const expectedAc = (await run(cargo, ["run", "--locked", "--offline", "-p", "app", "--bin", "aux_bin", "--no-default-features", "--features", "a,c"], { ...options, env: cargoEnv })).stdout.trim();
	assert.equal(expectedAb, "false:true:true:false:0110:false");
	assert.equal(expectedAc, "false:true:false:true:0101:true");

	await run(binary, ["init"], options);
	writeFileSync(join(root, ".bsmr"), readFileSync(join(root, ".bsmr"), "utf8") + "\n[bsmr]\ndefault_allow_cache_upload = true\n");

	// Building both feature variants in one command keeps their feature unification distinct.
	const both = await build(["targets:ab_release", "targets:ac_dev"]);
	assert.equal(both.outputs["root//targets:ab_release"], expectedAb);
	assert.equal(both.outputs["root//targets:ac_dev"], expectedAc);
	// A second checkout reuses the shared action cache without executing rustc locally.
	const clone = join(base, "clone");
	cpSync(root, clone, { recursive: true, filter: (path) => !path.includes("/bsmr-out") });
	try {
		const reused = await build(["targets:ab_release"], clone);
		assert.equal(reused.outputs["root//targets:ab_release"], expectedAb);
		assert.ok(reused.executions.length > 0 && reused.executions.every((a) => a.reproducer.executor === "Cache"));
	} finally { await run(binary, ["kill"], { ...options, cwd: clone }); }
	// Crate-local BUILD.bsmr lets `bsmr build app` build with the target's declared features.
	writeFileSync(join(root, "app/BUILD.bsmr"), 'cargo_binary(name = "app", bin = "main_bin", default_features = False, features = ["a", "b"], profile = "release")\n');
	assert.equal((await build(["app"])).outputs["root//app:app"], expectedAb);
	// Unknown features fail through Cargo validation.
	writeFileSync(join(root, "targets/BUILD.bsmr"), 'cargo_binary(name = "bad", crate = "root//app", default_features = False, features = ["missing"])\n');
	await assert.rejects(run(binary, ["build", "targets:bad"], options), /feature/);
	console.log("ok: cargo_binary explicit feature unification, distinct variants, crate-local rule, and cache sharing");
} finally {
	await run(binary, ["kill"], options);
	rmSync(base, { recursive: true });
}
