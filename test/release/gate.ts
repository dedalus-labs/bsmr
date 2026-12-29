//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Gates a release candidate's self-build against the last published release.

import { execFile, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { once } from "node:events";
import { appendFileSync, createReadStream, existsSync, mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { promisify } from "node:util";

import { spawnServer } from "../remote-execution/server.ts";

const exec = promisify(execFile);

const releaseAsset = "bsmr-x86_64-unknown-linux-gnu.tar.xz";
const nativelinkPort = 50071;
const rounds = 3;
const buildTimeoutMs = 45 * 60_000;
/** Relative budgets from the release gate policy. No absolute floor widens them. */
const timeBudget = 1.15;
const bytesBudget = 1.1;
/** `ActionExecutionKind` values in `app/bsmr_data/data.proto` that ran a command instead of reusing a result. */
const executedKinds = new Set([1, 2, 8, 11]);
/** `ActionExecutionKind` values restored from the remote action cache, directly or through a dep file key. */
const remoteHitKinds = new Set([3, 9]);
const scenarios = ["cold", "hot", "remote-hit", "restart"] as const;

type Scenario = (typeof scenarios)[number];
type Metrics = Readonly<{ seconds: number; executed: number; remoteHits: number; remoteLookups: number; downloadBytes: number }>;
type Subject = Readonly<{ label: "release" | "candidate"; bsmr: string; source: string }>;
type Samples = Map<string, Metrics[]>;
type Snapshot = Readonly<Record<string, unknown>>;
/** The parts of a `bsmr log show` line the gate reads. */
type LogLine = Readonly<{
	Event?: { data?: {
		SpanEnd?: { data?: { ActionExecution?: { execution_kind: number } } };
		Instant?: { data?: { Snapshot?: Snapshot } };
	} };
	/** The command's result, which ends every complete log. */
	Result?: object;
}>;

/**
 * Run one command with a binary under test in its own isolation and local cache.
 *
 * @param subject - Binary and the source tree it builds.
 * @param cache - Local action cache directory.
 * @param args - Subcommand and arguments.
 * @throws When the command fails, with its standard error.
 */
async function bsmr(subject: Subject, cache: string, args: readonly string[]): Promise<void> {
	await exec(subject.bsmr, ["--isolation-dir", `gate-${subject.label}`, ...args], {
		cwd: subject.source,
		env: { ...process.env, BSMR_LOCAL_CACHE_DIR: cache },
		timeout: buildTimeoutMs,
		maxBuffer: 64 * 1024 * 1024,
	});
}

/**
 * Return how much a cumulative daemon counter grew between a command's first and last snapshots.
 *
 * @param label - Binary the command ran, for failure messages.
 * @param snapshots - The command's snapshots, oldest first.
 * @param name - Counter field in `Snapshot`.
 * @returns The growth, which is zero only when the log records it.
 * @throws When the log cannot prove the growth: too few snapshots, or a counter that is missing, invalid or falling.
 */
function growth(label: string, snapshots: readonly Snapshot[], name: string): number {
	if (snapshots.length < 2) throw new Error(`${label}: the event log has ${snapshots.length} snapshots, but ${name} needs two`);
	const values = snapshots.map((snapshot) => snapshot[name] as number);
	for (const [index, value] of values.entries()) {
		if (!Number.isSafeInteger(value) || value < (values[index - 1] ?? 0)) {
			throw new Error(`${label}: the event log has an invalid ${name} sequence: ${values.map(String).join(", ")}`);
		}
	}
	return values.at(-1)! - values[0]!;
}

/**
 * Collect executed actions, remote cache hits and remote traffic from the last command's event log.
 *
 * @param subject - Binary whose last command is read.
 * @param cache - Local action cache directory the command used.
 * @returns Actions executed or restored remotely, remote action cache lookups and remote bytes downloaded.
 * @throws When the log is incomplete or a counter cannot be trusted.
 */
async function eventCounts(subject: Subject, cache: string): Promise<Omit<Metrics, "seconds">> {
	const child = spawn(subject.bsmr, ["--isolation-dir", `gate-${subject.label}`, "log", "show"], {
		cwd: subject.source,
		env: { ...process.env, BSMR_LOCAL_CACHE_DIR: cache },
		stdio: ["ignore", "pipe", "inherit"],
	});
	const exited = new Promise<number | null>((done) => child.once("exit", done));
	let [executed, remoteHits] = [0, 0];
	const snapshots: Snapshot[] = [];
	let complete = false;
	for await (const line of createInterface({ input: child.stdout })) {
		if (!line.startsWith("{")) continue;
		const entry = JSON.parse(line) as LogLine;
		complete ||= entry.Result !== undefined;
		const data = entry.Event?.data;
		const kind = data?.SpanEnd?.data?.ActionExecution?.execution_kind;
		if (kind !== undefined && executedKinds.has(kind)) executed += 1;
		if (kind !== undefined && remoteHitKinds.has(kind)) remoteHits += 1;
		const snapshot = data?.Instant?.data?.Snapshot;
		if (snapshot !== undefined) snapshots.push(snapshot);
	}
	const code = await exited;
	if (code !== 0) throw new Error(`${subject.label}: bsmr log show exited with ${String(code)}`);
	// `log show` reads a truncated log without an error, which would hide the last counters.
	if (!complete) throw new Error(`${subject.label}: the event log ends before the command's result`);
	return {
		executed,
		remoteHits,
		remoteLookups: growth(subject.label, snapshots, "re_action_cache_started"),
		downloadBytes: growth(subject.label, snapshots, "re_download_bytes"),
	};
}

/**
 * Time one build and read its event log.
 *
 * @param subject - Binary and source tree.
 * @param cache - Local action cache directory.
 * @param args - Build arguments.
 * @returns The scenario's metrics.
 */
async function measure(subject: Subject, cache: string, args: readonly string[]): Promise<Metrics> {
	const start = performance.now();
	await bsmr(subject, cache, args);
	const seconds = (performance.now() - start) / 1000;
	return { seconds, ...(await eventCounts(subject, cache)) };
}

/**
 * Write a cache-only NativeLink config whose CAS rejects blobs that do not match their digest.
 *
 * @param data - Server state directory.
 * @returns Path to the written config.
 */
function nativelinkConfig(data: string): string {
	const filesystem = (name: string, maxBytes: number) => ({
		filesystem: { content_path: join(data, name, "content"), temp_path: join(data, name, "tmp"), eviction_policy: { max_bytes: maxBytes } },
	});
	// Sized above a full self-build so no entry is evicted between scenarios.
	const config = {
		stores: [
			{ name: "AC", ...filesystem("ac", 4_000_000_000) },
			{ name: "CAS_FILES", ...filesystem("cas", 64_000_000_000) },
			{ name: "CAS", verify: { backend: { ref_store: { name: "CAS_FILES" } }, verify_size: true, verify_hash: true } },
		],
		servers: [{
			name: "public",
			listener: { http: { socket_address: `127.0.0.1:${nativelinkPort}` } },
			services: {
				cas: [{ instance_name: "main", cas_store: "CAS" }],
				ac: [{ instance_name: "main", ac_store: "AC" }],
				capabilities: [{ instance_name: "main" }],
				bytestream: [{ instance_name: "main", cas_store: "CAS" }],
			},
		}],
	};
	for (const dir of ["ac/content", "ac/tmp", "cas/content", "cas/tmp"]) mkdirSync(join(data, dir), { recursive: true });
	const path = join(data, "nativelink.json");
	writeFileSync(path, JSON.stringify(config));
	return path;
}

/**
 * Run every scenario once for one binary against an empty remote cache.
 *
 * @param subject - Binary and source tree.
 * @param nativelink - Verified NativeLink binary.
 * @param root - Scratch directory for this round.
 * @param samples - Collected metrics, keyed by subject and scenario.
 */
async function round(subject: Subject, nativelink: string, root: string, samples: Samples): Promise<void> {
	const data = join(root, "nativelink");
	const server = spawnServer(nativelink, [nativelinkConfig(data)], "nativelink");
	const exited = once(server.child, "exit");
	const remote = `grpc://127.0.0.1:${nativelinkPort}`;
	const build = [
		"build", "//:bsmr",
		"-c", `bsmr_re_client.cas_address=${remote}`,
		"-c", `bsmr_re_client.action_cache_address=${remote}`,
		"-c", "bsmr_re_client.instance_name=main",
	];
	const [first, second] = [join(root, "cache-1"), join(root, "cache-2")];
	for (const cache of [first, second]) mkdirSync(cache, { recursive: true });
	const record = (scenario: Scenario, metrics: Metrics) => {
		const key = `${subject.label}/${scenario}`;
		samples.set(key, [...(samples.get(key) ?? []), metrics]);
		process.stdout.write(`${key}: ${JSON.stringify(metrics)}\n`);
	};
	try {
		await server.waitForOutput(new RegExp(`Ready, listening on 127\\.0\\.0\\.1:${nativelinkPort}`), 60_000);
		await bsmr(subject, first, ["kill"]);
		await bsmr(subject, first, ["clean"]);
		record("cold", await measure(subject, first, build));
		record("hot", await measure(subject, first, build));
		await bsmr(subject, first, ["clean"]);
		await bsmr(subject, first, ["kill"]);
		record("remote-hit", await measure(subject, second, build));
		await bsmr(subject, second, ["kill"]);
		record("restart", await measure(subject, second, build));
		await bsmr(subject, second, ["clean"]);
		await bsmr(subject, second, ["kill"]);
	} catch (error) {
		throw new Error(`${error instanceof Error ? error.message : String(error)}\n--- nativelink logs ---\n${server.logs()}`);
	} finally {
		server.child.kill("SIGTERM");
		// The next round listens on the same port.
		await exited;
		rmSync(root, { recursive: true, force: true });
	}
}

/**
 * Download the last published Linux x64 release and verify it against the release API digest.
 *
 * @param repository - `owner/name` of the release repository.
 * @param root - Download directory.
 * @returns The release tag and its `bsmr` binary.
 * @throws When the archive does not match its published digest.
 */
async function publishedRelease(repository: string, root: string): Promise<Readonly<{ tag: string; bsmr: string }>> {
	const view = await exec("gh", ["release", "view", "--repo", repository, "--json", "tagName,assets"]);
	const { tagName, assets } = JSON.parse(view.stdout) as { tagName: string; assets: Array<{ name: string; digest: string }> };
	const expected = assets.find((asset) => asset.name === releaseAsset)?.digest;
	if (expected === undefined) throw new Error(`${tagName} has no ${releaseAsset}`);
	await exec("gh", ["release", "download", tagName, "--repo", repository, "--pattern", releaseAsset, "--dir", root]);
	const archive = join(root, releaseAsset);
	const hash = createHash("sha256");
	for await (const chunk of createReadStream(archive)) hash.update(chunk);
	const actual = `sha256:${hash.digest("hex")}`;
	if (actual !== expected) throw new Error(`${releaseAsset} from ${tagName} is ${actual}, but the release publishes ${expected}`);
	await exec("tar", ["-xJf", archive, "-C", root]);
	return { tag: tagName, bsmr: join(root, releaseAsset.replace(".tar.xz", ""), "bsmr") };
}

/**
 * Return the median of a non-empty list.
 *
 * @param values - Samples.
 * @returns Their median.
 */
function median(values: readonly number[]): number {
	const sorted = [...values].sort((a, b) => a - b);
	const middle = Math.floor(sorted.length / 2);
	return sorted.length % 2 === 1 ? sorted[middle]! : (sorted[middle - 1]! + sorted[middle]!) / 2;
}

/**
 * Compare candidate medians with the release's and render the verdict table.
 *
 * @param samples - Collected metrics.
 * @param tag - Release the candidate is compared with.
 * @returns Markdown table and the list of budget violations.
 */
function judge(samples: Samples, tag: string): Readonly<{ table: string; violations: string[] }> {
	const violations: string[] = [];
	const rows = [`| Scenario | Metric | ${tag} | Candidate | Verdict |`, "| --- | --- | --- | --- | --- |"];
	for (const scenario of scenarios) {
		const all = (label: string, metric: keyof Metrics) => samples.get(`${label}/${scenario}`)!.map((sample) => sample[metric]);
		const of = (label: string, metric: keyof Metrics) => median(all(label, metric));
		const checks: Array<[string, number, number, string, boolean]> = [];
		const [releaseTime, candidateTime] = [of("release", "seconds"), of("candidate", "seconds")];
		checks.push(["time", releaseTime, candidateTime, "s", candidateTime > releaseTime * timeBudget]);
		const [releaseBytes, candidateBytes] = [of("release", "downloadBytes"), of("candidate", "downloadBytes")];
		checks.push(["downloaded", releaseBytes, candidateBytes, "B", candidateBytes > releaseBytes * bytesBudget]);
		checks.push(["executed", of("release", "executed"), of("candidate", "executed"), "", false]);
		// A median would hide one bad run, so these two rows show each binary's worst run.
		const [releaseHits, candidateHits] = [Math.min(...all("release", "remoteHits")), Math.min(...all("candidate", "remoteHits"))];
		checks.push(["fewest remote hits", releaseHits, candidateHits, "",
			scenario === "remote-hit" && Math.min(releaseHits, candidateHits) === 0]);
		const candidateLookups = Math.max(...all("candidate", "remoteLookups"));
		checks.push(["most remote lookups", Math.max(...all("release", "remoteLookups")), candidateLookups, "",
			scenario === "restart" && candidateLookups > 0]);
		for (const [metric, release, candidate, unit, failed] of checks) {
			const show = (value: number) => (unit === "s" ? `${value.toFixed(3)} s` : `${value.toLocaleString("en-US")} ${unit}`.trim());
			rows.push(`| ${scenario} | ${metric} | ${show(release)} | ${show(candidate)} | ${failed ? "**over budget**" : "ok"} |`);
			if (failed) violations.push(`${scenario} ${metric}: ${show(candidate)} against ${show(release)}`);
		}
	}
	return { table: rows.join("\n"), violations };
}

/** Build the candidate and the last release three times each, interleaved, and fail on a budget violation. */
async function main(): Promise<void> {
	const [candidateArg, nativelinkArg] = process.argv.slice(2);
	if (candidateArg === undefined || nativelinkArg === undefined) {
		throw new Error("usage: node test/release/gate.ts <candidate-bsmr> <nativelink>");
	}
	const repository = process.env["GITHUB_REPOSITORY"] ?? "dedalus-labs/bsmr";
	const root = realpathSync(mkdtempSync(join(tmpdir(), "bsmr-release-gate-")));
	const release = await publishedRelease(repository, join(root, "release-binary"));
	const subjects: Subject[] = [
		{ label: "release", bsmr: release.bsmr, source: join(root, "release-source") },
		{ label: "candidate", bsmr: resolve(candidateArg), source: join(root, "candidate-source") },
	];
	// Each binary builds the tree it was released from, so its prelude always matches its engine.
	try {
		await exec("git", ["worktree", "add", "--detach", subjects[0]!.source, release.tag]);
		await exec("git", ["worktree", "add", "--detach", subjects[1]!.source, "HEAD"]);
		const samples: Samples = new Map();
		for (let index = 0; index < rounds; index += 1) {
			// Alternating the order cancels warm-up and drift between the two binaries.
			const order = index % 2 === 0 ? subjects : [...subjects].reverse();
			for (const subject of order) await round(subject, resolve(nativelinkArg), join(root, `round-${index}-${subject.label}`), samples);
		}
		const { table, violations } = judge(samples, release.tag);
		const report = `## Release gate against ${release.tag}\n\nMedian of ${rounds} interleaved runs of \`bsmr build //:bsmr\`.\n\n${table}\n`;
		process.stdout.write(report);
		const summary = process.env["GITHUB_STEP_SUMMARY"];
		if (summary !== undefined) appendFileSync(summary, report);
		if (violations.length > 0) throw new Error(`over budget against ${release.tag}:\n${violations.join("\n")}`);
	} finally {
		for (const subject of subjects) {
			if (existsSync(subject.source)) await exec("git", ["worktree", "remove", "--force", subject.source]);
		}
		rmSync(root, { recursive: true, force: true });
	}
}

await main();
