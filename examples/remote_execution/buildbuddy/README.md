<!-- ===----------------------------------------------------------------------=== -->
<!-- Upstream-Source: facebook/buck2@1560aca2002865cd73d7cafb22c705cfb640b2bc -->
<!-- Modifications Copyright (c) 2026 Dedalus Labs, Inc. and its contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- ===----------------------------------------------------------------------=== -->

# Remote execution with BuildBuddy

This example runs Bessemer remote execution and remote action caching against [BuildBuddy](https://www.buildbuddy.io/).

## Self-hosted BuildBuddy

Start Redis, `buildbuddy-enterprise`, and `buildbuddy-executor` (tested with `v2.327.0`) listening for gRPC on `127.0.0.1:1985` with `remote_execution.enable_remote_exec: true` and bare or container execution enabled.

Run the remote execution round-trip from this directory:

```console
bsmr build //tests:tests
```

To verify remote action cache hits, clear checkout state and build again:

```console
bsmr clean
bsmr build //tests:tests
```

## BuildBuddy Cloud

Switch `.bsmr` to the commented TLS and API-key lines, set `BUILDBUDDY_ENDPOINT` and `BUILDBUDDY_API_KEY`, add `container-image` to `remote_execution_properties` in `platforms/defs.bzl`, and run `bsmr kill` before rebuilding.
