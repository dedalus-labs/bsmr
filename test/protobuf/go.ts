//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Verifies generated Go and Connect-Go code for a library, generator options, and content-keyed caching.

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { cpSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";

const run = promisify(execFile);
const binary = resolve(process.argv[2]!);
const prelude = process.argv[3];
const root = realpathSync(mkdtempSync(join(tmpdir(), "protobuf-go-")));
const cwd = join(root, "workspace");
const env: NodeJS.ProcessEnv = { HOME: process.env["HOME"], PATH: "/usr/bin:/bin", BSMR_LOCAL_CACHE_DIR: join(root, "cache") };
const options = { cwd, env, timeout: 300_000, maxBuffer: 8 * 1024 * 1024 };

const header = 'syntax = "proto3";\npackage greet.v1;\noption go_package = "example.com/gen/greet/v1;greetv1";\n';
const service = `${header}import "greet/v1/mood.proto";\nmessage GreetRequest { string name = 1; Mood mood = 2; }\nmessage GreetResponse { string greeting = 1; }\nservice GreetService { rpc Greet(GreetRequest) returns (GreetResponse); }\n`;
const files: Record<string, string> = {
	"BUILD.bsmr": [
		'load("@prelude//protobuf:defs.bzl", "connect_go_proto", "go_proto", "proto_library")',
		'proto_library(name = "mood", srcs = ["greet/v1/mood.proto"])',
		'proto_library(name = "greet", srcs = ["greet/v1/greet.proto"], deps = [":mood"])',
		'go_proto(name = "go", protos = [":greet", ":mood"], opts = ["paths=source_relative"])',
		'go_proto(name = "go_import_paths", protos = [":greet"])',
		'connect_go_proto(name = "connect", protos = [":greet"], opts = ["paths=source_relative"], plugin = "toolchains//:protoc-gen-connect-go-2.0.2")',
		'connect_go_proto(name = "connect_unselected", protos = [":greet"])',
		'connect_go_proto(name = "connect_v1", protos = [":greet"], opts = ["paths=source_relative"], plugin = "toolchains//:protoc-gen-connect-go-1.21.1")',
		'connect_go_proto(name = "connect_without_services", protos = [":mood"], plugin = "toolchains//:protoc-gen-connect-go-2.0.2")',
		"",
	].join("\n"),
	"greet/v1/greet.proto": service,
	"greet/v1/mood.proto": `${header}message Mood { string label = 1; }\n`,
};

/** Build `target` and return its output directory with the executors of its `buf generate` actions. */
async function build(target: string): Promise<{ path: string; executors: string[] }> {
	const { stdout, stderr } = await run(binary, ["build", target, "--show-output=json", "--console", "simple"], options);
	const trace = /Build ID: ([a-f0-9-]+)/.exec(stderr)?.[1];
	assert.ok(trace, stderr);
	const log = await run(binary, ["log", "what-ran", "--trace-id", trace, "--format", "json", "--filter-category", "buf_generate", "--no-remote"], options);
	const executors = log.stdout.trim().split("\n").filter(Boolean).map((line) => (JSON.parse(line) as { reproducer: { executor: string } }).reproducer.executor);
	return { path: Object.values(JSON.parse(stdout) as Record<string, string>)[0]!, executors };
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

	// One action generates message code for every listed library's own files.
	const go = await build("//:go");
	assert.deepEqual(go.executors, ["Local"]);
	assert.match(readFileSync(join(go.path, "greet/v1/greet.pb.go"), "utf8"), /^\/\/ \tprotoc-gen-go v1\.36\.12$[^]*^package greetv1$[^]*^type GreetRequest struct/m);
	assert.match(readFileSync(join(go.path, "greet/v1/mood.pb.go"), "utf8"), /^type Mood struct/m);

	// An imported file belongs to its own library, and options choose the layout.
	const imported = await build("//:go_import_paths");
	assert.ok(existsSync(join(imported.path, "example.com/gen/greet/v1/greet.pb.go")));
	assert.ok(!existsSync(join(imported.path, "example.com/gen/greet/v1/mood.pb.go")));

	// Connect code comes from a named release. Its majors generate incompatible code, so none is the default.
	await assert.rejects(build("//:connect_unselected"), /protoc-gen-connect-go has no default version, because its pinned releases \["1\.21\.1", "2\.0\.2"\] generate incompatible code/);
	const connect = await build("//:connect");
	assert.match(readFileSync(join(connect.path, "greet/v1/greetv1connect/greet.connect.go"), "utf8"), /connect "connectrpc\.com\/connect\/v2"[^]*func NewGreetServiceClient\(/);
	const previous = await build("//:connect_v1");
	assert.match(readFileSync(join(previous.path, "greet/v1/greetv1connect/greet.connect.go"), "utf8"), /connect "connectrpc\.com\/connect"$/m);

	// A library without services yields an empty directory, as `buf generate` does.
	assert.deepEqual(readdirSync((await build("//:connect_without_services")).path), []);

	// Unchanged libraries restore generated code from the cache, and a new field regenerates it.
	await run(binary, ["clean"], options);
	assert.deepEqual((await build("//:go")).executors, ["Cache"]);
	writeFileSync(join(cwd, "greet/v1/greet.proto"), service.replace("string greeting = 1;", "string greeting = 1; string locale = 2;"));
	const changed = await build("//:go");
	assert.deepEqual(changed.executors, ["Local"]);
	assert.match(readFileSync(join(changed.path, "greet/v1/greet.pb.go"), "utf8"), /Locale +string/);

	console.log("ok: go_proto and connect_go_proto generate from descriptor sets and cache by content");
} finally {
	await run(binary, ["kill"], { cwd, env }).catch(() => {});
	rmSync(root, { recursive: true, force: true });
}
