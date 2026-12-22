//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Installs the pinned uv that every Python check and `bsmr init` use.

import { appendFile, mkdtemp } from "node:fs/promises";
import { join } from "node:path";
import { action } from "@dedalus-labs/hollywood/action-runtime";
import { z } from "zod";
import { verifySha256 } from "./verify-sha256.ts";

const archives = new Map<string, readonly [string, string]>([
	["darwin-arm64", ["aarch64-apple-darwin", "e419bf07533bdbf48795fc793601c834dd79db57a8c49ce8e25cfe3a8639958d"]],
	["linux-arm64", ["aarch64-unknown-linux-gnu", "14590f644805a6234ffe071154340669e38137f38e60aa9629690119704107d2"]],
	["linux-x64", ["x86_64-unknown-linux-gnu", "bf65ac1a0af10f92c522d91ac096c7c0a39657647b155577e7836c2cbbb4526c"]],
] as const);

/** Download uv for this runner and verify its bytes before extraction. */
export const installUv = action({
	name: "Set up uv",
	description: "Install verified uv and uvx binaries for this job.",
	localActionPath: "ci/uv",
	inputs: {}, outputs: {},
	run: async ({ exec }) => {
		const platform = `${process.platform}-${process.arch}`;
		const archive = archives.get(platform);
		if (!archive) throw new Error(`unsupported uv runner: ${platform}`);
		const [target, digest] = archive;
		const temporary = z.string().min(1).parse(process.env["RUNNER_TEMP"]);
		const path = z.string().min(1).parse(process.env["GITHUB_PATH"]);
		const directory = await mkdtemp(join(temporary, "uv-"));
		const file = join(directory, "uv.tar.gz");
		const url = `https://github.com/astral-sh/uv/releases/download/0.13.10/uv-${target}.tar.gz`;
		await exec("curl", ["--fail", "--silent", "--show-error", "--location", "--proto", "=https", "--tlsv1.2", url, "--output", file]);
		await verifySha256(file, digest);
		await exec("tar", ["-xzf", file, "-C", directory]);
		await appendFile(path, `${join(directory, `uv-${target}`)}\n`);
		return {};
	},
});
