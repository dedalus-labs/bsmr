#!/usr/bin/env bash
# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Commits the Cargo workspace fixture beside a large non-Rust directory that no crate reads.

set -euo pipefail

repo="${1:?usage: make-cargo-workspace.sh <repo-dir>}"
cd "$repo"

# A web app's static files sit beside the crates, as in a monorepo whose Cargo workspace is the
# repository root. Crate source snapshots must never copy them.
mkdir -p web/public
printf '<!doctype html><title>harness</title>\n' > web/public/index.html
for i in 1 2 3 4; do
	head -c 8388608 /dev/zero > "web/public/media-${i}.bin"
done

export GIT_AUTHOR_NAME="Harness Fixture"
export GIT_AUTHOR_EMAIL="fixture@example.com"
export GIT_COMMITTER_NAME="Harness Fixture"
export GIT_COMMITTER_EMAIL="fixture@example.com"
export GIT_AUTHOR_DATE="1700000000 +0000"
export GIT_COMMITTER_DATE="1700000000 +0000"
git init -q -b main
git add -A
git commit -q -m "cargo fixture"
