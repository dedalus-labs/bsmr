//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Verifies that every pinned protobuf tool runs at its catalog version on this host.

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";

const run = promisify(execFile);
const binary = resolve(process.argv[2]!);
const prelude = process.argv[3];
const root = realpathSync(mkdtempSync(join(tmpdir(), "protobuf-toolchain-")));
const cwd = join(root, "workspace");
// A system-only PATH holds the `tar` that archive extraction runs and no compiler, generator or Node.
const env: NodeJS.ProcessEnv = { HOME: process.env["HOME"], PATH: "/usr/bin:/bin", BSMR_LOCAL_CACHE_DIR: join(root, "cache") };
const options = { cwd, env, timeout: 300_000, maxBuffer: 8 * 1024 * 1024 };
const tools = ["buf", "protoc-gen-go", "protoc-gen-go-grpc", "protoc-gen-connect-go", "protoc-gen-connect-openapi", "protoc-gen-es"];

/** Run one tool target with `--version` and return what it printed. */
async function version(target: string, ...config: string[]): Promise<string> {
	const { stdout, stderr } = await run(binary, ["run", ...config, `toolchains//:${target}`, "--console", "none", "--", "--version"], options);
	return stdout + stderr;
}

mkdirSync(cwd, { recursive: true });
try {
	await run(binary, ["init"], options);
	if (prelude !== undefined) {
		cpSync(resolve(prelude), join(cwd, "prelude"), { recursive: true });
		writeFileSync(join(cwd, ".bsmr"), `${readFileSync(join(cwd, ".bsmr"), "utf8")}\n[external_cells]\nprelude = disabled\n`);
	}

	// Every `<tool>-<version>` target reports the version its name pins.
	const listed = (await run(binary, ["targets", "toolchains//:"], options)).stdout.split("\n");
	for (const tool of tools) {
		const pinned = listed.flatMap((label) => new RegExp(`:${tool}-(\\d+\\.\\d+\\.\\d+)$`).exec(label)?.[1] ?? []);
		assert.ok(pinned.length > 0, `no pinned release of ${tool} in:\n${listed.join("\n")}`);
		for (const release of pinned) {
			assert.ok((await version(`${tool}-${release}`)).includes(release), `${tool}-${release} reported another version`);
		}
	}

	// `.bsmr` selects the default, and a version outside the catalog fails and lists the catalog.
	assert.ok((await version("protoc-gen-go")).includes("1.36.12"));
	assert.ok((await version("protoc-gen-go", "-c", "protobuf.protoc-gen-go=1.36.11")).includes("1.36.11"));
	await assert.rejects(
		version("protoc-gen-go", "-c", "protobuf.protoc-gen-go=1.0.0"),
		/`\[protobuf\] protoc-gen-go = 1\.0\.0` is not a pinned version; choose one of \["1\.36\.11", "1\.36\.12"\]/,
	);

	console.log("ok: pinned buf and its Go, Go gRPC, Connect-Go, Connect OpenAPI and ES generators run at their catalog versions");
} finally {
	await run(binary, ["kill"], { cwd, env }).catch(() => {});
	rmSync(root, { recursive: true, force: true });
}
