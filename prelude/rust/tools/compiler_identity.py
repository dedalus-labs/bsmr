#!/usr/bin/env python3
# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

"""Identify a supported system compiler before cache lookup, then dispatch to it.

Overlapping commands share one observation. The compiler and its runtime files
must remain unchanged until those commands finish. Concurrent upgrades are unsupported.

`stamp` records the same file set by inode stamp instead of content. It runs before
every command, and `record` hashes file contents only when the stamp changes.
"""

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import time
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path
from typing import TypedDict, cast

PRELOAD_CONFIG = Path("/etc/ld.so.preload")
# A file changed this close to the scan may change again within one timestamp tick, so its
# stamp alone cannot prove that later content matches. Git's index applies the same rule.
RACY_WINDOW_NS = 2_000_000_000
LOADER_NAMES = frozenset(
    {
        "ld-linux-x86-64.so.2",
        "ld-linux-aarch64.so.1",
        "ld-linux-riscv64-lp64d.so.1",
    }
)


class Identity(TypedDict):
    """Content identity and executable selected for one command."""

    compiler: str
    version: str
    files: list[tuple[str, str, str]]
    preloads: list[tuple[str, str, str]]


class UnsupportedToolchainError(RuntimeError):
    """The system compiler does not have the supported self-contained layout."""


def system_library(path: Path, resolved: Path) -> bool:
    """Allow named OS runtime libraries outside the compiler's hashed file set."""
    names = {
        "libc.so.6",
        "libm.so.6",
        "libdl.so.2",
        "librt.so.1",
        "libpthread.so.0",
        "libgcc_s.so.1",
        "libstdc++.so.6",
        "libz.so.1",
        "libutil.so.1",
        *LOADER_NAMES,
    }
    ret = path.name in names and any(
        resolved.is_relative_to(root) for root in ["/lib", "/lib64", "/usr/lib", "/usr/lib64"]
    )
    return ret


def parse_loader_trace(trace: str) -> list[Path]:
    """Parse native loader trace output into declared library paths."""
    if not trace.strip():
        raise UnsupportedToolchainError("loader did not report its dependency paths")
    ret: list[Path] = []
    for line in trace.splitlines():
        stripped = line.strip()
        if re.fullmatch(r"linux-vdso(?:64)?\.so\.1 \(0x[0-9a-fA-F]+\)", stripped):
            continue
        match = re.fullmatch(r"(?:\S+ => )?(/.*) \(0x[0-9a-fA-F]+\)", stripped)
        if match is None:
            raise UnsupportedToolchainError(f"unresolved or unrecognized loader record: {line}")
        ret.append(Path(match[1]))
    return ret


def content_digest(path: Path) -> str:
    """Hash one file's bytes with SHA-256."""
    with path.open("rb") as file:
        sha = hashlib.file_digest(file, "sha256")
    ret = sha.hexdigest()
    return ret


@dataclass(frozen=True, slots=True)
class InodeStamp:
    """Fingerprint a file by device, inode, size, and modification and change times.

    Any write or replacement updates the change time, which no file API can set, so an
    unchanged stamp proves unchanged content even when size and modification time match.
    """

    scan_start_ns: int

    def __call__(self, path: Path) -> str:
        """Return the stamp, or a value unique to this scan when the stamp is too recent."""
        status = path.stat()
        if max(status.st_mtime_ns, status.st_ctime_ns) >= self.scan_start_ns - RACY_WINDOW_NS:
            ret = f"racy:{self.scan_start_ns}"
            return ret
        fields = (
            status.st_dev,
            status.st_ino,
            status.st_size,
            status.st_mtime_ns,
            status.st_ctime_ns,
        )
        ret = ":".join(str(field) for field in fields)
        return ret


