---
rfc: "0004"
title: "DependencySet"
authors: ["@windsornguyen"]
state: implemented
discussion: https://github.com/dedalus-labs/bsmr/pull/152
labels: ["dependency-set", "compatibility", "deployment"]
---
<!-- ===----------------------------------------------------------------------=== -->
<!-- Copyright (c) 2026 Dedalus Labs, Inc. and its contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- ===----------------------------------------------------------------------=== -->

<!-- Defines project dependency declarations, component interface contracts, exact locks, and receipts. -->

# DependencySet

## Summary

Bessemer defines a project's external dependencies and deployable component
interface contracts in `bsmr.toml`, pins every resolved dependency and ratcheted
contract floor in `bsmr.lock`, and emits an immutable receipt
(`bsmr.receipt`) directly from `bsmr build --receipt`.

Ordinary builds verify `bsmr.lock` and component contracts before target
analysis without modifying the lock or selecting newer versions. Lock updates
occur only through `bsmr deps update`. Deployment systems verify a receipt
and deploy its exact artifact digests without resolving versions.

## Context

Git commit hashes and artifact digests identify exact bytes, but they do not
record which interface versions two independently built components support.
Projects also depend on external repositories, container images, managed
services, and release binaries that move independently of native language
lockfiles.

Bessemer separates dependency pinning and compatibility verification from
native package ecosystems. Native adapters keep ownership of pnpm, Cargo, uv,
and Go module resolution. Bessemer owns `bsmr.toml` validation, `bsmr.lock`
pinning, directional interface contract verification, ratchet enforcement, and
receipts.

## Goals and non-goals

### Goals

- Declare `git`, `dir`, `image`, `managed`, and `release` dependencies in
  `bsmr.toml`.
- Pin exact revisions, source trees, image digests, managed versions, per-host
  release archives, and ratcheted contract floors in `bsmr.lock`.
- Declare directional interface contracts on deployable components in
  `bsmr.toml`: each provider declares an inclusive version window
  (`{ min, max }`, with optional `ratchet = true` for durable state), and each
  consumer declares a single version point (`u32`).
- Verify `min <= c <= max` and reject missing providers during `bsmr deps
  verify`, pre-build gates, and receipt validation; enforce monotonic upward
  ratchets with `bsmr deps verify --against <rev>` in CI; and record
  contract windows in receipts so the deployment system's admission
  check can compare receipts against the live set.
- Emit an immutable `bsmr.receipt` directly from `bsmr build
  --receipt` carrying artifact digests, action digests, dependency lock
  identity, explicit builder provenance, and artifact contracts.
- Expose pinned values to external tools through `bsmr deps show`.

### Non-goals

- Treating Git commit hashes as ordered versions.
- Replacing pnpm, Cargo, uv, or Go module resolvers.
- Updating `bsmr.lock` during `bsmr build`.
- Running dependency resolution inside deployment infrastructure.
- Allowing local `dir` dependencies or dirty working trees in a certified
  receipt.

## Determination

### Separate declarations, lock, and receipt

| Layer | Question | Authority |
| --- | --- | --- |
| Declarations | Which dependency sources, versions, and component contracts does the project accept? | `bsmr.toml` |
| Lock | Which exact revisions, digests, archives, and ratchet floors satisfy those rules? | `bsmr.lock` |
| Receipt | Which verified lock, artifacts, and contracts belong to one release? | `bsmr.receipt` |

### Project manifest (`bsmr.toml`)

A repository root places one `bsmr.toml` manifest containing an optional
project `version`, external `[deps]`, and deployable `[components]`. Unknown
fields fail parsing.

```toml
version = "0.1.0"

[deps]
core = { git = "https://github.com/example/core", version = "^2.1" }
local-lib = { dir = "../local-lib", version = "^1" }
cache = { image = "docker.io/library/valkey", version = "~8.1" }
cache-managed = { managed = "example/valkey", version = "8.1" }
tool = { release = "example/tool", version = "1.2.3" }

[components.svc-a]
target = "//svc-a:image"
provides = { "example.v1" = { min = 2, max = 3 } }

[components.svc-b]
target = "//svc-b:image"
requires = { "example.v1" = 3 }

[components.db]
target = "//db:image"
provides = { "schema.v1" = { min = 2, max = 3, ratchet = true } }
```

#### Dependencies (`[deps]`)

Each dependency entry specifies one source kind and a `version`:

