//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Qualifies OCI rules consuming native Go outputs with shared cache restoration.

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join, resolve } from "node:path";
import { parseArgs, promisify } from "node:util";

const { positionals, values } = parseArgs({ allowPositionals: true, options: {
	platform: { type: "string", default: "linux/arm64" },
	"engine-version": { type: "string", default: "0.0.9" },
	"bundled-prelude": { type: "boolean", default: false },
} });
const [binary, img, prelude, operations, goVersion = "1.26.7", builderBundle] = positionals;
const platform = values.platform;
assert.ok(platform === "linux/arm64" || platform === "linux/amd64", "test platform must be linux/arm64 or linux/amd64");
const architecture = platform === "linux/amd64" ? "amd64" : "arm64";
const cpu = architecture === "amd64" ? "x86_64" : "arm64";
const otherPlatform = architecture === "amd64" ? "linux/arm64" : "linux/amd64";
assert.ok(binary && img && prelude && operations, "pass BSMR, img, checkout prelude, and OCI operations.mjs");
const operationsPath = realpathSync(operations);
assert.equal(operationsPath, realpathSync(join(prelude, "oci/operations.mjs")), "operations must belong to the selected source prelude");
if (builderBundle !== undefined) {
	const daemon = JSON.parse(readFileSync(join(builderBundle, "daemon-contract.json"), "utf8"));
	assert.equal(daemon.os, "linux");
	assert.equal(daemon.architecture, architecture, "the selected test platform must match the declared native daemon");
}
const executable = resolve(binary);
const run = promisify(execFile);
const resumed = process.env["BSMR_OCI_TEST_RESUME"];
const root = realpathSync(resumed ?? mkdtempSync(join(tmpdir(), "bsmr-oci-cache-")));
assert.ok(basename(root).startsWith("bsmr-oci-cache-"), "resume must name an owned OCI fixture root");
const cwd = join(root, "workspace");
if (resumed === undefined) {
	mkdirSync(join(root, "cache"));
	assert.deepEqual(readdirSync(join(root, "cache")), [], "cold action cache must be explicitly empty");
}
if (resumed !== undefined) {
	assert.match(readFileSync(join(cwd, "go.mod"), "utf8"), /^module example\.com\/oci-probe\n/);
	assert.ok(existsSync(join(cwd, ".bsmr-go-toolchain.json")) && existsSync(join(cwd, ".bsmr-go-sdk")) && existsSync(join(root, "cache")));
	assert.equal(JSON.parse(readFileSync(join(cwd, ".bsmr-go-toolchain.json"), "utf8")).version, goVersion, "resume skips acquisition, so it must keep the fixture's Go SDK");
	if (values["bundled-prelude"]) assert.equal(readFileSync(join(cwd, ".bsmr"), "utf8").includes("prelude = disabled"), false, "bundled qualification must not resume a source overlay");
}
const workspaces: string[] = [];
const env = { ...process.env, BSMR_LOCAL_CACHE_DIR: join(root, "cache") };
const options = { cwd, env, timeout: 300_000, maxBuffer: 16 * 1024 * 1024 };
const evidenceRoot = process.env["BSMR_OCI_TEST_EVIDENCE"];
if (evidenceRoot !== undefined) mkdirSync(resolve(evidenceRoot), { recursive: true });
const evidence = evidenceRoot === undefined ? undefined : mkdtempSync(join(resolve(evidenceRoot), "cache-"));
let complete = false;
type Action = { identity: string; reproducer: { executor: string } };
type Image = {
	digest: string;
	config: { os: string; architecture: string; config: { Entrypoint: string[]; Cmd?: string[]; Env: string[]; User: string; WorkingDir: string } };
	layers: { digest: string; size: number }[];
	files: Record<string, { type: string; mode: number; uid: number; gid: number; target?: string; sha256?: string }>;
};

/** Verify the real exported layout using a separate standard-library tar reader. */
async function verify(path: string): Promise<Image> {
	return JSON.parse((await run("python3", [resolve(import.meta.dirname, "verify.py"), path], options)).stdout);
}

