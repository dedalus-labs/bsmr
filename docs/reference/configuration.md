<!-- ===----------------------------------------------------------------------=== -->
<!-- Upstream-Source: facebook/buck2@1560aca2002865cd73d7cafb22c705cfb640b2bc -->
<!-- Modifications Copyright (c) 2026 Dedalus Labs, Inc. and its contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- ===----------------------------------------------------------------------=== -->

# Projects and configuration

`bsmr init` creates a `.bsmr` file with `[project] root = .` at the project
root. A root `.bsmr` marks the project root and carries only non-default
overrides; default cells, aliases, bundled prelude, bundled system toolchains,
and execution platforms are built in.

Cargo workspaces can build without this file. BSMR asks the pinned Cargo to
locate the owning workspace and loads bundled rules in memory. An enclosing
explicit `.bsmr` project takes precedence. Creating or removing configuration
is observed on the next command. Pass `--config` (`-c`) or `--config-file` for
per-invocation overrides, or run `bsmr init` to write `.bsmr` before customizing it.

Native TypeScript projects still use the generated marker. Ecosystem manifests
remain authoritative for packages, dependencies, and tool versions.

## Minimal project marker

A root `.bsmr` declares:

```ini
[project]
root = .
```

Project discovery stops at the first `.bsmr` containing `[project] root = .` and
does not open or parse any ancestor `.bsmr` above it. Inside an enclosing
project, a nested `.bsmr` without `[project] root = .` only declares cell-local
settings when the enclosing `.bsmr` lists it as a cell. Every `.bsmr` inspected
during discovery must be a regular file.

## When to edit it

Edit `.bsmr` when you need one of these advanced features:

- remote execution or a remote cache;
- a custom local sandbox bundle;
- a custom execution platform;
- an additional cell;
- a custom Starlark prelude or toolchain; or
- a repository-wide parser or output policy.

Do not copy configuration from another repository without understanding it.
Configuration participates in action keys and can invalidate cached work.

Run `bsmr --help` to discover advanced commands. Their exact flags and defaults
are recorded in the [command-line reference](cli.md).

The `[sandbox]` section and `--sandbox` workflow are documented in
[Sandboxed builds](../users/sandboxing.md).

## Protobuf tools and checks

The `[protobuf]` section selects pinned tool releases and the baseline of the
breaking-change check. See [Protobuf and Connect](../users/languages/protobuf/buf.md).

```ini
[protobuf]
protoc-gen-go = 1.36.11
breaking_against = 6f1c0a3d5b7e9f2a4c6e8b0d1f3a5c7e9b2d4f60
```

| Key | Value | Default |
| --- | --- | --- |
| `buf` | A pinned `buf` release | The newest pinned release |
| `protoc-gen-go` | A pinned release | The newest pinned release |
| `protoc-gen-go-grpc` | A pinned release | The newest pinned release |
| `protoc-gen-connect-go` | A pinned release | None. Its major versions generate incompatible code, so a generator entry or this key names one |
| `protoc-gen-es` | A pinned release | The newest pinned release |
| `breaking_against` | The full id of the commit that `[breaking]` compares against | Unset, and `[breaking]` does not exist |

A tool key sets the release that an unversioned `buf.gen.yaml` entry uses. A
version that is not pinned is an error that lists the pinned ones.

`breaking_against` is usually passed for one build, so that it follows a
branch: `-c protobuf.breaking_against=$(git rev-parse main)`. A branch name is
rejected.

## Output root and user state

Bessemer stores checkout outputs and daemon state under `~/.bsmr/checkouts/<project-key>/<isolation>` instead of inside the project tree. Shared caches live alongside them under `~/.bsmr/action-v1`, `~/.bsmr/http-v1`, `~/.bsmr/cargo`, and `~/.bsmr/workers`.

Run `bsmr root --kind output` to print the absolute output directory for the active isolation without starting a daemon. Because Bessemer does not write `bsmr-out` into the checkout, repositories do not need a `/bsmr-out` entry in `.gitignore`.

## Watch source changes on Linux

The native watcher monitors the project tree without observing checkout outputs under `~/.bsmr/checkouts`. It discards its incremental dependency graph when the operating system reports lost events, or asks for a rescan without a path or of a source path. A rescan confined to ignored paths keeps the graph. After a discard, the next build rereads source state before reusing results. A build that is already waiting for the watcher when events are lost rereads source state too, so a lost synchronization event can't stall it.

For projects that prefer Watchman, install [Watchman](https://facebook.github.io/watchman/docs/install) and make its CLI available on `PATH`.

Set the backend in the project's `.bsmr`:

```ini
[bsmr]
file_watcher = watchman
```

After any builds finish, run `bsmr kill` in the project. The next build starts
a daemon with the selected backend. Daemon startup reads configuration files,
so a one-off `-c bsmr.file_watcher=watchman` does not select this backend.
A failed Watchman connection fails the build. Do not exclude source directories
whose changes must invalidate build results.
