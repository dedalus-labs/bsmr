//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Verifies pinned native Go compilation, cache restoration, input invalidation, tool roots, and shared toolchains.

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { createHash } from "node:crypto";
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import { basename, delimiter, join, resolve } from "node:path";
import { promisify } from "node:util";

const binary = process.argv[2];
assert.ok(binary, "pass the BSMR binary under test");
const executable = resolve(binary);
const version = process.argv[3] ?? "1.26.7";
const prelude = process.argv[4];
const fixtures = resolve(import.meta.dirname, "fixtures/go-native");
const os = process.platform === "darwin" ? "darwin" : "linux";
const arch = process.arch === "arm64" ? "arm64" : "amd64";
const run = promisify(execFile);
const root = realpathSync(mkdtempSync(join(tmpdir(), "bsmr-go-build-")));
const cwd = join(root, "workspace");
const env: NodeJS.ProcessEnv = { ...process.env, BSMR_LOCAL_CACHE_DIR: join(root, "cache") };
const options = { cwd, env, timeout: 300_000, maxBuffer: 16 * 1024 * 1024 };
const workspaces = [cwd];
cpSync(join(fixtures, "workspace"), cwd, { recursive: true });
writeFileSync(join(cwd, "go.mod"), `${readFileSync(join(cwd, "go.mod"), "utf8")}toolchain go${version}\n`);

/** Build Go beside the Cargo and pnpm manifests that already define the root `toolchains//` package. */
async function monorepo() {
	const directory = join(root, "monorepo");
	workspaces.push(directory);
	cpSync(resolve(import.meta.dirname, "fixtures/go-tools"), directory, { recursive: true });
	cpSync(join(fixtures, "monorepo"), directory, { recursive: true });
	const module = join(directory, "go.mod");
	writeFileSync(module, readFileSync(module, "utf8").replace("module example.com/tools", "module example.com/monorepo") + `\ntoolchain go${version}\n`);
	const context = { ...options, cwd: directory };
	await run(executable, ["init"], context);
	await run(executable, ["go", "toolchain", "--version", version], context);
	await run(executable, ["go", "sync"], context);
	assert.equal((await run(executable, ["run", "//svc:bin", "--console", "none"], context)).stdout, "go beside rust\n");
	const greeting = (await run(executable, ["run", "//vendor/example.com/greeter/cmd/greet:bin", "--console", "none"], context)).stdout;
	assert.match(greeting, /^greeter\n/);
	assert.ok(greeting.includes("\nmod\texample.com/greeter\tv1.0.0\t\n"));
	assert.ok(greeting.includes("\ndep\texample.com/greeting\tv0.3.0\t\n"));
	assert.equal((await run(executable, ["run", ".", "--console", "none"], context)).stdout, "rust beside go\n");
	// The Rust frontend's host tools stay the `toolchains//` defaults; Go adds none of its own.
	const bootstrap = await run(executable, ["query", "toolchains//:python_bootstrap", "--output-attribute", "bsmr.type"], context);
	assert.match(bootstrap.stdout, /"system_python_bootstrap_toolchain"/);
}

