# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

"""Verify build-emitted receipts, directional contracts, and ratchets."""

import hashlib
import json
import os
import subprocess
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path
from typing import TypedDict

DIGEST_A = "sha256:" + "a" * 64
DIGEST_B = "sha256:" + "b" * 64
SPOOF_DIGEST = "sha256:" + "9" * 64
TASK_DEF_A = "arn:aws:ecs:us-east-1:123456789012:task-definition/svc-a:1"
RECEIPT_PROVENANCE = (
    "--receipt-builder",
    "ci-runner",
    "--receipt-workflow",
    "release",
    "--receipt-run-attempt",
    "1",
)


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
    task_definition: str
    action_digest: str
    provides: dict[str, WindowJson]
    requires: dict[str, int]


class BuilderJson(TypedDict, total=False):
    """Serialized builder provenance in a receipt."""

    identity: str
    workflow: str
    run_attempt: int
    source_commit: str
    build_url: str


class ReceiptJson(TypedDict):
    """Serialized receipt fields checked by this qualification suite."""

    format: str
    artifacts: list[ArtifactJson]
    builder: BuilderJson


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

    def kill(self) -> None:
        """Stop the daemon for this project root."""
        subprocess.run(
            [self.binary, "kill"],
            cwd=self.root,
            env=self.env,
            capture_output=True,
            timeout=60,
            check=False,
        )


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


def valid_manifest(*, required: int = 3) -> str:
    """Return a valid `bsmr.toml` where `svc-a` provides `2..=3` and `svc-b` requires `required`."""
    text = (
        'version = "0.1.0"\n\n'
        "[components.svc-a]\n"
        'target = "//svc-a:image"\n'
        'provides = { "example.v1" = { min = 2, max = 3 } }\n\n'
        "[components.svc-b]\n"
        'target = "//svc-b:image"\n'
        f'requires = {{ "example.v1" = {required} }}\n'
    )
    return text


def setup_image_project(*, runner: ContractRunner) -> str:
    """Create a repo with `OciImageInfo` targets, a plain JSON target, and a malformed OCI target."""
    (runner.root / "image.bzl").write_text(
        'load("@prelude//oci:providers.bzl", "OciImageInfo")\n\n'
        "def _image_impl(ctx):\n"
        '    out = ctx.actions.declare_output("descriptor.json")\n'
        "    if ctx.attrs.raw_content != None:\n"
        '        src = ctx.actions.write("descriptor-src.json", ctx.attrs.raw_content)\n'
        "    else:\n"
        "        payload = {\n"
        '            "mediaType": "application/vnd.oci.image.manifest.v1+json",\n'
        '            "digest": ctx.attrs.digest,\n'
        '            "size": 128,\n'
        "        }\n"
        "        if ctx.attrs.task_definition != None:\n"
        '            payload["annotations"] = {"bsmr.task_definition": ctx.attrs.task_definition}\n'
        '        src = ctx.actions.write_json("descriptor-src.json", payload)\n'
        "    ctx.actions.run(\n"
        '        cmd_args(["/bin/cp", src, out.as_output()]),\n'
        '        category = "oci_image",\n'
        "    )\n"
        "    return [\n"
        "        DefaultInfo(default_output = out),\n"
        "        OciImageInfo(\n"
        "            manifest = out,\n"
        "            config = out,\n"
        "            descriptor = out,\n"
        '            platform = "linux/amd64",\n'
        "            layers = [],\n"
        "        ),\n"
        "    ]\n\n"
        "image_descriptor = rule(\n"
        "    impl = _image_impl,\n"
        "    attrs = {\n"
        '        "digest": attrs.option(attrs.string(), default = None),\n'
        '        "task_definition": attrs.option(attrs.string(), default = None),\n'
        '        "raw_content": attrs.option(attrs.string(), default = None),\n'
        "    },\n"
        ")\n\n"
        "def _plain_json_impl(ctx):\n"
        '    out = ctx.actions.write("payload.json", ctx.attrs.content)\n'
        "    return [DefaultInfo(default_output = out)]\n\n"
        "plain_json = rule(\n"
        "    impl = _plain_json_impl,\n"
        '    attrs = {"content": attrs.string()},\n'
        ")\n"
    )
    for name, digest, task_def in (
        ("svc-a", DIGEST_A, TASK_DEF_A),
        ("svc-b", DIGEST_B, None),
    ):
        pkg = runner.root / name
        pkg.mkdir()
        td_line = f'    task_definition = "{task_def}",\n' if task_def else ""
        (pkg / "BUILD.bsmr").write_text(
            'load("//:image.bzl", "image_descriptor")\n'
            "image_descriptor(\n"
            '    name = "image",\n'
            f'    digest = "{digest}",\n'
            f"{td_line}"
            ")\n"
        )
    spoof_payload = json.dumps(
        {
            "mediaType": "application/vnd.oci.image.manifest.v1+json",
            "digest": SPOOF_DIGEST,
            "size": 128,
        }
    )
    extra = runner.root / "extra"
    extra.mkdir()
    (extra / "BUILD.bsmr").write_text(
        'load("//:image.bzl", "image_descriptor", "plain_json")\n'
        "plain_json(\n"
        '    name = "json_file",\n'
        f"    content = {spoof_payload!r},\n"
        ")\n"
        "image_descriptor(\n"
        '    name = "bad_oci",\n'
        '    raw_content = "not-json",\n'
        ")\n"
    )
    (runner.root / "bsmr.toml").write_text(valid_manifest(required=3))
    runner.run("init")
    git(runner.root, "init", "-q")
    git(runner.root, "add", "-A")
    git(runner.root, "commit", "-q", "-m", "init")
    head = git(runner.root, "rev-parse", "HEAD")
    return head


