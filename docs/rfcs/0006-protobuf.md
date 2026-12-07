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
| Target identity | One `proto_library` per `buf.yaml` and one output target per plugin entry, named after its generator. A repeated generator is numbered in file order: `go`, then `go-2`. |
| Toolchain | `buf` and each generator are catalog artifacts verified by digest and selected by execution host. A generator or version outside the catalog is an error that lists the catalog. |
| Input set | The workspace's `.proto` files, `buf.yaml` for the lint and breaking rules, the plugin options and the tool artifacts. Compile, generate and check actions read nothing from `PATH`, `HOME` or the network. |
| Action plan | Typed arguments that reference declared artifacts: one `buf build` per library, one `buf generate` per plugin entry, one `buf lint` and one `buf breaking` per library. Each output has one writer. |
| Output contract | One descriptor set per library and one directory per plugin entry, placed where `out` says for the consumer that owns that path. |

The adapter declares requirements only. The engine decides the execution
platform, isolation and cache eligibility. No adapter option grants network
access or cache writes.

Unsupported or ambiguous configuration fails with an error that names the file
and the field: `buf.yaml` version 1, a module field other than `path` and
`name`, overlapping module paths, `managed` mode, and an `out` that leaves the
project. A dependency without a `buf.lock` fails the library.

Two boundaries use a host tool, as existing rules do. `http_archive` extracts
the pinned archives with the host `tar`, and the breaking-change baseline reads
a commit through the host `git`. Both stay out of shared caches where the tool
shapes the output.

A target succeeds only after the engine validates its declared outputs. A
library without services gives a Connect generator an empty directory, as
`buf generate` does. A Go package that names a generated file its generator did
not write fails with the missing path.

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
| `protoc-gen-go-grpc` | Release archive | Linux and macOS, x86-64 and arm64 |
| `protoc-gen-connect-go` | Release archive | Linux and macOS, x86-64 and arm64 |
| `protoc-gen-es` | Seven npm tarballs, run by a catalog-pinned Node | Every host with a pinned Node |

`protobuf_tools()` declares one target per tool and version in `toolchains//`,
plus an unversioned alias for the default version of each tool. `.bsmr` selects
another default, for example `[protobuf] protoc-gen-go = 1.36.11`. A version
outside the catalog is an error that lists the catalog's versions. Downloads
are `http_file` and `http_archive` targets, so the engine verifies each digest
before any action reads the bytes.

Every tool target provides `RunInfo`, and that is the whole plugin contract.
Rules take the compiler and the plugin as execution dependencies, so a
cross-compiled target still runs host tools, and any executable target built in
the repository can serve as a generator.

### Rules

`proto_library(name, srcs, deps, import_prefix, strip_import_prefix)` produces
one descriptor set.

- A source's import path is its package-relative path with
  `strip_import_prefix` removed and `import_prefix` prepended.
- `srcs` is a list, or a dictionary keyed by import path when one library spans
  several import roots.
- The action lays out the library's sources and its dependencies' sources at
  their import paths and runs `buf build` restricted to the library's own
  files. The output holds those files and marks every import as an import.
- `ProtoInfo` carries the descriptor set and the import-path-to-artifact map of
  the library and its dependencies.

Language outputs are rules that consume `proto_library` targets:

| Rule | Plugin | Output |
| --- | --- | --- |
| `go_proto` | `protoc-gen-go` | `*.pb.go` |
| `go_grpc_proto` | `protoc-gen-go-grpc` | `*_grpc.pb.go` |
| `connect_go_proto` | `protoc-gen-connect-go` | `*.connect.go` |
| `es_proto` | `protoc-gen-es` | `*_pb.ts`, including service descriptors |

Each rule writes a `buf generate` template whose inputs are the descriptor sets
of its libraries and whose one plugin entry names the generator artifact by
path. It runs `buf generate` once and declares one output directory. `opts`
passes plugin options through. Files appear at the paths the plugin chooses,
which is the layout `buf generate` writes into a checkout.

Connect for TypeScript needs no second rule. `protoc-gen-es` version 2 emits
`GenService` descriptors, and `@connectrpc/connect` version 2 builds clients
and servers from them. The retired `protoc-gen-connect-es` is not pinned.

Consumers depend on the output directly:

- TypeScript. `es_proto(out = "web/src/gen")` provides the same
  `TypescriptSourcesInfo` as `typescript_sources`, mapping the workspace path
  `web/src/gen` to the generated directory. Typecheck, build and test actions
  see the files where the package's imports expect them.
- Go. `go_generated_sources` projects named files out of generator outputs as
  sub-targets, the way `go_module_archive` projects a module's files, and a
  `go_library` lists them as sources. The Go command, not Bessemer, decides
  which packages the generated tree holds.

### Native import

A directory that holds `buf.yaml` and no build file is a native package.
`buf.yaml` version 2 is supported.

| Declaration | Target |
| --- | --- |
| `buf.yaml` | One `proto_library` named `proto` that holds every module's files at module-relative import paths |
| Plugin entry in `buf.gen.yaml` | Output target named after the generator: `go`, `connect-go`, `es` |
| `lint` and `breaking` sections | Configuration of the check subtargets, read by `buf` from `buf.yaml` itself |

The workspace, not the module, is the compile unit. buf resolves imports across
every module of a workspace, and the adapter does not parse `.proto` files to
learn which module imports which.

