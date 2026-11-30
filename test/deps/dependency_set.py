# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

"""Qualify DependencySet lockfiles, updates, build gating, and release receipts."""

import hashlib
import json
import os
import subprocess
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path

SHA_A = "1111111111111111111111111111111111111111"
SHA_B = "2222222222222222222222222222222222222222"
SHA_C = "3333333333333333333333333333333333333333"
DIGEST_1 = "sha256:" + "1" * 64
DIGEST_2 = "sha256:" + "2" * 64
DIGEST_3 = "sha256:" + "3" * 64
DIGEST_4 = "sha256:" + "4" * 64


@dataclass(frozen=True)
class CliRunner:
    """Runs the real bsmr binary inside an isolated temporary project."""

    binary: str
    root: Path
    env: dict[str, str]

    def run(self, *args: str, expect_ok: bool = True) -> subprocess.CompletedProcess[str]:
        """Execute bsmr and assert exit status."""
        res = subprocess.run(
            [self.binary, *args],
            cwd=self.root,
            env=self.env,
            text=True,
            capture_output=True,
            timeout=120,
        )
        if expect_ok and res.returncode != 0:
            raise AssertionError(f"bsmr {' '.join(args)} failed:\n{res.stderr}\n{res.stdout}")
        if not expect_ok and res.returncode == 0:
            raise AssertionError(f"bsmr {' '.join(args)} unexpectedly succeeded:\n{res.stdout}")
        return res


def manifest_text(*, alt_formatting: bool = False) -> str:
    """Return a valid component manifest in two formatting variants."""
    if alt_formatting:
        return (
            "# equivalent declaration with comments and reordered tables\n"
            'name = "app"\n'
            "schema = 1\n"
            "\n"
            "[requires]\n"
            '"example.kernel.uapi" = { versions = [7, 7] }\n'
            "\n"
            "[provides]\n"
            '"example.app.api" = 1\n'
        )
    return (
        "schema = 1\n"
        'name = "app"\n'
        "\n"
        "[provides]\n"
        '"example.app.api" = 1\n'
        "\n"
        "[requires]\n"
        '"example.kernel.uapi" = { min = 7, max = 7 }\n'
    )


def component_manifest_digest(
    name: str,
    provides: dict[str, int] | None = None,
    requires: dict[str, dict[str, int | list[int]]] | None = None,
) -> str:
    """Return the canonical manifest digest for an external component."""
    payload = {
        "schema": 1,
        "name": name,
        "provides": dict(sorted((provides or {}).items())),
        "requires": dict(sorted((requires or {}).items())),
    }
    raw = json.dumps(payload, separators=(",", ":")).encode("utf-8")
    digest = "sha256:" + hashlib.sha256(raw).hexdigest()
    return digest


def lock_text(
    *,
    kernel_version: int = 7,
    kernel_rev: str = SHA_A,
    kernel_tree: str = DIGEST_1,
    overlay: str | None = None,
    reordered: bool = False,
) -> str:
    """Return a DependencyLock TOML fixture for the app, kernel, and web components."""
    overlay_line = f'overlay = "{overlay}"\n' if overlay is not None else ""
    kernel_manifest = component_manifest_digest(
        "kernel", provides={"example.kernel.uapi": kernel_version}
    )
    web_manifest = component_manifest_digest("web", provides={"example.web.ui": 1})
    kernel = (
        "[[components]]\n"
        'name = "kernel"\n'
        'repository = "https://example.com/kernel"\n'
        f'revision = "{kernel_rev}"\n'
        f'tree = "{kernel_tree}"\n'
        f'manifest = "{kernel_manifest}"\n'
        "patches = []\n"
        f"{overlay_line}"
        "[components.provides]\n"
        f'"example.kernel.uapi" = {kernel_version}\n'
        "[[components.artifacts]]\n"
        'name = "vmlinux"\n'
        f'digest = "{DIGEST_3}"\n'
    )
    web = (
        "[[components]]\n"
        'name = "web"\n'
        'repository = "https://example.com/web"\n'
        f'revision = "{SHA_C}"\n'
        f'tree = "{DIGEST_2}"\n'
        f'manifest = "{web_manifest}"\n'
        "patches = []\n"
        "[components.provides]\n"
        '"example.web.ui" = 1\n'
    )
    blocks = [web, kernel] if reordered else [kernel, web]
    return "schema = 1\n\n" + "\n".join(blocks)