def verify_build_receipt_and_deleted_modes(
    *, runner: ContractRunner, out_dir: Path, head: str
) -> None:
    """Verify `bsmr build --receipt`, provenance flags, dirty refusal, output types, and errors."""
    runner.run("deps", "verify", "--json")

    receipt_path = out_dir / "receipt.json"
    runner.run(
        "build",
        "--receipt",
        str(receipt_path),
        *RECEIPT_PROVENANCE,
        "--receipt-build-url",
        "https://ci.example.com/runs/1",
        "//svc-a:image",
        "//svc-b:image",
    )
    runner.run(
        "build",
        "--receipt",
        str(receipt_path),
        *RECEIPT_PROVENANCE,
        "//svc-a:image",
        "//svc-b:image",
        expect_ok=False,
    )

    receipt: ReceiptJson = json.loads(receipt_path.read_text())
    assert "schema" not in receipt, receipt
    assert receipt["format"] == "bsmr.receipt", receipt
    assert "actions" not in receipt, receipt
    assert "attestations" not in receipt, receipt
    assert receipt["builder"] == {
        "identity": "ci-runner",
        "workflow": "release",
        "run_attempt": 1,
        "source_commit": head,
        "build_url": "https://ci.example.com/runs/1",
    }, receipt["builder"]
    by_target = {entry["target"]: entry for entry in receipt["artifacts"]}
    assert set(by_target) == {"//svc-a:image", "//svc-b:image"}, by_target

    art_a = by_target["//svc-a:image"]
    assert art_a["component"] == "svc-a", art_a
    assert art_a["digest"] == DIGEST_A, art_a
    assert art_a["task_definition"] == TASK_DEF_A, art_a
    assert art_a["action_digest"].startswith("sha256:"), art_a
    assert art_a["provides"] == {"example.v1": {"min": 2, "max": 3}}, art_a
    assert "requires" not in art_a, art_a

    art_b = by_target["//svc-b:image"]
    assert art_b["component"] == "svc-b", art_b
    assert art_b["digest"] == DIGEST_B, art_b
    assert "task_definition" not in art_b, art_b
    assert art_b["action_digest"].startswith("sha256:"), art_b
    assert art_b["requires"] == {"example.v1": 3}, art_b
    assert "provides" not in art_b, art_b

    verified: VerifiedReceiptJson = json.loads(
        runner.run("deps", "receipt", "verify", str(receipt_path), "--json").stdout
    )
    compact = json.dumps(receipt, separators=(",", ":")).encode()
    expected_digest = "sha256:" + hashlib.sha256(b"bsmr.receipt\0" + compact).hexdigest()
    assert verified["receipt_digest"] == expected_digest, verified
    assert verified["source_commit"] == head, verified
    assert "external_requires" not in verified, verified

    # A partial receipt omitting a required provider fails closed with MissingContractProvider.
    partial_path = out_dir / "partial-receipt.json"
    partial_err = runner.run(
        "build",
        "--receipt",
        str(partial_path),
        *RECEIPT_PROVENANCE,
        "//svc-b:image",
        expect_ok=False,
    )
    assert not partial_path.exists(), partial_path
    for token in ("svc-b", "example.v1", "no component provides"):
        assert token in partial_err.stderr, partial_err.stderr

    # Unknown format identifiers and incompatible contract receipts are rejected on verify.
    bad_format = dict(receipt)
    bad_format["format"] = "other.document"
    bad_format_path = out_dir / "receipt-bad-format.json"
    bad_format_path.write_text(json.dumps(bad_format))
    rejected = runner.run("deps", "receipt", "verify", str(bad_format_path), expect_ok=False)
    assert "bsmr reads only `bsmr.receipt`." in rejected.stderr, rejected.stderr

    tampered = json.loads(receipt_path.read_text())
    for entry in tampered["artifacts"]:
        if entry["target"] == "//svc-b:image":
            entry["requires"]["example.v1"] = 4
    tampered_path = out_dir / "receipt-tampered.json"
    tampered_path.write_text(json.dumps(tampered))
    tampered_err = runner.run("deps", "receipt", "verify", str(tampered_path), expect_ok=False)
    for token in ("svc-a", "svc-b", "example.v1", "2..=3", "4"):
        assert token in tampered_err.stderr, tampered_err.stderr

    runner.run("deps", "receipt", "create", expect_ok=False)
    runner.run("build", "--snapshot", str(out_dir / "out.lock"), "//svc-a:image", expect_ok=False)


