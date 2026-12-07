//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Verifies that a Go module with committed generated code builds when its protobuf workspace cannot.

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { appendFileSync, cpSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";

const run = promisify(execFile);
const binary = resolve(process.argv[2]!);
const version = process.argv[3] ?? "1.26.7";
const root = realpathSync(mkdtempSync(join(tmpdir(), "protobuf-committed-")));
const cwd = join(root, "workspace");
const env: NodeJS.ProcessEnv = { HOME: process.env["HOME"], PATH: "/usr/bin:/bin", BSMR_LOCAL_CACHE_DIR: join(root, "cache") };
const options = { cwd, env, timeout: 600_000, maxBuffer: 16 * 1024 * 1024 };
cpSync(fileURLToPath(new URL("../fixtures/protobuf-go", import.meta.url)), cwd, { recursive: true });
appendFileSync(join(cwd, "go.mod"), `\ntoolchain go${version}\n`);

try {
	await run(binary, ["init"], options);
	await run(binary, ["go", "toolchain", "--version", version], options);

	// Commit the generated code, as a module that predates build-time generation does.
	const { stdout } = await run(binary, ["build", "//proto:go", "//proto:connect-go", "--show-output=json", "--console", "simple"], options);
	for (const directory of Object.values(JSON.parse(stdout) as Record<string, string>)) {
		cpSync(directory, join(cwd, "gen"), { recursive: true, dereference: true });
	}
	// One generator of the directory names a release that is not pinned. Its committed files stay
	// Go sources, the whole directory comes from the module, and the synchronization names the target.
	const generators = readFileSync(join(cwd, "proto/buf.gen.yaml"), "utf8");
	writeFileSync(join(cwd, "proto/buf.gen.yaml"), generators.replace("connectrpc/go:v1.21.1", "connectrpc/go:v1.19.1"));
	await run(binary, ["build", "//proto:go", "--console", "simple"], options);
	assert.match((await run(binary, ["go", "sync"], options)).stderr, /These generator targets did not build[^]*`root\/\/proto:connect-go`[^]*1\.19\.1/);
	assert.equal((await run(binary, ["run", "//cmd/greeter:bin", "--console", "none"], options)).stdout, "Hello, Ada\n");
	writeFileSync(join(cwd, "proto/buf.gen.yaml"), generators);

	// The workspace gains a dependency that nothing pins, so its own targets fail by name.
	appendFileSync(join(cwd, "proto/buf.yaml"), "deps:\n  - buf.build/googleapis/googleapis\n");
	await assert.rejects(run(binary, ["build", "//proto:go", "--console", "simple"], options), /`buf\.yaml` depends on `buf\.build\/googleapis\/googleapis`, which `buf\.lock` does not pin/);

	// The Go packages beside it still load, synchronize and run against the committed code.
	await run(binary, ["go", "sync"], options);
	assert.match((await run(binary, ["targets", "//cmd/greeter:"], options)).stdout, /^root\/\/cmd\/greeter:bin$/m);
	assert.equal((await run(binary, ["run", "//cmd/greeter:bin", "--console", "none"], options)).stdout, "Hello, Ada\n");

	// Without the committed code, the Go command's error is joined by the generator targets that did not build.
	rmSync(join(cwd, "gen"), { recursive: true });
	await assert.rejects(
		run(binary, ["go", "sync"], options),
		/cannot find module providing package example\.com\/shop\/gen\/greet\/v1[^]*These generator targets did not build[^]*`root\/\/proto:go`[^]*`buf\.lock` does not pin/,
	);

	console.log("ok: an unbuildable protobuf workspace fails its own targets and leaves committed Go code building");
} finally {
	await run(binary, ["kill"], { cwd, env }).catch(() => {});
	rmSync(root, { recursive: true, force: true });
}
