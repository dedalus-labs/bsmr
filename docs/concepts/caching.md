---
description: How Bessemer identifies, stores, restores, and invalidates build work.
---
<!-- ===----------------------------------------------------------------------=== -->
<!-- Copyright (c) 2026 Dedalus Labs, Inc. and its contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- ===----------------------------------------------------------------------=== -->

<!-- Defines Bessemer's caching and current hermeticity boundary. -->

# Caching and hermeticity

Bessemer caches actions, not commands by name. An action key identifies the
declared inputs and semantics that can affect one execution.

## Action identity

An ecosystem frontend must place all relevant state into the action graph:

- source, generated, embedded, and dependency artifacts;
- exact compiler, linker, package-manager, and SDK identities;
- target and execution platforms;
- environment variables and flags with semantic effect;
- rule implementation and configuration; and
- output declarations.

If two actions have the same key, Bessemer may reuse the stored result. If any
semantic input changes, the key changes. A cache hit is therefore a correctness
claim, not merely a timestamp shortcut.

## Storage and restoration

Outputs are stored by content digest in the CAS. Action results refer to those
digests instead of duplicating output bytes. This gives Bessemer three useful
warm paths:

1. **No-op analysis:** DICE determines that the requested graph has not changed.
2. **Action-cache reuse:** analysis produces a known action key and reuses its
   result without running the tool.
3. **Output restoration:** a known result exists while its workspace output has
   been deleted, so Bessemer materializes the CAS object without recompiling.

Remote caches speak the same action-cache and CAS model. Cache provenance is
only portable when toolchain, platform, environment, and input identities are
portable too.

## Machine-wide local cache

After an action finishes, its outputs can move from a temporary execution path
to a path derived from their content. Cache publication reads the finalized
files. The result still records the action's original output names so another
checkout can restore them. A later execution may reuse the temporary path
without removing bytes that are still being published.

Local action results are shared across repositories and worktrees under
`~/.bsmr/action-v1`. Set `BSMR_LOCAL_CACHE_DIR` to an absolute path
to relocate it. Local execution publishes output bytes before the action result.
Remote results can be recorded without their output file bytes. A hit requires
local tree metadata and streams, but can fetch missing output files from a configured remote CAS.
Without remote CAS access, missing output bytes make the entry a miss.

Collection records the cache size it leaves in `action-v1/usage`, and every
command adds the bytes it published. After the daemon starts serving, Bessemer
reads that record in the background and collects orphaned objects, interrupted
writes and oldest action results when it exceeds the configured byte budget or
no collection has recorded a size yet. It also collects after commands whose
publications push the record past the budget. A failed background collection is
reported as a warning on the next command. The default budget is ten percent of
the backing disk, rounded down to 5 GiB and clamped between 10 and 100 GiB. Set
`BSMR_LOCAL_CACHE_MAX_BYTES` to an exact byte count to override it. Collection
locks the cache against concurrent reads and publications, removes action roots
before their now-unreachable objects, skips entries pinned by active builds,
and fails on malformed metadata.

Restoration shares bytes with the cache when the cache and the output tree sit
on one filesystem. The daemon picks the method once at startup from that
filesystem and logs it:

| Filesystem | Restored outputs |
| --- | --- |
| APFS, Btrfs, XFS | Writable copy-on-write clones |
| ext4 | Read-only hard links to the stored object |
| Any other, or a different filesystem from the cache | Writable copies |

Outputs of `copy_file` and other copy actions use the same method; a hard link is used only
when the source is a build output and the copy keeps its mode. Copy actions check every
source file and destination parent before placement. If their devices differ, the action
copies bytes without attempting a clone or link. This preflight does not change cache
restoration, and a failed clone or link is never retried as a copy. Writing to a clone or a copy
never changes the stored object. A hard-linked
output shares the stored object's inode, so it is read-only, and restoring it
moves no bytes. The first hard-linked restoration of an executable is an exception.
It copies the stored object into a separate read-only executable object, which later
restorations link while it remains cached. Before an action marked `no_outputs_cleanup` rewrites its
outputs in place, Bessemer replaces each linked output with a private writable
copy. Set `BSMR_LOCAL_CACHE_MATERIALIZATION` to `copy`, `reflink` or `hardlink`
to choose the method yourself. A clone or link the filesystem refuses fails the
build.

Eligible remote results enter this cache as output digests.
Local writes and the action's local upload policy must allow publication. Output file bytes arrive only when needed. See
[how the local and remote caches combine](../users/remote_execution.md#how-the-local-and-remote-caches-combine).

Processes sharing the local cache coordinate misses through 4096 process-lock
files. One process executes a cacheable action and publishes its result; waiting
processes restore it. Waiting releases the I/O permit, and process exit releases
the action lock. Different actions sharing a lock shard may execute in sequence.

## What “hermetic” currently means

For supported pure-Go actions, Bessemer declares exact repository inputs, an
exact verified SDK, explicit environment state, and no network requirement.
That is a hermetic input and toolchain contract.

It is not yet an enforced local isolation boundary. Bessemer does not currently
sandbox every action, so an incorrectly authored action could read an
undeclared host path. The project will not claim that stronger property until
the executor can prevent the read.

Host-native cgo has an additional boundary: the system C/C++ toolchain and
sysroot must become verified inputs before its results can be shared as fully
hermetic artifacts.

## Performance claims

Cold builds, no-op builds, private implementation edits, public API edits,
deleted-output restoration, cross-worktree reuse, and remote-cache reuse are
different workloads. Bessemer benchmarks them separately and rejects a timing
sample when the compared tools did not build equivalent outputs.

See the repository's
[benchmark contract](https://github.com/dedalus-labs/bsmr/blob/main/docs/developers/perf/benchmarking.md)
for the reproducible methodology.
