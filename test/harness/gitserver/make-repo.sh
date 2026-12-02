#!/usr/bin/env bash
# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Creates the bare repository a Git dependency pins, with reproducible semver tags.

set -euo pipefail

bare="${1:?usage: make-repo.sh <bare-repo-dir>}"
work="$(mktemp -d)"
cd "$work"

export GIT_AUTHOR_NAME="Harness Fixture"
export GIT_AUTHOR_EMAIL="fixture@example.com"
export GIT_COMMITTER_NAME="Harness Fixture"
export GIT_COMMITTER_EMAIL="fixture@example.com"

git init -q -b main
ts=1700000000
for version in 1.0.0 1.1.0 2.0.0; do
	ts=$((ts + 100))
	export GIT_AUTHOR_DATE="${ts} +0000"
	export GIT_COMMITTER_DATE="${ts} +0000"
	printf '%s\n' "$version" > VERSION
	git add VERSION
	git commit -q -m "release ${version}"
	git tag "v${version}"
done

git clone -q --bare "$work" "$bare"
rm -rf "$work"
