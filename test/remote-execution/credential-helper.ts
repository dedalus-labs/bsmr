//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Verifies that `credential_helper` headers reach every REAPI request and refresh on expiry.

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { once } from "node:events";
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer, type ServerHttp2Stream } from "node:http2";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";

const exec = promisify(execFile);

type Received = Readonly<{ path: string; authorization: string | undefined; at: number }>;
type HelperRun = Readonly<{ command: string; uri: string }>;

const GET_ACTION_RESULT = "/build.bazel.remote.execution.v2.ActionCache/GetActionResult";

/**
 * Start a plaintext REAPI cache that records each request's `authorization` header. Every action
 * misses, every blob already exists, and every other call returns an empty message, so a build
 * exercises lookups and uploads without any protobuf encoding here.
 *
 * @returns The listening port, the recorded requests, and a close function.
 */
async function startCache(): Promise<Readonly<{ port: number; received: Received[]; close: () => void }>> {
	const received: Received[] = [];
	const server = createServer();
	server.on("stream", (stream: ServerHttp2Stream, headers) => {
		const path = String(headers[":path"]);
		const authorization = headers.authorization;
		received.push({ path, authorization: typeof authorization === "string" ? authorization : undefined, at: Date.now() });
		stream.resume();
		stream.on("end", () => {
			if (path === GET_ACTION_RESULT) {
				stream.respond({ ":status": 200, "content-type": "application/grpc", "grpc-status": "5" }, { endStream: true });
				return;
			}
			stream.respond({ ":status": 200, "content-type": "application/grpc" }, { waitForTrailers: true });
			stream.on("wantTrailers", () => stream.sendTrailers({ "grpc-status": "0" }));
			stream.end(Buffer.alloc(5));
		});
	});
	server.listen(0, "127.0.0.1");
	await once(server, "listening");
	return { port: (server.address() as AddressInfo).port, received, close: () => server.close() };
}

/**
 * Write a credential helper that logs each run and issues a numbered bearer token.
 *
 * @param path - Helper path.
 * @param log - File that receives one JSON line per run.
 * @param lifetimeMs - Token lifetime, or `undefined` for a helper that fails with exit status 3.
 */
function writeHelper(path: string, log: string, lifetimeMs: number | undefined): void {
	writeFileSync(path, `#!/usr/bin/env node
const fs = require("node:fs");
const input = JSON.parse(fs.readFileSync(0, "utf8"));
fs.appendFileSync(${JSON.stringify(log)}, JSON.stringify({ command: process.argv[2], uri: input.uri }) + "\\n");
if (${String(lifetimeMs === undefined)}) {
	process.stderr.write("no token available\\n");
	process.exit(3);
}
const run = fs.readFileSync(${JSON.stringify(log)}, "utf8").trim().split("\\n").length;
const expires = Date.now() + ${String(lifetimeMs)};
process.stdout.write(JSON.stringify({
	headers: { Authorization: [\`Bearer t\${run}.\${expires}\`] },
	expires: new Date(expires).toISOString(),
}));
`);
	chmodSync(path, 0o755);
}

/**
 * Write a project with a `credential_helper` and one cacheable action that runs for 3 s, longer
 * than a short-lived token, so its upload requests follow its lookup by more than a lifetime.
 *
 * @param dir - Project directory.
 * @param port - Cache port.
 * @param helper - Credential helper path.
 * @param extra - Additional `[bsmr_re_client]` lines.
 */
function writeProject(dir: string, port: number, helper: string, extra = ""): void {
	mkdirSync(dir, { recursive: true });
	writeFileSync(join(dir, ".bsmr"), `[bsmr_re_client]
address = grpc://127.0.0.1:${String(port)}
credential_helper = ${helper}
${extra}`);
	writeFileSync(join(dir, "defs.bzl"), `def _slow(ctx):
    out = ctx.actions.declare_output("out")
    ctx.actions.run(["sh", "-c", 'sleep 3 && echo slow > "$1"', "--", out.as_output()], category = "slow")
    return [DefaultInfo(out)]

slow = rule(attrs = {}, impl = _slow)
`);
	writeFileSync(join(dir, "BUILD.bsmr"), `load(":defs.bzl", "slow")

slow(name = "slow")
`);
}

/**
 * Run one Bessemer command with the project's own empty local cache, so the action asks the
 * remote cache.
 *
 * @param bsmr - Absolute path to the `bsmr` binary.
 * @param dir - Project directory.
 * @param args - Subcommand and arguments.
 * @returns The exit code and combined output.
 */
async function runBsmr(bsmr: string, dir: string, args: readonly string[]): Promise<Readonly<{ code: number; output: string }>> {
	try {
		const result = await exec(bsmr, ["--isolation-dir", "credential-helper", ...args], {
			cwd: dir,
			env: { ...process.env, BSMR_LOCAL_CACHE_DIR: `${dir}-local-cache` },
			timeout: 180_000,
		});
		return { code: 0, output: result.stdout + result.stderr };
	} catch (error) {
		const failed = error as { code?: number; stdout?: string; stderr?: string };
		if (typeof failed.code !== "number") throw error;
		return { code: failed.code, output: `${failed.stdout ?? ""}${failed.stderr ?? ""}` };
	}
}