def verify_provenance_dirty_and_output_type(*, runner: ContractRunner, out_dir: Path) -> None:
    """Verify required provenance flags, dirty-worktree refusal, and declared OCI output typing."""
    # Missing or invalid provenance flags fail closed with no implicit defaults.
    bad_flag_cases = (
        ("--receipt-workflow", "release", "--receipt-run-attempt", "1", "--receipt-builder"),
        ("--receipt-builder", "ci-runner", "--receipt-run-attempt", "1", "--receipt-workflow"),
        ("--receipt-builder", "ci-runner", "--receipt-workflow", "release", "--receipt-run-attempt"),
    )
    for *flags, missing in bad_flag_cases:
        failed = runner.run(
            "build",
            "--receipt",
            str(out_dir / "missing-prov.json"),
            *flags,
            "//svc-a:image",
            expect_ok=False,
        )
        assert missing in failed.stderr, failed.stderr
    zero_attempt = runner.run(
        "build",
        "--receipt",
        str(out_dir / "zero-attempt.json"),
        "--receipt-builder",
        "ci-runner",
        "--receipt-workflow",
        "release",
        "--receipt-run-attempt",
        "0",
        "//svc-a:image",
        expect_ok=False,
    )
    assert "must be >= 1" in zero_attempt.stderr, zero_attempt.stderr
    no_mat = runner.run(
        "build",
        "--receipt",
        str(out_dir / "no-mat.json"),
        *RECEIPT_PROVENANCE,
        "--materializations",
        "none",
        "//svc-a:image",
        expect_ok=False,
    )
    assert "--materializations none" in no_mat.stderr, no_mat.stderr

    # A non-OciImageInfo rule emitting OCI-shaped JSON is never sniffed; its file CAS hash is used.
    spoof_payload = json.dumps(
        {
            "mediaType": "application/vnd.oci.image.manifest.v1+json",
            "digest": SPOOF_DIGEST,
            "size": 128,
        }
    )
    expected_file_digest = "sha256:" + hashlib.sha256(spoof_payload.encode()).hexdigest()
    plain_receipt_path = out_dir / "plain-json-receipt.json"
    runner.run(
        "build",
        "--receipt",
        str(plain_receipt_path),
        *RECEIPT_PROVENANCE,
        "//extra:json_file",
    )
    plain_receipt: ReceiptJson = json.loads(plain_receipt_path.read_text())
    assert plain_receipt["artifacts"][0]["digest"] == expected_file_digest, plain_receipt
    assert plain_receipt["artifacts"][0]["digest"] != SPOOF_DIGEST, plain_receipt

    # An OciImageInfo target emitting invalid JSON fails closed instead of hashing file bytes.
    bad_oci_path = out_dir / "bad-oci-receipt.json"
    bad_oci = runner.run(
        "build",
        "--receipt",
        str(bad_oci_path),
        *RECEIPT_PROVENANCE,
        "//extra:bad_oci",
        expect_ok=False,
    )
    assert not bad_oci_path.exists(), bad_oci_path
    assert "invalid OCI descriptor" in bad_oci.stderr, bad_oci.stderr

    # An uncommitted edit to a tracked input must be refused and write no receipt.
    tracked = runner.root / "svc-a" / "BUILD.bsmr"
    original = tracked.read_text()
    try:
        tracked.write_text(original + "# uncommitted change\n")
        dirty_path = out_dir / "dirty-receipt.json"
        dirty = runner.run(
            "build",
            "--receipt",
            str(dirty_path),
            *RECEIPT_PROVENANCE,
            "//svc-a:image",
            "//svc-b:image",
            expect_ok=False,
        )
        assert not dirty_path.exists(), dirty_path
        assert "dirty working tree" in dirty.stderr, dirty.stderr
    finally:
        tracked.write_text(original)


