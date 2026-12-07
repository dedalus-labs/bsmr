# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

"""Verify directional interface contracts, ratchets, missing providers, and receipts."""

import hashlib
import json
import os
import subprocess
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path
from typing import TypedDict

SOURCE_COMMIT = "1" * 40
DIGEST_A = "sha256:" + "a" * 64
DIGEST_B = "sha256:" + "b" * 64


class BaselineJson(TypedDict, total=False):
    """Serialized Git baseline status from `bsmr deps verify --json`."""

    status: str
    rev: str
    reason: str


class VerifyJson(TypedDict, total=False):
    """Serialized subset of `bsmr deps verify --json` checked by contract tests."""

    baseline: BaselineJson


class WindowJson(TypedDict, total=False):
    """Serialized inclusive provider window."""

    min: int
    max: int
    ratchet: bool


class ArtifactJson(TypedDict, total=False):
    """Serialized artifact entry in a receipt."""

    target: str
    component: str
    digest: str
    provides: dict[str, WindowJson]
    requires: dict[str, int]


class ReceiptJson(TypedDict):
    """Serialized receipt fields checked by this qualification suite."""

    format: str
    artifacts: list[ArtifactJson]


class VerifiedReceiptJson(TypedDict):
    """Serialized output of `bsmr deps receipt verify --json`."""

    receipt_digest: str
    source_commit: str
    artifacts: list[ArtifactJson]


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


def git(repo: Path, *args: str) -> str:
    """Run git in `repo` with a fixed identity and return stdout."""
    res = subprocess.run(
        ["git", "-c", "user.name=bsmr", "-c", "user.email=bsmr@example.com", *args],
        cwd=repo,
        check=True,
        capture_output=True,
        text=True,
    )
    out = res.stdout.strip()
    return out


def write_ratchet_manifest(path: Path, *, min_v: int, max_v: int, is_ratchet: bool = True) -> None:
    """Write a `bsmr.toml` declaring `db` providing `schema.v1` with the given window."""
    flag = ", ratchet = true" if is_ratchet else ""
    path.write_text(
        'version = "0.1.0"\n\n'
        "[components.db]\n"
        f'provides = {{ "schema.v1" = {{ min = {min_v}, max = {max_v}{flag} }} }}\n'
    )


def verify_ratchet_monotonicity(*, binary: str, workspace: Path, env: dict[str, str]) -> None:
    """Verify ratcheted providers cannot regress across on-disk, HEAD, or `--against` locks."""
    ratchet_dir = workspace / "contracts-ratchet"
    ratchet_dir.mkdir()
    git(ratchet_dir, "init", "-q")
    ratchet = ContractRunner(binary=binary, root=ratchet_dir, env=env)
    manifest = ratchet_dir / "bsmr.toml"
    lock_file = ratchet_dir / "bsmr.lock"

    # Unborn HEAD without `--against` succeeds and explicitly reports no baseline.
    write_ratchet_manifest(manifest, min_v=2, max_v=3)
    ratchet.run("deps", "update")
    unborn_text = ratchet.run("deps", "verify")
    assert "no baseline (unborn HEAD)" in unborn_text.stdout, unborn_text.stdout
    unborn_json: VerifyJson = json.loads(ratchet.run("deps", "verify", "--json").stdout)
    assert unborn_json["baseline"] == {
        "status": "no_baseline",
        "rev": "HEAD",
        "reason": "unborn HEAD",
    }, unborn_json

    for min_v, max_v, is_ratchet in ((1, 3, True), (2, 2, True), (2, 3, False)):
        write_ratchet_manifest(manifest, min_v=min_v, max_v=max_v, is_ratchet=is_ratchet)
        failed = ratchet.run("deps", "verify", expect_ok=False)
        assert "ratcheted contract `schema.v1` on component `db`" in failed.stderr, failed.stderr
        update_failed = ratchet.run("deps", "update", expect_ok=False)
        assert "ratcheted contract `schema.v1` on component `db`" in update_failed.stderr, (
            update_failed.stderr
        )

    manifest.write_text('version = "0.1.0"\n')
    removed = ratchet.run("deps", "verify", expect_ok=False)
    assert "ratcheted contract `schema.v1` on component `db`" in removed.stderr, removed.stderr

    # Commit a tree with no `bsmr.lock` first, then commit locked 3..=4 as the published base.
    (ratchet_dir / "README.md").write_text("initial\n")
    git(ratchet_dir, "add", "README.md")
    git(ratchet_dir, "commit", "-q", "-m", "init without lock")
    no_lock_sha = git(ratchet_dir, "rev-parse", "HEAD")

    write_ratchet_manifest(manifest, min_v=3, max_v=4)
    stale = ratchet.run("deps", "verify", expect_ok=False)
    assert "stale" in stale.stderr, stale.stderr
    ratchet.run("deps", "update")
    no_base = ratchet.run("deps", "verify", "--against", no_lock_sha)
    assert "no baseline" in no_base.stdout, no_base.stdout
    git(ratchet_dir, "add", "bsmr.toml", "bsmr.lock")
    git(ratchet_dir, "commit", "-q", "-m", "lock ratchet 3..=4")
    base_sha = git(ratchet_dir, "rev-parse", "HEAD")

    # Deleting or hand-editing `bsmr.lock` fails against `HEAD:./bsmr.lock`.
    lock_file.unlink()
    write_ratchet_manifest(manifest, min_v=1, max_v=1)
    delete_update = ratchet.run("deps", "update", expect_ok=False)
    assert "ratcheted contract `schema.v1` on component `db`" in delete_update.stderr, (
        delete_update.stderr
    )
    assert "3..=4" in delete_update.stderr, delete_update.stderr

    lock_file.write_text(
        "schema = 1\n"
        "deps = []\n\n"
        "[[contracts]]\n"
        'component = "db"\n'
        'interface = "schema.v1"\n'
        "min = 1\n"
        "max = 1\n"
    )
    hand_edit_verify = ratchet.run("deps", "verify", expect_ok=False)
    assert "ratcheted contract `schema.v1` on component `db`" in hand_edit_verify.stderr, (
        hand_edit_verify.stderr
    )
    assert "3..=4" in hand_edit_verify.stderr, hand_edit_verify.stderr
    hand_edit_update = ratchet.run("deps", "update", expect_ok=False)
    assert "ratcheted contract `schema.v1` on component `db`" in hand_edit_update.stderr, (
        hand_edit_update.stderr
    )

    # Commit-through to 1..=1 is caught by `bsmr deps verify --against <base_sha>`.
    git(ratchet_dir, "add", "bsmr.toml", "bsmr.lock")
    git(ratchet_dir, "commit", "-q", "-m", "regress ratchet to 1..=1")
    commit_through = ratchet.run("deps", "verify", "--against", base_sha, expect_ok=False)
    for token in ("ratcheted contract `schema.v1` on component `db`", "3..=4", "1..=1"):
        assert token in commit_through.stderr, commit_through.stderr

    verify_ratchet_git_failures(binary=binary, workspace=workspace, env=env)


