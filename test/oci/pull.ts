//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Qualifies pulling a bsmr.lock image pin into oci_import against a registry served by this test.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { createServer, type IncomingMessage, type ServerResponse } from "node:http";
import { type AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { gzipSync } from "node:zlib";
import { timedExec } from "./exec.ts";

const [binary] = process.argv.slice(2);
assert.ok(binary, "pass the BSMR binary under test");
const executable = resolve(binary);
const architecture = process.arch === "arm64" ? "arm64" : "amd64";
const platform = `linux/${architecture}`;
const run = timedExec(300);
const root = realpathSync(mkdtempSync(join(tmpdir(), "bsmr-oci-pull-")));
const options = { cwd: root, env: { ...process.env, BSMR_LOCAL_CACHE_DIR: join(root, "cache") } };

const types = {
	index: "application/vnd.oci.image.index.v1+json",
	manifest: "application/vnd.oci.image.manifest.v1+json",
	config: "application/vnd.oci.image.config.v1+json",
	layer: "application/vnd.oci.image.layer.v1.tar+gzip",
};
const blobs = new Map<string, Buffer>();
const manifests = new Map<string, { type: string; bytes: Buffer }>();

/** Stores content under its digest and returns its descriptor. */
function store(bytes: Buffer, mediaType: string, into: "blob" | "manifest") {
	const digest = `sha256:${createHash("sha256").update(bytes).digest("hex")}`;
	if (into === "blob") blobs.set(digest, bytes);
	else manifests.set(digest, { type: mediaType, bytes });
	return { mediaType, digest, size: bytes.length };
}

/** One image whose single layer holds `/message`, for `arch`. */
function image(arch: string, message: string) {
	const source = mkdtempSync(join(root, "layer-"));
	writeFileSync(join(source, "message"), message);
	const tar = execFileSync("tar", ["--format=ustar", "--mtime=@0", "--owner=0", "--group=0", "-cf", "-", "-C", source, "message"]);
	const layer = store(gzipSync(tar), types.layer, "blob");
	const diffId = `sha256:${createHash("sha256").update(tar).digest("hex")}`;
	const config = store(Buffer.from(JSON.stringify({ architecture: arch, os: "linux", config: {}, rootfs: { type: "layers", diff_ids: [diffId] } })), types.config, "blob");
	const manifest = store(Buffer.from(JSON.stringify({ schemaVersion: 2, mediaType: types.manifest, config, layers: [layer] })), types.manifest, "manifest");
	return { ...manifest, platform: { os: "linux", architecture: arch } };
}

const wanted = image(architecture, "pinned\n");
const other = image(architecture === "arm64" ? "amd64" : "arm64", "other platform\n");
const index = store(Buffer.from(JSON.stringify({ schemaVersion: 2, mediaType: types.index, manifests: [other, wanted] })), types.index, "manifest");
const token = "pull-token";
const requests: { path: string; authorization: string | undefined }[] = [];
let corrupt = false;

/** A distribution API that requires a bearer token and serves blobs from a separate storage path. */
function serve(request: IncomingMessage, response: ServerResponse) {
	const path = new URL(request.url ?? "/", "http://registry").pathname;
	requests.push({ path, authorization: request.headers.authorization });
	const send = (status: number, body: Buffer | string, headers: Record<string, string> = {}) => {
		response.writeHead(status, headers);
		response.end(body);
	};
	if (path === "/token") return send(200, JSON.stringify({ token }));
	const storage = /^\/storage\/(sha256:[0-9a-f]{64})$/.exec(path);
	if (storage) {
		const bytes = blobs.get(storage[1]!);
		if (bytes === undefined) return send(404, "");
		return send(200, corrupt ? Buffer.concat([bytes, Buffer.from("x")]).subarray(1) : bytes);
	}
	if (request.headers.authorization !== `Bearer ${token}`) {
		const { port } = (request.socket.address() as AddressInfo);
		return send(401, "", { "www-authenticate": `Bearer realm="http://127.0.0.1:${port}/token",service="test"` });
	}
	if (path === "/v2/test/base/tags/list") return send(200, JSON.stringify({ name: "test/base", tags: ["1.0.0", "0.9.0"] }));
	const manifest = /^\/v2\/test\/base\/manifests\/(.+)$/.exec(path);
	if (manifest) {
		const entry = manifests.get(manifest[1] === "1.0.0" ? index.digest : manifest[1]!);
		if (entry === undefined) return send(404, "");
		return send(200, entry.bytes, { "content-type": entry.type });
	}
	const blob = /^\/v2\/test\/base\/blobs\/(sha256:[0-9a-f]{64})$/.exec(path);
	if (blob) return send(307, "", { location: `/storage/${blob[1]}` });
	return send(404, "");
}

/** Builds `//:base` and returns the imported descriptor and this build's registry requests. */
async function build(phase: string) {
	const before = requests.length;
	const report = join(root, `${phase}.json`);
	await run(executable, ["build", "//:base", "--build-report", report, "--console", "simple"], options);
	const result = JSON.parse(readFileSync(report, "utf8"));
	const descriptor = JSON.parse(readFileSync(result.results["root//:base"].outputs.DEFAULT[0], "utf8"));
	const served = requests.slice(before);
	process.stdout.write(`${JSON.stringify({ phase, requests: served.length })}\n`);
	return { descriptor, served };
}

const server = createServer(serve);
await new Promise<void>((done) => server.listen(0, "127.0.0.1", done));
const { port } = server.address() as AddressInfo;
let initialized = false;
try {
	await run(executable, ["init"], options);
	initialized = true;
	writeFileSync(join(root, "bsmr.toml"), `version = "0.1.0"\n\n[deps]\nbase = { image = "localhost:${port}/test/base", version = "^1" }\n`);
	await run(executable, ["deps", "update"], options);
	const lock = (await run(executable, ["deps", "show", "base", "--json"], options)).stdout;
	assert.equal(JSON.parse(lock).digest, index.digest);
	mkdirSync(join(root, "tools"));
	writeFileSync(join(root, "tools/img"), "#!/bin/sh\nexit 1\n", { mode: 0o755 });
	writeFileSync(join(root, "BUILD.bsmr"), `load("@prelude//oci:defs.bzl", "oci_import", "oci_pull")
load("@prelude//oci:toolchain.bzl", "oci_toolchain")
oci_toolchain(name = "oci", img = "tools/img", node = "${process.execPath}")
oci_pull(name = "base_layout", image = "base", platform = "${platform}")
oci_import(name = "base", layout = ":base_layout", platform = "${platform}", toolchain = ":oci")
`);

	const cold = await build("cold");
	assert.equal(cold.descriptor.digest, wanted.digest, "the import selects the pinned platform's manifest from the index");
	assert.ok(cold.served.some(({ path }) => path.startsWith("/storage/")), "blobs follow the registry's redirect");
	assert.ok(cold.served.filter(({ path }) => path.startsWith("/storage/")).every(({ authorization }) => authorization === undefined), "the pull token never leaves the registry");
	assert.ok(!cold.served.some(({ path }) => path.includes(other.digest)), "other platforms are not downloaded");
	assert.ok(!cold.served.some(({ path }) => path.endsWith("/tags/list")), "builds never read tags");
	assert.equal((await build("warm")).served.length, 0, "an unchanged pin downloads nothing");

	corrupt = true;
	await run(executable, ["clean"], options);
	await assert.rejects(build("corrupt"), /hashes to/);
	process.stdout.write(`ok: ${platform} pin pulled by digest into oci_import\n`);
} finally {
	if (initialized) await run(executable, ["kill"], options);
	server.close();
	rmSync(root, { recursive: true, force: true });
}