/** Build and test Go beside a root Cargo workspace whose pinned Rust toolchain is not installed. */
async function monorepoMissingRustToolchain() {
	const directory = join(root, "monorepo-missing-rust");
	const emptyRustup = join(root, "empty-rustup");
	mkdirSync(join(directory, "src"), { recursive: true });
	mkdirSync(join(directory, "crates/app/src"), { recursive: true });
	mkdirSync(join(directory, "svc"), { recursive: true });
	mkdirSync(emptyRustup, { recursive: true });
	workspaces.push(directory);
	writeFileSync(
		join(directory, "Cargo.toml"),
		'[workspace]\nmembers = [".", "crates/app"]\nresolver = "2"\n\n[package]\nname = "monorepo"\nversion = "0.1.0"\nedition = "2024"\n',
	);
	writeFileSync(
		join(directory, "Cargo.lock"),
		'version = 4\n\n[[package]]\nname = "app"\nversion = "0.1.0"\n\n[[package]]\nname = "monorepo"\nversion = "0.1.0"\n',
	);
	writeFileSync(join(directory, "src/main.rs"), 'fn main() { println!("rust"); }\n');
	writeFileSync(
		join(directory, "crates/app/Cargo.toml"),
		'[package]\nname = "app"\nversion = "0.1.0"\nedition = "2024"\n',
	);
	writeFileSync(join(directory, "crates/app/src/main.rs"), 'fn main() { println!("app"); }\n');
	writeFileSync(join(directory, "rust-toolchain.toml"), '[toolchain]\nchannel = "1.97.1"\n');
	writeFileSync(join(directory, "svc/go.mod"), `module example.com/svc\n\ngo 1.26.0\ntoolchain go${version}\n`);
	writeFileSync(join(directory, "svc/main.go"), 'package main\n\nimport "fmt"\n\nfunc main() { fmt.Print("go without rust\\n") }\n');
	writeFileSync(join(directory, "svc/main_test.go"), 'package main\n\nimport "testing"\n\nfunc TestSmoke(t *testing.T) {}\n');
	const pathWithoutRustup = (env["PATH"] ?? "")
		.split(delimiter)
		.filter((dir) => dir !== "" && !existsSync(join(dir, "rustup")))
		.join(delimiter);
	const noRustupEnv = { ...env, PATH: pathWithoutRustup, RUSTUP_HOME: emptyRustup };
	const noRustupRoot = { ...options, cwd: directory, env: noRustupEnv };
	const noRustupSvc = { ...options, cwd: join(directory, "svc"), env: noRustupEnv };
	await run(executable, ["init"], noRustupRoot);
	assert.equal(existsSync(join(emptyRustup, "toolchains")), false, "test requires the pinned Rust toolchain to remain uninstalled");
	// Alias toolchains to root so Go targets load the root package that holds the Cargo workspace.
	writeFileSync(join(directory, ".bsmr"), "[cell_aliases]\ntoolchains = root\n");
	await run(executable, ["go", "toolchain", "--version", version], noRustupSvc);
	await run(executable, ["go", "sync"], noRustupSvc);
	assert.equal((await run(executable, ["run", "//svc:bin", "--console", "none"], noRustupRoot)).stdout, "go without rust\n");
	await run(executable, ["build", "//svc/..."], noRustupRoot);
	await run(executable, ["test", "//svc:test", "--console", "simple"], noRustupRoot);
	const expected = "Rust 1.97.1 is pinned in `rust-toolchain.toml` but not installed; run `rustup toolchain install 1.97.1 --profile minimal`";
	for (const args of [
		["build", "//:monorepo"],
		["build", "//crates/app:app"],
		["build", "//crates/app:"],
		["build", "//crates/app/..."],
		["build", "crates/app"],
		["targets", "//:monorepo"],
		["targets", "//crates/app:"],
		["targets", "--streaming", "//crates/app:"],
		["targets", "--show-output", "//crates/app:"],
		["query", "//crates/app:"],
	]) {
		await assert.rejects(
			run(executable, args, noRustupRoot),
			(error: Error & { stderr?: string }) => {
				const stderr = error.stderr ?? "";
				assert.ok(stderr.includes(expected), `${args.join(" ")} stderr missing toolchain message:\n${stderr}`);
				assert.ok(!stderr.includes("Unknown target"), `${args.join(" ")} stderr reported Unknown target:\n${stderr}`);
				return true;
			},
		);
	}
	const keepGoing = await run(executable, ["targets", "--streaming", "--keep-going", "//crates/app:", "//svc:"], noRustupRoot);
	assert.ok(keepGoing.stderr.includes(expected), `targets --streaming --keep-going stderr missing toolchain message:\n${keepGoing.stderr}`);
	assert.ok(keepGoing.stdout.includes("root//svc:bin"), `targets --streaming --keep-going stdout missing Go target:\n${keepGoing.stdout}`);
	await run(executable, ["kill"], noRustupRoot);
	// With rustup on PATH, Go builds still skip Rust; wildcard and explicit Rust lookups acquire 1.97.1.
	const withRustupRoot = { ...options, cwd: directory, env: { ...env, RUSTUP_HOME: emptyRustup } };
	assert.equal((await run(executable, ["run", "//svc:bin", "--console", "none"], withRustupRoot)).stdout, "go without rust\n");
	assert.equal(existsSync(join(emptyRustup, "toolchains")), false, "Go builds must not install Rust toolchains");
	await run(executable, ["build", "//crates/app/..."], withRustupRoot);
	assert.equal(existsSync(join(emptyRustup, "toolchains")), true, "first wildcard Rust build must acquire the pinned toolchain via rustup");
	assert.equal((await run(executable, ["run", "//:monorepo", "--console", "none"], withRustupRoot)).stdout, "rust\n");
	assert.equal((await run(executable, ["run", "crates/app", "--console", "none"], withRustupRoot)).stdout, "app\n");
	const query = await run(executable, ["query", "//crates/app:app"], withRustupRoot);
	assert.match(query.stdout, /root\/\/crates\/app:app/);
	const showOutput = await run(executable, ["targets", "//crates/app:app", "--show-output"], withRustupRoot);
	assert.match(showOutput.stdout, /root\/\/crates\/app:app/);
}

