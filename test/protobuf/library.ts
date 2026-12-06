//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Verifies proto_library descriptor sets, import paths, dependency edges, and content-keyed caching.

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";

const run = promisify(execFile);
const binary = resolve(process.argv[2]!);
const prelude = process.argv[3];
const root = realpathSync(mkdtempSync(join(tmpdir(), "protobuf-library-")));
const cwd = join(root, "workspace");
const env: NodeJS.ProcessEnv = { HOME: process.env["HOME"], PATH: "/usr/bin:/bin", BSMR_LOCAL_CACHE_DIR: join(root, "cache") };
const options = { cwd, env, timeout: 300_000, maxBuffer: 8 * 1024 * 1024 };

const money = 'syntax = "proto3";\npackage acme.money.v1;\nmessage Money { string currency = 1; int64 units = 2; }\n';
const pay = 'syntax = "proto3";\npackage acme.pay.v1;\nimport "acme/money/v1/money.proto";\nmessage Charge { acme.money.v1.Money amount = 1; }\n';
const files: Record<string, string> = {
	// A `buf.yaml` that claims the whole project must not move the import root of a library below it.
	"buf.yaml": "version: v2\n",
	"types/BUILD.bsmr": 'load("@prelude//protobuf:defs.bzl", "proto_library")\nproto_library(name = "money", srcs = ["v1/money.proto"], import_prefix = "acme/money", visibility = ["PUBLIC"])\n',
	"types/v1/money.proto": money,
	"api/BUILD.bsmr": 'load("@prelude//protobuf:defs.bzl", "proto_library")\nproto_library(name = "pay", srcs = glob(["proto/**/*.proto"]), strip_import_prefix = "proto", deps = ["//types:money"])\n',
	"api/proto/acme/pay/v1/pay.proto": pay,
};

/** Build `target` in `directory` and return its descriptor path with the executors of its `buf build` actions. */
async function build(target: string, directory = cwd): Promise<{ path: string; executors: string[] }> {
	const context = { ...options, cwd: directory };
	const { stdout, stderr } = await run(binary, ["build", target, "--show-output=json", "--console", "simple"], context);
	const trace = /Build ID: ([a-f0-9-]+)/.exec(stderr)?.[1];
	assert.ok(trace, stderr);
	const log = await run(binary, ["log", "what-ran", "--trace-id", trace, "--format", "json", "--filter-category", "buf_build", "--no-remote"], context);
	const executors = log.stdout.trim().split("\n").filter(Boolean).map((line) => (JSON.parse(line) as { reproducer: { executor: string } }).reproducer.executor);
	return { path: Object.values(JSON.parse(stdout) as Record<string, string>)[0]!, executors };
}

/** Decode a descriptor set with the pinned buf and return each file's name and import flag. */
async function describe(path: string): Promise<[string, boolean][]> {
	const { stdout } = await run(binary, ["run", "toolchains//:buf", "--console", "none", "--", "build", path, "--output", "-#format=json"], options);
	const image = JSON.parse(stdout) as { file: { name: string; bufExtension?: { isImport?: boolean } }[] };
	return image.file.map((file) => [file.name, file.bufExtension?.isImport === true]);
}

for (const [relative, content] of Object.entries(files)) {
	mkdirSync(resolve(cwd, relative, ".."), { recursive: true });
	writeFileSync(join(cwd, relative), content);
}
try {
	await run(binary, ["init"], options);
	if (prelude !== undefined) {
		cpSync(resolve(prelude), join(cwd, "prelude"), { recursive: true });
		writeFileSync(join(cwd, ".bsmr"), `${readFileSync(join(cwd, ".bsmr"), "utf8")}\n[external_cells]\nprelude = disabled\n`);
	}

	// The descriptor set holds the library's files under their import paths and marks imports.
	// A dependency contributes its sources, so its own descriptor set is not built.
	const first = await build("//api:pay");
	assert.deepEqual(first.executors, ["Local"]);
	assert.deepEqual(await describe(first.path), [["acme/money/v1/money.proto", true], ["acme/pay/v1/pay.proto", false]]);

	// The same sources in another checkout restore the descriptor set by content.
	const second = join(root, "second");
	cpSync(cwd, second, { recursive: true, filter: (source) => !source.includes("bsmr-out") });
	assert.deepEqual((await build("//api:pay", second)).executors, ["Cache"]);
	await run(binary, ["kill"], { ...options, cwd: second });

	// A change to an imported file recompiles its importer, and reverting it is a cache hit again.
	writeFileSync(join(cwd, "types/v1/money.proto"), money.replace("int64 units = 2;", "int64 units = 2; int32 nanos = 3;"));
	assert.deepEqual((await build("//api:pay")).executors, ["Local"]);
	writeFileSync(join(cwd, "types/v1/money.proto"), money);
	assert.deepEqual((await build("//api:pay")).executors, ["Cache"]);

	// An import that no dependency provides fails the build at the import statement.
	const manifest = join(cwd, "api/BUILD.bsmr");
	writeFileSync(manifest, readFileSync(manifest, "utf8").replace(', deps = ["//types:money"]', ""));
	await assert.rejects(build("//api:pay"), /acme\/pay\/v1\/pay\.proto:3:1:imported file does not exist/);

	console.log("ok: proto_library compiles import paths and dependencies and caches by content");
} finally {
	await run(binary, ["kill"], { cwd, env }).catch(() => {});
	rmSync(root, { recursive: true, force: true });
}
