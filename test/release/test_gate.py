# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

"""The release gate passes only a candidate whose real builds prove every budget."""

import json
import os
import shutil
import subprocess
import tarfile
from dataclasses import dataclass
from pathlib import Path

import pytest

TEST = Path(__file__).parents[1]
FIXTURES = TEST / "fixtures"
ASSET = "bsmr-x86_64-unknown-linux-gnu"


@dataclass(frozen=True)
class Gate:
    """A small released project and the gate that compares its next commit."""

    project: Path
    env: dict[str, str]

    def git(self, *args: str) -> None:
        """Run git in the project with a fixed identity."""
        identity = ["-c", "user.name=gate", "-c", "user.email=gate@example.com"]
        subprocess.run(["git", *identity, *args], cwd=self.project, check=True)

    def stop_uploads(self) -> None:
        """Commit a candidate whose action never reaches the remote cache."""
        rules = self.project / "rules.bzl"
        source = rules.read_text()
        assert source.count("allow_cache_upload = True") == 1
        rules.write_text(source.replace("allow_cache_upload = True", "allow_cache_upload = False"))
        self.git("commit", "-qam", "stop uploads")

    def run(self, fault: str = "") -> subprocess.CompletedProcess[str]:
        """Run every gate round, giving the candidate one fault."""
        candidate = str(FIXTURES / "release-gate" / "bsmr")
        result = subprocess.run(
            ["node", str(TEST / "release" / "gate.ts"), candidate, os.environ["NATIVELINK_BINARY"]],
            cwd=self.project,
            env=self.env | {"GATE_FAULT": fault},
            capture_output=True,
            text=True,
        )
        return result


@pytest.fixture
def gate(tmp_path: Path) -> Gate:
    """Release the shared copy project with the binary under test."""
    project = tmp_path / "project"
    shutil.copytree(FIXTURES / "user-stores", project)
    with (project / "BUILD.bsmr").open("a") as build:
        build.write('\ncopy(name = "bsmr", src = "payload.txt")\n')
    archive = tmp_path / f"{ASSET}.tar.xz"
    with tarfile.open(archive, "w:xz") as release:
        release.add(FIXTURES / "release-gate" / "bsmr", f"{ASSET}/bsmr")
    env = os.environ | {
        "BSMR_BINARY": str(Path(os.environ["BSMR_BINARY"]).resolve(strict=True)),
        "GATE_RELEASE_ARCHIVE": str(archive),
        "PATH": f"{FIXTURES / 'release-gate'}:{os.environ['PATH']}",
        "TMPDIR": str(tmp_path),
    }
    env.pop("GITHUB_STEP_SUMMARY", None)
    gate = Gate(project=project, env=env)
    gate.git("init", "-q")
    gate.git("add", ".")
    gate.git("commit", "-qm", "release")
    gate.git("tag", "v0.0.0")
    return gate


def test_invariant_sound_candidate_passes(gate: Gate) -> None:
    """Invariant: an equal candidate passes. Witness: three remote hits and quiet restarts."""
    result = gate.run()
    assert result.returncode == 0, result.stdout + result.stderr
    runs = [line.split(": ", 1) for line in result.stdout.splitlines() if ": {" in line]
    for scenario, hits, lookups in [("remote-hit", 1, 1), ("restart", 0, 0)]:
        samples = [json.loads(raw) for name, raw in runs if name == f"candidate/{scenario}"]
        assert [sample["remoteHits"] for sample in samples] == [hits] * 3
        assert [sample["remoteLookups"] for sample in samples] == [lookups] * 3


def test_invariant_remote_hit_restores_an_action(gate: Gate) -> None:
    """Invariant: lookups alone are not a hit. Witness: a candidate that never uploads fails."""
    gate.stop_uploads()
    result = gate.run()
    assert result.returncode == 1, result.stdout
    assert "remote-hit fewest remote hits: 0 against 1" in result.stderr


@pytest.mark.parametrize(
    ("fault", "violation"),
    [
        ("slow", "hot time: "),
        ("extra-download", "cold downloaded: "),
        ("forgetful-restart", "restart most remote lookups: 1 against 0"),
        ("missing-counter", "invalid re_action_cache_started sequence: "),
        ("negative-counter", "invalid re_download_bytes sequence: -1"),
        ("falling-counter", "invalid re_download_bytes sequence: "),
        ("one-snapshot", "candidate: the event log has 1 snapshots"),
    ],
)
def test_invariant_fault_fails_the_gate(gate: Gate, fault: str, violation: str) -> None:
    """Invariant: one fault fails the gate. Witness: the error names the faulty measurement."""
    result = gate.run(fault=fault)
    assert result.returncode == 1, result.stdout
    assert violation in result.stderr