def verify_miss_and_missing_provider(*, runner: ContractRunner, out_dir: Path) -> None:
    """Verify skew boundaries and missing providers in `deps verify` and `build --receipt`."""
    manifest = runner.root / "bsmr.toml"
    manifest.write_text(valid_manifest(required=2))
    runner.run("deps", "verify", "--json")

    for required in (1, 4):
        manifest.write_text(valid_manifest(required=required))
        miss = runner.run("deps", "verify", expect_ok=False)
        for token in ("svc-a", "svc-b", "example.v1", "2..=3", str(required)):
            assert token in miss.stderr, miss.stderr

    bad_receipt = out_dir / "failed-receipt.json"
    build_miss = runner.run(
        "build",
        "--receipt",
        str(bad_receipt),
        *RECEIPT_PROVENANCE,
        "//svc-a:image",
        "//svc-b:image",
        expect_ok=False,
    )
    assert not bad_receipt.exists(), bad_receipt
    for token in ("svc-a", "svc-b", "example.v1"):
        assert token in build_miss.stderr, build_miss.stderr

    manifest.write_text(
        'version = "0.1.0"\n\n'
        "[components.svc-a]\n"
        'target = "//svc-a:image"\n\n'
        "[components.svc-b]\n"
        'target = "//svc-b:image"\n'
        'requires = { "example.v1" = 3 }\n'
    )
    missing = runner.run("deps", "verify", expect_ok=False)
    for token in ("svc-b", "example.v1", "no component provides"):
        assert token in missing.stderr, missing.stderr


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
    """Execute all component interface contract and build receipt qualification checks."""
    project = workspace / "contracts"
    project.mkdir()
    out_dir = workspace / "receipts"
    out_dir.mkdir()
    runner = ContractRunner(binary=binary, root=project, env=env)
    try:
        head = setup_image_project(runner=runner)
        verify_build_receipt_and_deleted_modes(runner=runner, out_dir=out_dir, head=head)
        verify_provenance_dirty_and_output_type(runner=runner, out_dir=out_dir)
        verify_miss_and_missing_provider(runner=runner, out_dir=out_dir)
        verify_ratchet_monotonicity(binary=binary, workspace=workspace, env=env)
        verify_invalid_manifests(runner=runner)
    finally:
        runner.kill()


def main() -> None:
    """Run the interface contract and build receipt suite against one bsmr binary."""
    binary = str(Path(sys.argv[1]).resolve())
    with tempfile.TemporaryDirectory(prefix="bsmr-contracts-") as temporary:
        workspace = Path(temporary)
        env = dict(os.environ, BSMR_LOCAL_CACHE_DIR=str(workspace / "cache"))
        run_contract_tests(binary=binary, workspace=workspace, env=env)
        print("PASS: build --receipt, directional contracts, ratchets, missing provider")


if __name__ == "__main__":
    main()