def write_catalog(root: Path) -> tuple[Path, str]:
    """Write a deterministic candidate catalog and return its path and SHA-256 digest."""
    manifest_v8 = component_manifest_digest("kernel", provides={"example.kernel.uapi": 8})
    manifest_v7 = component_manifest_digest("kernel", provides={"example.kernel.uapi": 7})
    body = (
        "schema = 1\n\n"
        "[[candidates]]\n"
        'component = "kernel"\n'
        "release = 12\n"
        'repository = "https://example.com/kernel"\n'
        f'revision = "{SHA_C}"\n'
        f'tree = "{DIGEST_4}"\n'
        f'manifest = "{manifest_v8}"\n'
        "[candidates.provides]\n"
        '"example.kernel.uapi" = 8\n\n'
        "[[candidates]]\n"
        'component = "kernel"\n'
        "release = 11\n"
        'repository = "https://example.com/kernel"\n'
        f'revision = "{SHA_B}"\n'
        f'tree = "{DIGEST_3}"\n'
        f'manifest = "{manifest_v7}"\n'
        "[candidates.provides]\n"
        '"example.kernel.uapi" = 7\n\n'
        "[[candidates]]\n"
        'component = "kernel"\n'
        "release = 10\n"
        'repository = "https://example.com/kernel"\n'
        f'revision = "{SHA_A}"\n'
        f'tree = "{DIGEST_1}"\n'
        f'manifest = "{manifest_v7}"\n'
        "[candidates.provides]\n"
        '"example.kernel.uapi" = 7\n'
    )
    path = root / "catalog.toml"
    path.write_text(body)
    digest = "sha256:" + hashlib.sha256(path.read_bytes()).hexdigest()
    return path, digest


def verify_create_lock_from_catalog(cli: CliRunner) -> None:
    """Prove `deps update --catalog` creates `bsmr.lock` when none exists."""
    lock_path = cli.root / "bsmr.lock"
    if lock_path.exists():
        lock_path.unlink()
    (cli.root / "bsmr.component.toml").write_text(manifest_text())
    catalog_path, catalog_digest = write_catalog(cli.root)

    missing = cli.run("deps", "verify", expect_ok=False)
    assert "bsmr deps update --catalog" in missing.stderr
    cli.run("deps", "update", "--refresh-lockfiles", expect_ok=False)

    cli.run(
        "deps",
        "update",
        "--catalog",
        str(catalog_path),
        "--catalog-digest",
        catalog_digest,
        "--dry-run",
    )
    assert not lock_path.exists()

    created = json.loads(
        cli.run(
            "deps",
            "update",
            "--catalog",
            str(catalog_path),
            "--catalog-digest",
            catalog_digest,
            "--json",
        ).stdout
    )
    assert lock_path.is_file()
    assert created["reports"][0]["selected_release"] == 11
    assert created["reports"][0]["selected_revision"] == SHA_B
    cli.run("deps", "verify")


def verify_repository_allowlist(cli: CliRunner) -> None:
    """Prove `provenance.allowed_repositories` matches whole URL path segments."""
    (cli.root / "bsmr.component.toml").write_text(
        "schema = 1\n"
        'name = "app"\n'
        "[provenance]\n"
        'allowed_repositories = ["https://example.com/org"]\n'
        "[requires]\n"
        '"example.kernel.uapi" = { min = 7, max = 7 }\n'
    )

    kernel_manifest = component_manifest_digest("kernel", provides={"example.kernel.uapi": 7})

    def write_kernel_lock(repository: str) -> None:
        (cli.root / "bsmr.lock").write_text(
            "schema = 1\n\n"
            "[[components]]\n"
            'name = "kernel"\n'
            f'repository = "{repository}"\n'
            f'revision = "{SHA_A}"\n'
            f'tree = "{DIGEST_1}"\n'
            f'manifest = "{kernel_manifest}"\n'
            "patches = []\n"
            "[components.provides]\n"
            '"example.kernel.uapi" = 7\n'
        )

    write_kernel_lock("https://example.com/org/kernel")
    cli.run("deps", "verify")

    for rejected in (
        "https://example.com/org-evil/kernel",
        "https://example.com/org/../evil/kernel",
        "https://example.com.evil.com/org/kernel",
    ):
        write_kernel_lock(rejected)
        cli.run("deps", "verify", expect_ok=False)

    # Malformed allow-list entries fail manifest validation with a typed URL error.
    write_kernel_lock("https://example.com/org/kernel")
    for bad_entry in ("not-a-url", "https://example.com/org?bad=1"):
        (cli.root / "bsmr.component.toml").write_text(
            "schema = 1\n"
            'name = "app"\n'
            "[provenance]\n"
            f'allowed_repositories = ["{bad_entry}"]\n'
            "[requires]\n"
            '"example.kernel.uapi" = { min = 7, max = 7 }\n'
        )
        invalid = cli.run("deps", "verify", expect_ok=False)
        assert "invalid repository url" in invalid.stderr.lower()