| Source | Meaning | Version rule |
| --- | --- | --- |
| `git` | Git repository URL whose semver tags name versions. | Semver requirement. |
| `dir` | Local checkout path relative to the declaring `bsmr.toml`. | Semver requirement against the target checkout's `version`. |
| `image` | OCI repository `<registry>/<path>` whose semver tags name versions. | Semver requirement. |
| `managed` | Managed service identifier. | Exact literal version string; ranges fail. |
| `release` | Release binary source `<owner>/<repo>` or `<host>/<owner>/<repo>`. | Exact semver version; ranges fail. |

A dependency must specify one source kind. A `git` dependency cannot declare a
`dir` dependency. Two manifests naming the same dependency must agree on its
source and select a version accepted by every requirement.

#### Component interface contracts (`[components]`)

Each deployable component under `[components.<name>]` declares:

- optional `target`: build target label that produces the component's artifact;
- optional `task_definition`: immutable runtime task-definition identifier;
- `provides`: map of `"<interface>" = { min = <u32>, max = <u32> }` (with
  optional `ratchet = true` for durable-state providers); and
- `requires`: map of `"<interface>" = <u32>` consumer version points.

A provider window `{ min, max }` and a consumer version `c` are compatible if
and only if `min <= c <= max`.

Interface names use dot-separated lowercase segments (`<namespace>.<name>`, for
example `example.v1`). Each segment starts with a lowercase ASCII letter or
digit and contains only lowercase ASCII letters, digits, `-`, and `_`.

Manifest validation rejects:

- invalid component or interface name formats;
- duplicate component `target` labels;
- inverted windows (`min > max`); and
- any component that requires an interface it also provides.

Bessemer computes the manifest identity (`manifest_digest`) by hashing the
canonical JSON serialization of `bsmr.toml` under the `bsmr.project.v1\0`
domain prefix.

### Dependency lock (`bsmr.lock`)

`bsmr deps update` resolves direct and transitive `[deps]`, records every
`ratchet = true` provider window under `[[contracts]]`, and writes canonical
TOML to `bsmr.lock` atomically. Dependencies sort by `name`, release archives
sort by `(os, arch)`, and locked ratcheted contracts sort by
`(component, interface)`.

```toml
schema = 1

[[deps]]
kind = "git"
name = "core"
version = "2.3.1"
url = "https://github.com/example/core"
tag = "v2.3.1"
revision = "68be40674b8ed3efe892ffd4b0e8a145819e9217"
tree = "9deb34a9f46efd3742c34350485aca488c2b11e0"

[[contracts]]
component = "db"
interface = "schema.v1"
min = 2
max = 3
```

Lock identities (`dependency_lock_digest`) hash the canonical lock JSON under
`bsmr.dependency-lock.v1\0`. Formatting, comments, and entry ordering in
`bsmr.lock` do not change the digest.

### Resolution and verification

`bsmr deps update` is the only command that queries Git remotes for new tags,
reads OCI registries, or lists release archives. It resolves every supported
execution host (`darwin/amd64`, `darwin/arm64`, `linux/amd64`, `linux/arm64`)
for each `release` dependency. If a previous `bsmr.lock` or committed
`HEAD:bsmr.lock` exists, `bsmr deps update` rejects any ratcheted contract
whose `min` or `max` moved down.

`bsmr deps verify` and the pre-build gate validate `bsmr.toml`, check
`bsmr.lock` against locked checkouts and caches without advancing versions, and
verify component interface contracts:

1. Duplicate providers of the same interface within one release fail closed
   (`DuplicateContractProvider`).
2. Every interface required by a component must be provided by some component;
   a missing provider fails with a typed `MissingContractProvider` error.
3. For each required interface, the consumer point `c` must satisfy the
   provider's window (`min <= c <= max`). A miss fails with a typed
   `IncompatibleContract` error naming both components, the interface, the
   provider window, and the required version.
4. For every durable-state provider marked `ratchet = true` in either the
   on-disk `bsmr.lock` or the Git baseline (`<rev>:./bsmr.lock` when
   `--against <rev>` is passed, or `HEAD:./bsmr.lock` otherwise), `min`
   and `max` must not decrease and `ratchet` must remain `true`. Any downward
   move fails with a typed `RatchetRegression` error. Git failures (dubious
   ownership, `GIT_CEILING_DIRECTORIES`, `core.bare=true`, or an unknown
   revision) fail closed with a typed `Git` error; only a valid named revision
   whose tree has no `bsmr.lock`, or an unborn `HEAD` without `--against`,
   succeeds and is reported explicitly as having no baseline.

Because a local commit updates `HEAD` along with `bsmr.toml` and `bsmr.lock`,
CI must run `bsmr deps verify --against "$(git merge-base HEAD origin/main)"`
against the merge base with the target branch to prevent commit-through ratchet
regressions.

Projects whose `bsmr.toml` declares non-ratcheted `[components]` and no
`[deps]` verify without requiring a `bsmr.lock` file.