@dataclass(frozen=True, slots=True, kw_only=True)
class Io:
    """Read the installed compiler and its bounded runtime closure."""

    sysroot: Path
    fingerprint: Callable[[Path], str]

    def hash_file(self, path: Path, resolved: Path) -> str:
        """Fingerprint one regular runtime file."""
        if not resolved.is_file():
            raise UnsupportedToolchainError(f"runtime entry is not a regular file: {path}")
        ret = self.fingerprint(path)
        return ret

    def file(self, path: Path) -> tuple[str, str, str]:
        """Hash one file and bind both its name and its in-sysroot resolution."""
        resolved = path.resolve(strict=True)
        if not resolved.is_relative_to(self.sysroot):
            raise UnsupportedToolchainError(f"runtime file escapes sysroot: {path}")
        digest = self.hash_file(path=path, resolved=resolved)
        ret = (
            str(path.relative_to(self.sysroot)),
            str(resolved.relative_to(self.sysroot)),
            digest,
        )
        return ret

    def tree(self, root: Path) -> list[tuple[str, str, str]]:
        """Hash runtime tree membership without following directory symlinks."""
        if root.is_symlink():
            raise UnsupportedToolchainError(f"runtime directory is a symlink: {root}")
        ret = []
        for path in sorted(root.iterdir()):
            if path.is_dir():
                ret.extend(self.tree(root=path))
            else:
                ret.append(self.file(path=path))
        return ret

    def host_preloads(
        self,
        loader: Path,
        libc: Path,
        tracked: set[Path],
    ) -> list[tuple[str, str, str]]:
        """Trace and hash libraries loaded solely because of `/etc/ld.so.preload`."""
        # Probing libc with the same loader resolves every preload entry and its
        # transitive dependencies without loading any compiler library.
        res = subprocess.run(
            [loader, "--list", libc],
            check=True,
            capture_output=True,
            text=True,
            env={**os.environ, "LC_ALL": "C"},
        )
        seen: dict[Path, tuple[str, str, str]] = {}
        for path in parse_loader_trace(trace=res.stdout):
            resolved = path.resolve(strict=True)
            if system_library(path=path, resolved=resolved) or resolved in tracked:
                continue
            if resolved.is_relative_to(self.sysroot):
                raise UnsupportedToolchainError(
                    f"loaded library is not a hashed runtime file: {path}"
                )
            if resolved not in seen:
                digest = self.hash_file(path=path, resolved=resolved)
                seen[resolved] = (str(path), str(resolved), digest)
        ret = sorted(seen.values())
        return ret

    def loaded_libraries(
        self,
        compiler: Path,
        files: list[tuple[str, str, str]],
    ) -> list[tuple[str, str, str]]:
        """Ask the native loader to resolve dependencies and reject untracked compiler libraries."""
        res = subprocess.run(
            [compiler, "-vV"],
            check=True,
            capture_output=True,
            text=True,
            env={**os.environ, "LC_ALL": "C", "LD_TRACE_LOADED_OBJECTS": "1"},
        )
        entries = [
            (path, path.resolve(strict=True)) for path in parse_loader_trace(trace=res.stdout)
        ]
        tracked = {self.sysroot / resolved for _, resolved, _ in files}
        preloads: list[tuple[str, str, str]] = []
        if PRELOAD_CONFIG.exists():
            loader = next(
                (
                    resolved
                    for path, resolved in entries
                    if path.name in LOADER_NAMES and system_library(path=path, resolved=resolved)
                ),
                None,
            )
            libc = next(
                (
                    resolved
                    for path, resolved in entries
                    if path.name == "libc.so.6" and system_library(path=path, resolved=resolved)
                ),
                None,
            )
            if loader is None:
                raise UnsupportedToolchainError("loader did not report its own path")
            if libc is None:
                raise UnsupportedToolchainError("loader did not report libc.so.6")
            preloads = self.host_preloads(loader=loader, libc=libc, tracked=tracked)
        preloaded = {Path(resolved) for _, resolved, _ in preloads}
        for path, resolved in entries:
            if system_library(path=path, resolved=resolved):
                continue
            if resolved in tracked or resolved in preloaded:
                continue
            raise UnsupportedToolchainError(f"loaded library is not a hashed runtime file: {path}")
        return preloads

    def record(self, target: str, output: Path) -> None:
        """Record the Linux rustup compiler and host/target runtime trees."""
        compiler = self.sysroot / "bin" / "rustc"
        files = [self.file(path=compiler)]
        libraries = self.sysroot / "lib"
        if not list(libraries.glob("librustc_driver-*.so")):
            raise UnsupportedToolchainError(f"no compiler driver directly in {libraries}")
        for path in sorted(libraries.iterdir()):
            if path.name != "rustlib":
                files.append(self.file(path=path))
        res = subprocess.run([compiler, "-vV"], check=True, capture_output=True, text=True)
        host = next(
            (
                line.removeprefix("host: ")
                for line in res.stdout.splitlines()
                if line.startswith("host: ")
            ),
            None,
        )
        if host is None:
            raise UnsupportedToolchainError("rustc -vV did not report its host")
        rustlib = libraries / "rustlib"
        if rustlib.is_symlink():
            raise UnsupportedToolchainError(f"runtime directory is a symlink: {rustlib}")
        for triple in sorted({host, target}):
            runtime = rustlib / triple
            if not (runtime / "lib").is_dir():
                raise UnsupportedToolchainError(
                    f"{self.sysroot} has no standard library for {triple}"
                )
            files.extend(self.tree(root=runtime))
        preloads = self.loaded_libraries(compiler=compiler, files=files)
        identity: Identity = {
            "compiler": str(compiler),
            "version": res.stdout,
            "files": files,
            "preloads": preloads,
        }
        output.write_text(json.dumps(identity, indent=1) + "\n")

    @staticmethod
    def discover(target: str, output: Path, fingerprint: Callable[[Path], str]) -> None:
        """Resolve PATH once and reject unsupported platforms and loader overrides."""
        if sys.platform != "linux":
            raise UnsupportedToolchainError(f"unsupported platform: {sys.platform}")
        for name in sorted(os.environ):
            if name.startswith(("LD_", "DYLD_")):
                raise UnsupportedToolchainError(f"loader override is set: {name}")
        proxy = shutil.which("rustc")
        if proxy is None:
            raise UnsupportedToolchainError("rustc is not on PATH")
        res = subprocess.run(
            [proxy, "--print", "sysroot"], check=True, capture_output=True, text=True
        )
        io = Io(sysroot=Path(res.stdout.strip()).resolve(strict=True), fingerprint=fingerprint)
        io.record(target=target, output=output)

    @staticmethod
    def run(identity: Path, arguments: list[str]) -> None:
        """Execute the compiler selected by discovery without revalidating its files."""
        pinned = cast(Identity, json.loads(identity.read_text()))
        res = subprocess.run([pinned["compiler"], *arguments])
        sys.exit(res.returncode)


def main() -> None:
    """Dispatch discovery or execution and report unsupported layouts explicitly."""
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    for name in ["record", "stamp"]:
        recording = commands.add_parser(name)
        recording.add_argument("--target", required=True)
        recording.add_argument("output", type=Path)
    running = commands.add_parser("run")
    running.add_argument("identity", type=Path)
    running.add_argument("arguments", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    try:
        if args.command == "run":
            Io.run(identity=args.identity, arguments=args.arguments)
            return
        fingerprints = {"record": content_digest, "stamp": InodeStamp(time.time_ns())}
        Io.discover(
            target=args.target,
            output=args.output,
            fingerprint=fingerprints[args.command],
        )
    except subprocess.CalledProcessError as error:
        raise SystemExit(f"unsupported system Rust toolchain: {error.stderr.strip()}") from error
    except (UnsupportedToolchainError, OSError) as error:
        raise SystemExit(f"unsupported system Rust toolchain: {error}") from error


if __name__ == "__main__":
    main()
