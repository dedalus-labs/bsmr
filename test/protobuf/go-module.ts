//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Verifies that a Go binary builds and runs against Connect code generated at build time.

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { appendFileSync, cpSync, existsSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";

const run = promisify(execFile);
const binary = resolve(process.argv[2]!);
const version = process.argv[3] ?? "1.26.7";
const root = realpathSync(mkdtempSync(join(tmpdir(), "protobuf-go-module-")));
const cwd = join(root, "workspace");
const env: NodeJS.ProcessEnv = { HOME: process.env["HOME"], PATH: "/usr/bin:/bin", BSMR_LOCAL_CACHE_DIR: join(root, "cache") };
const options = { cwd, env, timeout: 600_000, maxBuffer: 16 * 1024 * 1024 };
cpSync(fileURLToPath(new URL("../fixtures/protobuf-go", import.meta.url)), cwd, { recursive: true });
appendFileSync(join(cwd, "go.mod"), `\ntoolchain go${version}\n`);

try {
	await run(binary, ["init"], options);
	await run(binary, ["go", "toolchain", "--version", version], options);

	// The first build synchronizes the module: it builds the generator targets, overlays their
	// files for `go list`, and compiles the generated packages. The checkout holds none of them.
	assert.equal((await run(binary, ["run", "//cmd/greeter:bin", "--console", "none"], options)).stdout, "Hello, Ada\n");
	assert.ok(!existsSync(join(cwd, "gen")));
	await run(binary, ["go", "sync", "--check"], options);

	// Renaming a field regenerates the client, so the stale accessor in the service fails to compile.
	const proto = join(cwd, "proto/greet/v1/greet.proto");
	writeFileSync(proto, readFileSync(proto, "utf8").replace("string greeting = 1;", "string text = 1;"));
	await assert.rejects(run(binary, ["build", "//cmd/greeter:bin", "--console", "simple"], options), /GetGreeting/);

	// Two entries that write the same file are an error that names both targets.
	writeFileSync(proto, readFileSync(proto, "utf8").replace("string text = 1;", "string greeting = 1;"));
	const generators = join(cwd, "proto/buf.gen.yaml");
	appendFileSync(generators, "  - remote: buf.build/protocolbuffers/go:v1.36.12\n    out: ../gen\n    opt: paths=source_relative\n");
	await assert.rejects(run(binary, ["go", "sync"], options), /generator targets `root\/\/proto:go` and `root\/\/proto:go-2` both write `".*gen\/greet\/v1\/greet\.pb\.go"`/);

	console.log("ok: a Go binary builds and runs against Connect code generated at build time");
} finally {
	await run(binary, ["kill"], { cwd, env }).catch(() => {});
	rmSync(root, { recursive: true, force: true });
}
