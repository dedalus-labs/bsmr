<!-- ===----------------------------------------------------------------------=== -->
<!-- Copyright (c) 2026 Dedalus Labs, Inc. and its contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- ===----------------------------------------------------------------------=== -->

<!-- Documents the native TypeScript cache and action-runtime qualification. -->

# TypeScript cache checks

Run `node test/typescript/cache.ts /path/to/bsmr` from the repository root.
CI runs the same command through Hollywood's `typescript/cache` action, defined
in `ci/typescript/cache.ts`. `localActionPath` sets the nested generated route.
Use short operation names under a subject directory for new local actions.

To test rule edits with an installed binary, pass the source prelude as the
second argument: `node test/typescript/cache.ts /path/to/bsmr prelude`.
The harness copies it into its temporary workspace and selects it in `.bsmr`.
Omit that argument to test the binary's bundled rules.

The fixture compiles with a frozen pnpm install, restores deleted outputs,
checks cached bytes survive output mutation, and rebuilds changed source.
It also runs a bundled Hollywood action from a detached directory to check
relative file inputs, GitHub output records and missing-input failure.

The recorded hashes identify entrypoint files. This fixture tests the action
runtime and cache behavior. GitHub worker lifecycle and generated action
metadata require connected runner qualification.

## Package tests

Run `node test/typescript/test.ts /path/to/bsmr` to check that `bsmr test` runs a
native package's vitest suite. Failing, passing and empty suites must each decide
the exit code. A package without vitest and the workspace root must report
that no tests ran.
Append `prelude` to test this checkout's rules. CI runs it in the same
`typescript/cache` action.

## Package tasks

Run `node test/pnpm/task.ts /path/to/bsmr` to test the binary's embedded `pnpm_task`
rule with a real frozen install and compiler. Append `prelude` to test this
checkout's rules explicitly. Each phase reports its elapsed time. It checks detached code and assets,
individual output selection, warm reuse, clean rebuilds and missing-output errors.
See the [task contract](../prelude/toolchains/pnpm/README.md).

## Rust tool contracts

Run `node test/rust/tools.ts` to exercise the native compiler wrappers
and build-script runner. Real Rust programs verify cfg declarations, error
directives, declared input checks, and failure propagation. This tool-level
suite does not establish automatic Cargo script or macro admission.

## Rust CI caches

The self-host qualification job builds the engine with its pinned nightly
compiler and the Cargo planner with stable Rust. Each compiler has a separate
target directory and cache key. The planner cache owns `tools/cargo/target`.
The job copies the built planner beside the engine before running tests.

Successful pushes to `main` save these caches. Pull requests and merge groups
only restore them. A missing planner cache requires a cold compile. Cargo still
checks the restored dependency outputs before reusing them.

## Rust dependencies

Run `node test/rust/dependencies.ts /path/to/bsmr` with the matching
`bsmr-cargo` beside the binary and Rust 1.97.1 installed. It builds and runs an
executable using a locked registry crate, a nested Git package, and an excluded
path dependency, then verifies
that a warm build runs no compiler actions and leaves the lockfile unchanged.
Pass `1.98.0` as the third argument to qualify that installed toolchain instead.

Run `python3 test/rust/git.py /path/to/bsmr /path/to/runtime.json` on Linux to
check the same boundary with isolated compiler actions. It checks cold execution,
warm reuse and restoration after the Git origin becomes unavailable. The fixture
changes the original checkout after committing, so compilation must use the
locked object bytes rather than those mutable files.

Run `python3 test/rust/identity.py /path/to/bsmr /path/to/runtime.json` to compare
build-script Git queries with the source checkout. It covers hidden files,
relative symlinks, staged and untracked changes, commit-only changes and linked
worktrees. `python3 test/rust/snapshot.py /path/to/bsmr` isolates native symlink
materialization without invoking a compiler.
`python3 test/rust/checkout.py /path/to/bsmr` checks Git recognition with loose
and packed references. Pass `--prelude prelude` to test local rule changes.

Run `node test/rust/selection.ts /path/to/bsmr` to switch profile and feature
settings on one warm target. It checks actual executable behavior, invalid
configuration, lock preservation, and cache reuse when restoring the defaults.

Run `node test/rust/lto.ts /path/to/bsmr` to compare fat, thin, local, and disabled
LTO against Cargo on a three-crate dependency chain. It checks executable
results, compiler flags, edited dependencies, cached profile restoration, and
inline unit tests under release LTO.

Run `node test/rust/libraries.ts /path/to/bsmr` to verify that every declared
library format materializes, including when building a dependent executable.
The test checks Rust and C consumers, source edits, warm reuse, and restoration.

