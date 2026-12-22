//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Synchronizes and commits release metadata.

import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

import {
	action,
	stringInput,
	type ScriptExec,
} from "@dedalus-labs/hollywood/action-runtime";

import { synchronizeReleaseVersion, versionFiles } from "./release-version.ts";
import { renderPreamble } from "./license-preamble.ts";

const releasePaths = [
	"VERSION",
	".release-please-manifest.json",
	...versionFiles(),
	"release-please-config.json",
	"CHANGELOG.md",
] as const;

type ReleasePleaseConfig = {
	packages?: Record<string, Record<string, unknown>>;
};

const changelogPreamble = renderPreamble("CHANGELOG.md", "upstream-modified").trimEnd();
const changelogDescription = "Notable changes to Bessemer are recorded here. Release entries are generated\nfrom conventional commits and reviewed before publication.";

/** Restore the repository preamble after Release Please rewrites the changelog. */
export function synchronizeChangelog(workspace: string): boolean {
	const path = join(workspace, "CHANGELOG.md");
	const contents = readFileSync(path, "utf8");
	const entries = contents
		.replaceAll(changelogPreamble, "")
		.replace(/#{1,6} Changelog\n\nNotable changes to Bessemer are recorded here\. Release entries are generated\nfrom conventional commits and reviewed before publication\.\n?/g, "")
		.replace(/^# Changelog\s*/, "")
		.trim();
	const header = `${changelogPreamble}\n\n# Changelog\n\n${changelogDescription}`;
	const updated = `${header}${entries === "" ? "" : `\n\n${entries}`}\n`;
	if (updated === contents) return false;
	writeFileSync(path, updated);
	return true;
}

/** Remove the one-shot release version after Release Please consumes it. */
export function consumeReleaseOverride(workspace: string): boolean {
	const path = join(workspace, "release-please-config.json");
	const config = JSON.parse(readFileSync(path, "utf8")) as ReleasePleaseConfig;
	const packageConfig = config.packages?.["."];
	if (packageConfig === undefined) return false;
	const releaseAs = packageConfig["release-as"];
	if (releaseAs === undefined) return false;
	const version = readFileSync(join(workspace, "VERSION"), "utf8").trim();
	if (releaseAs !== version) throw new Error(`release-as: expected ${version}, found ${String(releaseAs)}`);
	delete packageConfig["release-as"];
	writeFileSync(path, `${JSON.stringify(config, null, "\t")}\n`);
	return true;
}

/** Commit and push synchronized release metadata when it changed. */
export async function commitReleaseMetadata(exec: ScriptExec, branch: string): Promise<boolean> {
	await exec("git", ["check-ref-format", "--branch", branch]);
	await exec("git", ["add", ...releasePaths]);
	const staged = await exec("git", ["diff", "--cached", "--quiet"], { exitPolicy: "any" });
	if (staged.exitCode === 0) return false;
	if (staged.exitCode !== 1) throw new Error(`git diff --cached exited ${staged.exitCode}`);
	await exec("git", ["config", "user.name", "github-actions[bot]"]);
	await exec("git", ["config", "user.email", "41898282+github-actions[bot]@users.noreply.github.com"]);
	await exec("gh", ["auth", "setup-git"]);
	await exec("git", ["commit", "--message", "chore(release): synchronize product version"]);
	await exec("git", ["push", "origin", `HEAD:${branch}`]);
	return true;
}

/**
 * Start the release gate on the release branch. Pushes made with the workflow token
 * start no workflows, so the gate's pull_request trigger never fires on release pull
 * requests; a workflow dispatch is the one event that token can start.
 */
export async function dispatchReleaseGate(exec: ScriptExec, branch: string): Promise<void> {
	await exec("gh", ["workflow", "run", "release-gate.yml", "--ref", branch]);
}

export const releaseSyncAction = action({
	name: "Synchronize release version",
	description: "Synchronize derived versions and push the reviewed release branch.",
	localActionPath: "ci/release-sync",
	inputs: {
		branch: stringInput({ description: "Release Please pull-request branch." }),
		workspace: stringInput({ description: "Checked-out repository root." }),
	},
	outputs: {},
	run: async ({ exec, input, log }) => {
		synchronizeReleaseVersion(input.workspace);
		synchronizeChangelog(input.workspace);
		consumeReleaseOverride(input.workspace);
		const committed = await commitReleaseMetadata(exec, input.branch);
		log.info(committed ? "Committed synchronized release metadata" : "Release metadata already synchronized");
		await dispatchReleaseGate(exec, input.branch);
		return {};
	},
});
