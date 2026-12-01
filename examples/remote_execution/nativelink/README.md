<!-- ===----------------------------------------------------------------------=== -->
<!-- Upstream-Source: facebook/buck2@1560aca2002865cd73d7cafb22c705cfb640b2bc -->
<!-- Modifications Copyright (c) 2026 Dedalus Labs, Inc. and its contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- ===----------------------------------------------------------------------=== -->

# Remote execution with NativeLink

This example runs Bessemer remote execution and remote action caching against [NativeLink](https://github.com/TraceMachina/nativelink).

## Start NativeLink

Download a pinned NativeLink release binary (tested with `v1.9.0`) from the [NativeLink releases page](https://github.com/TraceMachina/nativelink/releases) and start it with `nativelink.json`:

```console
nativelink nativelink.json
```

`nativelink.json` starts the REAPI CAS, ActionCache, Execution, Capabilities, and ByteStream services on `127.0.0.1:50051` for `instance_name = main`, plus a local worker advertising `OSFamily = linux`.

## Build the example

Run the remote execution round-trip from this directory:

```console
bsmr build //tests:tests
```

`stage1`, `stage2`, and `stage4` execute remotely on NativeLink, while `stage3` executes locally to test downloading and re-uploading artifacts.

To verify remote action cache hits, clear the checkout state and build again:

```console
bsmr clean
bsmr build //tests:tests
```

Run `bsmr log what-ran --format json` after each build to inspect remote execution (`"executor":"Re"`) and remote cache hits (`"executor":"Cache"`).