/** Exclude nested modules from a parent module's native Go import graph. */
async function nestedModuleBoundary() {
	const directory = join(root, "nested-module");
	mkdirSync(join(directory, "cmd/app"), { recursive: true });
	mkdirSync(join(directory, "tests/cmd/nested"), { recursive: true });
	workspaces.push(directory);
	writeFileSync(join(directory, "go.mod"), `module example.com/app\n\ngo 1.26.0\ntoolchain go${version}\n`);
	writeFileSync(join(directory, "cmd/app/main.go"), 'package main\n\nimport "fmt"\n\nfunc main() { fmt.Print("parent\\n") }\n');
	writeFileSync(join(directory, "tests/go.mod"), `module example.com/app/tests\n\ngo 1.26.0\ntoolchain go${version}\n`);
	writeFileSync(join(directory, "tests/cmd/nested/main.go"), 'package main\n\nimport "example.com/app/tests/missing"\n\nfunc main() { _ = missing.Value }\n');
	const context = { ...options, cwd: directory };
	await run(executable, ["init"], context);
	await run(executable, ["build", "cmd/app", "--console", "none"], context);
	assert.equal((await run(executable, ["run", "//cmd/app:bin", "--console", "none"], context)).stdout, "parent\n");
	await run(executable, ["build", "//...", "--console", "none"], context);
	const targets = (await run(executable, ["targets", "//...", "--console", "none"], context)).stdout;
	assert.ok(targets.includes("root//cmd/app:bin"), targets);
	assert.ok(!targets.includes("//tests"), targets);
}

