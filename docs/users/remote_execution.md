---
id: remote_execution
title: Remote execution
---
<!-- ===----------------------------------------------------------------------=== -->
<!-- Upstream-Source: facebook/buck2@1560aca2002865cd73d7cafb22c705cfb640b2bc -->
<!-- Modifications Copyright (c) 2026 Dedalus Labs, Inc. and its contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- ===----------------------------------------------------------------------=== -->

# Remote execution

Bessemer executes build actions and shares action cache entries over [Bazel's Remote Execution API (REAPI) v2](https://github.com/bazelbuild/remote-apis).

Bessemer supports four REAPI backends:

- **[NativeLink](https://github.com/TraceMachina/nativelink)** (recommended default): single Rust binary for CAS, ActionCache, scheduler, and worker.
- **[Buildbarn](https://github.com/buildbarn/bb-remote-execution)**: modular Go services for container-based worker fleets.
- **[BuildBuddy](https://www.buildbuddy.io/)**: self-hosted or managed REAPI server and executor with a web UI.
- **[EngFlow](https://www.engflow.com/)**: managed REAPI service with mTLS client authentication (end-to-end runs require an EngFlow account).

Runnable project configurations live under [examples/remote_execution](https://github.com/dedalus-labs/bsmr/tree/main/examples/remote_execution).

## Quick start with NativeLink

This procedure starts a local NativeLink server and runs a remote build with remote caching.

### Prerequisites

- Install `bsmr` on your `PATH`.
- Download a `nativelink` release binary (tested with `v1.9.0`) from the [NativeLink releases page](https://github.com/TraceMachina/nativelink/releases).

### Run a remote build

1. Start NativeLink with the example configuration in [examples/remote_execution/nativelink/nativelink.json](https://github.com/dedalus-labs/bsmr/blob/main/examples/remote_execution/nativelink/nativelink.json):

   ```console
   cd examples/remote_execution/nativelink
   nativelink nativelink.json
   ```

   This configuration binds the CAS, ActionCache, Execution, Capabilities, and ByteStream services to `127.0.0.1:50051` for `instance_name = main`, and registers a local worker advertising `OSFamily = linux`.

2. Confirm the `.bsmr` configuration in the project root:

   ```ini
   [project]
   root = .

   [cells]
   root = .

   [bsmr_re_client]
   address = grpc://127.0.0.1:50051
   instance_name = main

   [build]
   execution_platforms = root//platforms:platforms
   ```

3. Run the first remote build:

   ```console
   bsmr build //tests:tests
   ```

   The summary reports remote executions (`remote: 3, local: 1`). Run `bsmr clean` and `bsmr build //tests:tests` again. With local cache writes enabled and entries retained, expect local hits for all four actions (`cached: 4, remote: 0, local: 0`). Run `bsmr log what-ran --format json` to inspect per-action executors (`"Re"`, `"Cache"`, and `"Local"`). To see remote action cache hits from a second machine, follow [Share one server across machines](https://github.com/dedalus-labs/bsmr/tree/main/examples/remote_execution/nativelink#share-one-server-across-machines).

### Remote caching with the default platform

To execute actions locally while reading from and uploading to a remote REAPI cache, add `[bsmr_re_client]` to `.bsmr` without setting `[build] execution_platforms`:

```ini
[bsmr_re_client]
cas_address = grpc://127.0.0.1:50051
action_cache_address = grpc://127.0.0.1:50051
instance_name = main
```

When `[bsmr_re_client]` configures an endpoint address, `prelude//platforms:default` enables remote cache reads and local cache uploads automatically. Cache-only builds do not require `engine_address`; Bessemer queries `Capabilities.GetCapabilities` on `cas_address` when `engine_address` is unset. An address's scheme sets its transport: `grpc://` is plaintext and `grpcs://` is TLS.

You can also set `address` as a shorthand when the same endpoint serves CAS and ActionCache. To disable automatic per-action upload opt-in while keeping remote cache reads, set `[bsmr] default_allow_cache_upload = false`.

## How the local and remote caches combine

Bessemer keeps a machine-wide local action cache under `~/.bsmr/action-v1` (see
[Caching and hermeticity](../concepts/caching.md)). With `[bsmr_re_client]` configured, every
cacheable action uses the enabled cache readers: local first, then remote on a local miss.

- **Local hit:** Bessemer skips the remote ActionCache query. Missing output bytes can still
  be fetched from the remote CAS when needed.
- **Remote hit or remote execution:** eligible results are recorded locally when local cache
  writes and the action's local upload policy allow it. Bessemer stores output digests without
  downloading output files. It fetches those bytes when a later action or the requested target needs them.
- **Local execution:** eligible results and their bytes are stored locally when local writes
  and the action's local upload policy allow it. Remote uploads depend separately on the remote upload policy.

Local publication requires successful, cacheable results with supported outputs. For example,
symlink output roots and platform-specific Python wheels are not stored locally.
After a restart, local reads can reuse published entries that remain in the cache.
These hits skip remote ActionCache queries, but still need remote CAS access for any missing output bytes.

Adding or removing `[bsmr_re_client]` does not change action digests, so locally cached results
stay valid across the change. With the remote removed, a local entry whose output bytes were
never downloaded is a miss and the action runs again, because nothing else can supply its bytes.

An action-cache entry can outlive its blobs in the remote CAS.
If Bessemer needs an evicted blob and cannot reuse it locally, the download fails with a not-found error.
An output file that the build never materializes does not trigger that download.

### Verify blobs on the server

Configure the server to check that every uploaded blob matches its digest, so a corrupt upload is
rejected when it is written rather than served to other machines. The example
[nativelink.json](https://github.com/dedalus-labs/bsmr/blob/main/examples/remote_execution/nativelink/nativelink.json)
wraps its CAS in a NativeLink `verify` store with `verify_size` and `verify_hash` enabled.

## Client configuration in `.bsmr`

Configure the REAPI client under `[bsmr_re_client]` in the project root `.bsmr`. Bessemer reads `[bsmr_re_client]` when the daemon starts. After changing these keys, run `bsmr kill` so the next build reconnects with the updated settings.

### Connection and authentication keys

- `address`: default gRPC endpoint used for execution, action cache, and CAS when per-service addresses are unset. `grpc://` connects in plaintext and `grpcs://` over TLS, as in Bazel. Without a scheme, or with `dns:`, `ipv4:` or `ipv6:`, `tls` decides. `http://` and `https://` are rejected. Supports `$VAR` environment variable substitution.
- `engine_address`: overrides `address` for the REAPI Execution service (and `Capabilities` when set). Optional for cache-only builds (`remote_enabled = False`), which query `Capabilities` on `cas_address`.
- `action_cache_address`: overrides `address` for the REAPI ActionCache service.
- `cas_address`: overrides `address` for the REAPI ContentAddressableStorage and ByteStream services.
- `tls`: enables TLS for addresses without a `grpc://` or `grpcs://` scheme (`true` by default). A `tls` value that contradicts the addresses' scheme, or addresses that mix `grpc://` and `grpcs://`, are errors.
- `tls_ca_certs`: path to a PEM-encoded CA certificate bundle. Uses system root certificates when unset. Supports `$VAR` substitution.
- `tls_client_cert`: path to a PEM file containing the client certificate chain and private key for mTLS. Supports `$VAR` substitution.
- `http_headers`: comma-separated `Header: Value` pairs attached as gRPC metadata on every request. Supports `$VAR` substitution.
- `credential_helper`: path to a [credential helper](#credential-helpers) that supplies request headers. A relative path resolves against the project root. Setting it together with an `Authorization` entry in `http_headers` is an error.
- `instance_name`: REAPI `instance_name` sent on execution, action cache, CAS, and capabilities requests.
- `capabilities`: queries `Capabilities.GetCapabilities` on startup (`true` by default).
- `override_use_case`: overrides the `remote_execution_use_case` set by execution platforms.

### Tuning and connection pool keys

- `max_decoding_message_size`: maximum decoded gRPC message size in bytes (defaults to `2 * max_total_batch_size`). Must be at least `max_total_batch_size`.
- `max_total_batch_size`: maximum cumulative byte size for batch CAS reads and writes (default `4000000`, capped by server capabilities).
- `max_concurrent_uploads_per_action`: maximum concurrent CAS upload requests per action.
- `find_missing_blobs_batch_size`: maximum digests per `FindMissingBlobs` RPC (default `100`).
- `cas_ttl_secs`: assumed CAS blob lifetime in seconds after touch (default `10800`).
- `execution_concurrency_limit`: maximum concurrent remote executions (default `400`).
- `grpc_keepalive_time_secs`: HTTP/2 keepalive ping interval in seconds (default `30`).
- `grpc_keepalive_timeout_secs`: HTTP/2 keepalive acknowledgement timeout in seconds (default `10`).
- `grpc_keepalive_while_idle`: sends HTTP/2 keepalive pings on idle connections (`true` by default).
- `min_connections`: minimum HTTP/2 connections per host in the pool (default `1`).
- `max_connections`: maximum HTTP/2 connections per host in the pool (default `100`).
- `max_concurrency_per_connection`: maximum concurrent streams per HTTP/2 connection (default `100`).

### Credential helpers

A credential helper supplies short-lived credentials, such as an OIDC token, that a static `http_headers` value cannot. Bessemer speaks the [credential helper protocol](https://github.com/EngFlow/credential-helper-spec) that Bazel uses, so existing helpers work unchanged:

```ini
[bsmr_re_client]
address = grpcs://cache.example.com
credential_helper = tools/credential-helper
```

Before a request to an address, Bessemer runs `<credential_helper> get` with `{"uri": "<address>"}` on standard input. The helper prints the headers to attach and, optionally, when they expire:

```json
{"headers": {"Authorization": ["Bearer <token>"]}, "expires": "2026-12-03T18:00:00Z"}
```

Bessemer reuses the headers until 30 seconds before `expires`, then runs the helper again. Without `expires`, it runs the helper before every request. Concurrent requests share one helper run. The helper inherits the daemon's environment.

If the helper exits with a failure status, or prints output that does not match the protocol, the request fails with an error that names the helper and its exit status or the protocol violation. Bessemer never sends the request without the helper's headers.

### Digest algorithms

Bessemer hashes artifacts with `SHA256` by default. To select another algorithm supported by your server, set `digest_algorithms` under `[bsmr]`:

```ini
[bsmr]
# Comma-separated list from SHA256, SHA1, BLAKE3, or BLAKE3-KEYED.
digest_algorithms = SHA256
```

## Sharing cache hits across machines

An action digest includes its output paths, and every output path contains the [isolation dir](../concepts/glossary.md#isolation-dir). Two machines share remote cache hits only when they build with the same isolation dir. Leave `--isolation-dir` unset on developer machines and in CI, or set it to the same name everywhere.

## Execution platform configuration

When `[build] execution_platforms` is unset or set to `prelude//platforms:default`, Bessemer automatically enables `remote_cache_enabled = True` and `allow_cache_uploads = True` whenever `[bsmr_re_client]` configures an endpoint address.

For remote execution or custom cache settings, set `[build] execution_platforms` in `.bsmr` to a target that returns `ExecutionPlatformRegistrationInfo`. If `[bsmr_re_client]` configures an address and the selected platform leaves both `remote_enabled = False` and `remote_cache_enabled = False`, the build fails with an input error rather than ignoring `[bsmr_re_client]`. Inside `CommandExecutorConfig`, configure these fields:

- `remote_enabled`: set `True` to allow remote execution.
- `local_enabled`: set `True` to allow `local_only` actions or hybrid execution.
- `remote_cache_enabled`: enables remote action cache lookups (defaults to `remote_enabled`).
- `use_limited_hybrid`: set `True` to route eligible actions remotely without racing local execution.
- `remote_execution_properties`: dictionary of REAPI platform property pairs, such as `{"OSFamily": "linux"}`. Bessemer sends these properties on both `Action.platform` (REAPI v2.2) and `Command.platform`.
- `remote_execution_use_case`: string identifier attached to execution requests (required when `remote_enabled = True`).
- `remote_output_paths`: output path mode (`"output_paths"`, `"strict"`, or `"compatibility"`). Use `"output_paths"` for REAPI v2.1+ servers.
- `allow_cache_uploads`: set `True` to upload locally executed action results to the remote action cache (default `False`).

See [examples/remote_execution/nativelink/platforms/defs.bzl](https://github.com/dedalus-labs/bsmr/blob/main/examples/remote_execution/nativelink/platforms/defs.bzl) for a complete rule definition.

## Other supported servers

### Buildbarn

Use [examples/remote_execution/buildbarn](https://github.com/dedalus-labs/bsmr/tree/main/examples/remote_execution/buildbarn) with a [Buildbarn](https://github.com/buildbarn/bb-deployments) cluster exposing `bb-storage` on port `8980`:

```ini
[bsmr_re_client]
address = grpc://127.0.0.1:8980
instance_name = hardlinking
```

Set `instance_name` to match the worker's `instanceNamePrefix` (`hardlinking` or `fuse`), and match `remote_execution_properties` to the worker's `platform.properties`. Buildbarn runs actions in an empty environment unless `PATH` is provided, so configure `environmentVariables: { PATH: '/bin:/usr/bin:/usr/local/bin' }` on the Buildbarn runner entry.

### BuildBuddy

Use [examples/remote_execution/buildbuddy](https://github.com/dedalus-labs/bsmr/tree/main/examples/remote_execution/buildbuddy) for either self-hosted BuildBuddy or BuildBuddy Cloud.

For a local self-hosted `buildbuddy-enterprise` and `buildbuddy-executor` instance (tested with `v2.327.0`) backed by Redis on `127.0.0.1:1985`:

```ini
[bsmr_re_client]
address = grpc://127.0.0.1:1985
```

For BuildBuddy Cloud, use a `grpcs://` address, set `address` and `http_headers` using environment variables, and add `container-image` to `remote_execution_properties` in `platforms/defs.bzl`:

```ini
[bsmr_re_client]
address = $BUILDBUDDY_ENDPOINT
http_headers = x-buildbuddy-api-key:$BUILDBUDDY_API_KEY
```

### EngFlow

Use [examples/remote_execution/engflow](https://github.com/dedalus-labs/bsmr/tree/main/examples/remote_execution/engflow) with an EngFlow cluster endpoint and mTLS client certificate:

```ini
[bsmr_re_client]
address = $ENGFLOW_ENDPOINT
tls_client_cert = $ENGFLOW_CERTIFICATE
```

EngFlow does not provide a free self-hosted server, so an end-to-end EngFlow build requires an EngFlow account and client certificate. Bessemer CI validates that the EngFlow example parses and resolves its execution platform (`bsmr ctargets //tests:tests`).
