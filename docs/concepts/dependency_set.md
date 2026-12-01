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

A project declares every version it depends on in `bsmr.toml`: the
repositories it builds against, the container images it runs, the engine
versions its managed services run, and the third-party release binaries its
builds and workflows consume. Each dependency names one source and the versions
the project accepts.

```toml
version = "0.4.0"

[deps]
lynx = { git = "https://github.com/example/lynx", version = "^6.18" }
web = { dir = "../web", version = "^1" }
valkey = { image = "docker.io/valkey/valkey", version = "~8.1" }
valkey-elasticache = { managed = "elasticache/valkey", version = "9.1" }
terraform = { release = "hashicorp/terraform", version = "1.15.8" }
sqruff = { release = "quarylabs/sqruff", version = "0.39.0" }
```

| Source | What it names | Its versions |
| --- | --- | --- |
| `git` | A Git repository | Its tags, such as `v6.18.2` |
| `dir` | A local checkout, relative to the `bsmr.toml` that declares it | The `version` its own `bsmr.toml` declares |
| `image` | An OCI repository, `<registry>/<path>` | Its tags, such as `8.1.12` |
| `managed` | A managed service, such as `elasticache/valkey` | One exact version, written as the service spells it |
| `release` | A release binary source, `<owner>/<repo>` or `<host>/<owner>/<repo>` | One exact semver version, such as `1.15.8` |

Tags that are not [semver](https://semver.org) versions, with or without a
leading `v`, are ignored. For `git`, `dir` and `image`, `version` uses Cargo's
requirement syntax. For `managed`, `version` is the one version the service
must run, such as `9.1`, and a range is an error. For `release`, `version` is
one exact semver version, and a range is an error. Use `dir` while developing
two repositories together. A dependency that names no source or more than one
is an error, and so are unknown keys. The top-level `version` is this
project's own version, which a `dir` dependent checks.

An `image` names its registry host. A registry on `localhost` or `127.0.0.1` is
reached over plain HTTP, every other registry over HTTPS, and `bsmr` asks for
anonymous pull access.

A `release` names `<owner>/<repo>` (such as `hashicorp/terraform` for HashiCorp
Releases or `quarylabs/sqruff` for GitHub Releases) or `<host>/<owner>/<repo>`,
where `localhost` and `127.0.0.1` use plain HTTP and every other host uses
HTTPS. `bsmr deps update` resolves all four supported execution hosts
(`darwin/amd64`, `darwin/arm64`, `linux/amd64`, `linux/arm64`) and writes each
archive URL, SHA-256 digest and byte size to `bsmr.lock`.

## Lock

```console
bsmr deps update
```

`bsmr deps update` picks the newest tag of each `git` and `image` dependency
that satisfies its requirement, reads each `dir` checkout's `bsmr.toml`, and follows every
dependency's own `[deps]` the same way. One name resolves to one source, and
every requirement on the path must match. A `git` dependency cannot declare a
`dir` dependency, because that directory exists only on its author's machine.
`bsmr.lock` records each dependency's `kind`, source and exact version. A `git`
entry adds its tag, commit and tree, a `dir` entry its commit and tree, an
`image` entry its tag and the `sha256` digest of the index or manifest the tag
named, a `release` entry each supported execution host's archive URL, `sha256`
digest and byte size, and a `managed` entry nothing more. `bsmr deps update` is
the only command that reads image registries or release listings: builds and
`bsmr deps verify` trust the locked image digest, and verify the execution
host's release archive against `bsmr.lock` in `~/.bsmr/http-v1`, failing closed
on any digest or size mismatch.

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

## Reading pins

`bsmr deps show` prints `bsmr.lock`, so Terraform, CI and compose files read
one pin instead of copying it. It reads only the lock and never the network.
With a name it prints one entry; without one it prints them all.

```console
bsmr deps show valkey --json
```

```json
{
  "digest": "sha256:5032c4dd7abe08d6fd9382054608183e2bf1f7e3895ef619b8784698454325f7",
  "kind": "image",
  "name": "valkey",
  "reference": "docker.io/valkey/valkey@sha256:5032c4dd7abe08d6fd9382054608183e2bf1f7e3895ef619b8784698454325f7",
  "repository": "docker.io/valkey/valkey",
  "tag": "8.1.12",
  "version": "8.1.12"
}
```

Every value is a string, which is the shape Terraform's `external` data source
requires. For a `release` dependency, `bsmr deps show --json` selects the
execution host's `os`, `arch`, `url`, `sha256` and `size` (as a decimal string).

```hcl
data "external" "valkey_engine" {
  program = ["bsmr", "deps", "show", "valkey-elasticache", "--json"]
}

resource "aws_elasticache_replication_group" "cache" {
  engine         = "valkey"
  engine_version = data.external.valkey_engine.result.version
}
```

A CI step reads the image reference into an output:

```yaml
- id: valkey
  run: echo "image=$(bsmr deps show valkey --json | jq -r .reference)" >> "$GITHUB_OUTPUT"
```

Compose reads it from an environment file:

```console
echo "VALKEY_IMAGE=$(bsmr deps show valkey --json | jq -r .reference)" > .env
```

```yaml
services:
  valkey:
    image: ${VALKEY_IMAGE}
```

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
