//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Exercises the end-to-end BSMR golden path across all supported ecosystems and CLI commands.

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { createHash } from "node:crypto";
import {
	cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync,
} from "node:fs";
import { homedir, tmpdir } from "node:os";
import { isAbsolute, join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { promisify } from "node:util";

const execFileAsync = promisify(execFile);
const repoRoot = resolve(import.meta.dirname, "../..");
const rawBinary = process.argv[2];
assert.ok(rawBinary, "usage: node test/golden/run.ts <path-to-bsmr>");
const binary = resolve(rawBinary);
assert.ok(existsSync(binary), `bsmr binary not found: ${binary}`);

const workRoot = realpathSync(mkdtempSync(join(tmpdir(), "bsmr-golden-")));
const isolatedHome = join(workRoot, "home");
const actionCacheDir = join(workRoot, "cache/action");
const httpCacheDir = join(workRoot, "cache/http");
const xdgCacheDir = join(workRoot, "cache/xdg");
for (const dir of [isolatedHome, actionCacheDir, httpCacheDir, xdgCacheDir]) {
	mkdirSync(dir, { recursive: true });
}

const baseEnv: NodeJS.ProcessEnv = {
	...process.env,
	HOME: isolatedHome,
	RUSTUP_HOME: process.env["RUSTUP_HOME"] ?? join(homedir(), ".rustup"),
	CARGO_HOME: process.env["CARGO_HOME"] ?? join(homedir(), ".cargo"),
	BSMR_LOCAL_CACHE_DIR: process.env["BSMR_LOCAL_CACHE_DIR"] ?? actionCacheDir,
	BSMR_HTTP_CACHE_DIR: process.env["BSMR_HTTP_CACHE_DIR"] ?? httpCacheDir,
	XDG_CACHE_HOME: process.env["XDG_CACHE_HOME"] ?? xdgCacheDir,
};
delete baseEnv["BSMR_ISOLATION_DIR"];
delete baseEnv["RUSTFLAGS"];
delete baseEnv["CARGO_ENCODED_RUSTFLAGS"];

type CommandResult = Readonly<{ stdout: string; stderr: string }>;
type StepOutcome = Readonly<{ name: string; ok: boolean; seconds: number; note?: string; error?: string }>;

/**
 * Run a command without a shell and include stdout and stderr on failure.
 *
 * @param file - Executable path or name.
 * @param args - Argument vector.
 * @param cwd - Working directory.
 * @param env - Environment map.
 * @param timeoutMs - Process timeout in milliseconds.
 * @returns Captured stdout and stderr.
 */
async function run(
	file: string,
	args: readonly string[],
	cwd: string,
	env: NodeJS.ProcessEnv = baseEnv,
	timeoutMs = 300_000,
): Promise<CommandResult> {
	try {
		return await execFileAsync(file, args, { cwd, env, timeout: timeoutMs, maxBuffer: 32 * 1024 * 1024 });
	} catch (error) {
		const failure = error as { stdout?: string; stderr?: string; message?: string };
		const detail = [failure.message, failure.stderr, failure.stdout].filter(Boolean).join("\n").trim();
		throw new Error(`command failed: ${file} ${args.join(" ")}\n${detail}`);
	}
}

/**
 * Run the candidate bsmr binary in a project directory.
 *
 * @param cwd - Project root.
 * @param args - Subcommand and flags.
 * @returns Captured stdout and stderr.
 */
async function bsmr(cwd: string, ...args: readonly string[]): Promise<CommandResult> {
	return run(binary, args, cwd);
}

/**
 * Write a map of relative paths inside a directory, creating parent directories.
 *
 * @param root - Target directory.
 * @param files - Relative path to UTF-8 text map.
 */
function writeFiles(root: string, files: Readonly<Record<string, string>>): void {
	for (const [relativePath, content] of Object.entries(files)) {
		const fullPath = join(root, relativePath);
		mkdirSync(resolve(fullPath, ".."), { recursive: true });
		writeFileSync(fullPath, content);
	}
}

/**
 * Create a fresh directory initialized with `bsmr init`.
 *
 * @param name - Subdirectory name under the temporary golden workspace.
 * @returns Absolute path to the initialized project directory.
 */
async function initProject(name: string): Promise<string> {
	const dir = join(workRoot, name);
	mkdirSync(dir, { recursive: true });
	await bsmr(dir, "init");
	assert.ok(existsSync(join(dir, ".bsmr")), `${name}: bsmr init must create .bsmr`);
	return dir;
}

/**
 * Stop the daemon for a project directory without masking prior test errors.
 *
 * @param cwd - Project root whose daemon should be stopped.
 */
async function killQuietly(cwd: string): Promise<void> {
	await execFileAsync(binary, ["kill"], { cwd, env: baseEnv, timeout: 60_000 }).catch(() => undefined);
}

/**
 * Build one target with plain, simple, and json `--show-output` formats and assert real paths.
 *
 * @param cwd - Project root.
 * @param target - Target selector passed to `bsmr build`.
 * @param extraArgs - Additional build flags such as `-c` options.
 * @returns Real on-disk output path reported for the built target.
 */
async function verifyShowOutput(
	cwd: string,
	target: string,
	extraArgs: readonly string[] = [],
): Promise<string> {
	const plain = (await bsmr(cwd, "build", target, ...extraArgs, "--show-output=plain", "--console=simple")).stdout.trim();
	const plainLines = plain.split(/\r?\n/).filter(Boolean);
	assert.equal(plainLines.length, 1, `expected one plain output line, got:\n${plain}`);
	const parts = plainLines[0]!.trim().split(/\s+/);
	assert.equal(parts.length, 2, `expected '<target> <path>', got: ${plainLines[0]}`);
	const [plainTarget, plainPath] = parts as [string, string];

	const simple = (await bsmr(cwd, "build", target, ...extraArgs, "--show-output=simple", "--console=simple")).stdout.trim();
	const simpleLines = simple.split(/\r?\n/).filter(Boolean);
	assert.equal(simpleLines.length, 1, `expected one simple output line, got:\n${simple}`);
	const simplePath = simpleLines[0]!;

	const jsonOut = (await bsmr(cwd, "build", target, ...extraArgs, "--show-output=json", "--console=simple")).stdout.trim();
	const entries = Object.entries(JSON.parse(jsonOut) as Record<string, string>);
	assert.equal(entries.length, 1, `expected one json output entry, got: ${jsonOut}`);
	const [jsonTarget, jsonPath] = entries[0]!;

	assert.equal(plainTarget, jsonTarget);
	assert.equal(plainPath, simplePath);
	assert.equal(simplePath, jsonPath);
	assert.ok(isAbsolute(jsonPath), `expected absolute real path, got: ${jsonPath}`);
	assert.ok(!jsonPath.includes("/bsmr-out/"), `output must not report legacy bsmr-out path: ${jsonPath}`);
	assert.ok(existsSync(jsonPath), `reported output path does not exist: ${jsonPath}`);
	return jsonPath;
}

/**
 * Verify that `bsmr` created no legacy output or generated state files inside the project tree.
 *
 * @param cwd - Project root.
 * @param forbidden - Relative paths that must not exist.
 */
function assertCleanTree(cwd: string, forbidden: readonly string[]): void {
	for (const rel of ["bsmr-out", ...forbidden]) {
		assert.ok(!existsSync(join(cwd, rel)), `unexpected generated path in project tree: ${rel}`);
	}
}

/** Exercise a bare `bsmr init` project with an executable genrule. */
async function stepGenrule(): Promise<void> {
	const dir = await initProject("genrule");
	try {
		writeFiles(dir, {
			"BUILD.bsmr": `genrule(
    name = "hello",
    out = "hello.sh",
    executable = True,
    cmd = "printf '#!/bin/sh\\necho golden-genrule\\n' > $OUT && chmod +x $OUT",
)
`,
		});
		const output = await verifyShowOutput(dir, "//:hello");
		assert.equal((await run(output, [], dir)).stdout.trim(), "golden-genrule");
		assert.equal((await bsmr(dir, "run", "//:hello", "--console=none")).stdout.trim(), "golden-genrule");
		assert.match((await bsmr(dir, "targets", "//...")).stdout, /root\/\/:hello/);
		assert.match((await bsmr(dir, "query", "deps(//:hello)")).stdout, /root\/\/:hello/);
		await bsmr(dir, "clean");
		assert.ok(!existsSync(output), "bsmr clean must remove built genrule output");
		await verifyShowOutput(dir, "//:hello");
		assertCleanTree(dir, []);
	} finally {
		await killQuietly(dir);
	}
}

/** Exercise a fresh `bsmr init` Rust binary with build, run, test, targets, query, and clean. */
async function stepRust(): Promise<void> {
	const dir = await initProject("rust");
	try {
		writeFiles(dir, {
			"Cargo.toml": '[package]\nname = "golden-rust"\nversion = "0.1.0"\nedition = "2024"\n',
			"Cargo.lock": 'version = 4\n\n[[package]]\nname = "golden-rust"\nversion = "0.1.0"\n',
			"rust-toolchain.toml": '[toolchain]\nchannel = "1.98.0"\n',
			"src/main.rs": `fn greeting() -> &'static str { "golden-rust" }
fn main() { println!("{}", greeting()); }
#[test]
fn greeting_matches() { assert_eq!(greeting(), "golden-rust"); }
`,
		});
		const output = await verifyShowOutput(dir, ".");
		assert.equal((await run(output, [], dir)).stdout.trim(), "golden-rust");
		assert.equal((await bsmr(dir, "run", ".", "--console=none")).stdout.trim(), "golden-rust");
		await bsmr(dir, "test", ".", "--console=simple");
		assert.match((await bsmr(dir, "targets", "//...")).stdout, /root\/\/:golden-rust/);
		assert.match((await bsmr(dir, "query", "deps(//:golden-rust, 1)")).stdout, /root\/\/:golden-rust/);
		await bsmr(dir, "clean");
		assert.ok(!existsSync(output), "bsmr clean must remove built Rust binary");
		await verifyShowOutput(dir, ".");
		assertCleanTree(dir, ["BUILD.bsmr", ".bsmr-rust-manifests.json"]);
	} finally {
		await killQuietly(dir);
	}
}

/** Exercise a fresh `bsmr init` Go binary with toolchain, sync, build, run, test, query, and clean. */
async function stepGo(): Promise<void> {
	const dir = await initProject("go");
	try {
		writeFiles(dir, {
			"go.mod": "module example.com/golden\n\ngo 1.26.0\ntoolchain go1.26.1\n",
			"cmd/hello/main.go": `package main
import "fmt"
func message() string { return "golden-go" }
func main() { fmt.Println(message()) }
`,
			"cmd/hello/main_test.go": `package main
import "testing"
func TestMessage(t *testing.T) { if message() != "golden-go" { t.Fatal("mismatch") } }
`,
		});
		assert.match((await bsmr(dir, "go", "toolchain")).stdout, /Go SDK pinned: 1\.26\.1/);
		assert.match((await bsmr(dir, "go", "toolchain", "--check")).stdout, /Go SDK verified: 1\.26\.1/);
		await bsmr(dir, "go", "sync");
		await bsmr(dir, "go", "sync", "--check");
		const flags = ["-c", "go.link_mode=internal"];
		const output = await verifyShowOutput(dir, "//cmd/hello:bin", flags);
		assert.equal((await run(output, [], dir)).stdout.trim(), "golden-go");
		assert.equal((await bsmr(dir, "run", "//cmd/hello:bin", ...flags, "--console=none")).stdout.trim(), "golden-go");
		await bsmr(dir, "test", "//cmd/hello:test", ...flags, "--console=simple");
		assert.match((await bsmr(dir, "targets", "//cmd/hello/...")).stdout, /root\/\/cmd\/hello:bin/);
		assert.match(
			(await bsmr(dir, "query", "//cmd/hello:bin", "--output-attribute", "bsmr.type")).stdout,
			/go_binary/,
		);
		await bsmr(dir, "clean");
		assert.ok(!existsSync(output), "bsmr clean must remove built Go binary");
		await verifyShowOutput(dir, "//cmd/hello:bin", flags);
		assertCleanTree(dir, [
			"BUILD.bsmr", "cmd/hello/BUILD.bsmr", ".bsmr-go-manifests", ".bsmr-go-sdk", ".bsmr-go-tools",
			".bsmr-go-toolchain.json",
		]);
	} finally {
		await killQuietly(dir);
	}
}

/** Exercise a fresh `bsmr init` Python package with build, run, test, targets, query, and clean. */
async function stepPython(): Promise<void> {
	const dir = await initProject("python");
	try {
		const buildLock = readFileSync(join(repoRoot, "benchmarks/python-build-systems/fixture/pylock.build.toml"), "utf8");
		const runtimeLock = `lock-version = "1.0"
created-by = "uv"
requires-python = ">=3.14"

[[packages]]
name = "golden-py"
[packages.directory]
path = "."
`;
		writeFiles(dir, {
			"pyproject.toml": `[project]
name = "golden-py"
version = "0.1.0"
requires-python = ">=3.14"

[project.scripts]
golden-py-cli = "golden_py.cli:main"

[build-system]
requires = ["setuptools>=84.0.0"]
build-backend = "setuptools.build_meta"

[tool.setuptools]
packages = ["golden_py"]

[tool.bsmr.python]
test-command = ["-m", "unittest", "discover", "-s", "tests"]
`,
			"pylock.toml": runtimeLock,
			"pylock.build.toml": buildLock,
			"pylock.test.toml": runtimeLock,
			"golden_py/__init__.py": 'MESSAGE = "golden-python"\n',
			"golden_py/cli.py": "from golden_py import MESSAGE\n\ndef main() -> None:\n    print(MESSAGE)\n",
			"tests/test_golden.py": `import unittest
from golden_py import MESSAGE

class GoldenTest(unittest.TestCase):
    def test_message(self) -> None: self.assertEqual(MESSAGE, "golden-python")
`,
		});
		const built = await verifyShowOutput(dir, "//:golden-py");
		assert.ok(existsSync(built), `expected built Python output, got: ${built}`);
		assert.equal((await bsmr(dir, "run", ":golden-py-cli", "--console=none")).stdout.trim(), "golden-python");
		await bsmr(dir, "test", ":test", "--console=simple");
		assert.match((await bsmr(dir, "targets", "//...")).stdout, /root\/\/:golden-py/);
		assert.match((await bsmr(dir, "query", "deps(//:golden-py, 1)")).stdout, /root\/\/:golden-py/);
		await bsmr(dir, "clean");
		assert.ok(!existsSync(built), "bsmr clean must remove built Python output");
		assertCleanTree(dir, ["BUILD.bsmr"]);
	} finally {
		await killQuietly(dir);
	}
}

/** Exercise a fresh `bsmr init` TypeScript package with build, execution, targets, query, and clean. */
async function stepTypeScript(): Promise<void> {
	const dir = join(workRoot, "typescript");
	cpSync(join(repoRoot, "test/fixtures/typescript-cache"), dir, { recursive: true });
	await bsmr(dir, "init");
	try {
		const outputDir = await verifyShowOutput(dir, "probe");
		const moduleUrl = JSON.stringify(pathToFileURL(join(outputDir, "index.mjs")).href);
		const executed = await run(
			process.execPath,
			["--input-type=module", "-e", `import { value } from ${moduleUrl}; console.log(value);`],
			dir,
		);
		assert.equal(executed.stdout.trim(), "original");
		assert.match((await bsmr(dir, "targets", "//probe/...")).stdout, /root\/\/probe:probe/);
		assert.match((await bsmr(dir, "query", "deps(//probe:probe, 1)")).stdout, /root\/\/probe:probe/);
		await bsmr(dir, "clean");
		assert.ok(!existsSync(join(outputDir, "index.mjs")), "bsmr clean must remove built TypeScript output");
		assertCleanTree(dir, ["BUILD.bsmr", "probe/BUILD.bsmr"]);
	} finally {
		await killQuietly(dir);
	}
}

/** Exercise `bsmr deps update` creating a fresh lockfile, followed by verify, explain, and receipt. */
async function stepDepsCreateLock(): Promise<void> {
	const dir = await initProject("deps");
	try {
		const shaA = "1".repeat(40);
		const digest1 = `sha256:${"1".repeat(64)}`;
		const kernelManifestPayload = JSON.stringify({
			schema: 1,
			name: "kernel",
			provides: { "example.kernel.uapi": 7 },
			requires: {},
		});
		const kernelManifest = `sha256:${createHash("sha256").update(kernelManifestPayload).digest("hex")}`;
		const catalog = `schema = 1

[[candidates]]
component = "kernel"
release = 1
repository = "https://example.com/kernel"
revision = "${shaA}"
tree = "${digest1}"
manifest = "${kernelManifest}"
[candidates.provides]
"example.kernel.uapi" = 7
`;
		const catalogDigest = `sha256:${createHash("sha256").update(catalog).digest("hex")}`;
		writeFiles(dir, {
			"bsmr.component.toml": `schema = 1
name = "app"

[provides]
"example.app.api" = 1

[requires]
"example.kernel.uapi" = { min = 7, max = 7 }
`,
			"catalog.toml": catalog,
			"artifacts.json": JSON.stringify([
				{ target: "api", digest: digest1, image: `registry.example.com/app@${digest1}` },
			]),
		});
		await bsmr(dir, "deps", "update", "--catalog", "catalog.toml", "--catalog-digest", catalogDigest, "--json");
		assert.ok(existsSync(join(dir, "bsmr.lock")), "deps update must create bsmr.lock when none exists");
		const verified = JSON.parse((await bsmr(dir, "deps", "verify", "--json")).stdout) as { dependency_lock_digest?: string };
		assert.ok(verified.dependency_lock_digest, "deps verify must report dependency_lock_digest");
		const explained = JSON.parse((await bsmr(dir, "deps", "explain", "--json")).stdout) as { valid?: boolean };
		assert.equal(explained.valid, true, "deps explain must report valid=true");
		await bsmr(
			dir, "deps", "receipt", "create", "--artifacts", "artifacts.json", "--source-commit", shaA,
			"--builder", "golden-ci", "--workflow", "golden", "--output", "receipt.json",
		);
		const receipt = JSON.parse((await bsmr(dir, "deps", "receipt", "verify", "receipt.json", "--json")).stdout) as {
			source_commit?: string;
		};
		assert.equal(receipt.source_commit, shaA);
	} finally {
		await killQuietly(dir);
	}
}

/** Run the existing DependencySet end-to-end qualification script. */
async function stepE2eDeps(): Promise<void> {
	await run("python3", [join(repoRoot, "test/deps/dependency_set.py"), binary], repoRoot);
}

/** Run the existing self-built dev version end-to-end verification script. */
async function stepE2eRustVersion(): Promise<void> {
	// Keep real HOME because repoRoot may live under $HOME and ancestor config walking only skips $HOME/.bsmr.
	const env: NodeJS.ProcessEnv = {
		...process.env,
		BSMR_LOCAL_CACHE_DIR: actionCacheDir,
		BSMR_HTTP_CACHE_DIR: httpCacheDir,
		BSMR_ISOLATION_DIR: "golden-version",
	};
	delete env["RUSTFLAGS"];
	delete env["CARGO_ENCODED_RUSTFLAGS"];
	try {
		await run("python3", [join(repoRoot, "test/rust/version.py"), binary], repoRoot, env, 600_000);
	} finally {
		await execFileAsync(binary, ["clean"], { cwd: repoRoot, env, timeout: 60_000 }).catch(() => undefined);
	}
}

/** Run the existing Go toolchain pinning end-to-end pytest suite. */
async function stepE2eGoPin(): Promise<void> {
	const env: NodeJS.ProcessEnv = { ...baseEnv, BSMR_BINARY: binary };
	await run(
		"pipx",
		["run", "--spec", "pytest==9.0.2", "pytest", "-q", "--basetemp", join(workRoot, "pytest-go-pin"), join(repoRoot, "test/go/pin.py")],
		repoRoot,
		env,
		300_000,
	);
}

/**
 * Run a bsmr command expected to exit non-zero and return its combined diagnostics.
 *
 * @param cwd - Project root.
 * @param args - Subcommand and flags.
 * @param env - Environment map.
 * @returns Combined stderr and stdout from the failed command.
 */
async function bsmrExpectFailure(
	cwd: string,
	args: readonly string[],
	env: NodeJS.ProcessEnv = baseEnv,
): Promise<string> {
	try {
		const res = await execFileAsync(binary, args, { cwd, env, timeout: 120_000, maxBuffer: 8 * 1024 * 1024 });
		throw new Error(`expected failure, got exit 0 for: bsmr ${args.join(" ")}\n${res.stdout}\n${res.stderr}`);
	} catch (error) {
		const failure = error as { code?: number | string; stdout?: string; stderr?: string; message?: string };
		if (failure.message?.startsWith("expected failure, got exit 0")) throw error;
		return [failure.stderr, failure.stdout].filter(Boolean).join("\n");
	}
}

/** Exercise the first-hour polyglot walkthrough end to end: init auto-pinning, builds, runs, rebuilds, and errors. */
async function stepWalkthrough(): Promise<void> {
	const rustc198 = (await run("rustup", ["which", "--toolchain", "1.98.0", "rustc"], repoRoot, process.env)).stdout.trim();
	const extraPath = [resolve(rustc198, ".."), join(homedir(), ".local/bin")].join(":");
	const walkEnv: NodeJS.ProcessEnv = { ...baseEnv, PATH: `${extraPath}:${baseEnv["PATH"] ?? ""}` };

	const missingDir = join(workRoot, "walkthrough-missing-tool");
	writeFiles(missingDir, {
		"rs/Cargo.toml": '[package]\nname="rs"\nversion="0.1.0"\nedition="2021"\n',
		"rs/src/main.rs": "fn main() {}\n",
	});
	const missingOut = await bsmrExpectFailure(missingDir, ["init"], { ...baseEnv, PATH: "/nonexistent" });
	assert.match(missingOut, /missing required toolchain `rustc`/);

	const dir = join(workRoot, "walkthrough");
	mkdirSync(dir, { recursive: true });
	await run("git", ["init", "-q"], dir, walkEnv);
	writeFiles(dir, {
		"BUILD.bsmr": 'genrule(name="greet", out="greet.txt", cmd="echo hi > $OUT")\n',
		"hello_rs/Cargo.toml": '[package]\nname="hello_rs"\nversion="0.1.0"\nedition="2021"\n',
		"hello_rs/src/main.rs": 'fn main(){println!("rust ok");}\n',
		"hello_go/go.mod": "module example.com/hello\n\ngo 1.26\n",
		"hello_go/main.go": 'package main\nimport "fmt"\nfunc main(){fmt.Println("go ok")}\n',
		"hello_py/pyproject.toml": '[project]\nname="hello-py"\nversion="0.1.0"\n',
		"hello_py/hello_py/__init__.py": 'print("py ok")\n',
	});

	try {
		const initOut = (await run(binary, ["init"], dir, walkEnv)).stdout;
		const pinFiles = [
			".bsmr", "rust-toolchain.toml", "hello_rs/Cargo.lock", "hello_go/go.mod",
			"hello_py/pyproject.toml", "pylock.toml", "pylock.build.toml",
		];
		for (const file of pinFiles) {
			assert.ok(initOut.includes(`wrote ${file}`), `bsmr init must report wrote ${file}:\n${initOut}`);
			assert.ok(existsSync(join(dir, file)), `bsmr init must create ${file}`);
		}
		const snapshot = Object.fromEntries(pinFiles.map((file) => [file, readFileSync(join(dir, file), "utf8")]));
		await run(binary, ["init"], dir, walkEnv);
		for (const file of pinFiles) {
			assert.equal(readFileSync(join(dir, file), "utf8"), snapshot[file], `second bsmr init modified ${file}`);
		}

		// Missing Cargo.lock must name the lockfile path and generating command, never a bare ENOENT.
		rmSync(join(dir, "hello_rs/Cargo.lock"));
		const missingLock = await bsmrExpectFailure(dir, ["build", "hello_rs"], walkEnv);
		assert.match(missingLock, /hello_rs\/Cargo\.lock/);
		assert.match(missingLock, /cargo generate-lockfile/);
		writeFileSync(join(dir, "hello_rs/Cargo.lock"), snapshot["hello_rs/Cargo.lock"]!);

		// Cold builds, warm rebuilds, and runs across genrule, Rust, Go, and Python.
		await run(binary, ["build", "//:greet"], dir, walkEnv);
		await run(binary, ["build", "//:greet"], dir, walkEnv);
		await run(binary, ["build", "hello_rs"], dir, walkEnv);
		await run(binary, ["build", "hello_rs"], dir, walkEnv);
		assert.equal((await run(binary, ["run", "hello_rs", "--console=none"], dir, walkEnv)).stdout.trim(), "rust ok");
		await run(binary, ["build", "hello_go"], dir, walkEnv);
		await run(binary, ["build", "hello_go"], dir, walkEnv);
		assert.equal((await run(binary, ["run", "//hello_go:bin", "--console=none"], dir, walkEnv)).stdout.trim(), "go ok");
		await run(binary, ["build", "hello_py"], dir, walkEnv);
		await run(binary, ["build", "hello_py"], dir, walkEnv);

		const jsonOut = (await run(binary, ["build", "hello_rs", "--show-output=json", "--console=simple"], dir, walkEnv)).stdout.trim();
		const outputs = JSON.parse(jsonOut) as Record<string, string>;
		const rsBin = outputs["root//hello_rs:hello_rs"];
		assert.ok(rsBin && isAbsolute(rsBin) && existsSync(rsBin) && !rsBin.includes("/bsmr-out/"), jsonOut);

		const targets = (await run(binary, ["targets", "//..."], dir, walkEnv)).stdout;
		for (const expected of ["root//:greet", "root//hello_rs:hello_rs", "root//hello_go:bin", "root//hello_py:hello-py"]) {
			assert.ok(targets.includes(expected), `targets //... missing ${expected}:\n${targets}`);
		}

		// Three deliberate user mistakes must fail closed with actionable diagnostics.
		assert.match(await bsmrExpectFailure(dir, ["build", "//:gret"], walkEnv), /greet/);
		assert.match(await bsmrExpectFailure(dir, ["build", "hello_rs", "--show-full-json-output"], walkEnv), /--show-output/);
		assert.match(await bsmrExpectFailure(dir, ["deps", "verify"], walkEnv), /bsmr\.lock/);

		assertCleanTree(dir, [
			"hello_rs/BUILD.bsmr", "hello_go/BUILD.bsmr", "hello_py/BUILD.bsmr",
			".bsmr-go-manifests", ".bsmr-go-sdk", ".bsmr-go-tools", "uv.lock", "hello_py/uv.lock",
		]);
	} finally {
		await killQuietly(dir);
	}
}

const steps: readonly Readonly<{ name: string; fn: () => Promise<void>; note?: string }>[] = [
	{ name: "first-hour walkthrough (bsmr init)", fn: stepWalkthrough },
	{ name: "genrule (bsmr init)", fn: stepGenrule },
	{ name: "rust (bsmr init)", fn: stepRust },
	{ name: "go (bsmr init)", fn: stepGo },
	{ name: "python (bsmr init)", fn: stepPython },
	{ name: "typescript (bsmr init)", fn: stepTypeScript },
	{ name: "deps create lock (bsmr init)", fn: stepDepsCreateLock },
	{ name: "e2e test/deps/dependency_set.py", fn: stepE2eDeps },
	{ name: "e2e test/rust/version.py", fn: stepE2eRustVersion },
	{ name: "e2e test/go/pin.py", fn: stepE2eGoPin },
];

/** Execute every golden-path step without skipping and exit non-zero if any step fails. */
async function main(): Promise<void> {
	const startedAll = performance.now();
	const outcomes: StepOutcome[] = [];
	try {
		for (const step of steps) {
			const started = performance.now();
			const tag = step.note ? ` [${step.note}]` : "";
			try {
				await step.fn();
				const seconds = Number(((performance.now() - started) / 1000).toFixed(2));
				outcomes.push({ name: step.name, ok: true, seconds, ...(step.note ? { note: step.note } : {}) });
				process.stdout.write(`PASS ${step.name} (${seconds}s)${tag}\n`);
			} catch (error) {
				const seconds = Number(((performance.now() - started) / 1000).toFixed(2));
				const message = error instanceof Error ? error.message : String(error);
				outcomes.push({ name: step.name, ok: false, seconds, ...(step.note ? { note: step.note } : {}), error: message });
				process.stderr.write(`FAIL ${step.name} (${seconds}s)${tag}\n${message}\n\n`);
			}
		}
	} finally {
		rmSync(workRoot, { recursive: true, force: true });
	}
	const totalSeconds = Number(((performance.now() - startedAll) / 1000).toFixed(2));
	const passed = outcomes.filter((outcome) => outcome.ok).length;
	process.stdout.write(`Golden path summary: ${passed}/${outcomes.length} passed in ${totalSeconds}s\n`);
	if (passed !== outcomes.length) process.exitCode = 1;
}

await main();