def verify_external_manifest_binding(cli: CliRunner) -> None:
    """Prove external lock entries bind provides/requires to their recorded manifest digest."""
    (cli.root / "bsmr.component.toml").write_text(manifest_text())
    runtime_manifest = component_manifest_digest(
        "runtime",
        provides={"example.runtime.api": 3},
        requires={"example.kernel.uapi": {"min": 7, "max": 7}},
    )
    runtime_header = (
        "\n[[components]]\n"
        'name = "runtime"\n'
        'repository = "https://example.com/runtime"\n'
        f'revision = "{SHA_C}"\n'
        f'tree = "{DIGEST_2}"\n'
        f'manifest = "{runtime_manifest}"\n'
        "patches = []\n"
        "[components.provides]\n"
        '"example.runtime.api" = 3\n'
    )
    (cli.root / "bsmr.lock").write_text(
        lock_text()
        + runtime_header
        + '[components.requires]\n"example.kernel.uapi" = { min = 7, max = 7 }\n'
    )
    cli.run("deps", "verify")

    # Loosening or dropping an external component's requires without matching manifest fails closed.
    (cli.root / "bsmr.lock").write_text(
        lock_text()
        + runtime_header
        + '[components.requires]\n"example.kernel.uapi" = { min = 7, max = 8 }\n'
    )
    tampered = cli.run("deps", "verify", expect_ok=False)
    assert "stale lock entry" in tampered.stderr.lower()


def verify_equivalent_identities(cli: CliRunner) -> dict[str, object]:
    """Verify formatting-independent DependencySet and DependencyLock digests."""
    (cli.root / "bsmr.component.toml").write_text(manifest_text())
    (cli.root / "bsmr.lock").write_text(lock_text())
    first = json.loads(cli.run("deps", "verify", "--json").stdout)

    (cli.root / "bsmr.component.toml").write_text(manifest_text(alt_formatting=True))
    (cli.root / "bsmr.lock").write_text(lock_text(reordered=True))
    second = json.loads(cli.run("deps", "verify", "--json").stdout)

    assert first["dependency_set_digest"] == second["dependency_set_digest"]
    assert first["dependency_lock_digest"] == second["dependency_lock_digest"]

    # Unused manifest fields (`targets`, `catalog`) must fail closed as unknown fields.
    for extra_field in ('targets = ["linux/amd64"]\n', 'catalog = "catalog.toml"\n'):
        (cli.root / "bsmr.component.toml").write_text(manifest_text() + extra_field)
        cli.run("deps", "verify", expect_ok=False)
    (cli.root / "bsmr.component.toml").write_text(manifest_text())
    return first


