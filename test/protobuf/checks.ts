//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Verifies the fallible lint and breaking subtargets of an inferred protobuf library.

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";

const run = promisify(execFile);
const binary = resolve(process.argv[2]!);
const root = realpathSync(mkdtempSync(join(tmpdir(), "protobuf-checks-")));
const cwd = join(root, "workspace");
const env: NodeJS.ProcessEnv = { HOME: process.env["HOME"], PATH: "/usr/bin:/bin", BSMR_LOCAL_CACHE_DIR: join(root, "cache") };
const options = { cwd, env, timeout: 300_000, maxBuffer: 8 * 1024 * 1024 };
const proto = join(cwd, "proto/greet/v1/greet.proto");
const baseline = 'syntax = "proto3";\n\npackage greet.v1;\n\nmessage GreetRequest {\n  string name = 1;\n}\n\nmessage GreetResponse {\n  string greeting = 1;\n}\n\nservice GreetService {\n  rpc Greet(GreetRequest) returns (GreetResponse);\n}\n';

/** Build `target`, optionally against a breaking-change baseline. */
async function build(target: string, against?: string): Promise<unknown> {
	const config = against === undefined ? [] : ["-c", `protobuf.breaking_against=${against}`];
	return run(binary, ["build", target, ...config, "--console", "simple"], options);
}

mkdirSync(join(proto, ".."), { recursive: true });
writeFileSync(join(cwd, "proto/buf.yaml"), "version: v2\nlint:\n  use:\n    - STANDARD\nbreaking:\n  use:\n    - WIRE\n");
writeFileSync(proto, baseline);
try {
	await run(binary, ["init"], options);
	await run("git", ["init", "--quiet", "--initial-branch=main"], options);
	await run("git", ["add", "--all"], options);
	await run("git", ["-c", "user.name=test", "-c", "user.email=test@example.com", "commit", "--quiet", "--message=baseline"], options);
	const commit = (await run("git", ["rev-parse", "HEAD"], options)).stdout.trim();

	// A clean library passes its lint, and an unchanged library passes against its own commit.
	await build("//proto:proto[lint]");
	await build("//proto:proto[breaking]", commit);

	// A lint finding fails `[lint]` with buf's message and leaves the default output buildable.
	writeFileSync(proto, `${baseline}\nmessage bad_name {}\n`);
	await assert.rejects(build("//proto:proto[lint]"), /Message name "bad_name" should be PascalCase/);
	await build("//proto:proto");

	// The module's `breaking` rules decide: WIRE allows a renamed field and rejects a changed type.
	writeFileSync(proto, baseline.replace("string name = 1;", "string full_name = 1;"));
	await build("//proto:proto[breaking]", commit);
	writeFileSync(proto, baseline.replace("string name = 1;", "int32 name = 1;"));
	await assert.rejects(build("//proto:proto[breaking]", commit), /Field "1" with name "name" on message "GreetRequest" changed type from "string" to "int32"/);
	await build("//proto:proto", commit);

	// A baseline is content: a ref name fails with the command that resolves it, and no baseline means no check.
	await assert.rejects(build("//proto:proto[breaking]", "main"), /`\[protobuf\] breaking_against = main` is not a full commit id; a ref is not content, so pass `-c protobuf\.breaking_against=\$\(git rev-parse main\)`/);
	await assert.rejects(build("//proto:proto[breaking]"), /breaking/);

	console.log("ok: [lint] and [breaking] fail on findings and never change the library's default output");
} finally {
	await run(binary, ["kill"], { cwd, env }).catch(() => {});
	rmSync(root, { recursive: true, force: true });
}