Run `python3 test/rust/tests.py /path/to/bsmr` to compare integration tests and
custom harnesses with Cargo. A second `/path/to/runtime.json` argument selects
the Linux namespace sandbox. The fixture checks
dev features, the newly built binary, package-relative files and test failures.

`python3 -B -m unittest discover -s prelude/git/tools/tests -p '*_test.py'` checks
that ambient Git filters and checkout hooks cannot change pinned sources.

## Release gate

Run `node test/release/gate.ts tools/release/bsmr /path/to/nativelink` from the
repository root with `GH_TOKEN` set, after `CARGO_DIST_TARGET=x86_64-unknown-linux-gnu node ci/distribute.mjs`
builds the candidate. The script downloads the last published Linux x64 release,
checks it against the release's SHA-256 digest, and checks out each binary's own
source tree. Each binary then builds `//:bsmr` three times, interleaved, against a
fresh NativeLink cache that verifies every blob's digest on write.

Each run measures four scenarios: cold, hot, a clean build served by the remote
cache, and a daemon restart. The candidate fails if its median time exceeds the
release's by more than 15%, if its median download exceeds the release's by more
than 10%, or if any restart asks the remote cache anything. The gate also fails
if a remote-hit build restores no action from the remote cache, or if an event log
is truncated, has fewer than two snapshots, or has a missing, invalid or falling
counter. The verdict table goes to the job summary. The `Release gate` workflow
runs it on release-please pull requests, on dispatch, and on pushes that change
the gate.

Run `BSMR_BINARY=/path/to/bsmr NATIVELINK_BINARY=/path/to/nativelink uvx pytest@9.0.2 -q test/release/test_gate.py`
to check what the gate accepts and rejects. It runs the whole gate on a small
project, with the same binary as release and candidate, and gives the candidate one
fault at a time. The workflow runs it before the real comparison.

## Temporary files

Run `BSMR_BINARY=target/debug/bsmr uv run --with pytest==9.0.2 pytest -q test/daemon/test_temp.py`.
It plants an aged directory under an isolated `TMPDIR` and runs a real daemon
lifecycle. The daemon must leave files it did not create untouched.

## Output-root discovery

Run `BSMR_BINARY=target/debug/bsmr uv run --with pytest==9.0.2 pytest -q test/output/test_root.py`
from the repository root. The real CLI must resolve the selected isolation from
nested paths, symlink aliases and `--dir` without creating output or daemon state.

Run `BSMR_BINARY=target/debug/bsmr uv run --with pytest==9.0.2 pytest -q test/output/test_clean_checkout.py`
with `bsmr-cargo` beside the binary and Rust 1.98.0 installed. `bsmr build`,
`bsmr test`, `bsmr run`, and `bsmr clean` must leave a fresh Git checkout clean
under `git status --ignored --porcelain`.

## Shared stores

Run `BSMR_BINARY=target/debug/bsmr uv run --with pytest==9.0.2 pytest -q test/stores/test_user.py`
to exercise verified HTTP acquisition and a real copy action with isolated HOME
and XDG cache directories. Both stores must live under `~/.bsmr` and survive
clean. The download restores with its server stopped, and the copy restores
without another command execution.

Run `BSMR_BINARY=target/debug/bsmr uv run --with pytest==9.0.2 pytest -q test/stores/test_cargo.py`
with `bsmr-cargo` beside the binary and Rust 1.98.0 installed. A native build
acquires its locked registry crate under `~/.bsmr/cargo/0.98.0`. A fresh plan
after clean reuses that archive without rewriting it.

## Worker logs

Run `BSMR_BINARY=target/debug/bsmr uv run --python 3.12 --with pytest==9.0.2 --with grpcio==1.76.0 --with grpcio-tools==1.76.0 pytest -q test/stores/test_workers.py`.
It generates the worker protocol modules, then builds through a real Python
persistent worker. The worker's logs must live under `~/.bsmr/workers`.

## Daemon records

Run `python3 test/daemon/stale.py /path/to/bsmr` as a non-root Linux user. It
kills the daemon without cleanup and points its record at a live process: one
owned by this user, then one owned by another user. `bsmr build` must start a
new daemon and `bsmr kill` must succeed without signalling either process.

## Directory artifact presence

Run `BSMR_BINARY=/path/to/bsmr python3 -m pytest test/materializer` on Linux with
`strace` installed. Sixteen actions consume one 2,000-file directory artifact.
One command must not stat each file once per consumer. A file deleted between
commands must be restored, on the same daemon and after a restart, and a
directory in place of a file must fail.

## File watcher overflow

Run `python3 test/watcher/overflow.py /path/to/bsmr` on Linux as a user who may
ptrace the daemon. It pauses the daemon's inotify thread, overflows its queue,
and edits a source file before the next build. That build must succeed and read
the edit, even though the kernel dropped its synchronization marker.