A plugin entry names its generator by `remote` reference or `local` program.
`remote: buf.build/protocolbuffers/go:v1.36.11` selects exactly that catalog
version. A reference without a version, or `local: protoc-gen-go`, selects the
default. An entry that cannot be built, because its generator is not pinned or
it sets a field other than `remote`, `local`, `out` and `opt`, becomes a target
that fails when requested and states the reason, so the supported outputs of
the same file still build.

`out` decides the consumer, as it does for `buf generate`:

- An `out` inside a pnpm package adds the output to the sources of the deepest
  workspace package that contains it.
- An `out` inside a Go module is read by `bsmr go sync`, wherever its
  `buf.gen.yaml` sits. Synchronization builds the project's Go outputs through
  child builds, passes the files to `go list` with `-overlay`, and lowers each
  generated package to a `go_library` in its own manifest, whose sources are
  projections of the output directories. Every module that reaches the package
  through `replace` or `go.work` renders the same manifest. A package that imports generated code gets an
  ordinary dependency edge. `go list` stays the authority for package names,
  files and imports ([RFC 0003](0003-native-go-builds.md)). A new import of a
  generated package needs `bsmr go sync`, as any new import does, and so does a
  `.proto` file that is added or removed.

### Registry dependencies

`deps` in `buf.yaml` names modules on the Buf Schema Registry, and `buf.lock`
pins each one by commit and digest. Bessemer fetches them in one action and
compiles against them in another.

- `buf_registry_modules` runs `buf` over a workspace that holds only the
  dependency list, `buf.lock` and a placeholder file, with `BUF_CACHE_DIR` set
  to its output directory. buf downloads each locked module and refuses one
  whose content does not match the digest in `buf.lock`. This is the only
  action that reads the network. Its key is `buf.lock` and the dependency list,
  so the fetch runs once per lock and is restored from the cache after that.
- `proto_library` takes that target as `registry`. Its compile action reads the
  modules from the fetched directory through `BUF_CACHE_DIR`. buf has no
  offline switch, so the action sets `HTTPS_PROXY` to an address where nothing
  can listen. A module that the directory lacks fails the compile and is never
  downloaded during it. Editing a `.proto` file does not fetch again.
- A dependency that `buf.lock` does not name has no digest to check. The
  library fails before any fetch with an error that names the module and
  `buf.lock`.

A dependency's files are imports in the descriptor set. No output generates
code for them and no check lints them, as with `buf generate` and `buf lint`.
Generated Go code imports the packages that the dependency's own `go_package`
options name, which the consumer's `go.mod` requires.

The alternative was one action that compiles and fetches together, the way
`pnpm_install` owns a frozen install. It needs the network on every interface
change. A plain directory of the dependency's files would avoid buf's cache
format, but `buf export` verifies no digest for a module named by commit.

`buf.yaml` with `deps` and no `buf.lock` fails the library and names
`buf dep update`.

### Checks

Every `proto_library` has two fallible subtargets. Neither is part of the
default output, so a lint finding never blocks a build.

- `[lint]` runs `buf lint` on the descriptor set with the `lint` rules of
  `buf.yaml`.
- `[breaking]` runs `buf breaking` on the descriptor set against a baseline
  descriptor set with the `breaking` rules of `buf.yaml`. It exists when the
  library has a baseline.

`[protobuf] breaking_against` in `.bsmr` names the baseline commit by its full
id. A ref such as `main` is not content, so the caller resolves it:
`bsmr build //proto:proto[breaking] -c protobuf.breaking_against=$(git rev-parse main)`.
A ref name fails with that command in the error. `proto_baseline` builds the
descriptor set of the commit's `buf.yaml` directory, so its key is the commit,
and a ref that has not moved is a cache hit. The project root must be the
repository root.

buf writes findings to its standard output and has no report file. Each check
declares the cache directory buf creates on every run as its output, and the
findings appear in the failed action's output.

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
  do not see it. `bsmr build --out` copies an output to a path on request.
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
| TypeScript output | A `typescript_sources` target holds the generated files at `out`. |
| Native import | A project with only `buf.yaml` and `buf.gen.yaml` lists and builds its library and outputs, and unsupported fields fail by name. |
| TypeScript resolution | A pnpm package typechecks, bundles and runs against generated code that is not in the checkout. |
| Go resolution | A Go binary builds and runs against generated Connect code that is not in the checkout. |
| Checks | `[lint]` fails on a rule violation. `[breaking]` fails on a field type change against a commit and passes on a renamed field under `WIRE`. |
| Example | Two Go services and a web client share one `proto/` directory and call each other. |

The RFC becomes `implemented` when every row passes in CI on Linux x86-64 and
arm64.

## Open questions

- Registry dependencies of the breaking-change baseline. `proto_baseline`
  compiles a commit through buf's Git input, and buf fetches that commit's
  dependencies itself. The baseline should take the same fetched modules.
- Managed mode. `buf generate` applies `managed` overrides from the template,
  so passing the section through should be enough. The Go overlay already
  follows whatever layout the options produce.
- Per-module libraries. One library per `buf.yaml` cannot lint or version
  modules separately. Splitting needs the import edges between modules, which
  a descriptor set of the workspace can supply at build time.
- Editor support. The Go answer is the existing packages driver. TypeScript
  needs the generated directory materialized into the package, which
  `bsmr build --out` does by hand today.
- Generators outside the catalog. A rule already accepts any executable target
  as `plugin`. The adapter still needs a way to map a `local` command in
  `buf.gen.yaml` to such a target.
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
