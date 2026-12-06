//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Verifies the Connect microservices example: two Go services, a TypeScript client, and the interface checks.

import assert from "node:assert/strict";
import { type ChildProcess, execFile, spawn } from "node:child_process";
import { once } from "node:events";
import { cpSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { type AddressInfo, createServer } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { promisify } from "node:util";

const run = promisify(execFile);
const binary = resolve(process.argv[2]!);
const root = realpathSync(mkdtempSync(join(tmpdir(), "protobuf-example-")));
const cwd = join(root, "shop");
const env: NodeJS.ProcessEnv = { HOME: process.env["HOME"], PATH: "/usr/bin:/bin", BSMR_LOCAL_CACHE_DIR: join(root, "cache") };
const options = { cwd, env, timeout: 600_000, maxBuffer: 16 * 1024 * 1024 };
const services: ChildProcess[] = [];
cpSync(fileURLToPath(new URL("../../examples/connect-microservices", import.meta.url)), cwd, { recursive: true });

/** Build `targets` and return each output path by label. */
async function build(targets: string[], ...config: string[]): Promise<Record<string, string>> {
	const { stdout } = await run(binary, ["build", ...targets, ...config, "--show-output=json", "--console", "simple"], options);
	return JSON.parse(stdout) as Record<string, string>;
}

/** Reserve a loopback port the operating system reports as free. */
async function port(): Promise<number> {
	const server = createServer().listen(0, "127.0.0.1");
	await once(server, "listening");
	const { port } = server.address() as AddressInfo;
	server.close();
	await once(server, "close");
	return port;
}

/** Start one service and return once it reports that it is listening. */
async function serve(executable: string, listen: number, peerFlag: string, peer: number): Promise<void> {
	const service = spawn(executable, ["-listen", `127.0.0.1:${listen}`, peerFlag, `http://127.0.0.1:${peer}`], { stdio: ["ignore", "pipe", "inherit"] });
	services.push(service);
	await once(service.stdout!, "data");
}

try {
	await run("git", ["init", "--quiet", "--initial-branch=main"], options);
	await run("git", ["add", "--all"], options);
	await run("git", ["-c", "user.name=test", "-c", "user.email=test@example.com", "commit", "--quiet", "--message=baseline"], options);
	const commit = (await run("git", ["rev-parse", "HEAD"], options)).stdout.trim();
	await run(binary, ["go", "toolchain"], options);

	// Both services and the web client build from one proto directory with no generated file in the checkout.
	const binaries = await build(["//services/greeter:bin", "//services/catalog:bin"]);
	const bundle = join(Object.values(await build(["web"]))[0]!, "index.mjs");
	const [greeter, catalog] = [await port(), await port()];
	await serve(binaries["root//services/catalog:bin"]!, catalog, "-greeter", greeter);
	await serve(binaries["root//services/greeter:bin"]!, greeter, "-catalog", catalog);

	// The TypeScript client calls the greeter, which calls the catalog. The catalog calls the greeter back.
	const web = (await import(pathToFileURL(bundle).href)) as { greet(baseUrl: string, name: string): Promise<string> };
	assert.equal(await web.greet(`http://127.0.0.1:${greeter}`, "Ada"), "Hello, Ada. Today's pick is oolong.");
	const described = await fetch(`http://127.0.0.1:${catalog}/shop.catalog.v1.CatalogService/Describe`, {
		method: "POST",
		headers: { "content-type": "application/json" },
		body: JSON.stringify({ customer: "Ada" }),
	});
	assert.deepEqual(await described.json(), { text: "Hello, Ada. Today's pick is oolong. In stock: oolong, sencha." });

	// A new field reaches both generated clients on the next build and passes the breaking check.
	const proto = join(cwd, "proto/shop/greeter/v1/greeter.proto");
	const original = readFileSync(proto, "utf8");
	writeFileSync(proto, original.replace("string name = 1;", "string name = 1;\n  string locale = 2;"));
	const generated = await build(["//proto:go", "//proto:es"]);
	assert.match(readFileSync(join(generated["root//proto:go"]!, "shop/greeter/v1/greeter.pb.go"), "utf8"), /Locale +string/);
	assert.match(readFileSync(join(generated["root//proto:es"]!, "shop/greeter/v1/greeter_pb.ts"), "utf8"), /locale: string;/);
	await build(["//proto:proto[lint]", "//proto:proto[breaking]"], "-c", `protobuf.breaking_against=${commit}`);

	// An incompatible change fails the breaking check against the committed interface.
	writeFileSync(proto, original.replace("string name = 1;", "int32 name = 1;"));
	await assert.rejects(build(["//proto:proto[breaking]"], "-c", `protobuf.breaking_against=${commit}`), /changed type from "string" to "int32"/);

	console.log("ok: the Connect microservices example builds, serves, regenerates and checks its interface");
} finally {
	for (const service of services) service.kill();
	await run(binary, ["kill"], { cwd, env }).catch(() => {});
	rmSync(root, { recursive: true, force: true });
}