def verify_ratchet_git_failures(*, binary: str, workspace: Path, env: dict[str, str]) -> None:
    """Verify dubious ownership, GIT_CEILING_DIRECTORIES, core.bare=true, and missing rev fail."""
    repo = workspace / "contracts-git-errors"
    sub = repo / "sub"
    sub.mkdir(parents=True)
    git(repo, "init", "-q")
    sub_runner = ContractRunner(binary=binary, root=sub, env=env)
    write_ratchet_manifest(sub / "bsmr.toml", min_v=3, max_v=4)
    sub_runner.run("deps", "update")
    git(repo, "add", "sub/bsmr.toml", "sub/bsmr.lock")
    git(repo, "commit", "-q", "-m", "lock sub 3..=4")
    sub_base = git(repo, "rev-parse", "HEAD")

    # Verify relative `<rev>:./bsmr.lock` resolution from a subdirectory on commit-through.
    write_ratchet_manifest(sub / "bsmr.toml", min_v=1, max_v=1)
    (sub / "bsmr.lock").write_text(
        "schema = 1\ndeps = []\n\n[[contracts]]\n"
        'component = "db"\ninterface = "schema.v1"\nmin = 1\nmax = 1\n'
    )
    git(repo, "add", "sub/bsmr.toml", "sub/bsmr.lock")
    git(repo, "commit", "-q", "-m", "regress sub 1..=1")
    sub_reg = sub_runner.run("deps", "verify", "--against", sub_base, expect_ok=False)
    assert "3..=4" in sub_reg.stderr, sub_reg.stderr

    # 1. Missing revision fails closed with a typed git error.
    missing_rev = sub_runner.run(
        "deps", "verify", "--against", "nonexistent-ratchet-ref", expect_ok=False
    )
    assert "rev-parse --verify" in missing_rev.stderr, missing_rev.stderr

    # 2. Dubious ownership fails closed with a typed git error.
    empty_gitconfig = workspace / "empty.gitconfig"
    empty_gitconfig.write_text("")
    dubious_runner = ContractRunner(
        binary=binary,
        root=sub,
        env=dict(
            env,
            GIT_TEST_ASSUME_DIFFERENT_OWNER="1",
            GIT_CONFIG_NOSYSTEM="1",
            GIT_CONFIG_GLOBAL=str(empty_gitconfig),
        ),
    )
    dubious = dubious_runner.run("deps", "verify", expect_ok=False)
    for token in ("rev-parse --is-inside-work-tree", "dubious ownership"):
        assert token in dubious.stderr, dubious.stderr

    # 3. GIT_CEILING_DIRECTORIES blocking repo discovery fails closed with a typed git error.
    ceiling_runner = ContractRunner(
        binary=binary,
        root=sub,
        env=dict(env, GIT_CEILING_DIRECTORIES=str(repo)),
    )
    ceiling = ceiling_runner.run("deps", "verify", expect_ok=False)
    for token in ("rev-parse --is-inside-work-tree", "not a git repository"):
        assert token in ceiling.stderr, ceiling.stderr

    # 4. core.bare=true fails closed with a typed git error.
    git(repo, "config", "core.bare", "true")
    bare = sub_runner.run("deps", "verify", expect_ok=False)
    for token in ("rev-parse --is-inside-work-tree", "core.bare"):
        assert token in bare.stderr, bare.stderr


