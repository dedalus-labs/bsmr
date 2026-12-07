//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Verifies the targets inferred from buf.yaml and buf.gen.yaml, and the errors for unsupported configuration.

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";

const run = promisify(execFile);
const binary = resolve(process.argv[2]!);
const prelude = process.argv[3];
const root = realpathSync(mkdtempSync(join(tmpdir(), "protobuf-native-")));
const cwd = join(root, "workspace");
const env: NodeJS.ProcessEnv = { HOME: process.env["HOME"], PATH: "/usr/bin:/bin", BSMR_LOCAL_CACHE_DIR: join(root, "cache") };
const options = { cwd, env, timeout: 300_000, maxBuffer: 8 * 1024 * 1024 };

const workspace = "version: v2\nmodules:\n  - path: api\n  - path: types\n";
const generators = [
	"version: v2",
	"plugins:",
	"  - remote: buf.build/protocolbuffers/go:v1.36.11",
	"    out: ../gen",
	"    opt:",
	"      - paths=source_relative",
	"  - remote: buf.build/connectrpc/go:v1.21.1",
	"    out: ../gen",
	"    opt: paths=source_relative",
	"  - remote: buf.build/grpc/go:v1.5.1",
	"    out: ../gen",
	"    opt: paths=source_relative",
	"  - local: protoc-gen-es",
	"    out: ../web/src/gen",
	"    opt: target=ts",
	'  - local: ["go", "run", "example.com/tools/protoc-gen-docs@v1.2.3"]',
	"    out: ../docs",
	"  - remote: buf.build/protocolbuffers/go",
	"    out: ../other",
	"    include_imports: true",
	"",
].join("\n");
const files: Record<string, string> = {
	"proto/buf.yaml": workspace,
	"proto/buf.gen.yaml": generators,
	"proto/api/greet/v1/greet.proto": 'syntax = "proto3";\npackage greet.v1;\noption go_package = "example.com/gen/greet/v1;greetv1";\nimport "acme/money/v1/money.proto";\nmessage GreetRequest { string name = 1; acme.money.v1.Money tip = 2; }\nmessage GreetResponse { string greeting = 1; }\nservice GreetService { rpc Greet(GreetRequest) returns (GreetResponse); }\n',
	"proto/types/acme/money/v1/money.proto": 'syntax = "proto3";\npackage acme.money.v1;\noption go_package = "example.com/gen/acme/money/v1;moneyv1";\nmessage Money { string currency = 1; int64 units = 2; }\n',
};

/** Build `target` and return its output path. */
async function build(target: string): Promise<string> {
	const { stdout } = await run(binary, ["build", target, "--show-output=json", "--console", "simple"], options);
	return Object.values(JSON.parse(stdout) as Record<string, string>)[0]!;
}