### Commands

```console
bsmr deps update [--dry-run] [--json]
bsmr deps verify [--against <REV>] [--json]
bsmr deps show [NAME] [--json]
bsmr build --receipt <PATH> --receipt-builder <IDENTITY> --receipt-workflow <WORKFLOW> --receipt-run-attempt <ATTEMPT> [--receipt-build-url <URL>] <TARGETS...>
bsmr deps receipt verify <RECEIPT> [--expected-manifest-digest SHA256] [--expected-lock-digest SHA256] [--json]
```

`bsmr deps show --json` emits flat string objects for external tooling such as
Terraform data sources, CI scripts, and compose files.

### Receipt (`bsmr.receipt`)

`bsmr build --receipt <path> <targets>` emits an immutable JSON receipt
(`format = "bsmr.receipt"`) directly from the build graph with
no-clobber atomic persistence. There is no hand-fed artifact JSON input mode.
`--receipt` also supersedes the experimental `--snapshot` flag, which has been
deleted.

Receipt emission requires explicit provenance flags (`--receipt-builder`,
`--receipt-workflow`, `--receipt-run-attempt >= 1`, and optional
`--receipt-build-url`) with no implicit defaults. It fails closed before
building if the Git working tree has uncommitted or untracked changes
(`DirtyWorkingTree`), so `source_commit` always matches the built sources.

For each requested target, the build records:

- canonical `target` label and matching `component` name from `bsmr.toml`;
- `digest`: when the target's rule returns `OciImageInfo` from
  `prelude//oci:providers.bzl`, Bessemer reads and strictly validates its OCI
  descriptor JSON (failing closed if missing, invalid JSON, or missing
  `mediaType` or `sha256:` digest) and records the OCI manifest digest and
  optional `image` or `task_definition`; for all other rules, Bessemer records
  the verified CAS file SHA-256 digest directly without inspecting file bytes;
- optional `task_definition` when declared on the component or OCI descriptor;
- command `action_digest` (`sha256:<64hex>`) that produced the artifact; and
- `provides` windows and `requires` points from `bsmr.toml`.

A receipt also records:

- `manifest_digest`, `dependency_lock_digest`, and `lock_object_digest`;
- sorted `deps` entries (rejecting any local `dir` dependency) and sorted
  ratcheted `contracts` from `bsmr.lock`; and
- `builder` provenance (`identity`, `workflow`, `run_attempt`,
  `source_commit` from clean `HEAD`, optional `build_url`).

`Receipt::validate` validates `format = "bsmr.receipt"`, all
digests, lock integrity, clean non-`dir` dependencies, and complete interface
contract satisfaction across the receipt's artifacts (rejecting both
incompatible versions and missing providers).

## Alternatives

| Alternative | Rejected because | Retained idea |
| --- | --- | --- |
| Separate `bsmr.component.toml` files | Splits dependency and contract declarations across multiple manifest formats. | Keep all project dependency and component declarations in `bsmr.toml`. |
| Consumer-declared ranges with provider points | Reverses rolling-upgrade skew; servers support a compatibility window while clients speak one version. | Providers declare `{ min, max }` windows and consumers declare points (`min <= c <= max`). |
| Sniffing output files for OCI descriptor JSON | Any JSON output matching descriptor keys would be misread as an OCI image, and malformed OCI descriptors would silently degrade to file hashes. | Dispatch strictly on the rule's declared `OciImageInfo` provider and fail closed on invalid descriptors. |
| Implicit CI environment defaults for receipt provenance | Silent defaults mask misconfigured release pipelines and fabricate runner identities. | Require explicit `--receipt-builder`, `--receipt-workflow`, and `--receipt-run-attempt` flags. |
| Hand-fed artifact JSON (`deps receipt create`) and `--snapshot` | External JSON can drift from built outputs, and `--snapshot` duplicated output capture without dependency verification. | Emit `bsmr.receipt` directly from `bsmr build --receipt`. |
| Candidate catalogs with external solvers | Exact tag pinning and directional window checks require no backtracking solver. | Keep deterministic lock updates and fail-fast verification. |

## Consequences

- Repositories declare dependencies and deployable component contracts in one
  manifest (`bsmr.toml`) and pin exact external inputs and ratchet floors in
  `bsmr.lock`.
- Missing providers, incompatible versions, ratcheted schema regressions,
  dirty working trees, and invalid OCI descriptors fail closed before a receipt
  is written.
- Deployment systems receive each artifact's `provides` windows and `requires`
  points in `bsmr.receipt`.

## References

- [Bessemer dependencies concept](../concepts/dependency_set.md)
- [Bessemer hermetic build core](../concepts/hermetic_build_core.md)
