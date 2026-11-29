#!/usr/bin/env bash
# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Initializes deterministic git commits v0..v3 inside the container fixture checkout.

set -euo pipefail

repo="${1:?usage: make_commits.sh <repo-dir>}"
cd "$repo"

export GIT_AUTHOR_NAME="Antithesis Fixture"
export GIT_AUTHOR_EMAIL="fixture@example.com"
export GIT_COMMITTER_NAME="Antithesis Fixture"
export GIT_COMMITTER_EMAIL="fixture@example.com"

commit_tag() {
	local tag="$1"
	local ts="$2"
	export GIT_AUTHOR_DATE="${ts} +0000"
	export GIT_COMMITTER_DATE="${ts} +0000"
	git add -A
	git commit -q -m "fixture ${tag}"
	git tag -f "$tag"
}

git init -q -b main
commit_tag v0 1700000000

sed -i 's/"v0"/"v1"/g; s/\^ 0u64/^ 1u64/g' rust/math.rs
sed -i 's/"v0"/"v1"/g; s/\^ 0/^ 1/g' go/pkg/calc.go
printf 'seed-v1-beta\n' > genrule/seed.txt
commit_tag v1 1700000100

sed -i 's/"v1"/"v2"/g; s/\^ 1u64/^ 2u64/g' rust/math.rs
sed -i 's/"v1"/"v2"/g; s/\^ 1/^ 2/g' go/pkg/calc.go
printf 'seed-v2-gamma\n' > genrule/seed.txt
commit_tag v2 1700000200

sed -i 's/"v2"/"v3"/g; s/\^ 2u64/^ 3u64/g' rust/math.rs
sed -i 's/"v2"/"v3"/g; s/\^ 2/^ 3/g' go/pkg/calc.go
printf 'seed-v3-delta\n' > genrule/seed.txt
commit_tag v3 1700000300

git checkout -q v0