def verify_build_gate_and_explain(cli: CliRunner) -> None:
    """Prove incompatible locks fail bsmr build before analysis and explain reports why."""
    (cli.root / "ok.bzl").write_text(
        "def _impl(ctx):\n"
        '    out = ctx.actions.write("ok.txt", "ok\\n")\n'
        "    return [DefaultInfo(default_output = out)]\n"
        "ok_rule = rule(impl = _impl, attrs = {})\n"
    )
    (cli.root / "BUILD.bsmr").write_text('load(":ok.bzl", "ok_rule")\nok_rule(name = "ok")\n')
    cli.run("init")
    cli.run("build", "//:ok")

    (cli.root / "bsmr.lock").write_text(lock_text(kernel_version=8))
    cli.run("deps", "verify", expect_ok=False)
    failed = cli.run("build", "//:ok", expect_ok=False)
    assert "example.kernel.uapi" in failed.stderr

    explained = json.loads(cli.run("deps", "explain", "--json").stdout)
    assert explained["valid"] is False
    assert any(
        c["contract"] == "example.kernel.uapi" and not c["satisfied"]
        for c in explained["contracts"]
    )


def verify_catalog_update(cli: CliRunner, baseline_web_closure: str) -> None:
    """Prove catalog update selects newest compatible release and isolates unrelated closures."""
    (cli.root / "bsmr.component.toml").write_text(manifest_text())
    (cli.root / "bsmr.lock").write_text(lock_text())
    catalog_path, catalog_digest = write_catalog(cli.root)

    # Wrong catalog digest must fail closed.
    cli.run(
        "deps",
        "update",
        "kernel",
        "--catalog",
        str(catalog_path),
        "--catalog-digest",
        DIGEST_1,
        expect_ok=False,
    )

    # Explain marks only the single candidate update would pick as selected.
    explained = json.loads(
        cli.run(
            "deps",
            "explain",
            "--catalog",
            str(catalog_path),
            "--catalog-digest",
            catalog_digest,
            "--json",
        ).stdout
    )
    selected_releases = [d["release"] for d in explained["catalog_decisions"] if d["selected"]]
    assert selected_releases == [11]
    assert [d["release"] for d in explained["catalog_decisions"]] == [12, 11, 10]
    assert [d["outcome"] for d in explained["catalog_decisions"]] == [
        "rejected",
        "selected",
        "compatible_not_selected",
    ]

    # Omitting component names updates only cataloged components and preserves web.
    updated = json.loads(
        cli.run(
            "deps",
            "update",
            "--catalog",
            str(catalog_path),
            "--catalog-digest",
            catalog_digest,
            "--json",
        ).stdout
    )
    report = updated["reports"][0]
    assert report["selected_release"] == 11
    assert report["selected_revision"] == SHA_B
    assert report["decisions"][0]["deciding_contract"] == "example.kernel.uapi"
    # Updating kernel must not change the unrelated web component's closure digest.
    assert updated["verification"]["component_closures"]["web"] == baseline_web_closure


def verify_release_receipt(cli: CliRunner) -> None:
    """Prove receipts reject uncommitted overlays, write once, and verify cleanly."""
    artifacts_path = cli.root / "artifacts.json"
    artifacts_path.write_text(
        json.dumps(
            [
                {
                    "target": "api",
                    "digest": DIGEST_3,
                    "image": f"registry.example.com/app@{DIGEST_3}",
                }
            ]
        )
    )
    create_args = (
        "deps",
        "receipt",
        "create",
        "--artifacts",
        str(artifacts_path),
        "--source-commit",
        SHA_A,
        "--builder",
        "ci-runner",
        "--workflow",
        "build",
    )

    # Local overlay builds succeed, but receipt creation rejects uncommitted overlays.
    (cli.root / "bsmr.lock").write_text(lock_text(kernel_rev=SHA_B, overlay="../kernel-local"))
    cli.run("build", "//:ok")
    cli.run(*create_args, expect_ok=False)

    # Clean lock certifies once and refuses overwrite on second write.
    (cli.root / "bsmr.lock").write_text(lock_text(kernel_rev=SHA_B, kernel_tree=DIGEST_3))
    receipt_path = cli.root / "release-receipt.json"
    cli.run(*create_args, "--output", str(receipt_path))
    cli.run(*create_args, "--output", str(receipt_path), expect_ok=False)
    verified = json.loads(cli.run("deps", "receipt", "verify", str(receipt_path), "--json").stdout)
    assert verified["source_commit"] == SHA_A
    assert len(verified["artifacts"]) == 1


