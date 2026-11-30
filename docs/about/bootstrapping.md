---
id: bootstrapping
title: Bootstrapping Bessemer
---
<!-- ===----------------------------------------------------------------------=== -->
<!-- Upstream-Source: facebook/buck2@1560aca2002865cd73d7cafb22c705cfb640b2bc -->
<!-- Modifications Copyright (c) 2026 Dedalus Labs, Inc. and its contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- ===----------------------------------------------------------------------=== -->


# Bootstrapping Bessemer

Bessemer's first binary is built with Cargo. Once compiled, its manifest
resolver can load the repository's `BUILD.bsmr` files.

For dependencies on Rust crates from [crates.io](https://crates.io), we use
[reindeer](https://github.com/facebookincubator/reindeer) to automatically
generate `BUILD.bsmr` files.

First, build `bsmr` and its Cargo planner with Cargo:

```sh
cargo build --locked --bin bsmr
cargo +1.98.0 build --locked --manifest-path tools/cargo/Cargo.toml --target-dir target
```

Both binaries land in `target/debug`. `bsmr` runs `bsmr-cargo` from its own
directory for Rust builds. The planner is a separate workspace pinned to Rust
1.98.0, which isolates Cargo's native dependencies from the engine.

Bessemer generates the third-party Rust dependency graph in memory from
`tools/build/third-party/rust/Cargo.toml` and `reindeer.toml` when loading
`bsmr_build//third-party/rust`. No manual bootstrap command or generated
`BUILD.bsmr` file in the repository is required.

Verify that Bessemer can load the dependency graph and build itself directly:

```sh
target/debug/bsmr targets 'bsmr_build//...'
target/debug/bsmr build //:bsmr
```
