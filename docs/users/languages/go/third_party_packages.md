---
id: third_party_packages
title: Third-Party Packages
---
<!-- ===----------------------------------------------------------------------=== -->
<!-- Upstream-Source: facebook/buck2@1560aca2002865cd73d7cafb22c705cfb640b2bc -->
<!-- Modifications Copyright (c) 2026 Dedalus Labs, Inc. and its contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- ===----------------------------------------------------------------------=== -->


# Third-Party Packages

Bessemer treats third-party packages as ordinary graph nodes and action inputs.
Both vendored and non-vendored Go modules are supported without writing
generated files into the project tree.

For non-vendored modules, update `go.mod` and `go.sum` with standard Go
tooling:

```shell
go get example.com/module@v1.2.3
go mod tidy
bsmr go toolchain
bsmr build //cmd/server:bin
```

During synchronization, Bessemer checks whether `vendor/modules.txt` exists:

- **Vendored modules**: Bessemer runs `go list -mod=vendor` with `GOPROXY=off`
  and compiles packages from the checked-in `vendor/` tree.
- **Non-vendored modules**: Bessemer fetches each module recorded in `go.sum`
  from `GOPROXY` (default `https://proxy.golang.org`) into user state
  (`~/.bsmr/http-v1/go-h1/` and `~/.bsmr/go-mod-v1/`), verifies every `.mod`
  and `.zip` archive against its `go.sum` `h1:` digest, runs
  `go list -mod=readonly` offline against that verified cache, and lowers each
  external module into a cached, `h1:`-verified `go_module_archive` action.

A missing `go.sum` entry or `h1:` checksum mismatch fails closed with an error
naming the affected module and version. Run `go mod tidy` to update `go.sum`.
