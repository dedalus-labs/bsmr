# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

"""Keep verified downloads and reusable command results in the Bessemer user root."""

import fcntl
import hashlib
import json
import os
import shutil
import subprocess
import sys
import time
from collections.abc import Iterator
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Thread

import pytest

PAYLOAD_BYTES = 64 * 1024
TWO_ACTION_BUDGET_BYTES = 140_000


class Project:
    """Drive the real binary with independent home and platform-cache directories."""

    def __init__(self, root: Path) -> None:
        """Copy static build inputs and select an isolated user cache namespace."""
        self.binary = Path(os.environ["BSMR_BINARY"]).resolve(strict=True)
        self.root = root / "project"
        self.home = root / "home"
        self.platform_cache = root / "platform-cache"
        self.home.mkdir()
        shutil.copytree(Path(__file__).parents[1] / "fixtures" / "user-stores", self.root)
        self.env = os.environ | {
            "HOME": str(self.home),
            "XDG_CACHE_HOME": str(self.platform_cache),
        }
        self.env.pop("BSMR_LOCAL_CACHE_DIR", None)
        self.env.pop("BSMR_LOCAL_CACHE_MAX_BYTES", None)
        self.env.pop("BSMR_HTTP_CACHE_DIR", None)

    def run(self, *args: str) -> subprocess.CompletedProcess[str]:
        """Run the selected isolation and preserve diagnostics on failure."""
        command = [str(self.binary), "--isolation-dir", "user-stores", *args]
        result = subprocess.run(
            command, cwd=self.root, env=self.env, capture_output=True, text=True
        )
        assert result.returncode == 0, result.stdout + result.stderr
        return result

    def build(self, target: str, *config: str) -> Path:
        """Return the physical artifact reported by a successful real build."""
        result = self.run("build", target, "--show-output=json", *config)
        outputs: dict[str, str] = json.loads(result.stdout)
        output = Path(outputs[target])
        return output

    def add_copy_target(self, name: str, payload: bytes) -> str:
        """Write a fixture payload file and declare one copy target in BUILD.bsmr."""
        filename = f"{name}.bin"
        (self.root / filename).write_bytes(payload)
        build_file = self.root / "BUILD.bsmr"
        existing = build_file.read_text(encoding="utf-8")
        build_file.write_text(
            f'{existing}\ncopy(name = "{name}", src = "{filename}")\n',
            encoding="utf-8",
        )
        target = f"root//:{name}"
        return target

    def action_manifests(self) -> list[Path]:
        """Return sorted action-result manifest files under the user action store."""
        ac_dir = self.home / ".bsmr" / "action-v1" / "ac"
        if not ac_dir.is_dir():
            return []
        manifests = sorted(
            path for path in ac_dir.rglob("*") if path.is_file() and len(path.name) == 64
        )
        return manifests

    def action_store_bytes(self) -> int:
        """Return total logical bytes stored across AC manifests and CAS blobs."""
        cache = self.home / ".bsmr" / "action-v1"
        total = 0
        for subdir in ("ac", "cas"):
            root = cache / subdir
            if not root.is_dir():
                continue
            for path in root.rglob("*"):
                if path.is_file() and len(path.name) == 64:
                    total += path.stat().st_size
        return total

    def last_executor(self) -> str:
        """Return the executor name recorded for the last action."""
        event = json.loads(self.run("log", "what-ran", "--format", "json").stdout)
        executor: str = event["reproducer"]["executor"]
        return executor


@pytest.fixture
def project(tmp_path: Path) -> Iterator[Project]:
    """Stop the test's daemon even when an expected cache path is missing."""
    result = Project(root=tmp_path)
    try:
        yield result
    finally:
        result.run("kill")


@pytest.fixture
def download_server(project: Project) -> Iterator[ThreadingHTTPServer]:
    """Serve immutable fixture bytes through a real local HTTP listener."""
    handler = partial(SimpleHTTPRequestHandler, directory=str(project.root))
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
        thread = Thread(target=server.serve_forever)
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join()


