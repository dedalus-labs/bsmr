# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

"""Qualify `bsmr.toml` dependencies: locking, version checks, the build gate, and receipts."""

import hashlib
import json
import os
import subprocess
import sys
import tempfile
import urllib.request
from dataclasses import dataclass
from pathlib import Path

SOURCE_COMMIT = "1" * 40
# registry:2.8.3, pinned by its multi-platform index digest.
REGISTRY_IMAGE = (
    "registry@sha256:a3d8aaa63ed8681a604f1dea0aa03f100d5895b6a58ace528858a7b332415373"
)
OCI_MANIFEST = "application/vnd.oci.image.manifest.v1+json"
ARTIFACT_DIGEST = "sha256:" + "3" * 64


@dataclass(frozen=True)
class CliRunner:
    """Runs the real bsmr binary inside the project under test."""

    binary: str
    root: Path
    env: dict[str, str]

    def run(self, *args: str, expect_ok: bool = True) -> subprocess.CompletedProcess[str]:
        """Execute bsmr and assert its exit status."""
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

    def json(self, *args: str) -> dict[str, object]:
        """Execute bsmr with `--json` and decode its output."""
        return json.loads(self.run(*args, "--json").stdout)


def git(repo: Path, *args: str) -> None:
    """Run git in `repo` with a fixed identity, failing on any error."""
    subprocess.run(
        ["git", "-c", "user.name=bsmr", "-c", "user.email=bsmr@example.com", *args],
        cwd=repo,
        check=True,
        capture_output=True,
    )


def make_checkout(path: Path, manifest: str) -> None:
    """Create a one-commit Git checkout whose `bsmr.toml` is `manifest`."""
    path.mkdir(parents=True)
    (path / "bsmr.toml").write_text(manifest)
    (path / "lib.txt").write_text("v1\n")
    git(path, "init", "-q")
    git(path, "add", "-A")
    git(path, "commit", "-q", "-m", "init")


def commit_change(path: Path, name: str, text: str) -> None:
    """Commit `text` to `name` in the checkout at `path`."""
    (path / name).write_text(text)
    git(path, "add", "-A")
    git(path, "commit", "-q", "-m", f"change {name}")


def verify_build_without_dependencies(cli: CliRunner) -> None:
    """A project without `bsmr.toml` builds without a lock."""
    (cli.root / "ok.bzl").write_text(
        "def _impl(ctx):\n"
        '    out = ctx.actions.write("ok.txt", "ok\\n")\n'
        "    return [DefaultInfo(default_output = out)]\n"
        "ok_rule = rule(impl = _impl, attrs = {})\n"
    )
    (cli.root / "BUILD.bsmr").write_text('load(":ok.bzl", "ok_rule")\nok_rule(name = "ok")\n')
    cli.run("init")
    cli.run("build", "//:ok")


def verify_lock(cli: CliRunner, workspace: Path) -> None:
    """`deps update` locks direct and transitive dependencies, and `deps verify` agrees."""
    make_checkout(workspace / "kernel", 'version = "7.2.0"\n')
    make_checkout(
        workspace / "web",
        'version = "1.4.0"\n\n[deps]\nkernel = { dir = "../kernel", version = "^7" }\n',
    )
    (cli.root / "bsmr.toml").write_text(
        'version = "0.1.0"\n\n[deps]\n'
        'kernel = { dir = "../kernel", version = "^7.1" }\n'
        'web = { dir = "../web", version = "^1" }\n'
    )
    missing = cli.run("build", "//:ok", expect_ok=False)
    assert "bsmr deps update" in missing.stderr, missing.stderr

    locked = cli.json("deps", "update")
    deps = {dep["name"]: dep for dep in locked["lock"]["deps"]}
    assert set(deps) == {"kernel", "web"}
    assert deps["kernel"]["dir"] == "../kernel"
    assert deps["kernel"]["version"] == "7.2.0"
    assert locked["dirty"] == []
    verified = cli.json("deps", "verify")
    assert verified["lock_digest"] == locked["lock_digest"]
    cli.run("build", "//:ok")

    # The lock's identity ignores formatting and entry order.
    lock_path = cli.root / "bsmr.lock"
    header, *entries = lock_path.read_text().split("\n[[deps]]\n")
    reordered = "\n[[deps]]\n".join([header, *reversed(entries)])
    lock_path.write_text("# reordered\n" + reordered)
    assert cli.json("deps", "verify")["lock_digest"] == locked["lock_digest"]