/** Build one image and retain this invocation's machine-readable cache evidence. */
async function build(directory: string, phase: string, target = "layout") {
	const context = { ...options, cwd: directory };
	const report = join(root, `${phase}.json`);
	await run(executable, ["build", `//images:${target}`, "--build-report", report,
		"--build-report-options", "include-artifact-hash-information", "--console", "simple", "-v=1,stderr,full_failed_command",
		"--target-platforms", "//images:linux_target", "-c", "go.link_mode=internal"], context).catch((error) => {
		if (evidence !== undefined) {
			if (existsSync(report)) cpSync(report, join(evidence, `${phase}-failed-build.json`));
			writeFileSync(join(evidence, `${phase}-stderr.log`), error.stderr ?? error.message);
		}
		throw error;
	});
	const result = JSON.parse(readFileSync(report, "utf8"));
	assert.equal(result.success, true);
	const output = result.results[`root//images:${target}`].outputs.DEFAULT[0];
	const log = await run(executable, ["log", "what-ran", "--trace-id", result.trace_id,
		"--format", "json", "--no-remote"], context);
	const actions: Action[] = log.stdout.trim() === "" ? [] : log.stdout.trim().split("\n").map((line) => JSON.parse(line));
	const local = actions.filter(({ reproducer }) => reproducer.executor === "Local");
	const cached = actions.filter(({ reproducer }) => reproducer.executor === "Cache");
	assert.equal(actions.length, local.length + cached.length);
	const ociLog = await run(executable, ["log", "what-ran", "--trace-id", result.trace_id,
		"--format", "json", "--no-remote", "--filter-category", "^oci_(layer|image|layout)$"], context);
	const ociActions: Action[] = ociLog.stdout.trim() === "" ? [] : ociLog.stdout.trim().split("\n").map((line) => JSON.parse(line));
	const ociLocal = ociActions.filter(({ reproducer }) => reproducer.executor === "Local");
	if (evidence !== undefined) {
		cpSync(report, join(evidence, `${phase}-build.json`));
		writeFileSync(join(evidence, `${phase}-actions.json`), JSON.stringify(actions, null, 2) + "\n");
	}
	const outputRoot = (await run(executable, ["root", "--kind=output"], context)).stdout.trim();
	const outputPath = output.startsWith("bsmr-out/") ? join(dirname(outputRoot), output.slice("bsmr-out/".length)) : resolve(directory, output);
	const image = await verify(outputPath);
	if (evidence !== undefined) {
		writeFileSync(join(evidence, `${phase}-image.json`), JSON.stringify(image, null, 2) + "\n");
	}
	assert.equal(image.config.os, "linux");
	assert.equal(image.config.architecture, architecture);
	assert.deepEqual(image.config.config.Entrypoint, ["/app/current"]);
	assert.equal(image.config.config.User, "65532:65532");
	assert.equal(image.config.config.WorkingDir, "/app");
	const probe = image.files["app/probe"];
	const message = image.files["app/message.txt"];
	const current = image.files["app/current"];
	assert.ok(probe && message && current, "export must contain every declared runtime entry");
	assert.equal(probe.type, "file");
	assert.equal(probe.mode, 0o755);
	assert.equal(probe.uid, 0);
	assert.equal(message.mode, 0o644);
	assert.equal(current.target, "probe");
	process.stdout.write(`${JSON.stringify({ phase, trace: result.trace_id, local: local.length, cached: cached.length,
		digest: image.digest, localActions: local.map(({ identity }) => identity) })}\n`);
	return { image, actions, local, cached, ociLocal, output: outputPath };
}

/** Restart a workspace without dropping its independent persistent cache. */
async function clean(directory: string) {
	await run(executable, ["clean"], { ...options, cwd: directory });
}

