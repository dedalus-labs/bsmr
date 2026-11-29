<!-- ===----------------------------------------------------------------------=== -->
<!-- Upstream-Source: facebook/buck2@1560aca2002865cd73d7cafb22c705cfb640b2bc -->
<!-- Modifications Copyright (c) 2026 Dedalus Labs, Inc. and its contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- ===----------------------------------------------------------------------=== -->

# Remote execution with Buildbarn

This example runs Bessemer remote execution and remote action caching against [Buildbarn](https://github.com/buildbarn/bb-remote-execution).

## Start Buildbarn

Configure a Buildbarn deployment (such as [bb-deployments](https://github.com/buildbarn/bb-deployments)) exposing `bb-storage` on `127.0.0.1:8980` with a worker whose `instanceNamePrefix` matches `instance_name` in `.bsmr` (`hardlinking` by default, or `fuse` for FUSE workers).

Buildbarn executes actions in an empty environment unless the client or worker sets `PATH`. Add `environmentVariables` to your Buildbarn worker runner entry:

```jsonnet
environmentVariables: {
  PATH: '/bin:/usr/bin:/usr/local/bin',
},
```

Match the worker's `platform.properties` to `remote_execution_properties` in `platforms/defs.bzl`. If your worker requires `container-image`, add the exact `container-image` string to `remote_execution_properties`.

## Build the example

Run the remote execution round-trip from this directory:

```console
bsmr build //tests:tests
```

To verify remote action cache hits, clear checkout state and build again:

```console
bsmr clean
bsmr build //tests:tests
```