def verify_versions(cli: CliRunner, workspace: Path) -> None:
    """Version requirements are checked on every path, and one name has one directory."""
    kernel = workspace / "kernel"
    commit_change(kernel, "bsmr.toml", 'version = "8.0.0"\n')
    rejected = cli.run("deps", "update", expect_ok=False)
    assert "is version 8.0.0" in rejected.stderr, rejected.stderr
    commit_change(kernel, "bsmr.toml", 'version = "7.2.0"\n')

    make_checkout(workspace / "kernel-fork", 'version = "7.3.0"\n')
    web = workspace / "web"
    commit_change(
        web,
        "bsmr.toml",
        'version = "1.4.0"\n\n[deps]\nkernel = { dir = "../kernel-fork", version = "^7" }\n',
    )
    conflict = cli.run("deps", "update", expect_ok=False)
    assert "in `bsmr.toml` and at" in conflict.stderr, conflict.stderr
    assert "in `../web/bsmr.toml`" in conflict.stderr, conflict.stderr
    commit_change(
        web,
        "bsmr.toml",
        'version = "1.4.0"\n\n[deps]\nkernel = { dir = "../kernel", version = "^7.3" }\n',
    )
    disagree = cli.run("deps", "update", expect_ok=False)
    assert "resolved to 7.2.0 for `bsmr.toml`" in disagree.stderr, disagree.stderr
    assert "`../web/bsmr.toml` requires ^7.3" in disagree.stderr, disagree.stderr
    commit_change(
        web,
        "bsmr.toml",
        'version = "1.4.0"\n\n[deps]\nkernel = { dir = "../kernel", version = "^7" }\n',
    )

    make_checkout(workspace / "unversioned", "")
    manifest = cli.root / "bsmr.toml"
    declared = manifest.read_text()
    manifest.write_text(declared + 'unversioned = { dir = "../unversioned", version = "*" }\n')
    unversioned = cli.run("deps", "update", expect_ok=False)
    assert "declares no `version`" in unversioned.stderr, unversioned.stderr
    manifest.write_text('catalog = "catalog.toml"\n' + declared)
    cli.run("deps", "update", expect_ok=False)
    manifest.write_text(declared)
    cli.run("deps", "update")


def verify_stale_lock(cli: CliRunner, workspace: Path) -> None:
    """A new commit in a dependency fails verify and the build until the lock is updated."""
    commit_change(workspace / "kernel", "lib.txt", "v2\n")
    stale = cli.run("deps", "verify", expect_ok=False)
    assert "stale" in stale.stderr, stale.stderr
    gated = cli.run("build", "//:ok", expect_ok=False)
    assert "bsmr deps update" in gated.stderr, gated.stderr
    cli.run("deps", "update")
    cli.run("build", "//:ok")


def receipt_args(root: Path) -> tuple[str, ...]:
    """Return `deps receipt create` arguments for one artifact written under `root`."""
    artifacts = root / "artifacts.json"
    artifacts.write_text(
        json.dumps(
            [
                {
                    "target": "api",
                    "digest": ARTIFACT_DIGEST,
                    "image": f"registry.example.com/app@{ARTIFACT_DIGEST}",
                }
            ]
        )
    )
    return (
        "deps",
        "receipt",
        "create",
        "--artifacts",
        str(artifacts),
        "--source-commit",
        SOURCE_COMMIT,
        "--builder",
        "ci-runner",
        "--workflow",
        "build",
    )


def verify_local_dependencies(cli: CliRunner, workspace: Path) -> None:
    """Uncommitted `dir` edits build and are reported, and no `dir` dependency certifies."""
    kernel = workspace / "kernel"
    (kernel / "lib.txt").write_text("local edit\n")
    assert cli.json("deps", "verify")["dirty"] == ["kernel"]
    cli.run("build", "//:ok")
    git(kernel, "restore", "lib.txt")
    local = cli.run(*receipt_args(cli.root), expect_ok=False)
    assert "local `dir` dependencies" in local.stderr, local.stderr

    manifest = cli.root / "bsmr.toml"
    declared = manifest.read_text()
    for entry in (
        'extra = { dir = "../kernel", git = "file:///x", version = "*" }\n',
        'extra = { version = "*" }\n',
    ):
        manifest.write_text(declared + entry)
        rejected = cli.run("deps", "update", expect_ok=False)
        assert "exactly one of `dir`, `git`, `image` or `managed`" in rejected.stderr, rejected.stderr
    manifest.write_text(declared + 'extra = { git = "--upload-pack=touch", version = "*" }\n')
    option = cli.run("deps", "update", expect_ok=False)
    assert "starting with `-`" in option.stderr, option.stderr
    manifest.write_text(declared)