/** Verify native Go `-race`, `-shuffle`, and `go vet` actions and cache behavior. */
async function testParity() {
	const directory = join(root, "test-parity");
	for (const pkg of ["clean", "racy", "order", "dep", "good", "bad", "badtest"]) {
		mkdirSync(join(directory, pkg), { recursive: true });
	}
	workspaces.push(directory);
	writeFileSync(join(directory, "go.mod"), `module example.com/parity\n\ngo 1.26.0\ntoolchain go${version}\n`);
	writeFileSync(join(directory, "clean/clean.go"), "package clean\n\nfunc Value() int { return 1 }\n");
	writeFileSync(join(directory, "clean/clean_test.go"), 'package clean\n\nimport "testing"\n\nfunc TestCleanOne(t *testing.T) { if Value() != 1 { t.Fail() } }\nfunc TestCleanTwo(t *testing.T) {}\n');
	writeFileSync(join(directory, "racy/racy.go"), "package racy\n\nfunc Stub() {}\n");
	writeFileSync(
		join(directory, "racy/racy_test.go"),
		'package racy\n\nimport (\n\t"sync"\n\t"testing"\n)\n\nfunc TestDataRace(t *testing.T) {\n\tx := 0\n\tvar wg sync.WaitGroup\n\twg.Add(2)\n\tgo func() { defer wg.Done(); x = 1 }()\n\tgo func() { defer wg.Done(); x = 2 }()\n\twg.Wait()\n\t_ = x\n}\n',
	);
	writeFileSync(join(directory, "order/order.go"), "package order\n\nfunc Stub() {}\n");
	writeFileSync(
		join(directory, "order/order_test.go"),
		'package order\n\nimport "testing"\n\nvar initialized bool\n\nfunc TestA(t *testing.T) { initialized = true }\nfunc TestB(t *testing.T) { if !initialized { t.Fatal("ran before TestA") } }\nfunc TestC(t *testing.T) { if !initialized { t.Fatal("ran before TestA") } }\nfunc TestD(t *testing.T) { if !initialized { t.Fatal("ran before TestA") } }\nfunc TestE(t *testing.T) { if !initialized { t.Fatal("ran before TestA") } }\n',
	);
	writeFileSync(join(directory, "dep/dep.go"), 'package dep\n\nimport "fmt"\n\nfunc Logf(format string, args ...any) { fmt.Printf(format, args...) }\n');
	writeFileSync(join(directory, "good/good.go"), 'package good\n\nimport "example.com/parity/dep"\n\nfunc Good() { dep.Logf("%d", 1) }\n');
	writeFileSync(join(directory, "bad/bad.go"), 'package bad\n\nimport "example.com/parity/dep"\n\nfunc Bad() { dep.Logf("%d", "wrong") }\n');
	writeFileSync(join(directory, "badtest/badtest.go"), "package badtest\n\nfunc OK() {}\n");
	writeFileSync(join(directory, "badtest/badtest_test.go"), 'package badtest\n\nimport (\n\t"fmt"\n\t"testing"\n)\n\nfunc TestBadPrintf(t *testing.T) { fmt.Printf("%d", "bad-in-test") }\n');
	const context = { ...options, cwd: directory };
	await run(executable, ["init"], context);
	await run(executable, ["go", "sync"], context);
	// Race detector catches an unsynchronized write and passes on clean tests.
	await run(executable, ["test", "//clean:test", "-c", "go.race=true", "--console", "simple"], context);
	await run(executable, ["test", "//racy:test", "--console", "simple"], context);
	await assert.rejects(
		run(executable, ["test", "//racy:test", "-c", "go.race=true", "--console", "simple"], context),
		(error: Error & { stdout?: string; stderr?: string }) => {
			assert.match(`${error.stdout ?? ""}\n${error.stderr ?? ""}`, /DATA RACE/);
			return true;
		},
	);
	await assert.rejects(run(executable, ["test", "//clean:test", "-c", "go.race=invalid"], context), /cannot coerce.*bool/);
	// Shuffle runs with `on` or an explicit seed, fails order-dependent tests, and rejects bad values.
	await run(executable, ["test", "//order:test", "-c", "go.shuffle=off", "--console", "simple"], context);
	const shuffledOn = await run(executable, ["test", "//clean:test", "-c", "go.shuffle=on", "--console", "simple", "--", "--test-arg", "-test.v"], context);
	assert.match(`${shuffledOn.stdout}\n${shuffledOn.stderr}`, /-test\.shuffle \d+/);
	const shuffledSeed = await run(executable, ["test", "//clean:test", "-c", "go.shuffle=42", "--console", "simple", "--", "--test-arg", "-test.v"], context);
	assert.match(`${shuffledSeed.stdout}\n${shuffledSeed.stderr}`, /-test\.shuffle 42/);
	await assert.rejects(run(executable, ["test", "//order:test", "-c", "go.shuffle=1", "--console", "simple"], context), /ran before TestA/);
	for (const badShuffle of ["invalid", "-1"]) {
		await assert.rejects(run(executable, ["test", "//clean:test", "-c", `go.shuffle=${badShuffle}`], context), /go\.shuffle must be off, on, or a non-negative integer seed/);
	}
	// `go vet` runs as a cached action, propagates cross-package printf facts, and vets tests.
	const vetCold = await run(executable, ["build", "//good:lib[vet]", "--console", "simple"], context);
	const vetColdTrace = /Build ID: ([a-f0-9-]+)/.exec(vetCold.stderr)?.[1];
	assert.ok(vetColdTrace, vetCold.stderr);
	const vetColdLog = await run(executable, ["log", "what-ran", "--trace-id", vetColdTrace, "--format", "json", "--filter-category", "go_vet", "--no-remote"], context);
	const vetColdActions: Action[] = vetColdLog.stdout.trim().split("\n").map((line) => JSON.parse(line));
	assert.ok(vetColdActions.some(({ reproducer }) => reproducer.executor === "Local"), vetColdLog.stdout);
	await clean(directory);
	const vetWarm = await run(executable, ["build", "//good/...", "-c", "go.vet=true", "--console", "simple"], context);
	const vetWarmTrace = /Build ID: ([a-f0-9-]+)/.exec(vetWarm.stderr)?.[1];
	assert.ok(vetWarmTrace, vetWarm.stderr);
	const vetWarmLog = await run(executable, ["log", "what-ran", "--trace-id", vetWarmTrace, "--format", "json", "--filter-category", "go_vet", "--no-remote"], context);
	const vetWarmActions: Action[] = vetWarmLog.stdout.trim().split("\n").map((line) => JSON.parse(line));
	assert.ok(vetWarmActions.length > 0 && vetWarmActions.every(({ reproducer }) => reproducer.executor === "Cache"), vetWarmLog.stdout);
	for (const args of [
		["build", "//bad:lib[vet]", "--console", "simple"],
		["build", "//bad/...", "-c", "go.vet=true", "--console", "simple"],
	]) {
		await assert.rejects(run(executable, args, context), /dep\.Logf format %d has arg "wrong" of wrong type string/);
	}
	for (const args of [
		["build", "//badtest:test[vet]", "--console", "simple"],
		["build", "//badtest/...", "-c", "go.vet=true", "--console", "simple"],
	]) {
		await assert.rejects(run(executable, args, context), /fmt\.Printf format %d has arg "bad-in-test" of wrong type string/);
	}
	writeFileSync(join(directory, "good/good.go"), 'package good\n\nimport "example.com/parity/dep"\n\nfunc Good() { dep.Logf("%d", "edited") }\n');
	await assert.rejects(run(executable, ["build", "//good:lib[vet]", "--console", "simple"], context), /dep\.Logf format %d has arg "edited" of wrong type string/);
	await assert.rejects(run(executable, ["build", "//good:lib", "-c", "go.vet=invalid"], context), /cannot coerce.*bool/);
}