def verify_native_lockfile_binding(cli: CliRunner) -> None:
    """Prove bound native lockfiles fail closed when stale and refresh cleanly."""
    cargo_lock = cli.root / "Cargo.lock"
    pnpm_lock = cli.root / "pnpm-lock.yaml"
    cargo_lock.write_text("version = 4\n")
    pnpm_lock.write_text("lockfileVersion: '9.0'\n")
    cargo_sha = "sha256:" + hashlib.sha256(cargo_lock.read_bytes()).hexdigest()
    pnpm_sha = "sha256:" + hashlib.sha256(pnpm_lock.read_bytes()).hexdigest()

    rust_manifest = component_manifest_digest("rust-svc")
    (cli.root / "bsmr.component.toml").write_text(manifest_text())
    (cli.root / "bsmr.lock").write_text(
        lock_text(kernel_rev=SHA_B, kernel_tree=DIGEST_3) + "\n[[components.lockfiles]]\n"
        'ecosystem = "pnpm"\n'
        'path = "pnpm-lock.yaml"\n'
        f'digest = "{pnpm_sha}"\n\n'
        "[[components]]\n"
        'name = "rust-svc"\n'
        'repository = "https://example.com/rust"\n'
        f'revision = "{SHA_A}"\n'
        f'tree = "{DIGEST_1}"\n'
        f'manifest = "{rust_manifest}"\n'
        "patches = []\n"
        "[[components.lockfiles]]\n"
        'ecosystem = "cargo"\n'
        'path = "Cargo.lock"\n'
        f'digest = "{cargo_sha}"\n'
    )
    before = json.loads(cli.run("deps", "verify", "--json").stdout)
    cargo_lock.write_text("version = 4\n# bumped\n")
    cli.run("deps", "verify", expect_ok=False)
    cli.run("build", "//:ok", expect_ok=False)

    refreshed = json.loads(cli.run("deps", "update", "--refresh-lockfiles", "--json").stdout)
    assert refreshed["refreshed_lockfiles"] == 1
    after = refreshed["verification"]
    assert after["component_closures"]["rust-svc"] != before["component_closures"]["rust-svc"]
    assert after["component_closures"]["web"] == before["component_closures"]["web"]
    cli.run("build", "//:ok")

    # Updating from a catalog whose native lockfile digest does not match disk must fail closed.
    stale_catalog = cli.root / "stale-lockfile-catalog.toml"
    stale_catalog.write_text(
        "schema = 1\n\n"
        "[[candidates]]\n"
        'component = "rust-svc"\n'
        "release = 2\n"
        'repository = "https://example.com/rust"\n'
        f'revision = "{SHA_B}"\n'
        f'tree = "{DIGEST_4}"\n'
        f'manifest = "{rust_manifest}"\n'
        "[[candidates.lockfiles]]\n"
        'ecosystem = "cargo"\n'
        'path = "Cargo.lock"\n'
        f'digest = "{DIGEST_3}"\n'
    )
    stale_update = cli.run(
        "deps", "update", "rust-svc", "--catalog", str(stale_catalog), expect_ok=False
    )
    assert "Cargo.lock" in stale_update.stderr
    cli.run("build", "//:ok")


def main() -> None:
    """Run all DependencySet end-to-end qualification checks."""
    binary = str(Path(sys.argv[1]).resolve())
    with tempfile.TemporaryDirectory(prefix="bsmr-depset-") as temporary:
        root = Path(temporary)
        env = dict(os.environ, BSMR_LOCAL_CACHE_DIR=str(root / "cache"))
        cli = CliRunner(binary=binary, root=root, env=env)
        try:
            verify_create_lock_from_catalog(cli)
            verify_repository_allowlist(cli)
            verify_external_manifest_binding(cli)
            first = verify_equivalent_identities(cli)
            closures = first["component_closures"]
            assert isinstance(closures, dict)
            web_closure = closures["web"]
            assert isinstance(web_closure, str)
            verify_build_gate_and_explain(cli)
            verify_catalog_update(cli, web_closure)
            verify_release_receipt(cli)
            verify_native_lockfile_binding(cli)
            print(
                "PASS: canonical identity, build gate, explain, update, "
                "closure isolation, receipt, native lockfiles"
            )
        finally:
            subprocess.run([binary, "kill"], cwd=root, env=env, capture_output=True, timeout=60)


if __name__ == "__main__":
    main()
