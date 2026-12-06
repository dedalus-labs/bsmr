//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Verifies that include_bytes!, include_str!, and #[path] inputs outside src/ are tracked and invalidated.

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";

const run = promisify(execFile);
const binary = resolve(process.argv[2]!);
const toolchain = process.argv[3] ?? "1.97.1";
const base = realpathSync(mkdtempSync(join(tmpdir(), "rust-include-inputs-")));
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
	"crate-a/Cargo.toml": '[package]\nname="crate-a"\nversion="0.1.0"\nedition="2024"\n',
	"crate-a/assets/banner.txt": "banner-v1",
	"shared/payload.bin": "payload-v1",
	"shared/nested.txt": "nested-v1",
	"shared/helper.rs": 'pub fn nested() -> &\'static str { include_str!("nested.txt").trim() }\n',
	"crate-b/Cargo.toml": '[package]\nname="crate-b"\nversion="0.1.0"\nedition="2024"\n',
	"crate-b/assets/note.txt": "note-v1",
	"crate-b/src/lib.rs": 'compile_error!("sibling crate must not compile when only its asset is included");\n',
	"crate-a/src/main.rs": [
		'#[path = "../../shared/helper.rs"]',
		"mod helper;",
		'const BANNER: &str = include_str!("../assets/banner.txt");',
		'const PAYLOAD: &[u8] = include_bytes!("../../shared/payload.bin");',
		'const NOTE: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../crate-b/assets/note.txt"));',
		"fn main() {",
		'    let payload = std::str::from_utf8(PAYLOAD).unwrap().trim();',
		'    println!("{}:{}:{}:{}", BANNER.trim(), payload, NOTE.trim(), helper::nested());',
		"}",
		"",
	].join("\n"),
};

/** Build crate-a and return its stdout alongside rustc action records. */
async function build(): Promise<{ output: string; actions: string[] }> {
	const { stdout, stderr } = await run(
		binary,
		["build", "//crate-a:crate-a", "--show-output=json", "--console", "simple"],
		options,
	);
	const executable = Object.values(JSON.parse(stdout) as Record<string, string>)[0]!;
	const output = (await run(executable, [], options)).stdout.trim();
	const trace = /Build ID: ([a-f0-9-]+)/.exec(stderr)?.[1];
	assert.ok(trace, stderr);
	const log = await run(
		binary,
		["log", "what-ran", "--trace-id", trace, "--format", "json", "--filter-category", "rustc.*", "--no-remote"],
		options,
	);
	return { output, actions: log.stdout.trim().split("\n").filter(Boolean) };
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

	const initial = await build();
	assert.equal(initial.output, "banner-v1:payload-v1:note-v1:nested-v1");
	assert.ok(initial.actions.length > 0);

	// Editing an unrelated source file in crate-b must not invalidate crate-a.
	writeFileSync(join(root, "crate-b/src/lib.rs"), 'compile_error!("still unrelated");\n');
	const untouched = await build();
	assert.equal(untouched.output, "banner-v1:payload-v1:note-v1:nested-v1");
	assert.deepEqual(untouched.actions, [], "unrelated sibling source edit must not recompile crate-a");

	// Editing each included file must invalidate and update the binary output.
	writeFileSync(join(root, "crate-a/assets/banner.txt"), "banner-v2");
	const afterBanner = await build();
	assert.equal(afterBanner.output, "banner-v2:payload-v1:note-v1:nested-v1");
	assert.ok(afterBanner.actions.length > 0, "crate-local asset edit must recompile");

	writeFileSync(join(root, "shared/payload.bin"), "payload-v2");
	const afterPayload = await build();
	assert.equal(afterPayload.output, "banner-v2:payload-v2:note-v1:nested-v1");
	assert.ok(afterPayload.actions.length > 0, "workspace-relative include_bytes! edit must recompile");

	writeFileSync(join(root, "crate-b/assets/note.txt"), "note-v2");
	const afterNote = await build();
	assert.equal(afterNote.output, "banner-v2:payload-v2:note-v2:nested-v1");
	assert.ok(afterNote.actions.length > 0, "CARGO_MANIFEST_DIR include_str! edit must recompile");

	writeFileSync(join(root, "shared/nested.txt"), "nested-v2");
	const afterNested = await build();
	assert.equal(afterNested.output, "banner-v2:payload-v2:note-v2:nested-v2");
	assert.ok(afterNested.actions.length > 0, "transitive #[path] include_str! edit must recompile");

	console.log("ok: include_bytes!, include_str!, CARGO_MANIFEST_DIR, and #[path] inputs tracked and invalidated");
} finally {
	await run(binary, ["kill"], options);
	rmSync(base, { recursive: true });
}
