# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

"""Verify directional interface contracts, skew misses, missing providers, and manifest validation."""

import os
import subprocess
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path


@dataclass(frozen=True)
class ContractRunner:
    """Runs the bsmr CLI against one temporary project root."""

    binary: str
    root: Path
    env: dict[str, str]

    def run(self, *args: str, expect_ok: bool = True) -> subprocess.CompletedProcess[str]:
        """Run bsmr with `args` and assert its exit status."""
        res = subprocess.run(
            [self.binary, *args],
            cwd=self.root,
            env=self.env,
            text=True,
            capture_output=True,
            timeout=120,
            check=False,
        )
        if expect_ok and res.returncode != 0:
            raise AssertionError(f"bsmr {' '.join(args)} failed:\n{res.stderr}\n{res.stdout}")
        if not expect_ok and res.returncode == 0:
            raise AssertionError(f"bsmr {' '.join(args)} unexpectedly succeeded:\n{res.stdout}")
        return res


def valid_manifest(*, required: int = 3) -> str:
    """Return a valid `bsmr.toml` where `svc-a` provides `2..=3` and `svc-b` requires `required`."""
    text = (
        'version = "0.1.0"\n\n'
        "[components.svc-a]\n"
        'provides = { "example.v1" = { min = 2, max = 3 } }\n\n'
        "[components.svc-b]\n"
        f'requires = {{ "example.v1" = {required} }}\n'
    )
    return text


def verify_directional_window_and_miss(*, runner: ContractRunner) -> None:
    """Verify `min <= c <= max` accepts boundaries and rejects skew misses and missing providers."""
    manifest = runner.root / "bsmr.toml"
    for required in (2, 3):
        manifest.write_text(valid_manifest(required=required))
        runner.run("deps", "verify", "--json")

    for required in (1, 4):
        manifest.write_text(valid_manifest(required=required))
        miss = runner.run("deps", "verify", expect_ok=False)
        for token in ("svc-a", "svc-b", "example.v1", "2..=3", str(required)):
            assert token in miss.stderr, miss.stderr

    manifest.write_text(
        'version = "0.1.0"\n\n'
        "[components.svc-a]\n\n"
        "[components.svc-b]\n"
        'requires = { "example.v1" = 3 }\n'
    )
    missing = runner.run("deps", "verify", expect_ok=False)
    for token in ("svc-b", "example.v1", "no component provides"):
        assert token in missing.stderr, missing.stderr


def verify_invalid_manifests(*, runner: ContractRunner) -> None:
    """Verify manifest validation rejects inverted windows, bad names, self-requires, duplicates."""
    manifest = runner.root / "bsmr.toml"
    cases = (
        (
            "[components.svc-a]\nprovides = { 'example.v1' = { min = 4, max = 2 } }\n",
            "must not exceed",
        ),
        (
            "[components.svc-a]\nprovides = { 'Bad.Name' = { min = 1, max = 1 } }\n",
            "invalid interface name",
        ),
        (
            "[components.svc-a]\nprovides = { 'single' = { min = 1, max = 1 } }\n",
            "at least two dot-separated segments",
        ),
        (
            "[components.svc-a]\nprovides = { 'example..v1' = { min = 1, max = 1 } }\n",
            "empty dot-separated segments",
        ),
        (
            "[components.svc-a]\n"
            "provides = { 'example.v1' = { min = 2, max = 3 } }\n"
            "requires = { 'example.v1' = 3 }\n",
            "cannot both provide and require",
        ),
        (
            "[components.svc-a]\nprovides = { 'example.v1' = { min = 2, max = 3 } }\n"
            "[components.svc-b]\nprovides = { 'example.v1' = { min = 2, max = 3 } }\n",
            "provided by both",
        ),
    )
    for body, expected in cases:
        manifest.write_text('version = "0.1.0"\n\n' + body)
        failed = runner.run("deps", "verify", expect_ok=False)
        assert expected in failed.stderr, f"expected {expected!r} in:\n{failed.stderr}"


def run_contract_tests(*, binary: str, workspace: Path, env: dict[str, str]) -> None:
    """Execute directional component interface contract checks."""
    project = workspace / "contracts"
    project.mkdir()
    runner = ContractRunner(binary=binary, root=project, env=env)
    verify_directional_window_and_miss(runner=runner)
    verify_invalid_manifests(runner=runner)


def main() -> None:
    """Run the interface contract qualification suite against one bsmr binary."""
    binary = str(Path(sys.argv[1]).resolve())
    with tempfile.TemporaryDirectory(prefix="bsmr-contracts-") as temporary:
        workspace = Path(temporary)
        env = dict(os.environ, BSMR_LOCAL_CACHE_DIR=str(workspace / "cache"))
        run_contract_tests(binary=binary, workspace=workspace, env=env)
        print("PASS: directional contracts, skew misses, missing provider")


if __name__ == "__main__":
    main()