def make_tagged_remote(workspace: Path, tags: list[str]) -> Path:
    """Create a bare repository with one commit per tag, plus a tag that is not a version."""
    source = workspace / "lynx-src"
    make_checkout(source, "")
    for tag in tags:
        commit_change(source, "lib.txt", f"{tag}\n")
        git(source, "tag", tag)
    git(source, "tag", "nightly")
    remote = workspace / "lynx.git"
    git(workspace, "clone", "-q", "--bare", str(source), str(remote))
    return remote


def verify_git_dependency(cli: CliRunner, workspace: Path) -> None:
    """A Git dependency locks its newest matching tag and builds from a fresh clone."""
    remote = make_tagged_remote(workspace, ["v6.17.0", "v6.18.0", "v6.19.1", "v7.0.0"])
    project = workspace / "gitapp"
    project.mkdir()
    for name in ("ok.bzl", "BUILD.bsmr"):
        (project / name).write_text((cli.root / name).read_text())
    (project / "bsmr.toml").write_text(
        f'version = "0.1.0"\n\n[deps]\nlynx = {{ git = "file://{remote}", version = "^6.18" }}\n'
    )
    app = CliRunner(binary=cli.binary, root=project, env=cli.env)
    app.run("init")
    locked = app.json("deps", "update")["lock"]["deps"]
    assert [(d["name"], d["version"]) for d in locked] == [("lynx", "6.19.1")], locked
    tagged = subprocess.run(
        ["git", "rev-parse", "v6.19.1^{commit}"],
        cwd=remote,
        check=True,
        capture_output=True,
        text=True,
    ).stdout.strip()
    assert locked[0]["revision"] == tagged
    assert locked[0]["tag"] == "v6.19.1"
    assert "dir" not in locked[0]

    receipt = project / "release-receipt.json"
    app.run(*receipt_args(project), "--output", str(receipt))
    app.run(*receipt_args(project), "--output", str(receipt), expect_ok=False)
    verified = app.json("deps", "receipt", "verify", str(receipt))
    assert verified["source_commit"] == SOURCE_COMMIT
    assert len(verified["artifacts"]) == 1

    # A fresh clone with an empty cache fetches the locked commit and builds.
    git(project, "init", "-q")
    git(project, "add", "bsmr.toml", "bsmr.lock", "BUILD.bsmr", "ok.bzl", ".bsmr")
    git(project, "commit", "-q", "-m", "app")
    fresh = workspace / "fresh" / "gitapp"
    git(workspace, "clone", "-q", str(project), str(fresh))
    home = workspace / "fresh-home"
    home.mkdir()
    clone = CliRunner(binary=cli.binary, root=fresh, env=dict(cli.env, HOME=str(home)))
    try:
        assert clone.json("deps", "verify")["lock_digest"] == app.json("deps", "verify")["lock_digest"]
        assert (home / ".bsmr" / "git-v1").is_dir()
        clone.run("build", "//:ok")

        # Builds never choose a newer version, even when one is published.
        source = workspace / "lynx-src"
        commit_change(source, "lib.txt", "v6.20.0\n")
        git(source, "tag", "v6.20.0")
        git(source, "push", "-q", str(remote), "v6.20.0")
        assert clone.json("deps", "verify")["lock"]["deps"][0]["version"] == "6.19.1"

        # A lock whose tree does not match the fetched commit fails closed.
        lock_path = fresh / "bsmr.lock"
        original = lock_path.read_text()
        tree = locked[0]["tree"]
        lock_path.write_text(original.replace(tree, "0" * 40))
        tampered = clone.run("deps", "verify", expect_ok=False)
        assert "has tree" in tampered.stderr, tampered.stderr
        clone.run("build", "//:ok", expect_ok=False)
        lock_path.write_text(original)

        verify_git_environment_ignored(clone, workspace)
        verify_parallel_first_use(clone, workspace)
        verify_moved_tag(clone, workspace, remote)
    finally:
        for runner in (app, clone):
            subprocess.run(
                [runner.binary, "kill"],
                cwd=runner.root,
                env=runner.env,
                capture_output=True,
                timeout=60,
                check=False,
            )


def git_output(repo: Path, *args: str) -> str:
    """Return git's stdout in `repo`."""
    return subprocess.run(
        ["git", *args], cwd=repo, check=True, capture_output=True, text=True
    ).stdout