type Action = { identity: string; reproducer: { executor: string } };
type BuildOptions = Readonly<{ internal?: boolean; target?: "amd64" | "arm64"; strip?: boolean }>;

/** Execute native outputs or inspect foreign ELF outputs, then read this build's actions. */
async function build(directory: string, phase: string, message = "original\n", { internal = true, target, strip = false }: BuildOptions = {}) {
	const flags = internal ? ["-c", "go.link_mode=internal"] : [];
	if (target !== undefined) flags.push("--target-platforms", `//platforms:linux_${target}`);
	if (strip) flags.push("-c", "go.strip=true");
	const context = { ...options, cwd: directory };
	const { stdout, stderr } = await run(executable, ["build", "//cmd/probe:bin", "//cmd/probe:test", ...flags, "--show-output=json", "--console", "simple"], context);
	const outputs: Record<string, string> = JSON.parse(stdout);
	const program = outputs["root//cmd/probe:bin"];
	const test = outputs["root//cmd/probe:test"];
	assert.ok(program && test, stdout);
	if (target === undefined) {
		assert.equal((await run(program, [])).stdout, message);
		assert.match((await run(test, ["-test.run=^TestMessage$", "-test.v"])).stdout, /--- PASS: TestMessage/);
	} else for (const output of [program, test]) {
		const inspected = JSON.parse((await run(join(root, "elf-probe"), ["linux", output])).stdout);
		assert.equal(inspected.machine, target === "arm64" ? 183 : 62);
	}
	const trace = /Build ID: ([a-f0-9-]+)/.exec(stderr)?.[1];
	assert.ok(trace, stderr);
	const log = await run(executable, ["log", "what-ran", "--trace-id", trace, "--format", "json", "--filter-category", "go_.*", "--no-remote"], context);
	const actions: Action[] = log.stdout.trim() === "" ? [] : log.stdout.trim().split("\n").map((line) => JSON.parse(line));
	const local = actions.filter(({ reproducer }) => reproducer.executor === "Local");
	const cached = actions.filter(({ reproducer }) => reproducer.executor === "Cache");
	assert.equal(actions.length, local.length + cached.length);
	const digest = createHash("sha256").update(readFileSync(program)).digest("hex");
	process.stdout.write(`${JSON.stringify({ phase, trace, local: local.length, cached: cached.length, digest })}\n`);
	return { digest, local, cached, actions, program };
}