/** Reject corrupt or absent blob bytes through the actual imported-layout operation. */
async function corruptInputs(output: string, expected: string) {
	const broken = join(root, "broken");
	cpSync(output, broken, { recursive: true });
	const descriptor = JSON.parse(readFileSync(join(broken, "index.json"), "utf8")).manifests[0];
	const manifest = JSON.parse(readFileSync(join(broken, "blobs/sha256", descriptor.digest.split(":")[1]), "utf8"));
	const layer = join(broken, "blobs/sha256", manifest.layers[0].digest.split(":")[1]);
	const original = readFileSync(layer);
	const corrupt = Buffer.from(original);
	const finalByte = corrupt.at(-1);
	assert.ok(finalByte !== undefined, "encoded layer must contain bytes");
	corrupt[corrupt.length - 1] = finalByte ^ 1;
	const imported = join(root, "imported.json");
	const helper = values["bundled-prelude"] ? operationsPath : join(cwd, "prelude/oci/operations.mjs");
	const args = [helper, "import", "--layout", broken, "--platform", platform,
		"--manifest", join(root, "imported-manifest.json"), "--config", join(root, "imported-config.json"), "--descriptor", imported];
	writeFileSync(layer, corrupt);
	await assert.rejects(run(process.execPath, args, options), /digest|hash|checksum/i);
	assert.equal(existsSync(imported), false, "corrupt content must not publish an import descriptor");
	rmSync(layer);
	await assert.rejects(run(process.execPath, args, options), /missing|ENOENT|not found/i);
	assert.equal(existsSync(imported), false, "missing content must not publish an import descriptor");
	writeFileSync(layer, original);
	await run(process.execPath, args, options);
	assert.equal(JSON.parse(readFileSync(imported, "utf8")).digest, expected);
}

/** Compare runtime filesystem/configuration, allowing representational differences between exporters. */
function equivalent(native: Image, external: Image) {
	const files = (image: Image) => Object.fromEntries(Object.entries(image.files).map(([path, entry]) => [path,
		entry.type === "symlink" ? { ...entry, mode: 0o777 } : entry]));
	assert.deepEqual(files(external), files(native));
	const config = (image: Image) => ({
		Entrypoint: image.config.config.Entrypoint,
		Env: [...image.config.config.Env].sort(),
		Cmd: image.config.config.Cmd ?? [],
		User: image.config.config.User,
		WorkingDir: image.config.config.WorkingDir || "/",
	});
	assert.deepEqual(config(external), config(native));
}