def test_http_store(project: Project, download_server: ThreadingHTTPServer) -> None:
    """A verified HTTP response lives below HOME, independent of XDG cache placement."""
    payload = (project.root / "payload.txt").read_bytes()
    digest = hashlib.sha256(payload).hexdigest()
    url = f"http://127.0.0.1:{download_server.server_port}/payload.txt"
    config = (
        "-c",
        f"test.url={url}",
        "-c",
        f"test.sha256={digest}",
        "-c",
        f"test.size_bytes={len(payload)}",
    )
    output = project.build("root//:download", *config)
    assert output.read_bytes() == payload
    cache = project.home / ".bsmr" / "http-v1" / "sha256" / digest[:2] / digest
    assert cache.read_bytes() == payload
    assert not (project.platform_cache / "bsmr" / "http-v1").exists()
    download_server.shutdown()
    download_server.server_close()
    project.run("clean")
    restored = project.build("root//:download", *config)
    assert restored.read_bytes() == payload


def test_action_store(project: Project) -> None:
    """Invariant: default outputs own their bytes.

    Witness: mutate an output, then restore the original bytes from the cache.
    """
    project.env.pop("BSMR_LOCAL_CACHE_MATERIALIZATION", None)
    payload = (project.root / "payload.txt").read_bytes()
    output = project.build("root//:copy")
    assert output.read_bytes() == payload
    cache = project.home / ".bsmr" / "action-v1"
    assert cache.is_dir()
    entries = sorted(path.relative_to(cache) for path in cache.rglob("*") if path.is_file())
    assert entries
    assert not (project.platform_cache / "bsmr" / "action-v1").exists()
    project.run("clean")
    restored = project.build("root//:copy")
    assert restored.read_bytes() == payload
    assert all((cache / path).is_file() for path in entries)
    assert project.last_executor() == "Cache"
    restored.write_bytes(b"x" * len(payload))
    project.run("clean")
    assert project.build("root//:copy").read_bytes() == payload
    assert project.last_executor() == "Cache"


def test_root_action_store() -> None:
    """Invariant: root writes cannot change default cache bytes.

    Witness: run the same mutation and restoration check with root privileges.
    """
    subprocess.run(
        [
            "sudo",
            "env",
            f"BSMR_BINARY={Path(os.environ['BSMR_BINARY']).resolve()}",
            sys.executable,
            "-m",
            "pytest",
            "-q",
            f"{__file__}::test_action_store",
        ],
        check=True,
    )


def test_copy_after_hardlink(project: Project) -> None:
    """Invariant: private copies stay writable after hardlink use.

    Witness: seal cached bytes through a hardlink, then copy, mutate, and restore them.
    """
    project.env["BSMR_LOCAL_CACHE_MATERIALIZATION"] = "hardlink"
    payload = project.build("root//:copy").read_bytes()
    project.run("clean")
    assert project.build("root//:copy").stat().st_nlink > 1
    project.run("kill")
    project.env["BSMR_LOCAL_CACHE_MATERIALIZATION"] = "copy"
    project.run("clean")
    output = project.build("root//:copy")
    assert output.stat().st_nlink == 1
    assert project.last_executor() == "Cache"
    output.write_bytes(b"x" * len(payload))
    project.run("clean")
    assert project.build("root//:copy").read_bytes() == payload
    assert project.last_executor() == "Cache"


@pytest.mark.parametrize("sibling", ["regular", "symlink"])
def test_incremental_restoration_preserves_siblings(project: Project, sibling: str) -> None:
    """Invariant: unsharing preserves sibling and cache bytes.

    Witness: a real retained output rewrite beside a file or symlink named file.unshare.
    """
    project.env["BSMR_LOCAL_CACHE_MATERIALIZATION"] = "hardlink"
    target = f"root//:{sibling}"
    payload = (project.root / "payload.txt").read_bytes()
    project.build(target, "-c", "test.incremental=false")
    project.run("clean")
    output = project.build(target, "-c", "test.incremental=false")
    assert project.last_executor() == "Cache"
    assert (output / "file").stat().st_nlink > 1
    cache = project.home / ".bsmr" / "action-v1" / "cas"
    stored = {path: path.read_bytes() for path in cache.rglob("*") if path.is_file()}
    assert stored
    (project.root / "payload.txt").write_bytes(b"changed\n")
    assert project.build(target) == output
    assert (output / "file").read_bytes() == payload + b"changed\n"
    assert (output / "file.unshare").read_bytes() == b"sibling\n"
    assert (output / "file.unshare").is_symlink() == (sibling == "symlink")
    assert (output / "victim").read_bytes() == b"sibling\n"
    assert all(path.read_bytes() == contents for path, contents in stored.items())


