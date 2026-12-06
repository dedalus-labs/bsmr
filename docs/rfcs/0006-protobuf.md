---
rfc: "0006"
title: "Generate protobuf and Connect clients at build time"
authors: ["@windsornguyen"]
state: discussion
discussion: "https://github.com/dedalus-labs/bsmr/pull/707"
labels: ["protobuf", "connect", "ecosystems", "codegen", "hermeticity"]
---
<!-- ===----------------------------------------------------------------------=== -->
<!-- Copyright (c) 2026 Dedalus Labs, Inc. and its contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- ===----------------------------------------------------------------------=== -->

<!-- Defines Bessemer's protobuf toolchain, rules, Buf import, checks, and caching contract. -->

# Generate protobuf and Connect clients at build time

## Summary

A `.proto` file is the only definition of a service interface. Bessemer compiles
it to a descriptor set and generates Go and TypeScript code as ordinary build
outputs that Go and pnpm targets consume directly. A repository commits no
generated code, publishes no client package, and keeps `buf.yaml` and
`buf.gen.yaml` as its interface. Compatibility is a fallible check against a
baseline commit, not a version number on a package.

## Context

Bessemer has no protobuf rules. A repository of services that share an interface
has three options today, and each one has a cost.

| Option | Cost |
| --- | --- |
| Commit generated code | The generated tree drifts from the `.proto` files until a separate check catches it. Every interface change doubles the diff. |
| Publish a client package per service | A consumer builds against the last published version, not the commit it is in. A cross-service change needs a publish between its two halves. |
| A `genrule` around `buf generate` | The compiler and plugins come from `PATH`, so the action is not cacheable across hosts and its outputs are not typed. |

[RFC 0005](0005-ecosystems.md) sets the contract for native ecosystems. Native
manifests are the boundary, an adapter translates them into typed targets, and
reusable rules sit underneath with the same execution and output contracts as
the built-in adapters. Native frontends already do this for `Cargo.toml`,
`go.mod` and `package.json`, and pinned tools already come from a data table
selected by execution host (`prelude/toolchains/linkers.bzl`). Protobuf needs
the same two pieces. Its native manifests are `buf.yaml` and `buf.gen.yaml`.

