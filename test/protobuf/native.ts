//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Verifies the library inferred from buf.yaml and the errors for unsupported configuration.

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
const files: Record<string, string> = {
	"proto/buf.yaml": workspace,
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

	// A directory with buf.yaml is a package with one library.
	const targets = (await run(binary, ["targets", "//proto:"], options)).stdout.trim().split("\n").filter((label) => !label.includes("__bsmr_"));
	assert.deepEqual(targets, ["root//proto:proto"]);

	// The library holds every module's files at module-relative import paths, so modules import each other.
	const describe = await run(binary, ["run", "toolchains//:buf", "--console", "none", "--", "build", await build("//proto:proto"), "--output", "-#format=json"], options);
	const image = JSON.parse(describe.stdout) as { file: { name: string; bufExtension?: { isImport?: boolean } }[] };
	assert.deepEqual(image.file.map((file) => [file.name, file.bufExtension?.isImport === true]), [["acme/money/v1/money.proto", false], ["greet/v1/greet.proto", false]]);

	// Unsupported or invalid configuration fails at load time and names the file and the field.
	await rejects("proto/buf.yaml", "version: v1\n", /`buf\.yaml` must declare `version: v2`; run `buf config migrate` to convert it/);
	await rejects("proto/buf.yaml", `${workspace}deps:\n  - buf.build/googleapis/googleapis\n`, /`buf\.yaml` depends on `buf\.build\/googleapis\/googleapis` from the Buf Schema Registry/);
	await rejects("proto/buf.yaml", `${workspace}    excludes:\n      - types/acme\n`, /`buf\.yaml` field `modules\[1\]\.excludes` is not supported/);
	await rejects("proto/buf.yaml", "version: v2\nmodules:\n  - path: api\n  - path: api-next\n  - path: api/greet\n", /`buf\.yaml` modules `api` and `api\/greet` overlap/);

	console.log("ok: buf.yaml becomes one library across its modules, and unsupported fields fail by name");
} finally {
	await run(binary, ["kill"], { cwd, env }).catch(() => {});
	rmSync(root, { recursive: true, force: true });
}