def test_action_store_enforces_lru_budget_after_builds(project: Project) -> None:
    """An over-budget build evicts the least-recently-used action and rebuilds cleanly."""
    payload_a = b"a" * PAYLOAD_BYTES
    payload_b = b"b" * PAYLOAD_BYTES
    payload_c = b"c" * PAYLOAD_BYTES
    target_a = project.add_copy_target(name="a", payload=payload_a)
    target_b = project.add_copy_target(name="b", payload=payload_b)
    target_c = project.add_copy_target(name="c", payload=payload_c)
    project.env["BSMR_LOCAL_CACHE_MAX_BYTES"] = str(TWO_ACTION_BUDGET_BYTES)

    project.build(target_a)
    (manifest_a,) = project.action_manifests()
    project.build(target_b)
    (manifest_b,) = set(project.action_manifests()) - {manifest_a}

    now = time.time()
    os.utime(manifest_a, (now - 120, now - 120))
    os.utime(manifest_b, (now - 60, now - 60))

    # A cache hit refreshes a's mtime above b's; killing releases a's pin before testing pure LRU.
    project.run("clean")
    assert project.build(target_a).read_bytes() == payload_a
    assert project.last_executor() == "Cache"
    assert manifest_a.stat().st_mtime > manifest_b.stat().st_mtime
    project.run("kill")

    # Warm the daemon, then push over budget on that warm daemon without restarting.
    project.run("targets", target_c)
    assert project.build(target_c).read_bytes() == payload_c
    assert project.action_store_bytes() <= TWO_ACTION_BUDGET_BYTES
    remaining = set(project.action_manifests())
    assert manifest_a in remaining
    assert manifest_b not in remaining
    assert len(remaining) == 2

    # Rebuilding after collection reuses retained a and re-executes evicted b accurately.
    project.run("clean")
    assert project.build(target_a).read_bytes() == payload_a
    assert project.last_executor() == "Cache"
    assert project.build(target_b).read_bytes() == payload_b
    assert project.last_executor() == "Local"


def test_action_store_preserves_pinned_entry_during_collection(project: Project) -> None:
    """Collection never removes an action root pinned by an active reader."""
    payload = b"p" * PAYLOAD_BYTES
    target = project.add_copy_target(name="pinned", payload=payload)
    assert project.build(target).read_bytes() == payload
    (manifest,) = project.action_manifests()
    project.run("kill")

    project.env["BSMR_LOCAL_CACHE_MAX_BYTES"] = "100"
    with manifest.open("rb") as handle:
        fcntl.flock(handle.fileno(), fcntl.LOCK_SH)
        try:
            project.run("targets", target)
            assert manifest.is_file()
            assert project.action_store_bytes() >= PAYLOAD_BYTES
        finally:
            project.run("kill")
            fcntl.flock(handle.fileno(), fcntl.LOCK_UN)

    project.run("targets", target)
    assert not manifest.exists()
    assert project.action_store_bytes() <= 100


def test_action_store_collects_interrupted_writes(project: Project) -> None:
    """An abandoned temporary cache file is removed while unrelated files remain."""
    payload = (project.root / "payload.txt").read_bytes()
    assert project.build("root//:copy").read_bytes() == payload
    (manifest,) = project.action_manifests()
    project.run("kill")

    interrupted = manifest.with_name(f"{manifest.name}.tmp.1.0")
    unrelated = manifest.with_name(f"{manifest.name}.tmp.keep")
    interrupted.write_bytes(b"partial write")
    unrelated.write_bytes(b"keep")

    project.run("clean")
    assert project.build("root//:copy").read_bytes() == payload
    # The daemon removes interrupted writes after it starts serving.
    project.run("debug", "await-maintenance")
    assert not interrupted.exists()
    assert unrelated.read_bytes() == b"keep"
    assert project.last_executor() == "Cache"
