# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

"""Verify that build report output paths resolve to materialized files on disk."""

import json
import os
import subprocess
from collections.abc import Iterator
from pathlib import Path

import pytest

ISOLATION = "build-report"


class Project:
    """Own an isolated CLI environment and minimal targets for build-report checks."""

    def __init__(self, root: Path) -> None:
        """Create a minimal project with generated file, directory, and filegroup targets."""
        self.binary = Path(os.environ["BSMR_BINARY"]).resolve(strict=True)
        self.root = (root / "project").resolve()
        self.home = (root / "home").resolve()
        self.root.mkdir()
        self.home.mkdir()
        (self.root / "src.txt").write_text("source-payload\n")
        (self.root / "BUILD.bsmr").write_text(
            'filegroup(name = "src", srcs = ["src.txt"])\n'
            'genrule(name = "gen", out = "gen.txt", cmd = "echo gen-payload > $OUT")\n'
            'genrule(name = "dir", out = "outdir",'
            ' cmd = "mkdir -p $OUT && echo nested > $OUT/a.txt")\n'
        )
        self.env = os.environ | {"HOME": str(self.home)}
        self.env.pop("BSMR_ISOLATION_DIR", None)
        self.run("init")

    def run(self, *args: str) -> subprocess.CompletedProcess[str]:
        """Run one bounded CLI command and retain diagnostics on failure."""
        command = [str(self.binary), "--isolation-dir", ISOLATION, *args]
        result = subprocess.run(
            command, cwd=self.root, env=self.env, capture_output=True, text=True, timeout=180
        )
        assert result.returncode == 0, f"bsmr {' '.join(args)}:\n{result.stdout}{result.stderr}"
        return result

    def close(self) -> None:
        """Stop the isolated daemon created by this project."""
        self.run("kill")


@pytest.fixture
def project(tmp_path: Path) -> Iterator[Project]:
    """Provide an initialized project and tear down its daemon after the test."""
    instance = Project(root=tmp_path)
    try:
        yield instance
    finally:
        instance.close()


def assert_existing_output(raw_path: str, project_root: Path, output_root: Path) -> Path:
    """Assert that a reported path is absolute, lives under the output root, and exists."""
    resolved = Path(raw_path)
    assert resolved.is_absolute(), f"expected absolute output path, got {raw_path!r}"
    assert resolved.exists(), f"reported output does not exist on disk: {raw_path}"
    assert (project_root / raw_path).exists(), f"joined report path does not exist: {raw_path}"
    assert resolved.is_relative_to(output_root), (
        f"expected output under {output_root}, got {resolved}"
    )
    return resolved


def test_build_report_paths_exist_and_match_show_output(project: Project, tmp_path: Path) -> None:
    """Every path reported by --build-report exists on disk and matches --show-output=json."""
    report_path = tmp_path / "report.json"
    output_root = Path(project.run("root", "--kind", "output").stdout.strip())
    result = project.run(
        "build",
        "--build-report",
        str(report_path),
        "--build-report-options",
        "include-artifact-hash-information",
        "--show-output=json",
        "//:gen",
        "//:dir",
        "//:src",
    )
    report = json.loads(report_path.read_text())
    shown = json.loads(result.stdout)
    project_root = Path(report["project_root"])
    assert report["success"] is True
    assert not (project_root / "bsmr-out").exists()

    for target in ("root//:gen", "root//:dir", "root//:src"):
        entry = report["results"][target]
        unconfigured = entry["outputs"]["DEFAULT"]
        assert len(unconfigured) == 1
        output = assert_existing_output(unconfigured[0], project_root, output_root)
        assert str(output) == shown[target]

        configured_entries = list(entry["configured"].values())
        assert len(configured_entries) == 1
        configured = configured_entries[0]
        assert configured["outputs"]["DEFAULT"] == unconfigured

        info_by_path = configured["artifact_info_by_path"]
        assert str(output) in info_by_path
        for path in info_by_path:
            assert_existing_output(path, project_root, output_root)

        action_digests = configured.get("artifact_action_digests", {})
        for path in action_digests:
            assert_existing_output(path, project_root, output_root)

    gen_output = Path(shown["root//:gen"])
    assert gen_output.read_text().strip() == "gen-payload"
    dir_output = Path(shown["root//:dir"])
    assert (dir_output / "a.txt").read_text().strip() == "nested"
    src_output = Path(shown["root//:src"])
    assert (src_output / "src.txt").read_text().strip() == "source-payload"


def test_build_report_stdout_resolves_output_paths(project: Project) -> None:
    """--build-report=- emits the same existing absolute output paths to stdout."""
    output_root = Path(project.run("root", "--kind", "output").stdout.strip())
    result = project.run("build", "--build-report=-", "//:gen")
    report = json.loads(result.stdout)
    project_root = Path(report["project_root"])
    assert report["success"] is True
    paths = report["results"]["root//:gen"]["outputs"]["DEFAULT"]
    assert len(paths) == 1
    output = assert_existing_output(paths[0], project_root, output_root)
    assert output.read_text().strip() == "gen-payload"