/** Select tagged sources for each Linux target and reject a graph used for another target. */
async function crossTargets(program: string) {
	cpSync(program, join(root, "elf-probe"));
	const directory = join(root, "cross");
	mkdirSync(directory);
	workspaces.push(directory);
	for (const name of ["go.mod", "cmd", "platform"])
		cpSync(join(cwd, name), join(directory, name), { recursive: true });
	const context = { ...options, cwd: directory };
	await run(executable, ["init"], context);
	cpSync(join(fixtures, "platforms"), join(directory, "platforms"), { recursive: true });
	for (const target of ["amd64", "arm64"] as const) {
		await run(executable, ["go", "sync", "--target", `linux/${target}`], context);
		await run(executable, ["go", "sync", "--target", `linux/${target}`, "--check"], context);
		assert.equal(existsSync(join(directory, "platform/BUILD.bsmr")), false, "generated manifests live in state root");
		assert.equal(existsSync(join(directory, ".bsmr-go-manifests")), false, "manifest index lives in state root");
		const attrs = (await run(executable, ["query", "//platform:lib", "--output-attribute", "srcs"], context)).stdout;
		assert.ok(attrs.includes(`target_linux_${target}.go`), attrs);
		assert.ok(!attrs.includes("target_darwin"), attrs);
		const other = target === "amd64" ? "arm64" : "amd64";
		await assert.rejects(run(executable, ["go", "sync", "--target", `linux/${other}`, "--check"], context), /stale/);
		await assert.rejects(run(executable, ["build", "//cmd/probe:bin", "--target-platforms", `//platforms:linux_${other}`], context), /incompatible/);
		await build(directory, `target-linux-${target}`, "original\n", { target });
	}
}

/** Drop this workspace's outputs and daemon while retaining the independent shared cache. */
async function clean(directory: string) {
	await run(executable, ["clean"], { ...options, cwd: directory });
}

/** Exercise the actual bootstrap action twice without admitting system tools to cache. */
async function systemBootstrap(directory: string, name: string) {
	const context = { ...options, cwd: directory };
	for (const phase of ["cold", "repeated"]) {
		await clean(directory);
		const { stdout, stderr } = await run(executable, ["build", "prelude//go/tools:pkg_analyzer", "--show-output=json", "--console", "simple"], context);
		const output = Object.values(JSON.parse(stdout) as Record<string, string>)[0];
		assert.ok(output && readFileSync(output).length > 0);
		const trace = /Build ID: ([a-f0-9-]+)/.exec(stderr)?.[1];
		assert.ok(trace, stderr);
		const log = await run(executable, ["log", "what-ran", "--trace-id", trace, "--format", "json", "--filter-category", "go_bootstrap_binary", "--no-remote"], context);
		const actions: Action[] = log.stdout.trim().split("\n").map((line) => JSON.parse(line));
		assert.ok(actions.length > 0);
		assert.ok(actions.every(({ reproducer }) => reproducer.executor === "Local"), "system tools cannot enter the shared cache");
		process.stdout.write(`${JSON.stringify({ phase: `${name}-${phase}`, trace, local: actions.length, cached: 0 })}\n`);
	}
}