/** Replace one manifest, expect loading `//proto:` to fail with `error`, and restore the manifest. */
async function rejects(manifest: string, content: string, error: RegExp): Promise<void> {
	writeFileSync(join(cwd, manifest), content);
	await assert.rejects(run(binary, ["targets", "//proto:"], options), error);
	writeFileSync(join(cwd, manifest), files[manifest]!);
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

	// A directory with buf.yaml is a package with one library and one target per plugin entry.
	const targets = (await run(binary, ["targets", "//proto:"], options)).stdout.trim().split("\n").filter((label) => !label.includes("__bsmr_"));
	assert.deepEqual(targets, ["root//proto:connect-go", "root//proto:docs", "root//proto:es", "root//proto:go", "root//proto:go-2", "root//proto:go-grpc", "root//proto:proto"]);

	// The library holds every module's files at module-relative import paths, so modules import each other.
	const describe = await run(binary, ["run", "toolchains//:buf", "--console", "none", "--", "build", await build("//proto:proto"), "--output", "-#format=json"], options);
	const image = JSON.parse(describe.stdout) as { file: { name: string; bufExtension?: { isImport?: boolean } }[] };
	assert.deepEqual(image.file.map((file) => [file.name, file.bufExtension?.isImport === true]), [["acme/money/v1/money.proto", false], ["greet/v1/greet.proto", false]]);

	// A versioned reference selects that pinned release. A bare reference and a local name select the default.
	assert.match(readFileSync(join(await build("//proto:go"), "greet/v1/greet.pb.go"), "utf8"), /^\/\/ \tprotoc-gen-go v1\.36\.11$/m);
	assert.match(readFileSync(join(await build("//proto:connect-go"), "greet/v1/greetv1connect/greet.connect.go"), "utf8"), /"connectrpc\.com\/connect"$/m);
	assert.match(readFileSync(join(await build("//proto:es"), "greet/v1/greet_pb.ts"), "utf8"), /protoc-gen-es v2\.17\.0 with parameter "target=ts"/);

	// A generator is named after its tool, so `buf.build/grpc/go` is `go-grpc` and not a second `go`.
	assert.match(readFileSync(join(await build("//proto:go-grpc"), "greet/v1/greet_grpc.pb.go"), "utf8"), /^\/\/ - protoc-gen-go-grpc v1\.5\.1$/m);

	// An entry that cannot be built is a target that fails when requested and says why.
	await assert.rejects(build("//proto:docs"), /`buf\.gen\.yaml` plugin `docs` cannot be built: no pinned generator matches `go run example\.com\/tools\/protoc-gen-docs@v1\.2\.3`/);
	await assert.rejects(build("//proto:go-2"), /`buf\.gen\.yaml` plugin `go-2` cannot be built: `include_imports` is not supported/);

	// A dependency without a buf.lock fails the library and every output over it, and the package still loads.
	writeFileSync(join(cwd, "proto/buf.yaml"), `${workspace}deps:\n  - buf.build/googleapis/googleapis\n`);
	await run(binary, ["targets", "//proto:"], options);
	for (const target of ["//proto:proto", "//proto:go"]) {
		await assert.rejects(build(target), /`buf\.yaml` depends on `buf\.build\/googleapis\/googleapis`, which `buf\.lock` does not pin/);
	}
	writeFileSync(join(cwd, "proto/buf.yaml"), workspace);

	// A version that is not pinned fails the outputs that name it. The package loads and its other outputs build.
	writeFileSync(join(cwd, "proto/buf.gen.yaml"), generators.replace("v1.36.11", "v1.0.0"));
	await assert.rejects(build("//proto:go"), /protoc-gen-go 1\.0\.0 is not a pinned version; choose one of \["1\.36\.11", "1\.36\.12"\]/);
	await build("//proto:connect-go");
	writeFileSync(join(cwd, "proto/buf.gen.yaml"), generators);

	// A generator whose pinned majors differ has no default: an entry without a version fails that output alone.
	writeFileSync(join(cwd, "proto/buf.gen.yaml"), generators.replace("connectrpc/go:v1.21.1", "connectrpc/go"));
	await assert.rejects(build("//proto:connect-go"), /protoc-gen-connect-go has no default version[^]*set `\[protobuf\] protoc-gen-connect-go = <version>` in `\.bsmr`/);
	await build("//proto:go");
	const selected = await run(binary, ["build", "//proto:connect-go", "-c", "protobuf.protoc-gen-connect-go=2.0.2", "--show-output=json", "--console", "simple"], options);
	const connect = Object.values(JSON.parse(selected.stdout) as Record<string, string>)[0]!;
	assert.match(readFileSync(join(connect, "greet/v1/greetv1connect/greet.connect.go"), "utf8"), /connectrpc\.com\/connect\/v2/);
	writeFileSync(join(cwd, "proto/buf.gen.yaml"), generators);

	// Unsupported or invalid configuration fails at load time and names the file and the field.
	await rejects("proto/buf.yaml", "version: v1\n", /`buf\.yaml` must declare `version: v2`; run `buf config migrate` to convert it/);
	await rejects("proto/buf.yaml", `${workspace}    excludes:\n      - types/acme\n`, /`buf\.yaml` field `modules\[1\]\.excludes` is not supported/);
	await rejects("proto/buf.yaml", "version: v2\nmodules:\n  - path: api\n  - path: api-next\n  - path: api/greet\n", /`buf\.yaml` modules `api` and `api\/greet` overlap/);
	await rejects("proto/buf.gen.yaml", generators.replace("out: ../gen", "out: ../../gen"), /`buf\.gen\.yaml` field `plugins\[0\]\.out` must be a directory inside the project/);
	await rejects("proto/buf.gen.yaml", `${generators}managed:\n  enabled: true\n`, /`buf\.gen\.yaml` field `managed` is not supported/);

	console.log("ok: buf.yaml and buf.gen.yaml become library and generator targets, and unsupported fields fail by name");
} finally {
	await run(binary, ["kill"], { cwd, env }).catch(() => {});
	rmSync(root, { recursive: true, force: true });
}
