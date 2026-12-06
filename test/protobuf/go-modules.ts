//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Verifies that generated Go packages resolve from a shared proto directory and across Go modules.

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { appendFileSync, cpSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";

const run = promisify(execFile);
const binary = resolve(process.argv[2]!);
const version = process.argv[3] ?? "1.26.7";
const root = realpathSync(mkdtempSync(join(tmpdir(), "protobuf-go-modules-")));
const cwd = join(root, "workspace");
const env: NodeJS.ProcessEnv = { HOME: process.env["HOME"], PATH: "/usr/bin:/bin", BSMR_LOCAL_CACHE_DIR: join(root, "cache") };
const options = { cwd, env, timeout: 600_000, maxBuffer: 16 * 1024 * 1024 };

// The proto directory is shared, outside both modules, and writes into the `shop` module.
cpSync(fileURLToPath(new URL("../fixtures/protobuf-go", import.meta.url)), join(cwd, "shop"), { recursive: true });
renameSync(join(cwd, "shop/proto"), join(cwd, "proto"));
const generators = join(cwd, "proto/buf.gen.yaml");
writeFileSync(generators, readFileSync(generators, "utf8").replaceAll("out: ../gen", "out: ../shop/gen"));
appendFileSync(join(cwd, "shop/go.mod"), `\ntoolchain go${version}\n`);

// A second module requires the first through `replace` and imports its generated package.
mkdirSync(join(cwd, "client/cmd/call"), { recursive: true });
writeFileSync(join(cwd, "client/go.mod"), `module example.com/client\n\ngo 1.26.0\n\ntoolchain go${version}\n\nrequire (\n\texample.com/shop v0.0.0\n\tgoogle.golang.org/protobuf v1.36.12\n)\n\nreplace example.com/shop => ../shop\n`);
cpSync(join(cwd, "shop/go.sum"), join(cwd, "client/go.sum"));
writeFileSync(join(cwd, "client/cmd/call/main.go"), 'package main\n\nimport (\n\t"fmt"\n\n\tgreetv1 "example.com/shop/gen/greet/v1"\n)\n\nfunc main() { fmt.Println((&greetv1.GreetRequest{Name: "Ada"}).GetName()) }\n');

try {
	await run(binary, ["init"], options);
	await run(binary, ["go", "toolchain", "--version", version], { ...options, cwd: join(cwd, "shop") });

	// The module that holds `out` builds against a `buf.gen.yaml` that sits outside it.
	assert.equal((await run(binary, ["run", "//shop/cmd/greeter:bin", "--console", "none"], options)).stdout, "Hello, Ada\n");

	// The module that reaches it through `replace` imports the same generated package.
	assert.equal((await run(binary, ["run", "//client/cmd/call:bin", "--console", "none"], options)).stdout, "Ada\n");

	// Either order of synchronization leaves both binaries building from one set of manifests.
	await run(binary, ["go", "sync"], { ...options, cwd: join(cwd, "shop") });
	await run(binary, ["build", "//shop/cmd/greeter:bin", "//client/cmd/call:bin", "--console", "simple"], options);

	console.log("ok: generated Go packages resolve from a shared proto directory and across Go modules");
} finally {
	await run(binary, ["kill"], { cwd, env }).catch(() => {});
	rmSync(root, { recursive: true, force: true });
}
