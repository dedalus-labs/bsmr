//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Verifies remote execution and remote action caching against REAPI server examples.

import assert from "node:assert/strict";
import { execFile, spawn, type ChildProcess } from "node:child_process";
import { once } from "node:events";
import {
	chmodSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";

const exec = promisify(execFile);

const bbStorage = "ghcr.io/buildbarn/bb-storage:20261102T091443Z-ca3d8b4";
const bbScheduler = "ghcr.io/buildbarn/bb-scheduler:20261102T094740Z-c9ba98c";
const bbWorker = "ghcr.io/buildbarn/bb-worker:20261102T094740Z-c9ba98c";
const bbInstaller = "ghcr.io/buildbarn/bb-runner-installer:20261102T094740Z-c9ba98c";
const curlImage =
	"curlimages/curl:8.11.1@sha256:c1fe1679c34d9784c1b0d1e5f62ac0a79fca01fb6377cdd33e90473c6f9f9a69";
const ubuntuRunner =
	"ubuntu:24.04@sha256:562111b88caa79c71391c0c4d3c2114a7d5c35915c20561fd893cb1e07929e6b";
const redisImage =
	"redis:7-alpine@sha256:7f7d30b7fdd09467bac58198a1f166dd69789d348d4fe859cccb20e0cf287fbe";

type WhatRanEntry = Readonly<{ identity: string; reproducer: Readonly<{ executor: string }> }>;

/** `ActionExecutionKind::ACTION_EXECUTION_KIND_LOCAL_ACTION_CACHE` in `bsmr_data/data.proto`. */
const LOCAL_ACTION_CACHE_KIND = 10;

type ActionExecutionEnd = Readonly<{ name?: Readonly<{ category?: string }>; execution_kind?: number }>;
type LoggedEvent = Readonly<{
	Event?: Readonly<{ data?: Readonly<{ SpanEnd?: Readonly<{ data?: Readonly<{ ActionExecution?: ActionExecutionEnd }> }> }> }>;
}>;

/**
 * Spawn a background server process with combined log capture and pattern waiting.
 *
 * @param file - Executable path.
 * @param args - Command-line arguments.
 * @param label - Server label for failure messages.
 * @returns Process handle, captured logs accessor, and output waiter.
 */
function spawnServer(file: string, args: readonly string[], label: string): Readonly<{
	child: ChildProcess;
	logs: () => string;
	waitForOutput: (pattern: RegExp, timeoutMs: number) => Promise<void>;
}> {
	const chunks: string[] = [];
	const waiters: Array<{ pattern: RegExp; resolve: () => void; reject: (error: Error) => void }> = [];
	const child = spawn(file, args, { stdio: ["ignore", "pipe", "pipe"] });
	const onData = (chunk: Buffer) => {
		chunks.push(chunk.toString("utf8"));
		const combined = chunks.join("");
		for (let i = waiters.length - 1; i >= 0; i--) {
			const waiter = waiters[i];
			if (waiter !== undefined && waiter.pattern.test(combined)) {
				waiters.splice(i, 1);
				waiter.resolve();
			}
		}
	};
	child.stdout.on("data", onData);
	child.stderr.on("data", onData);
	let exited: Error | undefined;
	child.once("exit", (code, signal) => {
		exited = new Error(
			`${label} exited unexpectedly (code=${String(code)}, signal=${String(signal)})\n${chunks.join("")}`,
		);
		for (const waiter of waiters.splice(0)) waiter.reject(exited);
	});
	return {
		child,
		logs: () => chunks.join(""),
		waitForOutput: (pattern: RegExp, timeoutMs: number) => {
			if (pattern.test(chunks.join(""))) return Promise.resolve();
			if (exited !== undefined) return Promise.reject(exited);
			return new Promise<void>((resolvePromise, rejectPromise) => {
				const timer = setTimeout(() => {
					const idx = waiters.findIndex((entry) => entry.resolve === done);
					if (idx >= 0) waiters.splice(idx, 1);
					rejectPromise(new Error(`${label} did not emit ${pattern} within ${timeoutMs}ms\n${chunks.join("")}`));
				}, timeoutMs);
				const done = () => { clearTimeout(timer); resolvePromise(); };
				const fail = (error: Error) => { clearTimeout(timer); rejectPromise(error); };
				waiters.push({ pattern, resolve: done, reject: fail });
			});
		},
	};
}

/**
 * Execute one Bessemer command in an example directory with an isolated local cache.
 *
 * @param bsmr - Absolute path to the `bsmr` binary.
 * @param cwd - Example project directory.
 * @param isolationDir - Isolation directory name.
 * @param localCacheDir - Local cache directory path.
 * @param args - Subcommand and arguments.
 * @returns Captured standard output and standard error.
 */
async function runBsmr(
	bsmr: string,
	cwd: string,
	isolationDir: string,
	localCacheDir: string,
	args: readonly string[],
): Promise<Readonly<{ stdout: string; stderr: string }>> {
	const result = await exec(bsmr, ["--isolation-dir", isolationDir, ...args], {
		cwd,
		env: { ...process.env, BSMR_LOCAL_CACHE_DIR: localCacheDir },
		timeout: 180_000,
		maxBuffer: 16 * 1024 * 1024,
	});
	return { stdout: result.stdout, stderr: result.stderr };
}

/**
 * Parse `bsmr log what-ran --format json` output into a stage-to-executor map.
 *
 * @param stdout - Raw stdout from `what-ran`.
 * @returns Map from stage name to executor label.
 */
function parseExecutors(stdout: string): ReadonlyMap<string, string> {
	const map = new Map<string, string>();
	for (const line of stdout.split("\n")) {
		const trimmed = line.trim();
		if (!trimmed.startsWith("{")) continue;
		const entry = JSON.parse(trimmed) as WhatRanEntry;
		const match = /\((stage[0-9]+)\)$/.exec(entry.identity);
		if (match?.[1] !== undefined) map.set(match[1], entry.reproducer.executor);
	}
	return map;
}

/**
 * Parse `bsmr log show` output into a stage-to-execution-kind map.
 *
 * `what-ran` reports local and remote action cache hits alike as `Cache`; the event log keeps
 * them apart.
 *
 * @param stdout - Raw stdout from `log show`.
 * @returns Map from stage name to `ActionExecutionKind` value.
 */
function parseExecutionKinds(stdout: string): ReadonlyMap<string, number | undefined> {
	const map = new Map<string, number | undefined>();
	for (const line of stdout.split("\n")) {
		const trimmed = line.trim();
		if (!trimmed.startsWith("{")) continue;
		const action = (JSON.parse(trimmed) as LoggedEvent).Event?.data?.SpanEnd?.data?.ActionExecution;
		const category = action?.name?.category;
		if (category?.startsWith("stage")) map.set(category, action?.execution_kind);
	}
	return map;
}

/**
 * Verify remote execution on a cold build and remote action cache hits on a clean rebuild.
 *
 * @param bsmr - Absolute path to the `bsmr` binary.
 * @param exampleDir - Example directory containing `.bsmr` and `//tests:tests`.
 * @param backend - Backend name for assertions and isolation naming.
 * @param root - Temporary directory for separate empty local caches.
 */
async function verifyRoundTrip(
	bsmr: string,
	exampleDir: string,
	backend: string,
	root: string,
): Promise<void> {
	const isolationDir = `reapi-${backend}`;
	const cache1 = join(root, "local-cache-1");
	const cache2 = join(root, "local-cache-2");
	mkdirSync(cache1, { recursive: true });
	mkdirSync(cache2, { recursive: true });
	try {
		await runBsmr(bsmr, exampleDir, isolationDir, cache1, ["build", "//tests:tests", "--console", "simple"]);
		const run1 = parseExecutors(
			(await runBsmr(bsmr, exampleDir, isolationDir, cache1, ["log", "what-ran", "--format", "json"])).stdout,
		);
		for (const stage of ["stage1", "stage2", "stage4"]) {
			assert.equal(run1.get(stage), "Re", `${backend} run 1 ${stage} must execute remotely`);
		}
		assert.equal(run1.get("stage3"), "Local", `${backend} run 1 stage3 must execute locally`);

		await runBsmr(bsmr, exampleDir, isolationDir, cache1, ["clean"]);
		await runBsmr(bsmr, exampleDir, isolationDir, cache1, ["kill"]);

		await runBsmr(bsmr, exampleDir, isolationDir, cache2, ["build", "//tests:tests", "--console", "simple"]);
		const run2 = parseExecutors(
			(await runBsmr(bsmr, exampleDir, isolationDir, cache2, ["log", "what-ran", "--format", "json"])).stdout,
		);
		for (const stage of ["stage1", "stage2", "stage4"]) {
			assert.equal(run2.get(stage), "Cache", `${backend} run 2 ${stage} must hit the remote action cache`);
		}
		assert.equal(run2.get("stage3"), "Local", `${backend} run 2 stage3 must execute locally`);

		process.stdout.write(`${backend}: PASS (run 1 remote: 3, run 2 remote cache hits: 3)\n`);
	} finally {
		await runBsmr(bsmr, exampleDir, isolationDir, cache2, ["clean"]).catch(() => undefined);
		await runBsmr(bsmr, exampleDir, isolationDir, cache2, ["kill"]).catch(() => undefined);
	}
}

/**
 * Verify remote caching with `prelude//platforms:default` (no custom platform target) and no
 * `engine_address` in `[bsmr_re_client]`.
 *
 * @param bsmr - Absolute path to the `bsmr` binary.
 * @param exampleDir - Example directory containing `tests/` definitions.
 * @param root - Temporary working directory.
 */
async function verifyDefaultPlatformCache(bsmr: string, exampleDir: string, root: string): Promise<void> {
	const projectDir = join(root, "nativelink-default-platform");
	const testsDir = join(projectDir, "tests");
	mkdirSync(testsDir, { recursive: true });
	writeFileSync(
		join(projectDir, ".bsmr"),
		`[bsmr_re_client]
cas_address = grpc://127.0.0.1:50051
action_cache_address = grpc://127.0.0.1:50051
instance_name = main
`,
	);
	for (const file of ["BUILD.bsmr", "defs.bzl"]) {
		writeFileSync(join(testsDir, file), readFileSync(join(exampleDir, "tests", file), "utf8"));
	}

	const isolationDir = "reapi-nativelink-default";
	const cache1 = join(root, "default-local-cache-1");
	const cache2 = join(root, "default-local-cache-2");
	mkdirSync(cache1, { recursive: true });
	mkdirSync(cache2, { recursive: true });
	try {
		const { stdout } = await runBsmr(bsmr, projectDir, isolationDir, cache1, [
			"cquery", "//tests:tests", "--output-attribute", "bsmr.execution_platform",
		]);
		const entries = Object.entries(JSON.parse(stdout) as Record<string, Record<string, unknown>>);
		assert.equal(entries.length, 1, `expected one configured target, got: ${stdout}`);
		assert.equal(entries[0]?.[1]?.["bsmr.execution_platform"], "prelude//platforms:default");

		await runBsmr(bsmr, projectDir, isolationDir, cache1, ["build", "//tests:tests", "--console", "simple"]);
		const run1 = parseExecutors(
			(await runBsmr(bsmr, projectDir, isolationDir, cache1, ["log", "what-ran", "--format", "json"])).stdout,
		);
		for (const stage of ["stage1", "stage2", "stage3", "stage4"]) {
			assert.equal(run1.get(stage), "Local", `default-platform run 1 ${stage} must execute locally`);
		}

		await runBsmr(bsmr, projectDir, isolationDir, cache1, ["clean"]);
		await runBsmr(bsmr, projectDir, isolationDir, cache1, ["kill"]);

		await runBsmr(bsmr, projectDir, isolationDir, cache2, ["build", "//tests:tests", "--console", "simple"]);
		const run2 = parseExecutors(
			(await runBsmr(bsmr, projectDir, isolationDir, cache2, ["log", "what-ran", "--format", "json"])).stdout,
		);
		for (const stage of ["stage1", "stage2", "stage3", "stage4"]) {
			assert.equal(run2.get(stage), "Cache", `default-platform run 2 ${stage} must hit the remote action cache`);
		}

		// Run 2 published its remote hits into cache 2, so a clean restart builds with the remote unreachable.
		await runBsmr(bsmr, projectDir, isolationDir, cache2, ["clean"]);
		await runBsmr(bsmr, projectDir, isolationDir, cache2, ["kill"]);
		writeFileSync(
			join(projectDir, ".bsmr"),
			`[bsmr_re_client]
cas_address = grpc://127.0.0.1:1
action_cache_address = grpc://127.0.0.1:1
instance_name = main
`,
		);
		await runBsmr(bsmr, projectDir, isolationDir, cache2, ["build", "//tests:tests", "--console", "simple"]);
		const run3 = parseExecutionKinds((await runBsmr(bsmr, projectDir, isolationDir, cache2, ["log", "show"])).stdout);
		for (const stage of ["stage1", "stage2", "stage3", "stage4"]) {
			assert.equal(run3.get(stage), LOCAL_ACTION_CACHE_KIND, `default-platform run 3 ${stage} must hit the local action cache`);
		}

		// A `tls` that contradicts the addresses' scheme is rejected before any connection.
		await runBsmr(bsmr, projectDir, isolationDir, cache2, ["kill"]);
		writeFileSync(
			join(projectDir, ".bsmr"),
			`[bsmr_re_client]
address = grpc://127.0.0.1:50051
tls = true
instance_name = main
`,
		);
		await assert.rejects(
			() => runBsmr(bsmr, projectDir, isolationDir, cache2, ["build", "//tests:tests", "--console", "simple"]),
			(error: unknown) => {
				const stderr = error instanceof Error && "stderr" in error ? String(error.stderr) : String(error);
				assert.match(stderr, /contradicts the `grpc:\/\/` addresses/, `expected a scheme conflict error, got:\n${stderr}`);
				return true;
			},
		);

		process.stdout.write(
			"nativelink (default platform): PASS (run 1 local: 4, run 2 remote cache hits: 4, restart served locally with the remote unreachable, scheme sets plaintext, tls conflict rejected)\n",
		);
	} finally {
		await runBsmr(bsmr, projectDir, isolationDir, cache2, ["clean"]).catch(() => undefined);
		await runBsmr(bsmr, projectDir, isolationDir, cache2, ["kill"]).catch(() => undefined);
	}
}

/**
 * Verify that an action cache entry whose outputs the CAS evicted is a miss.
 *
 * Run 1 executes and uploads. The server then restarts with an empty CAS and its action cache
 * intact, so run 2 with a fresh local cache finds entries that name missing blobs. Each stage must
 * run locally instead of failing when an output is materialized.
 *
 * @param bsmr - Path to the Bessemer binary under test.
 * @param exampleDir - Example directory containing `tests/` definitions.
 * @param root - Temporary working directory.
 * @param evictCas - Restarts the server without its CAS contents.
 */
async function verifyEvictedOutputsMiss(
	bsmr: string,
	exampleDir: string,
	root: string,
	evictCas: () => Promise<void>,
): Promise<void> {
	const projectDir = join(root, "nativelink-evicted-outputs");
	const testsDir = join(projectDir, "tests");
	mkdirSync(testsDir, { recursive: true });
	writeFileSync(
		join(projectDir, ".bsmr"),
		`[bsmr_re_client]
cas_address = grpc://127.0.0.1:50051
action_cache_address = grpc://127.0.0.1:50051
instance_name = main
`,
	);
	for (const file of ["BUILD.bsmr", "defs.bzl"]) {
		writeFileSync(join(testsDir, file), readFileSync(join(exampleDir, "tests", file), "utf8"));
	}

	const isolationDir = "reapi-nativelink-evicted";
	const cache1 = join(root, "evicted-local-cache-1");
	const cache2 = join(root, "evicted-local-cache-2");
	mkdirSync(cache1, { recursive: true });
	mkdirSync(cache2, { recursive: true });
	try {
		await runBsmr(bsmr, projectDir, isolationDir, cache1, ["build", "//tests:tests", "--console", "simple"]);
		await runBsmr(bsmr, projectDir, isolationDir, cache1, ["clean"]);
		await runBsmr(bsmr, projectDir, isolationDir, cache1, ["kill"]);
		await evictCas();

		await runBsmr(bsmr, projectDir, isolationDir, cache2, ["build", "//tests:tests", "--console", "simple"]);
		const run2 = parseExecutors(
			(await runBsmr(bsmr, projectDir, isolationDir, cache2, ["log", "what-ran", "--format", "json"])).stdout,
		);
		for (const stage of ["stage1", "stage2", "stage3", "stage4"]) {
			assert.equal(run2.get(stage), "Local", `evicted-outputs run 2 ${stage} must run instead of hitting`);
		}

		process.stdout.write("nativelink (evicted outputs): PASS (action cache entries naming evicted blobs miss and run: 4)\n");
	} finally {
		await runBsmr(bsmr, projectDir, isolationDir, cache2, ["clean"]).catch(() => undefined);
		await runBsmr(bsmr, projectDir, isolationDir, cache2, ["kill"]).catch(() => undefined);
	}
}

/**
 * Verify that `--config` and `--config-file` configure the remote cache of an already-running daemon.
 *
 * Run 1 starts a daemon with no remote settings. Run 2 passes them with `--config` to that same
 * daemon and a fresh local cache; only a daemon restarted with those settings executes and uploads.
 * Run 3 passes them with `--config-file` and another fresh local cache, so every hit is remote.
 *
 * @param bsmr - Path to the Bessemer binary under test.
 * @param exampleDir - Example directory containing `tests/` definitions.
 * @param root - Temporary working directory.
 */
async function verifyCommandLineConfig(bsmr: string, exampleDir: string, root: string): Promise<void> {
	const projectDir = join(root, "nativelink-command-line-config");
	const testsDir = join(projectDir, "tests");
	mkdirSync(testsDir, { recursive: true });
	writeFileSync(join(projectDir, ".bsmr"), "[project]\nroot = .\n");
	for (const file of ["BUILD.bsmr", "defs.bzl"]) {
		writeFileSync(join(testsDir, file), readFileSync(join(exampleDir, "tests", file), "utf8"));
	}
	const configFile = join(root, "remote-cache.bsmr");
	writeFileSync(configFile, "[bsmr_re_client]\naddress = grpc://127.0.0.1:50051\ninstance_name = main\n");
	const remote = ["-c", "bsmr_re_client.address=grpc://127.0.0.1:50051", "-c", "bsmr_re_client.instance_name=main"];

	const isolationDir = "reapi-nativelink-command-line";
	const caches = [1, 2, 3].map((run) => join(root, `command-line-local-cache-${run}`));
	for (const cache of caches) mkdirSync(cache, { recursive: true });
	const build = ["build", "//tests:tests", "--console", "simple"];
	const executors = async (cache: string) =>
		parseExecutors((await runBsmr(bsmr, projectDir, isolationDir, cache, ["log", "what-ran", "--format", "json"])).stdout);
	try {
		await runBsmr(bsmr, projectDir, isolationDir, caches[0]!, build);
		await runBsmr(bsmr, projectDir, isolationDir, caches[0]!, ["clean"]);

		await runBsmr(bsmr, projectDir, isolationDir, caches[1]!, [...build, ...remote]);
		const run2 = await executors(caches[1]!);
		for (const stage of ["stage1", "stage2", "stage3", "stage4"]) {
			assert.equal(run2.get(stage), "Local", `--config run ${stage} must execute and upload`);
		}
		await runBsmr(bsmr, projectDir, isolationDir, caches[1]!, ["clean"]);
		await runBsmr(bsmr, projectDir, isolationDir, caches[1]!, ["kill"]);

		await runBsmr(bsmr, projectDir, isolationDir, caches[2]!, [...build, "--config-file", configFile]);
		const run3 = await executors(caches[2]!);
		for (const stage of ["stage1", "stage2", "stage3", "stage4"]) {
			assert.equal(run3.get(stage), "Cache", `--config-file run ${stage} must hit the remote action cache`);
		}

		process.stdout.write("nativelink (command-line config): PASS (--config restarts the daemon and uploads, --config-file hits: 4)\n");
	} finally {
		await runBsmr(bsmr, projectDir, isolationDir, caches[2]!, ["clean"]).catch(() => undefined);
		await runBsmr(bsmr, projectDir, isolationDir, caches[2]!, ["kill"]).catch(() => undefined);
	}
}

/**
 * Verify that a C compile on the default platform uploads to the remote cache.
 *
 * The prelude used to pass an explicit `allow_cache_upload = False` for C and C++ compiles whose
 * toolchain left it unset, which overrode the build's policy of uploading when a remote cache is
 * configured. Run 1 compiles locally; run 2, after `clean` with a fresh local cache, must be
 * served the object file by the remote cache.
 *
 * @param bsmr - Path to the Bessemer binary under test.
 * @param root - Temporary working directory.
 */
async function verifyCCompileCache(bsmr: string, root: string): Promise<void> {
	const projectDir = join(root, "nativelink-c-compile");
	mkdirSync(projectDir, { recursive: true });
	const isolationDir = "reapi-nativelink-c-compile";
	const caches = [1, 2].map((run) => join(root, `c-compile-local-cache-${run}`));
	for (const cache of caches) mkdirSync(cache, { recursive: true });
	await runBsmr(bsmr, projectDir, isolationDir, caches[0]!, ["init"]);
	writeFileSync(join(projectDir, "BUILD.bsmr"), 'cxx_binary(name = "hello", srcs = ["hello.c"])\n');
	writeFileSync(join(projectDir, "hello.c"), "int main(void) { return 0; }\n");
	writeFileSync(
		join(projectDir, ".bsmr"),
		`${readFileSync(join(projectDir, ".bsmr"), "utf8")}\n[bsmr_re_client]\naddress = grpc://127.0.0.1:50051\ninstance_name = main\n`,
	);
	const compileExecutor = async (cache: string) => {
		const { stdout } = await runBsmr(bsmr, projectDir, isolationDir, cache, ["log", "what-ran", "--format", "json"]);
		const compiles = stdout
			.split("\n")
			.filter((line) => line.trim().startsWith("{"))
			.map((line) => JSON.parse(line) as WhatRanEntry)
			.filter((entry) => entry.identity.includes("(c_compile "));
		assert.equal(compiles.length, 1, `expected one c_compile action, got:\n${stdout}`);
		return compiles[0]!.reproducer.executor;
	};
	try {
		await runBsmr(bsmr, projectDir, isolationDir, caches[0]!, ["build", "//:hello", "--console", "simple"]);
		assert.equal(await compileExecutor(caches[0]!), "Local", "run 1 must compile hello.c locally");
		const uploaded = (await runBsmr(bsmr, projectDir, isolationDir, caches[0]!, ["log", "what-uploaded", "--format", "json"])).stdout;
		assert.match(uploaded, /c_compile hello\.c/, `what-uploaded must list the compile it uploaded, got:\n${uploaded}`);
		const summary = (await runBsmr(bsmr, projectDir, isolationDir, caches[0]!, ["log", "summary"])).stdout;
		assert.doesNotMatch(summary, /Total uploaded: 0B/, `the summary must count the upload, got:\n${summary}`);
		await runBsmr(bsmr, projectDir, isolationDir, caches[0]!, ["clean"]);
		await runBsmr(bsmr, projectDir, isolationDir, caches[0]!, ["kill"]);

		await runBsmr(bsmr, projectDir, isolationDir, caches[1]!, ["build", "//:hello", "--console", "simple"]);
		assert.equal(await compileExecutor(caches[1]!), "Cache", "run 2 must get hello.c's object from the remote cache");

		process.stdout.write("nativelink (C compile cache): PASS (run 1 compiled locally and reported its upload, run 2 remote cache hit)\n");
	} finally {
		await runBsmr(bsmr, projectDir, isolationDir, caches[1]!, ["clean"]).catch(() => undefined);
		await runBsmr(bsmr, projectDir, isolationDir, caches[1]!, ["kill"]).catch(() => undefined);
	}
}

/**
 * Verify that configuring `[bsmr_re_client]` with a local-only custom platform fails with an
 * actionable error instead of silently ignoring remote configuration.
 *
 * @param bsmr - Absolute path to the `bsmr` binary.
 * @param exampleDir - Example directory containing `tests/` definitions.
 * @param root - Temporary working directory.
 */
async function verifyIncompatiblePlatformError(bsmr: string, exampleDir: string, root: string): Promise<void> {
	const projectDir = join(root, "nativelink-incompatible-platform");
	const testsDir = join(projectDir, "tests");
	const platformsDir = join(projectDir, "platforms");
	mkdirSync(testsDir, { recursive: true });
	mkdirSync(platformsDir, { recursive: true });
	writeFileSync(
		join(projectDir, ".bsmr"),
		`[project]
root = .

[cells]
root = .

[bsmr_re_client]
address = grpc://127.0.0.1:50051
instance_name = main

[build]
execution_platforms = root//platforms:platforms
`,
	);
	writeFileSync(
		join(platformsDir, "BUILD.bsmr"),
		`load(":defs.bzl", "platforms")

platforms(name = "platforms")
`,
	);
	writeFileSync(
		join(platformsDir, "defs.bzl"),
		`def _platforms(ctx):
    cfg = ConfigurationInfo(constraints = {}, values = {})
    platform = ExecutionPlatformInfo(
        label = ctx.label.raw_target(),
        configuration = cfg,
        executor_config = CommandExecutorConfig(
            local_enabled = True,
            remote_enabled = False,
        ),
    )
    return [DefaultInfo(), ExecutionPlatformRegistrationInfo(platforms = [platform])]

platforms = rule(attrs = {}, impl = _platforms)
`,
	);
	for (const file of ["BUILD.bsmr", "defs.bzl"]) {
		writeFileSync(join(testsDir, file), readFileSync(join(exampleDir, "tests", file), "utf8"));
	}

	const isolationDir = "reapi-nativelink-incompatible";
	const cache = join(root, "incompatible-local-cache");
	mkdirSync(cache, { recursive: true });
	try {
		await assert.rejects(
			() => runBsmr(bsmr, projectDir, isolationDir, cache, ["build", "//tests:tests", "--console", "simple"]),
			(error: unknown) => {
				const stderr = error instanceof Error && "stderr" in error ? String(error.stderr) : String(error);
				assert.match(stderr, /\[bsmr_re_client\]/, `expected [bsmr_re_client] in error, got:\n${stderr}`);
				assert.match(stderr, /prelude\/\/platforms:default/, `expected actionable platform guidance, got:\n${stderr}`);
				return true;
			},
		);
		process.stdout.write("nativelink (incompatible platform error): PASS\n");
	} finally {
		await runBsmr(bsmr, projectDir, isolationDir, cache, ["clean"]).catch(() => undefined);
		await runBsmr(bsmr, projectDir, isolationDir, cache, ["kill"]).catch(() => undefined);
	}
}

/**
 * Start a pinned NativeLink server from the committed example config and verify the round-trip.
 *
 * @param bsmr - Absolute path to the `bsmr` binary.
 * @param nativelinkBin - Path to the verified NativeLink binary.
 * @param root - Temporary working directory.
 */
async function verifyNativeLink(bsmr: string, nativelinkBin: string, root: string): Promise<void> {
	const exampleDir = resolve("examples/remote_execution/nativelink");
	const dataRoot = join(root, "nativelink-data");
	for (const sub of ["ac/content", "ac/tmp", "cas/content", "cas/tmp", "work"]) {
		mkdirSync(join(dataRoot, sub), { recursive: true });
	}
	const configPath = join(root, "nativelink.json");
	writeFileSync(
		configPath,
		readFileSync(join(exampleDir, "nativelink.json"), "utf8").replaceAll("/tmp/nativelink-bsmr", dataRoot),
	);
	let server = spawnServer(resolve(nativelinkBin), [configPath], "nativelink");
	const evictCas = async (): Promise<void> => {
		const exited = once(server.child, "exit");
		server.child.kill("SIGTERM");
		await exited;
		rmSync(join(dataRoot, "cas/content"), { recursive: true, force: true });
		mkdirSync(join(dataRoot, "cas/content"), { recursive: true });
		server = spawnServer(resolve(nativelinkBin), [configPath], "nativelink");
		await server.waitForOutput(/Worker registered with scheduler/, 60_000);
	};
	try {
		await server.waitForOutput(/Worker registered with scheduler/, 60_000);
		await verifyRoundTrip(bsmr, exampleDir, "nativelink", root);
		await verifyDefaultPlatformCache(bsmr, exampleDir, root);
		await verifyCommandLineConfig(bsmr, exampleDir, root);
		await verifyCCompileCache(bsmr, root);
		await verifyIncompatiblePlatformError(bsmr, exampleDir, root);
		await verifyEvictedOutputsMiss(bsmr, exampleDir, root, evictCas);
	} catch (error) {
		throw new Error(`${error instanceof Error ? error.message : String(error)}\n--- nativelink logs ---\n${server.logs()}`);
	} finally {
		server.child.kill("SIGTERM");
	}
}

/**
 * Write minimal pinned Buildbarn cluster configs and compose manifest for end-to-end verification.
 *
 * @param dir - Temporary cluster root directory.
 * @returns Path to the generated `docker-compose.yml`.
 */
function writeBuildbarnCluster(dir: string): string {
	const cfg = join(dir, "config");
	mkdirSync(cfg, { recursive: true });
	for (const vol of ["storage-ac", "storage-cs", "storage-cms", "bb", "worker/build", "worker/cache"]) {
		const path = join(dir, "volumes", vol);
		mkdirSync(path, { recursive: true });
		chmodSync(path, 0o777);
	}
	chmodSync(join(dir, "volumes/worker"), 0o777);
	const localBlocks = (path: string, mb: number) => `{ 'local': {
  keyLocationMap: { inMemory: { entries: 65536 }, maximumGetAttempts: 16, maximumPutAttempts: 64 },
  oldBlocks: 2, currentBlocks: 4, newBlocks: 1,
  blocksOnBlockDevice: { source: { file: { path: '${path}', sizeBytes: ${mb} * 1024 * 1024 } }, spareBlocks: 1 },
} }`;
	writeFileSync(join(cfg, "topology.libsonnet"), `local grpc = { grpc: { client: { address: 'storage:8981' }, enableCompression: true } };
{
  maxMsg: 2 * 1024 * 1024,
  cas: {
    chunkStorage: grpc,
    chunkMappingStorage: { chunkMappingValidating: { backend: grpc } },
    cdcParameterCache: { cacheSize: 1000, cacheDuration: '60s', cacheReplacementPolicy: 'LEAST_RECENTLY_USED' },
  },
  ac: { completenessChecking: { backend: grpc, maximumTotalTreeSizeBytes: 64 * 1024 * 1024 } },
}
`);
	writeFileSync(join(cfg, "frontend.jsonnet"), `local t = import 'topology.libsonnet';
{
  grpcServers: [{ listenAddresses: [':8980'], authenticationPolicy: { allow: {} } }],
  schedulers: { '': { endpoint: { address: 'scheduler:8982' } } },
  maximumMessageSizeBytes: t.maxMsg, supportedCompressors: ['ZSTD'],
  contentAddressableStorageServer: {
    contentAddressableStorage: t.cas,
    getAuthorizer: { allow: {} }, putAuthorizer: { allow: {} }, findMissingAuthorizer: { allow: {} },
    maximumChunkCount: 100000,
  },
  actionCache: { backend: t.ac, getAuthorizer: { allow: {} }, putAuthorizer: { allow: {} } },
  executeAuthorizer: { allow: {} },
  global: { diagnosticsHttpServer: { httpServers: [{ listenAddresses: [':9980'], authenticationPolicy: { allow: {} } }], enablePrometheus: false, enablePprof: false, enableActiveSpans: false } },
}
`);
	writeFileSync(join(cfg, "storage.jsonnet"), `local t = import 'topology.libsonnet';
{
  grpcServers: [{ listenAddresses: [':8981'], authenticationPolicy: { allow: {} } }],
  maximumMessageSizeBytes: t.maxMsg, supportedCompressors: ['ZSTD'],
  contentAddressableStorageServer: {
    contentAddressableStorage: {
      chunkStorage: { 'local': (${localBlocks("/storage-cs/blocks", 64)})['local'] + { chunkingParameters: { minChunkSizeBytes: 256 * 1024, horizonSizeBytes: 8 * 256 * 1024 } } },
      chunkMappingStorage: ${localBlocks("/storage-cms/blocks", 16)},
    },
    getAuthorizer: { allow: {} }, putAuthorizer: { allow: {} }, findMissingAuthorizer: { allow: {} },
  },
  actionCache: { backend: ${localBlocks("/storage-ac/blocks", 16)}, getAuthorizer: { allow: {} }, putAuthorizer: { allow: {} } },
}
`);
	writeFileSync(join(cfg, "scheduler.jsonnet"), `local t = import 'topology.libsonnet';
{
  clientGrpcServers: [{ listenAddresses: [':8982'], authenticationPolicy: { allow: {} } }],
  workerGrpcServers: [{ listenAddresses: [':8983'], authenticationPolicy: { allow: {} } }],
  buildQueueStateGrpcServers: [{ listenAddresses: [':8984'], authenticationPolicy: { allow: {} } }],
  contentAddressableStorage: t.cas, maximumMessageSizeBytes: t.maxMsg,
  executeAuthorizer: { allow: {} }, modifyDrainsAuthorizer: { allow: {} },
  killOperationsAuthorizer: { allow: {} }, synchronizeAuthorizer: { allow: {} },
  actionRouter: { simple: {
    platformKeyExtractor: { action: {} },
    invocationKeyExtractors: [{ correlatedInvocationsId: {} }, { toolInvocationId: {} }],
    initialSizeClassAnalyzer: { defaultExecutionTimeout: '300s', maximumExecutionTimeout: '600s' },
  } },
  platformQueueWithNoWorkersTimeout: '300s',
}
`);
	writeFileSync(join(cfg, "worker.jsonnet"), `local t = import 'topology.libsonnet';
{
  blobstore: { actionCache: t.ac, contentAddressableStorage: t.cas },
  maximumMessageSizeBytes: t.maxMsg, scheduler: { address: 'scheduler:8983' },
  buildDirectories: [{
    native: {
      buildDirectoryPath: '/worker/build', cacheDirectoryPath: '/worker/cache',
      maximumCacheFileCount: 10000, maximumCacheSizeBytes: 256 * 1024 * 1024,
      cacheReplacementPolicy: 'LEAST_RECENTLY_USED',
    },
    runners: [{
      endpoint: { address: 'unix:///worker/runner' }, concurrency: 4,
      instanceNamePrefix: 'hardlinking',
      platform: { properties: [{ name: 'OSFamily', value: 'linux' }] },
      workerId: { hostname: 'ci-worker' },
      environmentVariables: { PATH: '/bin:/usr/bin:/usr/local/bin' },
    }],
  }],
  inputDownloadConcurrency: 4, outputUploadConcurrency: 4,
  directoryCache: { maximumCount: 1000, maximumSizeBytes: 1024 * 1024, cacheReplacementPolicy: 'LEAST_RECENTLY_USED' },
}
`);
	writeFileSync(join(cfg, "runner.jsonnet"), `{
  buildDirectoryPath: '/worker/build',
  grpcServers: [{ listenPaths: ['/worker/runner'], authenticationPolicy: { allow: {} } }],
}
`);
	const composePath = join(dir, "docker-compose.yml");
	writeFileSync(composePath, `services:
  storage:
    image: ${bbStorage}
    command: [/config/storage.jsonnet]
    volumes: [./config:/config:ro, ./volumes/storage-ac:/storage-ac, ./volumes/storage-cs:/storage-cs, ./volumes/storage-cms:/storage-cms]
  frontend:
    image: ${bbStorage}
    command: [/config/frontend.jsonnet]
    ports: ["127.0.0.1:8980:8980"]
    volumes: [./config:/config:ro]
    depends_on: [storage, scheduler]
  scheduler:
    image: ${bbScheduler}
    command: [/config/scheduler.jsonnet]
    volumes: [./config:/config:ro]
    depends_on: [storage]
  runner-installer:
    image: ${bbInstaller}
    volumes: [./volumes/bb:/bb]
  worker:
    image: ${bbWorker}
    command: [/config/worker.jsonnet]
    volumes: [./config:/config:ro, ./volumes/worker:/worker]
    depends_on: { storage: { condition: service_started }, scheduler: { condition: service_started }, runner: { condition: service_healthy } }
  runner:
    image: ${ubuntuRunner}
    command: [/bb/bb_runner, /config/runner.jsonnet]
    network_mode: none
    volumes: [./config:/config:ro, ./volumes/bb:/bb:ro, ./volumes/worker:/worker]
    healthcheck: { test: [CMD, test, -S, /worker/runner], interval: 1s, timeout: 2s, retries: 120 }
    depends_on: { runner-installer: { condition: service_completed_successfully } }
  frontend-ready:
    image: ${curlImage}
    command: [sleep, infinity]
    healthcheck: { test: [CMD, curl, -fsS, "http://frontend:9980/-/healthy"], interval: 1s, timeout: 2s, retries: 120 }
    depends_on: [frontend]
`);
	return composePath;
}

/**
 * Start a pinned Buildbarn Docker Compose cluster and verify the round-trip.
 *
 * @param bsmr - Absolute path to the `bsmr` binary.
 * @param root - Temporary working directory.
 */
async function verifyBuildbarn(bsmr: string, root: string): Promise<void> {
	const exampleDir = resolve("examples/remote_execution/buildbarn");
	const dir = join(root, "buildbarn");
	const composePath = writeBuildbarnCluster(dir);
	const project = "bsmr-reapi-buildbarn";
	try {
		// The images are distroless, so a curl sidecar reports the frontend's health; the scheduler
		// queues the first action until the worker registers, so the worker needs no readiness check.
		await exec("docker", ["compose", "-p", project, "-f", composePath, "up", "-d", "--wait", "--wait-timeout", "120"], {
			cwd: dir,
			timeout: 180_000,
		});
		await verifyRoundTrip(bsmr, exampleDir, "buildbarn", root);
	} catch (error) {
		const logs = await exec("docker", ["compose", "-p", project, "-f", composePath, "logs", "--tail=40"], { cwd: dir })
			.then((result) => `${result.stdout}\n${result.stderr}`)
			.catch(() => "");
		throw new Error(`${error instanceof Error ? error.message : String(error)}\n--- buildbarn logs ---\n${logs}`);
	} finally {
		await exec("docker", ["compose", "-p", project, "-f", composePath, "down", "-v"], { cwd: dir }).catch(() => undefined);
	}
}

/**
 * Start a pinned self-hosted BuildBuddy app, executor, and Redis container and verify the round-trip.
 *
 * @param bsmr - Absolute path to the `bsmr` binary.
 * @param appBin - Path to the verified `buildbuddy-enterprise` binary.
 * @param executorBin - Path to the verified `buildbuddy-executor` binary.
 * @param root - Temporary working directory.
 */
async function verifyBuildBuddy(bsmr: string, appBin: string, executorBin: string, root: string): Promise<void> {
	const exampleDir = resolve("examples/remote_execution/buildbuddy");
	const redisName = "bsmr-reapi-buildbuddy-redis";
	for (const sub of ["storage", "cache", "exec/root", "exec/cache"]) {
		mkdirSync(join(root, "bb-data", sub), { recursive: true });
	}
	const appConfig = join(root, "bb-app.yaml");
	writeFileSync(appConfig, `app:
  build_buddy_url: "http://127.0.0.1:18080"
  default_redis_target: "127.0.0.1:16379"
storage:
  disk:
    root_directory: "${join(root, "bb-data/storage")}"
cache:
  max_size_bytes: 500000000
  disk:
    root_directory: "${join(root, "bb-data/cache")}"
remote_execution:
  enable_remote_exec: true
`);
	const execConfig = join(root, "bb-exec.yaml");
	writeFileSync(execConfig, `executor:
  app_target: "grpc://127.0.0.1:1985"
  root_directory: "${join(root, "bb-data/exec/root")}"
  local_cache_directory: "${join(root, "bb-data/exec/cache")}"
  local_cache_size_bytes: 500000000
  default_isolation_type: "none"
  enable_bare_runner: true
  default_image: "none"
`);
	await exec("docker", ["rm", "-f", redisName]).catch(() => undefined);
	const redis = spawnServer("docker", ["run", "--rm", "--name", redisName, "-p", "127.0.0.1:16379:6379", redisImage], "redis");
	let app: ReturnType<typeof spawnServer> | undefined;
	let executor: ReturnType<typeof spawnServer> | undefined;
	try {
		await redis.waitForOutput(/Ready to accept connections/, 120_000);
		app = spawnServer(
			resolve(appBin),
			[`--config_file=${appConfig}`, "--port=18080", "--grpc_port=1985", "--monitoring_port=19090", "--disable_telemetry"],
			"buildbuddy-app",
		);
		await app.waitForOutput(/ready: false => ready: true/, 45_000);
		executor = spawnServer(
			resolve(executorBin),
			[`--config_file=${execConfig}`, "--monitoring_port=19091"],
			"buildbuddy-executor",
		);
		await app.waitForOutput(/Scheduler: registered executor/, 45_000);
		await verifyRoundTrip(bsmr, exampleDir, "buildbuddy", root);
	} catch (error) {
		throw new Error(
			`${error instanceof Error ? error.message : String(error)}\n--- app logs ---\n${app?.logs() ?? ""}\n--- executor logs ---\n${executor?.logs() ?? ""}`,
		);
	} finally {
		executor?.child.kill("SIGTERM");
		app?.child.kill("SIGTERM");
		await exec("docker", ["rm", "-f", redisName]).catch(() => undefined);
	}
}

/**
 * Validate that the EngFlow example parses and resolves its execution platform without a live cluster.
 *
 * @param bsmr - Absolute path to the `bsmr` binary.
 * @param root - Temporary working directory.
 */
async function verifyEngFlow(bsmr: string, root: string): Promise<void> {
	const exampleDir = resolve("examples/remote_execution/engflow");
	const isolationDir = "reapi-engflow";
	const cache = join(root, "local-cache");
	mkdirSync(cache, { recursive: true });
	try {
		const { stdout } = await runBsmr(bsmr, exampleDir, isolationDir, cache, [
			"cquery", "//tests:tests", "--output-attribute", "bsmr.execution_platform",
		]);
		const entries = Object.entries(JSON.parse(stdout) as Record<string, Record<string, unknown>>);
		assert.equal(entries.length, 1, `expected one configured target, got: ${stdout}`);
		assert.equal(entries[0]?.[1]?.["bsmr.execution_platform"], "root//platforms:platforms");
		const aquery = await runBsmr(bsmr, exampleDir, isolationDir, cache, [
			"aquery", "deps(//tests:tests)", "--output-attribute", "category",
		]);
		assert.match(aquery.stdout, /"stage1"/, "aquery must include stage1");
		assert.match(aquery.stdout, /"stage4"/, "aquery must include stage4");
		process.stdout.write("engflow: PASS (parsed and resolved root//platforms:platforms)\n");
	} finally {
		await runBsmr(bsmr, exampleDir, isolationDir, cache, ["clean"]).catch(() => undefined);
		await runBsmr(bsmr, exampleDir, isolationDir, cache, ["kill"]).catch(() => undefined);
	}
}

/** Parse arguments and dispatch the requested remote execution backend check. */
async function main(): Promise<void> {
	const [backend, bsmrArg, arg1, arg2] = process.argv.slice(2);
	assert.ok(backend && bsmrArg, "usage: node test/remote-execution/verify.ts <backend> <bsmr> [server-bins...]");
	const bsmr = resolve(bsmrArg);
	const root = realpathSync(mkdtempSync(join(tmpdir(), `bsmr-reapi-${backend}-`)));
	try {
		if (backend === "nativelink") {
			assert.ok(arg1, "pass the verified nativelink binary path");
			await verifyNativeLink(bsmr, arg1, root);
		} else if (backend === "buildbarn") {
			await verifyBuildbarn(bsmr, root);
		} else if (backend === "buildbuddy") {
			assert.ok(arg1 && arg2, "pass the verified buildbuddy-enterprise and buildbuddy-executor binary paths");
			await verifyBuildBuddy(bsmr, arg1, arg2, root);
		} else if (backend === "engflow") {
			await verifyEngFlow(bsmr, root);
		} else {
			throw new Error(`unknown remote execution backend: ${backend}`);
		}
	} finally {
		rmSync(root, { recursive: true, force: true });
	}
}

await main();
