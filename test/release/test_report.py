# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

"""Exercise receipt validation through its command interface."""

import json
import subprocess

import pytest


@pytest.mark.parametrize("count", [0, 2, 3, 4])
def test_receipt(count: int) -> None:
    """Invariant: every group has three samples. Witness: the command's exit status."""
    samples = [
        [f"{subject}/{scenario}", [{}] * count]
        for subject in ("release", "candidate")
        for scenario in ("cold", "hot", "remote-hit", "restart")
    ]
    result = subprocess.run(
        ["node", "test/release/report.ts"],
        input=json.dumps({"samples": samples}),
        capture_output=True,
        text=True,
        check=False,
    )
    assert result.returncode == int(count != 3), result.stdout + result.stderr