try {
	assert.equal((await run(executable, ["--version"], { env })).stdout.trim(), `bsmr ${values["engine-version"]}`);
	mkdirSync(join(cwd, "cmd/probe"), { recursive: true });
	writeFileSync(join(cwd, "go.mod"), `module example.com/oci-probe\n\ngo 1.26.0\ntoolchain go${goVersion}\n`);
	writeFileSync(join(cwd, "cmd/probe/main.go"), `package main
import ("fmt"; "os"; "strings")
const version = "v1"
func main() {
    content, err := os.ReadFile("/app/message.txt")
    if err != nil { panic(err) }
    directory, err := os.Getwd()
    if err != nil { panic(err) }
    fmt.Printf("%s %s %s %d %s\\n", version, os.Getenv("OCI_PROBE"), strings.TrimSpace(string(content)), os.Getuid(), directory)
}
`);
	if (resumed === undefined) {
		await run(executable, ["init"], options);
		workspaces.push(cwd);
		await run(executable, ["go", "toolchain", "--version", goVersion], options);
		await run(executable, ["go", "sync"], options);
	} else {
		workspaces.push(cwd);
	}
	await run(executable, ["kill"], options);
	if (!values["bundled-prelude"]) {
		cpSync(resolve(prelude), join(cwd, "prelude"), { recursive: true });
		writeFileSync(join(cwd, ".bsmr"), readFileSync(join(cwd, ".bsmr"), "utf8") + "\n[external_cells]\nprelude = disabled\n");
	}
	mkdirSync(join(cwd, "tools"), { recursive: true });
	cpSync(resolve(img), join(cwd, "tools/img"));
	cpSync(process.execPath, join(cwd, "tools/node"));
	cpSync(resolve(import.meta.dirname, "fixtures/artifact.bzl"), join(cwd, "tools/defs.bzl"));
	writeFileSync(join(cwd, "tools/BUILD.bsmr"), `load("@prelude//oci:toolchain.bzl", "oci_toolchain")
load(":defs.bzl", "artifact")
artifact(name = "img", binary = "img", visibility = ["PUBLIC"])
artifact(name = "node", binary = "node", visibility = ["PUBLIC"])
oci_toolchain(name = "oci", img = ":img", node = ":node", visibility = ["PUBLIC"])
`);
	if (builderBundle !== undefined) {
		mkdirSync(join(cwd, "tools/buildkit"), { recursive: true });
		for (const file of ["docker", "daemon-contract.json", "buildkit-image.txt"]) {
			cpSync(join(resolve(builderBundle), file), join(cwd, "tools/buildkit", file));
		}
		const pin = readFileSync(join(cwd, "tools/buildkit/buildkit-image.txt"), "utf8").trim();
		assert.match(pin, /@sha256:[0-9a-f]{64}$/);
		writeFileSync(join(cwd, "tools/buildkit/BUILD.bsmr"), `load("@prelude//oci:buildkit.bzl", "managed_buildkit")
managed_buildkit(name = "buildkit", node = "//tools:node", docker = "docker",
    daemon_contract = "daemon-contract.json", image = ${JSON.stringify(pin)}, visibility = ["PUBLIC"])
`);
	}
	mkdirSync(join(cwd, "images"), { recursive: true });
	writeFileSync(join(cwd, "images/message.txt"), "fixture\n");
	writeFileSync(join(cwd, "images/Dockerfile"), `FROM scratch
COPY app /app
ENV PATH=/app OCI_PROBE=changed
USER 65532:65532
WORKDIR /app
ENTRYPOINT ["/app/current"]
`);
	const imageBuild = join(cwd, "images/BUILD.bsmr");
	writeFileSync(imageBuild, `load("@prelude//oci:defs.bzl", "oci_layer", "oci_image", "oci_layout", "oci_context")
load("@prelude//oci:buildkit.bzl", "dockerfile_image")
platform(name = "linux_target", constraint_values = ["config//os/constraints:linux", "config//cpu/constraints:${cpu}"])
oci_layer(name = "application", platform = "${platform}", executables = {"/app/probe": "//cmd/probe:bin"},
    files = {"/app/message.txt": "message.txt"}, symlinks = {"/app/current": "probe"}, toolchain = "//tools:oci")
oci_image(name = "image", platform = "${platform}", layers = [":application"],
    entrypoint = ["/app/current"], env = {"OCI_PROBE": "original", "PATH": "/app"}, user = "65532:65532", working_dir = "/app", toolchain = "//tools:oci")
oci_layout(name = "layout", image = ":image", toolchain = "//tools:oci")
oci_image(name = "wrong_platform", platform = "${otherPlatform}", layers = [":application"], toolchain = "//tools:oci")
oci_layer(name = "unsafe_path", platform = "${platform}", files = {"/app/../escape": "message.txt"}, toolchain = "//tools:oci")
${builderBundle === undefined ? "" : `oci_context(name = "context", platform = "${platform}", executables = {"/app/probe": "//cmd/probe:bin"},
    files = {"/Dockerfile": "Dockerfile", "/app/message.txt": "message.txt"}, symlinks = {"/app/current": "probe"}, toolchain = "//tools:oci")
dockerfile_image(name = "buildkit", context = ":context", builder = "//tools/buildkit:buildkit", platform = "${platform}", toolchain = "//tools:oci")
oci_layout(name = "buildkit_layout", image = ":buildkit", toolchain = "//tools:oci")`}
`);
	mkdirSync(join(cwd, "images/missing"), { recursive: true });
	writeFileSync(join(cwd, "images/missing/BUILD.bsmr"), `load("@prelude//oci:defs.bzl", "oci_layer")
oci_layer(name = "layer", platform = "${platform}", files = {"/app/missing": "missing.txt"}, toolchain = "//tools:oci")
`);
	for (const [target, error] of [["//images:wrong_platform", /platform mismatch/i], ["//images:unsafe_path", /normalized/i], ["//images/missing:layer", /missing\.txt/i]] as const) {
		await assert.rejects(run(executable, ["build", target, "--target-platforms", "//images:linux_target", "--console", "none"], options), error);
	}
	const cold = await build(cwd, resumed === undefined ? "cold" : "seed-restored");
	if (resumed === undefined) {
		assert.equal(cold.cached.length, 0, "fresh qualification must not borrow cached compiler or packaging actions");
		assert.ok(cold.local.some(({ identity }) => identity.includes("go_compile")));
		assert.equal(cold.ociLocal.length, 3);
	} else {
		assert.equal(cold.local.length, cold.ociLocal.length, "preserved compiler outputs must restore without recompilation");
	}
	assert.equal((await build(cwd, "warm")).actions.length, 0);
	writeFileSync(imageBuild, readFileSync(imageBuild, "utf8").replace('"original"', '"changed"'));
	const config = await build(cwd, "config-only");
	assert.notEqual(config.image.digest, cold.image.digest);
	assert.deepEqual(config.image.layers, cold.image.layers);
	assert.equal(config.local.length, 2);
	assert.equal(config.ociLocal.length, 2);
	const source = join(cwd, "cmd/probe/main.go");
	writeFileSync(source, readFileSync(source, "utf8").replace('"v1"', '"v2"'));
	const changed = await build(cwd, "binary-edit");
	const changedLayer = changed.image.layers[0];
	const configuredLayer = config.image.layers[0];
	assert.ok(changedLayer && configuredLayer, "both images must contain the application layer");
	assert.notEqual(changedLayer.digest, configuredLayer.digest);
	assert.ok(changed.local.some(({ identity }) => identity.includes("go_compile")));
	assert.ok(changed.local.some(({ identity }) => identity.includes("oci_layer")));
	await corruptInputs(changed.output, changed.image.digest);
	if (evidence !== undefined) cpSync(changed.output, join(evidence, "native-layout"), { recursive: true });
	if (builderBundle !== undefined) {
		const external = await build(cwd, "buildkit-cold", "buildkit_layout");
		assert.ok(external.local.some(({ identity }) => identity.includes("oci_buildkit")));
		equivalent(changed.image, external.image);
		if (evidence !== undefined) cpSync(external.output, join(evidence, "buildkit-layout"), { recursive: true });
		assert.equal((await build(cwd, "buildkit-warm", "buildkit_layout")).actions.length, 0);
		await clean(cwd);
		const reused = await build(cwd, "buildkit-restored", "buildkit_layout");
		assert.equal(reused.local.length, 0);
		assert.equal(reused.image.digest, external.image.digest);
		const dockerfile = join(cwd, "images/Dockerfile");
		const original = readFileSync(dockerfile, "utf8");
		writeFileSync(dockerfile, "FROM docker.io/library/alpine:latest\n");
		await assert.rejects(build(cwd, "external-base", "buildkit_layout"), /BuildkitSolveFailed/);
		writeFileSync(dockerfile, "# syntax=docker/dockerfile:1\nFROM scratch\n");
		await assert.rejects(build(cwd, "external-frontend", "buildkit_layout"), /BuildkitSolveFailed/);
		writeFileSync(dockerfile, original);
		assert.equal((await build(cwd, "external-retry", "buildkit_layout")).image.digest, external.image.digest);
	}
	await clean(cwd);
	const restored = await build(cwd, "restored");
	assert.equal(restored.local.length, 0);
	assert.ok(restored.cached.length > 0);
	assert.equal(restored.image.digest, changed.image.digest);
	await clean(cwd);
	const second = join(root, "second");
	cpSync(cwd, second, { recursive: true, filter: (path) => basename(path) !== "bsmr-out" });
	workspaces.push(second);
	const fresh = await build(second, "fresh-root");
	assert.equal(fresh.local.length, 0, "source-root paths must not invalidate action identity");
	assert.equal(fresh.image.digest, changed.image.digest);
	const invalid = join(second, "cmd/probe/main.go");
	const validSource = readFileSync(invalid, "utf8");
	writeFileSync(invalid, validSource + "invalid Go source\n");
	await assert.rejects(build(second, "failed-build"), /syntax error|non-declaration/i);
	writeFileSync(invalid, validSource);
	assert.equal((await build(second, "failed-retry")).image.digest, fresh.image.digest);
	if (evidence !== undefined) process.stdout.write(`${JSON.stringify({ evidence, platform, engine: values["engine-version"], bundledPrelude: values["bundled-prelude"], cold: resumed === undefined })}\n`);
	process.stdout.write("ok: native Go OCI composition, metadata-only invalidation, shared restoration, rejected inputs, failed retry\n");
	complete = true;
} finally {
	for (const directory of workspaces) {
		await run(executable, ["kill"], { ...options, cwd: directory });
	}
	if (!complete && process.env["BSMR_OCI_TEST_PRESERVE_FAILURE"] === "1") {
		process.stderr.write(`${JSON.stringify({ preservedWorkspace: root, evidence })}\n`);
	} else {
		rmSync(root, { recursive: true });
	}
}
