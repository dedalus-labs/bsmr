//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Verifies that a Cargo crate nested under a Go package keeps its checkout sources.

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";

const run = promisify(execFile);
const binary = resolve(process.argv[2]!);
const toolchain = process.argv[3] ?? "1.97.1";
const goVersion = process.argv[4] ?? "1.26.7";
const base = realpathSync(mkdtempSync(join(tmpdir(), "rust-go-checkout-")));
const root = join(base, "project");
mkdirSync(root);
const env: NodeJS.ProcessEnv = { ...process.env, BSMR_LOCAL_CACHE_DIR: join(base, "cache") };
delete env["RUSTFLAGS"];
delete env["CARGO_ENCODED_RUSTFLAGS"];
const options = { cwd: root, env, timeout: 180_000, maxBuffer: 8 * 1024 * 1024 };

const files: Record<string, string> = {
	"Cargo.toml": '[workspace]\nmembers = ["tools/shim"]\nresolver = "3"\n',
	"rust-toolchain.toml": `[toolchain]\nchannel = ${JSON.stringify(toolchain)}\n`,
	"tools/go.mod": `module example.com/tools\n\ngo ${goVersion}\n`,
	"tools/main.go": 'package main\n\nimport "fmt"\n\nfunc main() { fmt.Println("go ok") }\n',
	"tools/shim/Cargo.toml": '[package]\nname = "shim"\nversion = "0.1.0"\nedition = "2024"\n',
	"tools/shim/src/lib.rs": "pub fn answer() -> u32 { 42 }\n",
	"tools/shim/src/main.rs": 'fn main() { println!("rust {}", shim::answer()); }\n',
};

try {
	for (const [path, source] of Object.entries(files)) {
		mkdirSync(resolve(root, path, ".."), { recursive: true });
		writeFileSync(join(root, path), source);
	}
	const cargo = (await run("rustup", ["which", "--toolchain", toolchain, "cargo"])).stdout.trim();
	await run(cargo, ["generate-lockfile", "--offline"], {
		...options,
		env: { ...env, RUSTC: resolve(cargo, "../rustc") },
	});
	await run(binary, ["init"], options);

	// Sync the Go module first so `tools` becomes a GoManifest package, then build both.
	await run(binary, ["build", "tools", "--console", "simple"], options);
	const built = await run(binary, ["build", "tools/shim:shim", "--show-output=json", "--console", "simple"], options);
	const executable = Object.values(JSON.parse(built.stdout) as Record<string, string>)[0]!;
	assert.equal((await run(executable, [], options)).stdout.trim(), "rust 42");
	await run(binary, ["build", "//tools/shim/...", "--console", "simple"], options);

	console.log("ok: Cargo crate under GoManifest package retains checkout sources");
} finally {
	await run(binary, ["kill"], options);
	rmSync(base, { recursive: true });
}
