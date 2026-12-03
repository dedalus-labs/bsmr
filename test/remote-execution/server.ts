//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Runs a background server process and waits on its own log output.

import { spawn, type ChildProcess } from "node:child_process";

/**
 * Spawn a background server process with combined log capture and pattern waiting.
 *
 * @param file - Executable path.
 * @param args - Command-line arguments.
 * @param label - Server label for failure messages.
 * @returns Process handle, captured logs accessor, and output waiter.
 */
export function spawnServer(file: string, args: readonly string[], label: string): Readonly<{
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
