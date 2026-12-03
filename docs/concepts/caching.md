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
to relocate it. Every hit validates the complete object closure. An action
result becomes visible only after all referenced objects are atomically
published.

Bessemer collects orphaned objects and oldest action results when the daemon
initializes and after commands whose publications exceed the configured byte
budget. The default budget is ten percent of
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

Writing to a clone or a copy never changes the stored object. A hard-linked
output shares the stored object's inode, so it is read-only, and restoring it
moves no bytes. Before an action marked `no_outputs_cleanup` rewrites its
outputs in place, Bessemer replaces each linked output with a private writable
copy. Set `BSMR_LOCAL_CACHE_MATERIALIZATION` to `copy`, `reflink` or `hardlink`
to choose the method yourself. A clone or link the filesystem refuses fails the
build.

On Linux, when outputs are hard-linked and the cache's filesystem has the
fs-verity feature (`mkfs.ext4 -O verity`, or Btrfs), the daemon seals each
object with fs-verity as it publishes it. The kernel then refuses every write to
a sealed object, even after `chmod +w`, and checks each page against the
object's Merkle tree when it is read, so an edit through a linked output cannot
change the cache. The daemon checks for the feature at startup by sealing a probe
file, and the startup log line reads `Hardlink (ext4, fs-verity)` when it is on.
Objects published before the feature was on stay protected only by their
read-only mode. Sealing reads each object once more at publish, and its Merkle
tree adds about 0.8% to the object's size on disk.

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