def verify_receipt(*, runner: ContractRunner) -> None:
    """Verify receipt format, digest tag, missing provider rejection, and tamper failure."""
    manifest = runner.root / "bsmr.toml"
    manifest.write_text(valid_manifest(required=3))
    artifacts_path = runner.root / "artifacts.json"
    artifacts_path.write_text(
        json.dumps(
            [
                {"target": "svc-a", "digest": DIGEST_A},
                {"target": "svc-b", "digest": DIGEST_B},
            ]
        )
    )
    receipt_path = runner.root / "receipt.json"
    runner.run(
        "deps",
        "receipt",
        "create",
        "--artifacts",
        str(artifacts_path),
        "--source-commit",
        SOURCE_COMMIT,
        "--builder",
        "ci-runner",
        "--workflow",
        "build",
        "--output",
        str(receipt_path),
    )

    receipt: ReceiptJson = json.loads(receipt_path.read_text())
    assert "schema" not in receipt, receipt
    assert receipt["format"] == "bsmr.receipt", receipt
    by_target = {entry["target"]: entry for entry in receipt["artifacts"]}
    assert by_target["svc-a"]["provides"] == {"example.v1": {"min": 2, "max": 3}}, by_target[
        "svc-a"
    ]
    assert "requires" not in by_target["svc-a"], by_target["svc-a"]
    assert by_target["svc-b"]["requires"] == {"example.v1": 3}, by_target["svc-b"]
    assert "provides" not in by_target["svc-b"], by_target["svc-b"]
    verified: VerifiedReceiptJson = json.loads(
        runner.run("deps", "receipt", "verify", str(receipt_path), "--json").stdout
    )
    compact = json.dumps(receipt, separators=(",", ":")).encode()
    expected_digest = "sha256:" + hashlib.sha256(b"bsmr.receipt\0" + compact).hexdigest()
    assert verified["receipt_digest"] == expected_digest, verified

    bad_format = dict(receipt)
    bad_format["format"] = "other.document"
    bad_format_path = runner.root / "receipt-bad-format.json"
    bad_format_path.write_text(json.dumps(bad_format))
    rejected = runner.run("deps", "receipt", "verify", str(bad_format_path), expect_ok=False)
    assert "bsmr reads only `bsmr.receipt`." in rejected.stderr, rejected.stderr

    partial_artifacts = runner.root / "partial-artifacts.json"
    partial_artifacts.write_text(json.dumps([{"target": "svc-b", "digest": DIGEST_B}]))
    partial_err = runner.run(
        "deps",
        "receipt",
        "create",
        "--artifacts",
        str(partial_artifacts),
        "--source-commit",
        SOURCE_COMMIT,
        "--builder",
        "ci-runner",
        "--workflow",
        "build",
        expect_ok=False,
    )
    for token in ("svc-b", "example.v1", "no component provides"):
        assert token in partial_err.stderr, partial_err.stderr

    tampered = json.loads(receipt_path.read_text())
    for entry in tampered["artifacts"]:
        if entry["target"] == "svc-b":
            entry["requires"]["example.v1"] = 4
    tampered_path = runner.root / "receipt-tampered.json"
    tampered_path.write_text(json.dumps(tampered))
    tampered_err = runner.run("deps", "receipt", "verify", str(tampered_path), expect_ok=False)
    for token in ("svc-a", "svc-b", "example.v1", "2..=3", "4"):
        assert token in tampered_err.stderr, tampered_err.stderr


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
    verify_receipt(runner=runner)
    verify_ratchet_monotonicity(binary=binary, workspace=workspace, env=env)
    verify_invalid_manifests(runner=runner)


def main() -> None:
    """Run the interface contract qualification suite against one bsmr binary."""
    binary = str(Path(sys.argv[1]).resolve())
    with tempfile.TemporaryDirectory(prefix="bsmr-contracts-") as temporary:
        workspace = Path(temporary)
        env = dict(os.environ, BSMR_LOCAL_CACHE_DIR=str(workspace / "cache"))
        run_contract_tests(binary=binary, workspace=workspace, env=env)
        print("PASS: directional contracts, ratchets, missing provider, receipt")


if __name__ == "__main__":
    main()
