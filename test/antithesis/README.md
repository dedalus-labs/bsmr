<!-- ===----------------------------------------------------------------------=== -->
<!-- Copyright (c) 2026 Dedalus Labs, Inc. and its contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- ===----------------------------------------------------------------------=== -->

<!-- Documents the Antithesis fault-injection harness for Bessemer and NativeLink. -->

# Bessemer + NativeLink Antithesis harness

This harness tests `bsmr`, its full CLI surface (`test/golden/run.ts`), and its REAPI v2 remote cache and execution integration against NativeLink `v1.9.0` under Antithesis deterministic simulation and fault injection.

## Topology

- **`nativelink`**: One NativeLink `v1.9.0` container serving REAPI CAS, ActionCache, Execution, Capabilities, ByteStream, and an in-container local worker (`OSFamily = linux`), persisted on a named volume across restarts.
- **`client1`, `client2`, `client3`**: Three faulted client containers, each running an instrumented `bsmr` binary (plus `bsmr-cargo`), its own per-client `bsmrd` daemon, its own isolated checkout and local cache, pre-warmed offline caches for `test/golden/run.ts`, and an instrumented JSON-RPC 2.0 client agent listening on `/clients/<name>.sock`.
- **`driver`** (fault-excluded via `--fault-exclusions '^driver$'`): One instrumented Hegel concurrent state machine driving the three clients over `/clients` and asserting all properties via the Antithesis Rust SDK.

Each client runs two concurrent workloads under faults:

1. **REAPI + daemon workload (`fixture/`)**: Builds the same small offline multi-language project across four deterministic commits (`v0..v3`) against NativeLink:
   - **Rust crate**: `//rust:math` (`rust_library`) and `//rust:app` (`rust_binary`).
   - **Go package**: `//go:app` (`go_bootstrap_binary` compiling `go.mod`, `pkg/calc.go`, and `main.go`).
   - **Genrule chain**: `//genrule:stage1` (remote) -> `//genrule:stage2` (`bsmr_test_local_exec` with remote cache upload and >64 KiB payload to exercise ByteStream streaming) -> `//genrule:stage3` (remote, executing `//rust:app`, `//go:app`, and hashing `stage2`).
   - `[bsmr_re_client]` sets `max_total_batch_size = 65536` so every build exercises both batch CAS RPCs (`BatchUpdateBlobs`/`BatchReadBlobs`) and streaming RPCs (`ByteStream::Write`/`ByteStream::Read`).
2. **Golden-path CLI loop (`test/golden/run.ts`)**: Runs `node /workspace/repo/test/golden/run.ts /usr/local/bin/bsmr` in a continuous loop on every client container (`bsmr init`, genrule, Rust, Go, Python, TypeScript, `deps`, `--show-output={plain,simple,json}`, `run`, `test`, `targets`, `query`, `clean`, `kill`, `go toolchain/sync`, and e2e suites), using pre-warmed offline caches baked at image build time.

## Properties

Every property is asserted with the Antithesis Rust SDK in `driver/src/main.rs`:

1. **Correctness** (`successful build outputs match reference local build bytes`, `bsmr build leaves project working tree clean`): every successful build produces output bytes whose SHA-256 and size equal a reference local-only build of the same commit, and leaves the project working tree clean.
2. **Cache integrity** (`materialized output bytes match action declared output digest`, `remote cache hit yields bytes matching declared output digest`): every materialized artifact matches its action's declared output digest from `--build-report`, including remote cache hits after NativeLink restarts or mid-upload faults.
3. **Daemon crash safety** (`rebuild after mid-build daemon SIGKILL produces correct outputs`): SIGKILLing `bsmrd` mid-build and rebuilding without `bsmr clean` produces byte-identical outputs and healthy local daemon state.
4. **Concurrency** (`concurrent clients building same commit never corrupt outputs`): concurrent clients building and writing the same action keys never corrupt each other's outputs.
5. **Liveness** (`system recovers once faults stop`, `with faults paused a build completes with correct outputs`, `with faults paused all baseline golden-path steps complete cleanly`): once faults pause in the `eventually` rule, NativeLink and all clients recover, full REAPI builds complete with verified outputs, and every baseline golden-path step passes again.
6. **Network fault safety** (`failed build under faults exits without panic or crash signal`, `failed build under faults reports a clear error message`): network faults between clients and NativeLink either fail the build cleanly with a clear error message or succeed with exact reference outputs, never succeeding with corrupt outputs.
7. **Golden-path CLI safety** (`golden-path step never produces wrong outputs under faults`, `failed golden-path step under faults exits without panic or crash signal`, `failed golden-path step under faults reports a clear error message`): every golden-path step in `test/golden/run.ts` that succeeds with faults paused either also succeeds under faults, or fails cleanly with a clear error and never with wrong outputs.

## Usage

Build all `linux/amd64` images and run `snouty validate`:

```bash
test/antithesis/scripts/build.sh
```

Run the local verification loop (writes SDK events to a temporary directory and checks assertions and the `eventually` rule):

```bash
test/antithesis/scripts/local-run.sh 90
```

Launch an Antithesis run (`resilient` or `high_availability`):

```bash
test/antithesis/scripts/launch.sh resilient 12
test/antithesis/scripts/launch.sh high_availability 24
```
