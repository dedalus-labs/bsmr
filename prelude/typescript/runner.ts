//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Executes pinned TypeScript tools and tests in a source overlay over a frozen pnpm install.

import { spawnSync } from "node:child_process";
import { mkdir, mkdtemp, readdir, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { delimiter, dirname, join, resolve } from "node:path";

import { isWithin, overlayWorkspace, prepareWorkspace, requireRelativePath } from "../toolchains/pnpm/workspace.ts";

const actionArguments = new Set(["--config", "--install", "--mode", "--output", "--package-root", "--source"]);
const testArguments = new Set(["--install", "--mode", "--package-root", "--source"]);

type SourceOptions = Readonly<{
	install: string;
	packageRoot: string;
	source: string;
}>;
type TestOptions = SourceOptions & Readonly<{ mode: "test"; vitest: readonly string[] }>;
type RunnerOptions =
	| TestOptions
	| (SourceOptions & Readonly<{ config: string; mode: "library" | "typecheck"; output: string }>);

/** Return one required value from the validated command-line map. */
function requiredArgument(values: ReadonlyMap<string, string>, name: string): string {
	const value = values.get(name);
	if (value === undefined) throw new Error(`missing required argument '${name}'`);
	return value;
}

/**
 * Parse the runner's closed command-line schema.
 *
 * Words after the first `--` belong to vitest, so test-mode commands end with
 * `--` and the test executor's forwarded arguments land after it.
 *
 * @param arguments_ - Command-line words after the entrypoint.
 * @returns Validated runner options.
 */
function parseArguments(arguments_: readonly string[]): RunnerOptions {
	const separator = arguments_.indexOf("--");
	const named = separator === -1 ? arguments_ : arguments_.slice(0, separator);
	const values = new Map<string, string>();
	for (let index = 0; index < named.length; index += 2) {
		const name = named[index];
		const value = named[index + 1];
		if (name === undefined || !actionArguments.has(name)) throw new Error(`unknown argument '${name ?? ""}'`);
		if (value === undefined || value === "") throw new Error(`argument '${name}' requires a value`);
		if (values.has(name)) throw new Error(`argument '${name}' was provided more than once`);
		values.set(name, value);
	}
	const mode = requiredArgument(values, "--mode");
	if (mode !== "library" && mode !== "test" && mode !== "typecheck") throw new Error(`unsupported TypeScript action mode '${mode}'`);
	const packageRoot = requiredArgument(values, "--package-root");
	const sources = {
		install: resolve(requiredArgument(values, "--install")),
		packageRoot: packageRoot === "." ? "" : requireRelativePath("package root", packageRoot),
		source: resolve(requiredArgument(values, "--source")),
	};
	if (mode === "test") {
		for (const name of values.keys()) {
			if (!testArguments.has(name)) throw new Error(`argument '${name}' is not valid in test mode`);
		}
		return { ...sources, mode, vitest: separator === -1 ? [] : arguments_.slice(separator + 1) };
	}
	if (separator !== -1) throw new Error("forwarded arguments are only valid in test mode");
	return {
		...sources,
		config: requireRelativePath("config", requiredArgument(values, "--config")),
		mode,
		output: resolve(requiredArgument(values, "--output")),
	};
}

/**
 * Resolve the package-local executable declared by a locked npm package.
 *
 * @param packageDirectory - Scratch package directory.
 * @param tool - Direct tool dependency name.
 * @param command - Expected package bin key.
 * @returns The validated JavaScript entrypoint.
 */
async function resolveTool(packageDirectory: string, tool: string, command: string): Promise<string> {
	const manifestPath = join(packageDirectory, "node_modules", ...tool.split("/"), "package.json");
	let manifest: unknown;
	try {
		manifest = JSON.parse(await readFile(manifestPath, "utf8"));
	} catch (error) {
		throw new Error(`package-local tool '${tool}' is unavailable: ${error instanceof Error ? error.message : String(error)}`);
	}
	if (manifest === null || typeof manifest !== "object" || Array.isArray(manifest)) {
		throw new Error(`package-local tool '${tool}' has an invalid package manifest`);
	}
	const binValue = (manifest as Record<string, unknown>)["bin"];
	const executable = typeof binValue === "string"
		? binValue
		: binValue !== null && typeof binValue === "object" && !Array.isArray(binValue)
			? (binValue as Record<string, unknown>)[command]
			: undefined;
	if (typeof executable !== "string") throw new Error(`package-local tool '${tool}' does not declare bin '${command}'`);
	const packageRoot = await realpath(join(packageDirectory, "node_modules", ...tool.split("/")));
	const executablePath = resolve(packageRoot, executable);
	if (!isWithin(packageRoot, executablePath)) throw new Error(`package-local tool '${tool}' declares escaping bin '${executable}'`);
	return executablePath;
}

/**
 * Run a pinned Node tool and preserve its diagnostics.
 *
 * @param executable - Absolute JavaScript entrypoint.
 * @param arguments_ - Tool arguments.
 * @param cwd - Scratch package directory.
 */
function runTool(
	executable: string,
	arguments_: readonly string[],
	cwd: string,
	extraEnv: Readonly<Record<string, string>> = {},
): void {
	const path = [dirname(process.execPath), join(cwd, "node_modules", ".bin"), "/usr/bin", "/bin"].join(delimiter);
	const result = spawnSync(process.execPath, [executable, ...arguments_], {
		cwd,
		env: {
			CI: "1",
			FORCE_COLOR: "0",
			LANG: "C",
			LC_ALL: "C",
			NO_COLOR: "1",
			PATH: path,
			SOURCE_DATE_EPOCH: "0",
			TZ: "UTC",
			...extraEnv,
		},
		stdio: "inherit",
	});
	if (result.error !== undefined) throw result.error;
	if (result.status !== 0) throw new Error(`TypeScript tool exited with status ${result.status ?? "unknown"}`);
}

/**
 * Run the package-local vitest suite in a disposable overlay.
 *
 * @param options - Validated test-mode options.
 * @throws When vitest reports a failure, including a suite with no test files.
 */
async function runTests(options: TestOptions): Promise<void> {
	const scratch = await mkdtemp(join(tmpdir(), "bsmr-vitest-"));
	const workspace = join(scratch, "workspace");
	const home = join(scratch, "home");
	try {
		await mkdir(home);
		await overlayWorkspace(options.install, options.source, workspace);
		const packageDirectory = join(workspace, options.packageRoot);
		runTool(await resolveTool(packageDirectory, "vitest", "vitest"), ["run", ...options.vitest], packageDirectory, {
			HOME: home,
		});
	} finally {
		await rm(scratch, { force: true, recursive: true });
	}
}

/**
 * Execute one hermetic TypeScript action or test run.
 *
 * @param arguments_ - Command-line words after the entrypoint.
 */
async function main(arguments_: readonly string[]): Promise<void> {
	const options = parseArguments(arguments_);
	if (options.mode === "test") {
		await runTests(options);
		return;
	}
	const workspace = await prepareWorkspace(options.install, options.source, options.output);
	const packageDirectory = join(workspace, options.packageRoot);
	if (options.mode === "typecheck") {
		const tool = await resolveTool(packageDirectory, "typescript", "tsc");
		runTool(tool, ["--project", options.config, "--noEmit", "--pretty", "false"], packageDirectory);
		await writeFile(options.output, "ok\n", { flag: "wx" });
		return;
	}
	const tool = await resolveTool(packageDirectory, "tsdown", "tsdown");
	runTool(tool, ["--config", options.config, "--out-dir", options.output], packageDirectory);
	const files = await readdir(options.output);
	if (files.length === 0) throw new Error(`tsdown produced empty output '${options.output}'`);
}

main(process.argv.slice(2)).catch((error) => {
	console.error(error instanceof Error ? error.message : error);
	process.exitCode = 1;
});