def verify_git_environment_ignored(clone: CliRunner, workspace: Path) -> None:
    """`GIT_DIR` and `GIT_INDEX_FILE` from a git hook never reach the user's repository."""
    victim = workspace / "victim"
    make_checkout(victim, 'version = "1.0.0"\n')
    git(victim, "tag", "v1.0.0")
    index = victim / ".git" / "index"
    before = (git_output(victim, "for-each-ref"), index.read_bytes())
    home = workspace / "hook-home"
    home.mkdir()
    hooked = CliRunner(
        binary=clone.binary,
        root=clone.root,
        env=dict(
            clone.env,
            HOME=str(home),
            GIT_DIR=str(victim / ".git"),
            GIT_INDEX_FILE=str(index),
        ),
    )
    lock = clone.root / "bsmr.lock"
    locked = lock.read_text()
    hooked.run("deps", "update")
    hooked.run("deps", "verify")
    lock.write_text(locked)
    assert git_output(victim, "rev-parse", "--is-bare-repository").strip() == "false"
    assert (git_output(victim, "for-each-ref"), index.read_bytes()) == before
    assert (home / ".bsmr" / "git-v1").is_dir()


def verify_parallel_first_use(clone: CliRunner, workspace: Path) -> None:
    """Concurrent verifies on an empty cache all create or share one repository."""
    home = workspace / "parallel-home"
    home.mkdir()
    env = dict(clone.env, HOME=str(home))
    runs = [
        subprocess.Popen(
            [clone.binary, "deps", "verify"],
            cwd=clone.root,
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        for _ in range(8)
    ]
    for run in runs:
        _, err = run.communicate(timeout=120)
        assert run.returncode == 0, err
    assert len(list((home / ".bsmr" / "git-v1").iterdir())) == 1


def verify_moved_tag(clone: CliRunner, workspace: Path, remote: Path) -> None:
    """A tag moved after locking fails a fresh fetch, while the checked cache stays usable."""
    source = workspace / "lynx-src"
    commit_change(source, "lib.txt", "retagged\n")
    git(source, "tag", "-f", "v6.19.1")
    git(source, "push", "-q", "-f", str(remote), "v6.19.1")
    clone.run("deps", "verify")
    home = workspace / "moved-home"
    home.mkdir()
    moved = CliRunner(binary=clone.binary, root=clone.root, env=dict(clone.env, HOME=str(home)))
    failed = moved.run("deps", "verify", expect_ok=False)
    assert "names commit" in failed.stderr, failed.stderr


class LocalRegistry:
    """A registry:2 container on a loopback port, written through the distribution API."""

    def __init__(self) -> None:
        self.container = subprocess.run(
            ["docker", "run", "-d", "--rm", "-p", "127.0.0.1::5000", REGISTRY_IMAGE],
            check=True,
            capture_output=True,
            text=True,
        ).stdout.strip()
        port = subprocess.run(
            ["docker", "port", self.container, "5000/tcp"],
            check=True,
            capture_output=True,
            text=True,
        ).stdout.split()[0]
        self.host = port
        # The registry logs this line once its listener accepts connections.
        with subprocess.Popen(
            ["docker", "logs", "-f", self.container],
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
        ) as logs:
            assert logs.stdout is not None
            for line in logs.stdout:
                if "listening on" in line:
                    break
            logs.kill()

    def request(self, method: str, url: str, body: bytes, headers: dict[str, str]) -> dict[str, str]:
        """Send one request and return the response headers."""
        req = urllib.request.Request(url, data=body, method=method, headers=headers)
        with urllib.request.urlopen(req) as response:
            return dict(response.headers)

    def push(self, repository: str, tag: str) -> str:
        """Push a distinct empty image under `tag` and return its manifest digest."""
        base = f"http://{self.host}/v2/{repository}"
        config = b"{}"
        config_digest = "sha256:" + hashlib.sha256(config).hexdigest()
        octets = {"Content-Type": "application/octet-stream"}
        upload = self.request("POST", f"{base}/blobs/uploads/", b"", octets)["Location"]
        separator = "&" if "?" in upload else "?"
        location = upload if upload.startswith("http") else f"http://{self.host}{upload}"
        self.request("PUT", f"{location}{separator}digest={config_digest}", config, octets)
        manifest = json.dumps(
            {
                "schemaVersion": 2,
                "mediaType": OCI_MANIFEST,
                "config": {
                    "mediaType": "application/vnd.oci.image.config.v1+json",
                    "digest": config_digest,
                    "size": len(config),
                },
                "layers": [],
                "annotations": {"tag": tag},
            }
        ).encode()
        self.request("PUT", f"{base}/manifests/{tag}", manifest, {"Content-Type": OCI_MANIFEST})
        return "sha256:" + hashlib.sha256(manifest).hexdigest()

    def stop(self) -> None:
        """Remove the container, so later commands prove they need no registry."""
        subprocess.run(["docker", "kill", self.container], check=False, capture_output=True)


def verify_images_and_managed(cli: CliRunner, workspace: Path) -> None:
    """Image tags resolve to digests on update only; managed versions pass through unchanged."""
    registry = LocalRegistry()
    project = workspace / "imageapp"
    project.mkdir()
    app = CliRunner(binary=cli.binary, root=project, env=cli.env)
    try:
        digests = {tag: registry.push("valkey", tag) for tag in ("9.0.3", "9.1.0", "v9.1.2", "10.0.0", "latest")}
        for name in ("ok.bzl", "BUILD.bsmr"):
            (project / name).write_text((cli.root / name).read_text())
        manifest = project / "bsmr.toml"
        declared = (
            'version = "0.1.0"\n\n[deps]\n'
            f'valkey = {{ image = "{registry.host}/valkey", version = "~9.1" }}\n'
            'valkey-elasticache = { managed = "elasticache/valkey", version = "9.1" }\n'
        )
        manifest.write_text(declared)
        app.run("init")
        app.run("deps", "update")

        shown = json.loads(app.run("deps", "show", "--json").stdout)
        kinds = {entry["name"]: entry["kind"] for entry in shown}
        assert kinds == {"valkey": "image", "valkey-elasticache": "managed"}, shown
        image = json.loads(app.run("deps", "show", "valkey", "--json").stdout)
        assert image["tag"] == "v9.1.2", image
        assert image["version"] == "9.1.2", image
        assert image["digest"] == digests["v9.1.2"], image
        assert image["reference"] == f"{registry.host}/valkey@{digests['v9.1.2']}", image
        managed = json.loads(app.run("deps", "show", "valkey-elasticache", "--json").stdout)
        assert managed == {
            "kind": "managed",
            "name": "valkey-elasticache",
            "version": "9.1",
            "service": "elasticache/valkey",
        }, managed
        # Terraform's `external` data source accepts only an object of strings.
        assert all(isinstance(value, str) for value in {**image, **managed}.values())
        missing = app.run("deps", "show", "nope", "--json", expect_ok=False)
        assert "no dependency `nope`" in missing.stderr, missing.stderr

        # A newer matching tag changes nothing until `deps update`, and verifying needs no registry.
        registry.push("valkey", "9.1.3")
        registry.stop()
        assert app.json("deps", "verify")["lock_digest"]
        app.run("build", "//:ok")
        assert json.loads(app.run("deps", "show", "valkey", "--json").stdout)["tag"] == "v9.1.2"

        for entry, message in (
            ('bad = { managed = "elasticache/valkey", version = "~9.1" }\n', "one exact"),
            ('bad = { image = "valkey/valkey", version = "*" }\n', "`<registry>/<path>`"),
            ('bad = { image = "x.io/a", git = "file:///x", version = "*" }\n', "exactly one of"),
        ):
            manifest.write_text(declared + entry)
            rejected = app.run("deps", "update", expect_ok=False)
            assert message in rejected.stderr, rejected.stderr
        manifest.write_text(declared)
    finally:
        registry.stop()
        subprocess.run(
            [app.binary, "kill"],
            cwd=app.root,
            env=app.env,
            capture_output=True,
            timeout=60,
            check=False,
        )


def main() -> None:
    """Run every dependency qualification check against one bsmr binary."""
    binary = str(Path(sys.argv[1]).resolve())
    with tempfile.TemporaryDirectory(prefix="bsmr-deps-") as temporary:
        workspace = Path(temporary)
        root = workspace / "app"
        root.mkdir()
        env = dict(os.environ, BSMR_LOCAL_CACHE_DIR=str(workspace / "cache"))
        cli = CliRunner(binary=binary, root=root, env=env)
        try:
            verify_build_without_dependencies(cli)
            verify_lock(cli, workspace)
            verify_versions(cli, workspace)
            verify_stale_lock(cli, workspace)
            verify_local_dependencies(cli, workspace)
            verify_git_dependency(cli, workspace)
            verify_images_and_managed(cli, workspace)
            print(
                "PASS: dir, git, image and managed locks, versions, one source per name, "
                "build gate, deps show, receipts"
            )
        finally:
            subprocess.run(
                [binary, "kill"], cwd=root, env=env, capture_output=True, timeout=60, check=False
            )


if __name__ == "__main__":
    main()