[Connect](https://connectrpc.com) serves the Connect, gRPC and gRPC-Web
protocols from one handler over plain HTTP. Its Go generator
(`protoc-gen-connect-go`) and the TypeScript generator (`protoc-gen-es`, whose
version 2 output carries the service descriptors that `@connectrpc/connect`
consumes) are the first two language targets.

These facts were measured with `buf` 1.76.0 on Linux x86-64, with an empty
environment and `PATH=/nonexistent`.

- `buf build` and `buf generate` with local plugin paths need no network, no
  `HOME` and no cache directory.
- Two `buf build` runs over the same sources produce byte-identical descriptor
  sets. Paths inside the descriptor are relative to the import root.
- `buf lint` and `buf breaking` accept a descriptor set as input and as the
  `--against` baseline. A breaking change exits with status 100.
- `protoc-gen-es` 2.17.0 runs from seven npm tarballs under Node with
  `--preserve-symlinks`. No install step runs.

## Goals and non-goals

Goals:

- A digest-pinned compiler and plugins, selected by execution host, with no
  lookup on `PATH` and no network after the verified download.
- `proto_library` and language output rules whose outputs are artifacts that Go
  and TypeScript targets depend on.
- Targets inferred from `buf.yaml` and `buf.gen.yaml`, with no build file.
- `buf lint` and `buf breaking` as fallible subtargets that never change a
  target's default output.
- Content-keyed actions, so an unchanged `.proto` file is a cache hit on every
  host that shares a cache.

Non-goals:

- A new interface description language or a replacement for `buf.yaml`.
- Remote plugin execution on the Buf Schema Registry.
- Publishing generated packages to a registry.
- Rust and Python outputs. They take the same rule shape and land later.
- gRPC-only generators such as `protoc-gen-go-grpc`. The catalog can add them
  without a design change.

## Determination

### Adapter contract

The Buf adapter follows RFC 0005. It reads `buf.yaml` and `buf.gen.yaml`
through tracked reads and declares targets. It runs no tool while it plans,
and a conventional repository authors no rules. `proto_library` and the
language output rules are the reusable layer underneath, and an explicit build
file calls them directly with the same result.

The adapter passes these checked values to the engine. An invalid value is an
error at load time, before any action runs.

| Value | Buf adapter |
| --- | --- |
| Package identity | The directory that holds `buf.yaml`. A `buf.gen.yaml` belongs to the `buf.yaml` beside it. |
| Target identity | One `proto_library` per module path and one output target per plugin entry. Two entries that produce the same target name are an error that names both. |
| Toolchain | `buf` and each generator are catalog artifacts verified by digest and selected by execution host. A generator or version outside the catalog is an error that lists the catalog. |
| Input set | The module's `.proto` files, the descriptor sets of its dependencies, the lint and breaking configuration, the plugin options and the tool artifacts. Nothing is read from `PATH`, `HOME` or the network. |
| Action plan | Typed arguments that reference declared artifacts: one `buf build` per module, one `buf generate` per plugin entry, one `buf lint` and one `buf breaking` per module. Each output has one writer. |
| Output contract | One descriptor set per module and one directory per plugin entry, placed where `out` says for the consumer that owns that path. |

The adapter declares requirements only. The engine decides the execution
platform, isolation and cache eligibility. No adapter option grants network
access or cache writes.

Unsupported or ambiguous configuration fails with an error that names the file
and the field: `buf.yaml` version 1, a module dependency on the Buf Schema
Registry, an `out` that escapes the cell, and an `out` owned by no package.

A target succeeds only after the engine validates its declared outputs. A
generator that exits with status zero and writes nothing fails its output
target. A consumer that names a generated file the generator did not write
fails with the missing path.

### Toolchain

`buf` is the compiler. One static binary builds descriptor sets, generates code
through plugins, lints and detects breaking changes, so no `protoc` is pinned.

The catalog is a data table in `prelude/toolchains/protobuf.bzl`, shaped like
the Rust release catalog: tool, then version, then execution host, then URL,
SHA-256 and byte length.

| Tool | Artifact | Hosts |
| --- | --- | --- |
| `buf` | Release binary | Linux and macOS, x86-64 and arm64 |
| `protoc-gen-go` | Release archive | Linux and macOS, x86-64 and arm64 |
| `protoc-gen-connect-go` | Release archive | Linux and macOS, x86-64 and arm64 |
| `protoc-gen-es` | Seven npm tarballs, run by a catalog-pinned Node | Every host with a pinned Node |

`protobuf_tools()` declares one target per tool and version in `toolchains//`,
plus an unversioned alias for the default version of each tool. `.bsmr` selects
another default, for example `[protobuf] protoc-gen-go = 1.36.11`. A version
outside the catalog is an error that lists the catalog's versions. Downloads
are `http_file` and `http_archive` targets, so the engine verifies each digest
before any action reads the bytes.

A plugin target provides `ProtoPluginInfo`: the plugin's name and its command.
Rules take the compiler and the plugin as execution dependencies, so a
cross-compiled target still runs host tools.

### Rules

`proto_library(name, srcs, deps, import_prefix, strip_import_prefix)` produces
one descriptor set.

- A source's import path is its package-relative path with
  `strip_import_prefix` removed and `import_prefix` prepended.
- The action lays out the library's sources and its dependencies' sources at
  their import paths and runs `buf build` restricted to the library's own
  files. The output holds those files and marks every import as an import.
- `ProtoInfo` carries the descriptor set and the import-path-to-artifact map of
  the library and its dependencies.

Language outputs are rules that consume `proto_library` targets:

| Rule | Plugin | Output |
| --- | --- | --- |
| `go_proto` | `protoc-gen-go` | `*.pb.go` |
| `connect_go_proto` | `protoc-gen-connect-go` | `*.connect.go` |
| `es_proto` | `protoc-gen-es` | `*_pb.ts`, including service descriptors |

Each rule writes a `buf generate` template that names the plugin artifact by
path, runs `buf generate <descriptor set>`, and declares one output directory.
`opts` passes plugin options through. Files appear at the paths the plugin
chooses, which is the layout `buf generate` writes into a checkout.

Connect for TypeScript needs no second rule. `protoc-gen-es` version 2 emits
`GenService` descriptors, and `@connectrpc/connect` version 2 builds clients
and servers from them. The retired `protoc-gen-connect-es` is not pinned.

Consumers depend on the output directly:

- TypeScript. `es_proto(out = "web/src/gen")` provides the same
  `TypescriptSourcesInfo` as `typescript_sources`, mapping the workspace path
  `web/src/gen` to the generated directory. Typecheck, build and test actions
  see the files where the package's imports expect them.
- Go. A generated file becomes a `go_library` source through a projection
  target, the way a module archive's files do. The Go command, not Bessemer,
  decides which packages the generated tree holds.

### Native import

A directory that holds `buf.yaml` and no build file is a native package.
`buf.yaml` version 2 is supported.

| Declaration | Target |
| --- | --- |
| Module at path `.` | `proto_library` named `proto` |
| Module at path `a/b` | `proto_library` named `a/b` |
| Plugin entry in `buf.gen.yaml` | Output target named after the plugin: `go`, `connect-go`, `es` |
| `lint` and `breaking` sections | Configuration of the check subtargets |

A plugin entry names its generator by `remote` reference or `local` program.
`remote: buf.build/protocolbuffers/go:v1.36.11` selects exactly that catalog
version. A reference without a version, or `local: protoc-gen-go`, selects the
default. A generator outside the catalog becomes a target that fails when
requested and names the generator, so the supported outputs still build.

`out` decides the consumer, as it does for `buf generate`:

- An `out` inside a pnpm package adds the output to that package's sources.
- An `out` inside a Go module is read by `bsmr go sync`. Synchronization
  builds the module's Go outputs, passes the files to `go list` with
  `-overlay`, and lowers each generated package to a `go_library` whose sources
  are projections of the output directory. A package that imports generated
  code gets an ordinary dependency edge. `go list` stays the authority for
  package names, files and imports ([RFC 0003](0003-native-go-builds.md)).

### Checks

Every `proto_library` has two fallible subtargets. Neither is part of the
default output, so a lint finding never blocks a build.

- `[lint]` runs `buf lint` on the descriptor set with the module's `lint`
  configuration.
- `[breaking]` runs `buf breaking` on the descriptor set against a baseline
  descriptor set with the module's `breaking` configuration.

`[protobuf] breaking_against` in `.bsmr` names the baseline: a commit, or a ref
such as `main`. Bessemer resolves a ref to a commit once per command. The
baseline action reads the tree of that commit and builds its descriptor set, so
its key is the commit, and a ref that has not moved is a cache hit.

### Caching

Every output has a content-based path. An action's key is the digests of its
`.proto` inputs, the tool artifacts and the options. Consequences:

- An unchanged `.proto` file is an action cache hit, locally and remotely.
- An edit that leaves generated bytes unchanged, such as a reordered import,
  stops at the generator. Compile actions downstream hit the cache.
- The tools are verified artifacts, so the actions upload to a shared cache.

## Alternatives

| Alternative | Benefit | Cost |
| --- | --- | --- |
| `protoc` plus plugins | The reference compiler | Needs a second pinned tool for lint and breaking checks, and a second parser of `buf.yaml`. |
| Plugins from each ecosystem's lockfile (`go.mod` `tool` lines, pnpm `devDependencies`) | Generator and runtime versions move together | Generation depends on a full module download or package install, and a repository without that ecosystem cannot generate for it. |
| Remote plugins on the Buf Schema Registry | No local plugin | Network at build time and an unverifiable generator. |
| Committed generated code with a drift check | Editors read the files with no setup | The drift check is the build that this RFC makes the only step. |
| Parse `.proto` files in the importer, as Gazelle does | Target shape known without running a tool | A second, partial protobuf parser. |
| The catalog as JSON inside the binary | Same shape as the Rust catalog | Explicit Starlark rules could not read it without the importer. |

## Consequences

- A generated file does not exist in the checkout. Editors and `go mod tidy`
  do not see it. `bsmr build --out` materializes an output on request.
- A repository pins its generators through the catalog, so a generator release
  reaches users through a Bessemer release.
- The generator and the runtime library are versioned separately. The
  repository's `go.mod` and `pnpm-lock.yaml` still pin the runtime.
- Go synchronization gains one nested build when a module has generated
  packages. Its result is keyed by the `.proto` sources.
- Interface compatibility moves from package versions to the `[breaking]`
  check. A repository that skips the check has no compatibility gate.

## Validation and rollout

Each step lands with an end-to-end test in `test/protobuf/` that runs the built
binary on a real project and is registered in `ci/ci.ts`.

| Step | Proof |
| --- | --- |
| Toolchain | Each catalog tool builds and reports its pinned version. A version outside the catalog fails and lists the catalog. |
| `proto_library` | A library with a dependency builds a descriptor set. A rebuild after a clean is a cache hit. An import cycle or a missing import fails. |
| Go and Connect-Go outputs | The generated tree holds the message and client code. Unchanged sources are a cache hit. |
| TypeScript output | The generated files typecheck inside a pnpm package against `@bufbuild/protobuf`. |
| Native import | A project with only `buf.yaml` and `buf.gen.yaml` builds its outputs, and a Go binary and a TypeScript package that import them build. |
| Checks | `[lint]` fails on a rule violation. `[breaking]` fails on a field type change against a commit and passes on an added field. |
| Example | Two Go services and a web client share one `proto/` directory and call each other. |

The RFC becomes `implemented` when every row passes in CI on Linux x86-64 and
arm64.

## Open questions

- Buf Schema Registry dependencies. `buf.lock` pins each dependency by commit
  and digest. The likely answer is an acquisition action in which `buf`
  downloads and verifies the locked modules, the way `pnpm_install` owns a
  frozen install. Until then a dependency must be vendored as a module.
- Editor support. The Go answer is the existing packages driver. TypeScript
  needs the generated directory materialized into the package, which
  `bsmr build --out` does by hand today.
- Generators outside the catalog. A `proto_plugin` rule that wraps any
  executable target would let a repository build its own generator.
- One Node catalog. The pnpm frontend holds Node digests in the binary and this
  RFC pins one Node release for `protoc-gen-es`. They should share one table.

## References

- [Buf configuration: `buf.yaml`](https://buf.build/docs/configuration/v2/buf-yaml/)
  and [`buf.gen.yaml`](https://buf.build/docs/configuration/v2/buf-gen-yaml/)
- [Buf images](https://buf.build/docs/reference/images/)
- [Connect for Go](https://connectrpc.com/docs/go/getting-started) and
  [Connect for the web](https://connectrpc.com/docs/web/getting-started)
- [Protobuf-ES](https://github.com/bufbuild/protobuf-es)
- [Bazel `rules_proto`](https://github.com/bazelbuild/rules_proto) and
  [`ProtoInfo`](https://bazel.build/rules/lib/providers/ProtoInfo)
- [`rules_go` protobuf rules](https://github.com/bazel-contrib/rules_go/blob/master/proto/core.rst)
- [Go build flags, including `-overlay`](https://pkg.go.dev/cmd/go#hdr-Compile_packages_and_dependencies)
- [RFC 0003: native Go builds](0003-native-go-builds.md)
- [RFC 0005: native ecosystem contracts](0005-ecosystems.md)
