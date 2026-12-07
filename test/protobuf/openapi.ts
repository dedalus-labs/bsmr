//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Verifies the pinned Connect OpenAPI generator, the `go run` plugin form, and options that name files.

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";

const run = promisify(execFile);
const binary = resolve(process.argv[2]!);
const root = realpathSync(mkdtempSync(join(tmpdir(), "protobuf-openapi-")));
const cwd = join(root, "workspace");
const env: NodeJS.ProcessEnv = { HOME: process.env["HOME"], PATH: "/usr/bin:/bin", BSMR_LOCAL_CACHE_DIR: join(root, "cache") };
const options = { cwd, env, timeout: 300_000, maxBuffer: 8 * 1024 * 1024 };

const generators = [
	"version: v2",
	"plugins:",
	'  - local: ["go", "run", "github.com/sudorandom/protoc-gen-connect-openapi@v0.19.1"]',
	"    out: ../openapi",
	"    strategy: all",
	"    types:",
	"      - greet.v1.GreetService",
	"    opt:",
	"      - base=openapi/base.yaml",
	"      - format=json",
	"      - path=greet.openapi.json",
	'  - local: ["go", "run", "google.golang.org/protobuf/cmd/protoc-gen-go@v1.36.11"]',
	"    out: ../gen",
	"    opt: paths=source_relative",
	"",
].join("\n");
const files: Record<string, string> = {
	"proto/buf.yaml": "version: v2\n",
	"proto/buf.gen.yaml": generators,
	"proto/openapi/base.yaml": 'openapi: 3.1.0\ninfo:\n  title: Shop API\n  version: "1"\n',
	"proto/greet/v1/greet.proto": 'syntax = "proto3";\npackage greet.v1;\noption go_package = "example.com/gen/greet/v1;greetv1";\nmessage GreetRequest { string name = 1; }\nmessage GreetResponse { string greeting = 1; }\nservice GreetService { rpc Greet(GreetRequest) returns (GreetResponse); }\nservice HiddenService { rpc Hide(GreetRequest) returns (GreetResponse); }\n',
};

/** Build `target` and return its output directory. */
async function build(target: string): Promise<string> {
	const { stdout } = await run(binary, ["build", target, "--show-output=json", "--console", "simple"], options);
	return Object.values(JSON.parse(stdout) as Record<string, string>)[0]!;
}

for (const [relative, content] of Object.entries(files)) {
	mkdirSync(resolve(cwd, relative, ".."), { recursive: true });
	writeFileSync(join(cwd, relative), content);
}
try {
	await run(binary, ["init"], options);

	// `go run <package>@<version>` selects the pinned release of the same program.
	assert.match(readFileSync(join(await build("//proto:go"), "greet/v1/greet.pb.go"), "utf8"), /^\/\/ \tprotoc-gen-go v1\.36\.11$/m);

	// One file describes the selected service, on top of the base document the option names.
	const document = JSON.parse(readFileSync(join(await build("//proto:connect-openapi"), "greet.openapi.json"), "utf8")) as { info: { title: string }; paths: Record<string, unknown> };
	assert.equal(document.info.title, "Shop API");
	assert.deepEqual(Object.keys(document.paths), ["/greet.v1.GreetService/Greet"]);

	// The base document is an input: editing it rebuilds the description.
	writeFileSync(join(cwd, "proto/openapi/base.yaml"), files["proto/openapi/base.yaml"]!.replace("Shop API", "Store API"));
	const rebuilt = JSON.parse(readFileSync(join(await build("//proto:connect-openapi"), "greet.openapi.json"), "utf8")) as { info: { title: string } };
	assert.equal(rebuilt.info.title, "Store API");

	// A file outside the buf.yaml directory, named relative to buf.gen.yaml, is an input too.
	mkdirSync(join(cwd, "shared"));
	writeFileSync(join(cwd, "shared/base.yaml"), files["proto/openapi/base.yaml"]!.replace("Shop API", "Outside API"));
	writeFileSync(join(cwd, "proto/buf.gen.yaml"), generators.replace("base=openapi/base.yaml", "base=../shared/base.yaml"));
	const outside = async () => (JSON.parse(readFileSync(join(await build("//proto:connect-openapi"), "greet.openapi.json"), "utf8")) as { info: { title: string } }).info.title;
	assert.equal(await outside(), "Outside API");
	writeFileSync(join(cwd, "shared/base.yaml"), files["proto/openapi/base.yaml"]!.replace("Shop API", "Edited API"));
	assert.equal(await outside(), "Edited API");

	// A path that names no file fails that output and names the option.
	writeFileSync(join(cwd, "proto/buf.gen.yaml"), generators.replace("base=openapi/base.yaml", "base=../shared/missing.yaml"));
	await assert.rejects(build("//proto:connect-openapi"), /option `base` names `\.\.\/shared\/missing\.yaml`, which is not a file/);
	await build("//proto:go");

	console.log("ok: the pinned Connect OpenAPI generator reads its base file, strategy and types from buf.gen.yaml");
} finally {
	await run(binary, ["kill"], { cwd, env }).catch(() => {});
	rmSync(root, { recursive: true, force: true });
}