/**
 * Return the expiry a `Bearer t<run>.<expiresMs>` token encodes.
 *
 * @param received - One recorded request.
 * @returns Token expiry in epoch milliseconds.
 */
function tokenExpiry(received: Received): number {
	const match = /^Bearer t[0-9]+\.([0-9]+)$/.exec(received.authorization ?? "");
	assert.ok(match?.[1], `${received.path} carried no helper token: ${String(received.authorization)}`);
	return Number(match[1]);
}

/**
 * Build the slow action once against a fresh recording cache.
 *
 * @param bsmr - Absolute path to the `bsmr` binary.
 * @param dir - Scenario directory.
 * @param lifetimeMs - Token lifetime, or `undefined` for a failing helper.
 * @param extra - Additional `[bsmr_re_client]` lines.
 * @returns The build result, the requests the cache received, the helper runs and the helper path.
 */
async function buildOnce(bsmr: string, dir: string, lifetimeMs: number | undefined, extra = "") {
	const cache = await startCache();
	const helper = `${dir}-helper`;
	const log = `${dir}-helper.log`;
	writeFileSync(log, "");
	writeHelper(helper, log, lifetimeMs);
	writeProject(dir, cache.port, helper, extra);
	try {
		const build = await runBsmr(bsmr, dir, ["build", "//:slow"]);
		const runs = readFileSync(log, "utf8").split("\n").filter(Boolean).map((line) => JSON.parse(line) as HelperRun);
		return { build, received: cache.received, runs, helper, uri: `grpc://127.0.0.1:${String(cache.port)}` };
	} finally {
		await runBsmr(bsmr, dir, ["kill"]);
		cache.close();
	}
}

/** Run every credential helper scenario against the `bsmr` binary named on the command line. */
async function main(): Promise<void> {
	const bsmrArg = process.argv[2];
	assert.ok(bsmrArg, "usage: node test/remote-execution/credential-helper.ts /path/to/bsmr");
	const bsmr = resolve(bsmrArg);
	const root = mkdtempSync(join(tmpdir(), "bsmr-credential-helper-"));
	try {
		// A 2 s token expires while the action runs. Every request, including the uploads after the
		// action, must carry a token that was still valid when the cache received it.
		const refresh = await buildOnce(bsmr, join(root, "refresh"), 2_000);
		assert.equal(refresh.build.code, 0, refresh.build.output);
		const lookup = refresh.received.find((received) => received.path === GET_ACTION_RESULT);
		assert.ok(lookup, "the build sent no action cache lookup");
		const lookupExpiry = tokenExpiry(lookup);
		assert.ok(refresh.received.some((received) => received.at > lookupExpiry), "no request followed the lookup token's expiry");
		for (const received of refresh.received) assert.ok(tokenExpiry(received) > received.at, `${received.path} carried an expired token`);
		assert.ok(refresh.runs.length > 1, "the helper never ran again after its token expired");
		for (const run of refresh.runs) assert.deepEqual(run, { command: "get", uri: refresh.uri });
		process.stdout.write(`credential helper (refresh): PASS (requests: ${String(refresh.received.length)}, helper runs: ${String(refresh.runs.length)})\n`);

		// A token valid for an hour is fetched once and carried by every request of the build.
		const caching = await buildOnce(bsmr, join(root, "caching"), 3_600_000);
		assert.equal(caching.build.code, 0, caching.build.output);
		assert.equal(caching.runs.length, 1, "a fresh token must be reused");
		assert.ok(caching.received.length > 1);
		for (const received of caching.received) assert.match(received.authorization ?? "", /^Bearer t1\./);
		process.stdout.write(`credential helper (caching): PASS (requests: ${String(caching.received.length)}, helper runs: 1)\n`);

		// A failing helper fails the build with its path and exit status, and no request goes out.
		const failure = await buildOnce(bsmr, join(root, "failure"), undefined);
		assert.notEqual(failure.build.code, 0, "a failing credential helper must fail the build");
		assert.ok(failure.build.output.includes(`Credential helper \`${failure.helper}\` failed with exit status: 3: no token available`), failure.build.output);
		assert.equal(failure.received.length, 0, "no request may go out without the helper's headers");
		process.stdout.write("credential helper (failure): PASS\n");

		// `credential_helper` and an `Authorization` entry in `http_headers` are a config error.
		const conflict = await buildOnce(bsmr, join(root, "conflict"), 2_000, "http_headers = Authorization: Bearer static\n");
		assert.notEqual(conflict.build.code, 0);
		assert.ok(conflict.build.output.includes("sets both `credential_helper` and an `Authorization` header"), conflict.build.output);
		process.stdout.write("credential helper (conflict): PASS\n");
	} finally {
		rmSync(root, { recursive: true, force: true });
	}
}

await main();
