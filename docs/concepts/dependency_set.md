---
title: Dependencies
description: Cross-repository dependencies declared in bsmr.toml and pinned in bsmr.lock.
---
<!-- ===----------------------------------------------------------------------=== -->
<!-- Copyright (c) 2026 Dedalus Labs, Inc. and its contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- ===----------------------------------------------------------------------=== -->

<!-- Explains how bsmr.toml dependencies become an exact lock and certified artifacts. -->

# Dependencies

A project declares the repositories it builds against in `bsmr.toml`. Each
dependency names one source and the versions the project accepts.

```toml
version = "0.4.0"

[deps]
lynx = { git = "https://github.com/example/lynx", version = "^6.18" }
web = { dir = "../web", version = "^1" }
```

`git` is a repository whose tags are its versions, such as `v6.18.2`. Tags that
are not [semver](https://semver.org) versions are ignored. `dir` is a local
checkout, relative to the `bsmr.toml` that declares it, whose own `bsmr.toml`
declares its `version`. Use `dir` while developing two repositories together.
A dependency that names both or neither is an error, and so are unknown keys.
`version` under `[deps]` uses Cargo's requirement syntax. The top-level
`version` is this project's own version, which a `dir` dependent checks.

## Lock

```console
bsmr deps update
```

`bsmr deps update` picks the newest tag of each `git` dependency that satisfies
its requirement, reads each `dir` checkout's `bsmr.toml`, and follows every
dependency's own `[deps]` the same way. One name resolves to one source, and
every requirement on the path must match. A `git` dependency cannot declare a
`dir` dependency, because that directory exists only on its author's machine.
`bsmr.lock` records each dependency's source, exact version, Git commit, and
tree, and for a `git` dependency the tag it was fetched by.

```console
bsmr deps verify
bsmr build //...
```

Builds verify `bsmr.lock` before resolving any target and never write it or
choose a newer version. A locked tag missing from `~/.bsmr/git-v1` is fetched,
and it must still name the locked commit, whose tree must match the lock. A tag
already in the cache was checked when it was fetched, so verifying needs no
network. A project that declares dependencies without a lock, or whose
dependencies moved, fails with an instruction to run `bsmr deps update`. A
project without `bsmr.toml` and `bsmr.lock` skips the check.

The lock verifies what each dependency is. It does not choose what the build
reads: a `dir` dependency's checkout must match its locked tree, and the build
compiles the sources the project's cells point at. A `git` dependency is
verified in the cache, but the build does not read it from there, so a cell
that builds that dependency must point at a checkout of the locked commit.

Uncommitted edits in a `dir` checkout build normally. `bsmr deps verify --json`
lists those dependencies under `dirty`.

## Release receipts

A receipt binds the `bsmr.toml` digest, the exact lock, produced artifact
digests, action evidence, and builder provenance:

```console
bsmr deps receipt create \
  --artifacts artifacts.json \
  --source-commit <40-hex-sha> \
  --builder ci-runner \
  --workflow build \
  --output release-receipt.json
bsmr deps receipt verify release-receipt.json
```

`bsmr deps receipt create` fails if any dependency is a `dir` checkout, so a
release builds only from fetched commits, or if the output path already exists. Deployment systems verify the
receipt and deploy its exact artifact digests without resolving dependencies or
rebuilding.

The [hermetic build core](hermetic_build_core.md) explains how dependency
inputs enter action keys without invalidating unrelated work.
