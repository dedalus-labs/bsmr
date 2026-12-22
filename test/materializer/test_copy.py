# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

"""Keep copied outputs intact across sibling names and filesystem boundaries."""

import json
import os
import shutil
import subprocess
from pathlib import Path
from tempfile import TemporaryDirectory

import pytest


@pytest.mark.parametrize(
    "target,mode",
    [
        ("siblings", "hardlink"),
        ("source", "reflink"),
        ("clone", "reflink"),
        ("directory", "reflink"),
    ],
)
def test_copy_placement(tmp_path: Path, target: str, mode: str) -> None:
    """Invariant: copies preserve all bytes. Witness: sibling loss or cross-device clone failure."""
    binary = Path(os.environ["BSMR_BINARY"]).resolve(strict=True)
    cross_device = target in ("source", "directory")
    with TemporaryDirectory(dir="/dev/shm" if cross_device else tmp_path) as directory:
        root = Path(directory) / "project"
        shutil.copytree(Path(__file__).parents[1] / "fixtures" / "copy-placement", root)
        shutil.copyfile(
            Path(__file__).parents[1] / "fixtures" / "presence" / ".bsmr", root / ".bsmr"
        )
        home = tmp_path / "home"
        home.mkdir()
        assert (root.stat().st_dev != home.stat().st_dev) == cross_device
        env = os.environ | {"HOME": str(home), "BSMR_LOCAL_CACHE_MATERIALIZATION": mode}
        result = subprocess.run(
            [str(binary), "--no-daemon", "build", f"//:{target}", "--show-output=json"],
            cwd=root,
            env=env,
            capture_output=True,
            text=True,
        )
        source = root / ("tree/nested/payload.txt" if target == "directory" else "payload.txt")
        assert source.read_text() == "payload\n"
        if target == "clone" and result.returncode != 0:
            assert result.returncode == 1, result.stderr
            assert f"clone({root / 'payload.txt'})" in result.stderr
            assert "Operation not supported (os error 95)" in result.stderr
            return
        assert result.returncode == 0, result.stdout + result.stderr
        outputs: dict[str, str] = json.loads(result.stdout)
        output = Path(outputs[f"root//:{target}"])
        if target == "directory":
            output /= "nested/payload.txt"
        assert output.read_text() == "payload\n"
        if target == "siblings":
            sibling = output.parent / "file.bsmr-place"
            assert sibling.read_text() == "payload\n"
            assert sibling.stat().st_ino == output.stat().st_ino
            assert output.stat().st_mode & 0o222 == 0
        elif cross_device:
            assert source.stat().st_dev != output.stat().st_dev
        else:
            assert source.stat().st_dev == output.stat().st_dev
            assert source.stat().st_ino != output.stat().st_ino
            assert output.stat().st_mode & 0o111 == 0o111
            assert source.stat().st_mode & 0o111 == 0
