---
description: Generate Go and TypeScript Connect code from buf.yaml and buf.gen.yaml at build time.
---
<!-- ===----------------------------------------------------------------------=== -->
<!-- Copyright (c) 2026 Dedalus Labs, Inc. and its contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- ===----------------------------------------------------------------------=== -->

<!-- Documents the native protobuf and Connect contract, its generators, checks, and limits. -->

# Protobuf and Connect

Build Go and TypeScript code from `.proto` files with your existing `buf.yaml`
and `buf.gen.yaml`:

```console
bsmr build //proto:go //proto:es
```

Replace `proto` with the directory that holds `buf.yaml`. The generated code is
a build output. The checkout holds none of it, and Go and TypeScript packages
build against it directly. No `BUILD.bsmr` or Starlark file is needed.

Run `bsmr targets //proto:` to list what the two files declare.

## Project contract

A directory that holds `buf.yaml` and no build file is a package.

| Declaration | Target |
| --- | --- |
| `buf.yaml` | `proto`, one library that holds every module's `.proto` files |
| A `buf.gen.yaml` plugin entry | One output named after its generator: `go`, `go-grpc`, `connect-go`, `connect-openapi` or `es` |

`buf.yaml` and `buf.gen.yaml` must declare `version: v2`. Run
`buf config migrate` to convert version 1 files. A second entry for the same
generator is named `go-2`, in file order.

`//proto:proto` builds a descriptor set. Each output builds one directory with
the layout `buf generate` writes.

## Generators

BSMR runs a pinned `buf` and pinned generators. It reads none of them from
`PATH`, and it does not run plugins on the Buf Schema Registry.

| `remote` reference | `local` name | Pinned versions |
| --- | --- | --- |
| `buf.build/protocolbuffers/go` | `protoc-gen-go` | 1.36.11, 1.36.12 |
| `buf.build/connectrpc/go` | `protoc-gen-connect-go` | 1.21.1, 2.0.2 |
| `buf.build/grpc/go` | `protoc-gen-go-grpc` | 1.5.1 |
| `buf.build/bufbuild/es` | `protoc-gen-es` | 2.17.0 |
| `buf.build/community/sudorandom-connect-openapi` | `protoc-gen-connect-openapi` | 0.19.1 |

A `local` command of the form `go run <package>@<version>` selects the pinned
release of the same program. For example,
`local: ["go", "run", "google.golang.org/protobuf/cmd/protoc-gen-go@v1.36.11"]`
is `protoc-gen-go` 1.36.11. BSMR runs the pinned binary, not `go run`.

A reference with a version, such as
`remote: buf.build/protocolbuffers/go:v1.36.11`, selects that release. A
version that is not pinned is an error that lists the pinned ones. A reference
without a version, or a `local` name, selects the default, which is the newest
pinned release unless `.bsmr` names another.

`protoc-gen-connect-go` has no default. Version 2 generates code against
`connectrpc.com/connect/v2`, so an entry must name the version that matches the
module's `go.mod`, or `.bsmr` must. An entry that names none fails with the
pinned versions to choose from.

`protoc-gen-es` version 2 writes the service descriptors that
`@connectrpc/connect` version 2 uses, so Connect for TypeScript needs no second
plugin.

An entry may set `remote` or `local`, `out`, `opt`, `strategy` and `types`. An
option whose value is a file in the `buf.yaml` directory, such as
`base=openapi/base.yaml`, makes that file an input of the output. So does a
path that starts with `../`, such as `base=../openapi/base.yaml`. Paths are
relative to `buf.gen.yaml`. A `../` path that names no file in the project is
an error that names the option.

An entry is a target that fails when you build it, with the reason, if its
generator is not in the table or it sets another field. The other outputs of
the same file still build.

When an entry of a Go `out` directory does not build, `bsmr go sync` takes the
whole directory from the files the module commits there and names the target
that did not build. No part of that directory is generated until every entry
that writes it builds.

## Use the generated code

`out` decides which package receives an output, as it decides where
`buf generate` writes.

### TypeScript

Point `out` inside a pnpm workspace package:

```yaml
version: v2
plugins:
  - remote: buf.build/bufbuild/es:v2.17.0
    out: ../web/src/gen
    opt:
      - target=ts
      - import_extension=js
```

The deepest workspace package that contains `out` receives the directory as
source. Import it by its path, and declare `@bufbuild/protobuf` in the
package's `package.json`:

```ts
import { GreetService } from "./gen/greet/v1/greet_pb.js";
```

```console
bsmr build web:typecheck
bsmr build web
```

### Go

Point `out` inside a Go module. `buf.gen.yaml` can sit anywhere in the project:

```yaml
version: v2
plugins:
  - remote: buf.build/protocolbuffers/go:v1.36.12
    out: ../gen
    opt: paths=source_relative
  - remote: buf.build/connectrpc/go:v1.21.1
    out: ../gen
    opt: paths=source_relative
```

Require the runtime modules in `go.mod`, with their `go.sum` entries:
`google.golang.org/protobuf`, and `connectrpc.com/connect` for Connect code.
Import the generated packages by their module path:

```go
import greetv1 "example.com/shop/gen/greet/v1"
```

```console
bsmr go toolchain
bsmr build //cmd/greeter:bin
```

Go synchronization builds the outputs and shows their files to `go list` at
`out`, so the Go command reports the generated packages like any other. Another
module that reaches this one through `replace` or `go.work` imports the same
packages. Run
`bsmr go sync` after you add an import of a generated package or add or remove
a `.proto` file, as after any other change to the package graph. See the
[Go guide](../go/native.md).

Two entries must not write the same file. Give each generator its own `out`, or
options that produce different file names.

## Check the interface

Each library has two check targets. They are not part of the library's default
output, so a finding never blocks a build.

```console
bsmr build "//proto:proto[lint]"
bsmr build "//proto:proto[breaking]" -c protobuf.breaking_against=$(git rev-parse main)
```

`[lint]` runs `buf lint` and `[breaking]` runs `buf breaking`. Both read their
rules from the `lint` and `breaking` sections of `buf.yaml`. A finding fails
the target and prints buf's message.

`[breaking]` compares the working tree with the `buf.yaml` directory of one
commit. Name the commit by its full id. A branch name is rejected, because the
result is cached by commit. The target exists only when a baseline is set. See
[`[protobuf]`](../../../reference/configuration.md#protobuf-tools-and-checks)
for the `.bsmr` keys.

## Caching

Every output is keyed by the content of its `.proto` files, the pinned tools
and the options. An unchanged interface is a cache hit in any checkout that
shares a cache, and a changed `.proto` file rebuilds only what consumes its
generated code.

## Current boundary

- `buf.yaml` `deps` need a `buf.lock` beside it that pins every one of them. A
  dependency that `buf.lock` does not pin fails the library with an error that
  names it; run `buf dep update`. BSMR fetches each locked module once, checks
  it against its digest, and compiles with no network after that.
  A dependency's files are imports: no output generates code for them.
- `managed` mode in `buf.gen.yaml` is not supported.
- A module may set only `path` and `name`. Modules must not contain each other.
- `[breaking]` reads the commit through the host `git`, and the project root
  must be the Git repository root.
- Pinned archives are extracted with the host `tar`.
- Editors and `go mod tidy` do not see generated files. `bsmr build --out`
  copies an output to a path.

A complete project is in
[`examples/connect-microservices`](https://github.com/dedalus-labs/bsmr/tree/main/examples/connect-microservices).
The design is [RFC 0006](https://github.com/dedalus-labs/bsmr/blob/main/docs/rfcs/0006-protobuf.md).
