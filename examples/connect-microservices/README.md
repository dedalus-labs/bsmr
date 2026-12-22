<!-- ===----------------------------------------------------------------------=== -->
<!-- Copyright (c) 2026 Dedalus Labs, Inc. and its contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- ===----------------------------------------------------------------------=== -->

<!-- Walks through two Go services and a TypeScript client generated from one proto directory. -->

# Connect microservices

Two Go services and a TypeScript client share one `proto/` directory. Bessemer
generates their [Connect](https://connectrpc.com) code at build time. The
project commits no generated file and publishes no client package.

| Path | What it is |
| --- | --- |
| `proto/` | The only definition of both service interfaces, with `buf.yaml` and `buf.gen.yaml` |
| `services/greeter/` | A Go service that serves `GreeterService` and calls the catalog |
| `services/catalog/` | A Go service that serves `CatalogService` and calls the greeter |
| `web/` | A TypeScript package that calls the greeter |

There is no build file. `bsmr targets //proto:` lists what `buf.yaml` and
`buf.gen.yaml` declare:

```console
root//proto:connect-go
root//proto:es
root//proto:go
root//proto:proto
```

## Set up

The breaking-change check reads the project's own Git history, so copy the
example out of this repository and commit it.

```console
cp -r examples/connect-microservices ~/shop
cd ~/shop
git init --initial-branch=main
git add --all
git commit --message baseline
bsmr go toolchain
```

## Build and run

```console
bsmr build //services/catalog:bin //services/greeter:bin
bsmr build web
```

The first build synchronizes the Go module. It builds `//proto:go` and
`//proto:connect-go` and shows their files to `go list` at `gen/`, where
`buf.gen.yaml` points. The web package receives `//proto:es` at `web/src/gen/`.
Neither directory exists in the checkout.

Run each service in its own terminal, then call the greeter.

```console
bsmr run //services/catalog:bin
```

```console
bsmr run //services/greeter:bin
```

```console
curl --header "Content-Type: application/json" --data '{"name": "Ada"}' http://127.0.0.1:8081/shop.greeter.v1.GreeterService/Greet
```

```json
{"greeting":"Hello, Ada. Today's pick is oolong."}
```

`web/src/index.ts` makes the same call through the generated TypeScript client.

## Change the interface

Add a field to `GreetRequest` in `proto/shop/greeter/v1/greeter.proto`:

```proto
message GreetRequest {
  string name = 1;
  string locale = 2;
}
```

Build again. Both clients are regenerated from the same file in the same build.

```console
bsmr build //services/greeter:bin web
```

`bsmr build //proto:go --show-output` prints the directory that now holds
`Locale` in `shop/greeter/v1/greeter.pb.go`, and `//proto:es` holds `locale` in
`shop/greeter/v1/greeter_pb.ts`. Go code can call `GetLocale()` and TypeScript
code can set `locale` without another step.

Rename a field instead and the build fails in each language at the stale use,
because no old client exists to hide the change.

## Check the interface

`[lint]` and `[breaking]` are separate targets. A finding never blocks a build
of the services.

```console
bsmr build "//proto:proto[lint]"
bsmr build "//proto:proto[breaking]" -c protobuf.breaking_against=$(git rev-parse main)
```

The added field passes both. Now change the type of `name`:

```proto
message GreetRequest {
  int32 name = 1;
}
```

```console
bsmr build "//proto:proto[breaking]" -c protobuf.breaking_against=$(git rev-parse main)
```

```
shop/greeter/v1/greeter.proto:21:3:Field "1" with name "name" on message "GreetRequest" changed type from "string" to "int32".
```

The check compares the working tree with the committed interface, using the
`breaking` rules in `proto/buf.yaml`.

## Add a file, a service or an import

A new `.proto` file adds Go packages to the module, and a Go file that starts
importing a generated package adds an edge to its graph. Synchronize the module
once after either change, as after any new import:

```console
bsmr go sync
```
