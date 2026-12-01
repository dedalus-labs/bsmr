<!-- ===----------------------------------------------------------------------=== -->
<!-- Copyright (c) 2026 Dedalus Labs, Inc. and its contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- ===----------------------------------------------------------------------=== -->

<!-- Documents the containerized fault-injection harness for Bessemer and NativeLink. -->

# Bessemer + NativeLink fault-injection harness

This harness tests `bsmr`, its full CLI surface (`test/golden/run.ts`), and its REAPI v2 remote cache and execution integration against NativeLink `v1.9.0` in a containerized environment under concurrency, daemon kills, and external fault injection.

## Topology

- **`nativelink`**: One NativeLink `v1.9.0` container serving REAPI CAS, ActionCache, Execution, Capabilities, ByteStream, and an in-container local worker (`OSFamily = linux`), persisted on a named volume across restarts.
- **`gitserver`**: `git daemon` serving `lib.git`, a bare repository tagged `v1.0.0`, `v1.1.0` and `v2.0.0` (`gitserver/`).
- **`registry`**: A digest-pinned `registry:2` whose storage is seeded at image build with `harness/base` tagged `1.0.0`, `1.1.0` and `2.0.0` (`registry/`).
- **`client1`, `client2`, `client3`**: Three client containers, each running `bsmr` (plus `bsmr-cargo`), its own per-client `bsmrd` daemon, its own isolated checkout and local cache, pre-warmed offline caches for `test/golden/run.ts`, and a JSON-RPC 2.0 client agent listening on `/clients/<name>.sock`.
- **`driver`**: One concurrent state-machine driver coordinating the three clients over `/clients` and checking every property via structured assertion events and process exit codes.

Each client runs four concurrent workloads:

1. **REAPI + daemon workload (`fixture/`)**: Builds the same small offline multi-language project across four deterministic commits (`v0..v3`) against NativeLink:
   - **Rust crate**: `//rust:math` (`rust_library`) and `//rust:app` (`rust_binary`).
   - **Go package**: `//go:app` (`go_bootstrap_binary` compiling `go.mod`, `pkg/calc.go`, and `main.go`).
   - **Genrule chain**: `//genrule:stage1` (remote) -> `//genrule:stage2` (`bsmr_test_local_exec` with remote cache upload and >64 KiB payload to exercise ByteStream streaming) -> `//genrule:stage3` (remote, executing `//rust:app`, `//go:app`, and hashing `stage2`).
   - `[bsmr_re_client]` sets `max_total_batch_size = 65536` so every build exercises both batch CAS RPCs (`BatchUpdateBlobs`/`BatchReadBlobs`) and streaming RPCs (`ByteStream::Write`/`ByteStream::Read`).
2. **Native Cargo workspace (`fixtures/cargo/`)**: Builds a Cargo workspace with no build rules: a library, a crate whose `build.rs` generates code, and a binary using both, committed beside a 32 MiB `web/public/` directory that no crate reads. Build scripts and links run in Bubblewrap namespaces, so the clients and the driver get `SYS_ADMIN` and unconfined seccomp, AppArmor and system paths. The Rust toolchain archives are fetched while the images build.
3. **Dependency pins (`fixtures/deps/`)**: A `bsmr.toml` requires `lib` from `git://gitserver/lib.git` and `base` from the registry at `^1`. bsmr reaches a registry over plain HTTP only on loopback, so each client forwards `127.0.0.1:5000` to the registry (`client/registry_proxy.py`). Under faults, clients run `bsmr deps update` and `bsmr deps verify` in a private copy of the project.
4. **Golden-path CLI loop (`test/golden/run.ts`)**: Runs `node /workspace/repo/test/golden/run.ts /usr/local/bin/bsmr` in a continuous loop on every client container (`bsmr init`, genrule, Rust, Go, Python, TypeScript, `deps`, `--show-output={plain,simple,json}`, `run`, `test`, `targets`, `query`, `clean`, `kill`, `go toolchain/sync`, and e2e suites), using pre-warmed offline caches baked at image build time.

