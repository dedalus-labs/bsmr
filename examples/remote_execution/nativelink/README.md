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

Run `bsmr log what-ran --format json` after each build to inspect remote execution (`"executor":"Re"`) and cache hits (`"executor":"Cache"`).

## Share one server across machines

One Linux machine runs NativeLink as the shared cache and worker. Other machines point their `.bsmr` at it. NativeLink's REAPI endpoint is plaintext and unauthenticated, so expose it only on a private network or VPN.

### Start the server

On the Linux machine, stop any NativeLink server that is already running. Then run these commands from this directory. Replace `192.0.2.10` with the machine's address on your private network:

```console
sed 's/127.0.0.1:50051/192.0.2.10:50051/' nativelink.json > remote.json
nativelink remote.json
```

The server is ready when it logs `Ready, listening on 192.0.2.10:50051`. The worker API stays on `127.0.0.1:50061`.

### Point a client at it

On the client, set `address` in this directory's `.bsmr` to the same address:

```ini
[bsmr_re_client]
address = grpc://192.0.2.10:50051
instance_name = main
```

Build:

```console
bsmr build //tests:tests
```

On a client with no local results, when the server's action cache is empty, the summary is:

```text
Commands: 4 (cached: 0, remote: 3, local: 1)
```

`stage1`, `stage2`, and `stage4` run on the server. Their results are also recorded in the client's local cache as output digests.
If the server already has results from [Build the example](#build-the-example), the summary is `cached: 3, remote: 0, local: 1`.