try {
	await run(executable, ["init"], options);
	const configPath = join(cwd, ".bsmr");
	const config = readFileSync(configPath, "utf8");
	assert.equal(config, "");
	await run(executable, ["go", "toolchain", "--version", version], options);
	await run(executable, ["kill"], options);
	await run(executable, ["go", "sync"], options);
	if (prelude !== undefined) {
		await run(executable, ["expand-external-cell", "prelude"], options);
		writeFileSync(configPath, readFileSync(configPath, "utf8") + "\n[external_cells]\nprelude = disabled\n");
		for (const directory of ["go", "go_bootstrap", "toolchains/go"]) {
			cpSync(join(prelude, directory), join(cwd, "prelude", directory), { recursive: true });
		}
	}
	const cold = await build(cwd, "cold");
	assert.ok(cold.local.length > 0);
	assert.equal(cold.cached.length, 0);
	assert.equal((await build(cwd, "warm")).actions.length, 0);
	await clean(cwd);
	const restored = await build(cwd, "restored");
	assert.equal(restored.local.length, 0, "deleted outputs must restore after a daemon restart");
	assert.ok(restored.cached.length > 0);
	assert.equal(restored.digest, cold.digest);
	await crossTargets(restored.program);
	const inspect = async (program: string) => JSON.parse((await run(join(root, "elf-probe"), [os, program])).stdout);
	const originalSize = readFileSync(restored.program).length;
	assert.ok((await inspect(restored.program)).dwarf_bytes > 0, "default links retain DWARF");
	const stripped = await build(cwd, "stripped", "original\n", { strip: true });
	assert.equal((await inspect(stripped.program)).dwarf_bytes, 0);
	assert.ok(readFileSync(stripped.program).length < originalSize);
	assert.notEqual(stripped.digest, cold.digest);
	await clean(cwd);
	const strippedRestored = await build(cwd, "stripped-restored", "original\n", { strip: true });
	assert.equal(strippedRestored.local.length, 0, "stripped outputs retain internal-link cache eligibility");
	assert.ok(strippedRestored.cached.length > 0);
	assert.equal(strippedRestored.digest, stripped.digest);
	await assert.rejects(run(executable, ["build", "//cmd/probe:bin", "-c", "go.strip=invalid"], options), /cannot coerce.*bool/);
	await clean(cwd);
	const second = join(root, "second");
	cpSync(cwd, second, { recursive: true, filter: (path) => basename(path) !== "bsmr-out" });
	workspaces.push(second);
	const fresh = await build(second, "fresh-root");
	assert.equal(fresh.local.length, 0, "source-root paths must not enter action identity");
	assert.equal(fresh.digest, cold.digest);
	// A first build in a new root syncs a nested module through a child invocation in that module,
	// which must join the daemon this build started with a daemon-wide setting, not replace it.
	const third = join(root, "third");
	cpSync(cwd, join(third, "svc"), { recursive: true, filter: (path) => basename(path) !== "bsmr-out" });
	for (const entry of [".bsmr", "prelude"].filter((entry) => existsSync(join(third, "svc", entry)))) {
		renameSync(join(third, "svc", entry), join(third, entry));
	}
	workspaces.push(third);
	await run(executable, ["build", "//svc/cmd/probe:bin", "-c", "bsmr.daemon_buster=go-sync", "--console", "none"], { ...options, cwd: third });
	writeFileSync(join(second, "furl-policy.yaml"), "readiness: healthy\n");
	await clean(second);
	assert.equal((await build(second, "policy-only")).local.length, 0);
	cpSync(join(fixtures, "compiled-prefix.go"), join(second, "cmd/probe/prefix.go"));
	await clean(second);
	const compiled = await build(second, "compiled-source", "compiled:original\n");
	assert.ok(compiled.local.some(({ identity }) => identity.includes("go_compile") && identity.includes("cmd/probe")));
	assert.notEqual(compiled.digest, cold.digest);
	const nextVersion = version === "1.26.1" ? "1.26.2" : "1.26.1";
	const module = join(second, "go.mod");
	writeFileSync(module, readFileSync(module, "utf8").replace(`toolchain go${version}`, `toolchain go${nextVersion}`));
	await run(executable, ["go", "toolchain"], { ...options, cwd: second });
	await run(executable, ["go", "sync"], { ...options, cwd: second });
	await clean(second);
	const sdk = await build(second, "sdk-input", "compiled:original\n");
	assert.ok(sdk.local.some(({ identity }) => identity.includes("go_bootstrap_binary")));
	await clean(second);
	// Without cgo the automatic link mode is internal, so these links reuse the internal links' entries.
	const automatic = await build(second, "automatic-link", "compiled:original\n", { internal: false });
	assert.equal(automatic.local.filter(({ identity }) => identity.includes("(go_link ")).length, 0);
	assert.equal(automatic.cached.filter(({ identity }) => identity.includes("(go_link ")).length, 2);
	// The system phases run the locked SDK from outside the source tree, which never holds a copy.
	const archive = await run(executable, ["build", "toolchains//:go_sdk_archive", "--show-output=json", "--console", "none"], { ...options, cwd: second });
	const sdkRoot = join(root, "sdk");
	cpSync(Object.values(JSON.parse(archive.stdout) as Record<string, string>)[0] ?? "", sdkRoot, { recursive: true, verbatimSymlinks: true });
	assert.equal(existsSync(join(second, ".bsmr-go-sdk")), false);
	assert.equal(existsSync(join(second, ".bsmr-go-toolchain.json")), false);
	const record = join(homedir(), ".bsmr/bootstrap/go", `go${nextVersion}.json`);
	const host = (JSON.parse(readFileSync(record, "utf8")) as { archives: { os: string; arch: string; filename: string; sha256: string }[] }).archives.find((entry) => entry.os === os && entry.arch === arch);
	assert.ok(host);
	// Without an exact pin, the root build file alone declares the toolchains the system phases select.
	writeFileSync(join(second, ".bsmr"), readFileSync(join(second, ".bsmr"), "utf8") + "\n[cell_aliases]\n  toolchains = root\n");
	writeFileSync(module, readFileSync(module, "utf8").replace(`go 1.26.0\ntoolchain go${nextVersion}\n`, "go 1.26\n"));
	cpSync(join(fixtures, "system-go/BUILD.bsmr"), join(second, "BUILD.bsmr"));
	env["PATH"] = `${join(sdkRoot, "bin")}${delimiter}${process.env["PATH"]}`;
	await systemBootstrap(second, "system-go");
	writeFileSync(join(second, "BUILD.bsmr"), readFileSync(join(fixtures, "system-python/BUILD.bsmr.in"), "utf8")
		.replaceAll("@OS@", os).replaceAll("@ARCH@", arch).replaceAll("@FILENAME@", host.filename).replaceAll("@SHA256@", host.sha256));
	await systemBootstrap(second, "system-python");
	// A module whose only packages come from `tool` directives must still sync its tool binaries.
	const tools = join(cwd, "tools");
	cpSync(resolve(import.meta.dirname, "fixtures/go-tools"), tools, { recursive: true });
	writeFileSync(join(tools, "go.mod"), readFileSync(join(tools, "go.mod"), "utf8") + `\ntoolchain go${version}\n`);
	await run(executable, ["go", "sync"], { ...options, cwd: tools });
	// The tool prints its debug.BuildInfo, which must match `go build -trimpath` for the same
	// vendored graph, less VCS stamps and DefaultGODEBUG that Bessemer does not record. The
	// generated toolchain builds with GOEXPERIMENT=none, which suffixes the runtime version.
	const buildInfo = (greeting: string) => `path\texample.com/greeter/cmd/greet
mod\texample.com/greeter\tv1.0.0\t
dep\texample.com/greeting\t${greeting}\t
build\t-buildmode=exe
build\t-compiler=gc
build\t-trimpath=true
build\tCGO_ENABLED=0
build\tGOARCH=${arch}
build\tGOEXPERIMENT=none
build\tGOOS=${os}
build\t${arch === "arm64" ? "GOARM64=v8.0" : "GOAMD64=v1"}
`;
	const greet = async (greeting: string) => {
		const { stdout } = await run(executable, ["run", "//tools/vendor/example.com/greeter/cmd/greet:bin", "--console", "none"], options);
		const [subject, runtime, ...info] = stdout.split("\n");
		assert.equal(subject, "greeter");
		assert.match(runtime ?? "", new RegExp(`^go\tgo${version.replaceAll(".", "\\.")}(?!\\d)`));
		assert.equal(info.join("\n"), buildInfo(greeting));
	};
	await greet("v0.3.0");
	// A dependency version lives only in the module graph, so bumping it must relink the tool.
	for (const file of ["go.mod", "vendor/modules.txt"]) {
		writeFileSync(join(tools, file), readFileSync(join(tools, file), "utf8").replace("greeting v0.3.0", "greeting v0.3.1"));
	}
	await run(executable, ["go", "sync"], { ...options, cwd: tools });
	await greet("v0.3.1");
	// Removing the last tool directive empties the graph, so sync must retire the tool's manifest.
	const toolModule = join(tools, "go.mod");
	writeFileSync(toolModule, readFileSync(toolModule, "utf8").replace("tool example.com/greeter/cmd/greet\n", ""));
	await assert.rejects(run(executable, ["go", "sync", "--check"], { ...options, cwd: tools }), /cmd\/greet\/BUILD\.bsmr/);
	const retired = await run(executable, ["go", "sync"], { ...options, cwd: tools });
	assert.match(retired.stdout, /0 packages, 0 manifests written, 2 removed/);
	await run(executable, ["go", "sync", "--check"], { ...options, cwd: tools });
	assert.ok(!existsSync(join(tools, "vendor/example.com/greeter/cmd/greet/BUILD.bsmr")));
	await monorepo();
	await monorepoMissingRustToolchain();
	await nestedModuleBoundary();
	await testParity();
	process.stdout.write(`ok: Go ${version} embeds, target selection, stripping, restoration, source roots, policy isolation, source/SDK invalidation, system-tool exclusion, tool directives, build info, tool retirement, Go beside Cargo and pnpm roots, Go beside uninstalled Rust toolchain, nested module boundaries, race, shuffle, vet\n`);
} finally {
	await Promise.all(workspaces.map((directory) => run(executable, ["kill"], { ...options, cwd: directory })));
	rmSync(root, { recursive: true });
}