## Properties

Every property is checked by the driver in `driver/src/`:

1. **Correctness** (`successful build outputs match reference local build bytes`, `bsmr build leaves project working tree clean`): every successful build produces output bytes whose SHA-256 and size equal a reference local-only build of the same commit, and leaves the project working tree clean.
2. **Cache integrity** (`materialized output bytes match action declared output digest`, `remote cache hit yields bytes matching declared output digest`): every materialized artifact matches its action's declared output digest from `--build-report`, including remote cache hits after NativeLink restarts or mid-upload faults.
3. **Daemon crash safety** (`rebuild after mid-build daemon SIGKILL produces correct outputs`): SIGKILLing `bsmrd` mid-build and rebuilding without `bsmr clean` produces byte-identical outputs and healthy local daemon state.
4. **Concurrency** (`concurrent clients building same commit never corrupt outputs`): concurrent clients building and writing the same action keys never corrupt each other's outputs.
5. **Liveness** (`system recovers once faults stop`, `with faults paused a build completes with correct outputs`, `with faults paused all baseline golden-path steps complete cleanly`): once faults pause, NativeLink and all clients recover, full REAPI builds complete with verified outputs, and every baseline golden-path step passes again.
6. **Network fault safety** (`failed build under faults exits without panic or crash signal`, `failed build under faults reports a clear error message`): network faults between clients and NativeLink either fail the build cleanly with a clear error message or succeed with exact reference outputs, never succeeding with corrupt outputs.
7. **Golden-path CLI safety** (`golden-path step never produces wrong outputs under faults`, `failed golden-path step under faults exits without panic or crash signal`, `failed golden-path step under faults reports a clear error message`): every golden-path step in `test/golden/run.ts` that succeeds with faults paused either also succeeds under faults, or fails cleanly with a clear error and never with wrong outputs.
8. **Native Cargo frontend** (`native Cargo build outputs match the reference build`, `no crate source snapshot holds files outside its crate's path`, `with faults paused a native Cargo build completes with correct outputs`): every successful native build of the Cargo workspace matches the driver's reference bytes, and each crate's source snapshot under `~/.bsmr/checkouts` holds only that crate's directory and the files of its ancestor directories.
9. **Dependency pins** (`dependency update under faults locks the fault-free pins`, `a failed dependency command under faults exits cleanly with a clear error`, `with faults paused bsmr deps update then deps verify succeed`, `a build refetches the locked Git commit after its cache is deleted`, `a tampered Git tree in bsmr.lock fails closed with a clear error`, `a registry manifest that does not match its digest fails closed with a clear error`): every lock written under faults equals the lock written before faults, which pins `v1.1.0` and `1.1.0`. With faults paused, a build fetches the locked tag again after `~/.bsmr/git-v1` is deleted, a lock whose Git tree was edited fails verification and names the tree, and a registry that serves a manifest whose bytes differ from its reported digest fails `bsmr deps update`.
10. **Cache across daemon restarts** (`with faults paused a rebuild after a daemon restart runs no local actions`): with faults paused, building the Cargo workspace, running `bsmr kill`, and building it again restores every action from the local action cache; the second build's summary reports `local: 0`.
11. **Fresh clone setup** (`with faults paused a fresh clone builds its Go binary without a manual toolchain step`): with faults paused, a fresh clone of a Go module whose `go.mod` pins `toolchain go1.26.1`, built under an empty home, builds `//cmd/hello:bin` and the binary runs. Go SDK archives come from the pre-warmed offline caches.


## Usage

Build all `linux/amd64` images:

```bash
test/harness/scripts/build.sh
```

Run the local verification loop (writes structured JSON assertion events and verifies zero failed properties):

```bash
test/harness/scripts/local-run.sh 60
```

The run ends when the driver exits, after its fault-free checks. The `Harness` workflow (`ci/harness.ts`) runs both scripts with a 600-second workload on pull requests that change `test/harness/**` and nightly on `main`, and fails when any `always` property fails.
