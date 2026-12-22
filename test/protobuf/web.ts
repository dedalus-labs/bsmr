//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Verifies that a pnpm package typechecks, bundles and runs against TypeScript generated at build time.

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { cpSync, existsSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { promisify } from "node:util";

const run = promisify(execFile);
const binary = resolve(process.argv[2]!);
const root = realpathSync(mkdtempSync(join(tmpdir(), "protobuf-web-")));
const cwd = join(root, "workspace");
const env: NodeJS.ProcessEnv = { HOME: process.env["HOME"], PATH: "/usr/bin:/bin", BSMR_LOCAL_CACHE_DIR: join(root, "cache") };
const options = { cwd, env, timeout: 300_000, maxBuffer: 8 * 1024 * 1024 };
cpSync(fileURLToPath(new URL("../fixtures/protobuf-web", import.meta.url)), cwd, { recursive: true });

try {
	await run(binary, ["init"], options);

	// The checkout holds no generated file, yet the package typechecks against one.
	assert.ok(!existsSync(join(cwd, "web/src/gen")));
	await run(binary, ["build", "web:typecheck", "--console", "simple"], options);

	// The bundle runs the generated schema against the locked runtime.
	const { stdout } = await run(binary, ["build", "web", "--show-output=json", "--console", "simple"], options);
	const bundle = join(Object.values(JSON.parse(stdout) as Record<string, string>)[0]!, "index.mjs");
	const web = (await import(pathToFileURL(bundle).href)) as { roundTrip(name: string): string };
	assert.equal(web.roundTrip("Ada"), "Ada");

	// Renaming a field regenerates the client, so the stale use in the package fails to typecheck.
	const proto = join(cwd, "proto/greet/v1/greet.proto");
	writeFileSync(proto, readFileSync(proto, "utf8").replace("string name = 1;", "string full_name = 1;"));
	await assert.rejects(run(binary, ["build", "web:typecheck", "--console", "simple"], options), /'name' does not exist in type/);

	console.log("ok: a pnpm package typechecks, bundles and runs against TypeScript generated at build time");
} finally {
	await run(binary, ["kill"], { cwd, env }).catch(() => {});
	rmSync(root, { recursive: true, force: true });
}
