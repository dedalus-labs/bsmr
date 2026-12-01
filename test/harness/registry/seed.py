# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

"""Write tagged OCI images straight into a registry's filesystem storage, with no server."""

import hashlib
import io
import json
import sys
import tarfile
from pathlib import Path

LAYER_TYPE = "application/vnd.oci.image.layer.v1.tar"
CONFIG_TYPE = "application/vnd.oci.image.config.v1+json"
MANIFEST_TYPE = "application/vnd.oci.image.manifest.v1+json"


class Storage:
    """The distribution filesystem layout for one repository under a storage root."""

    def __init__(self, root: Path, repository: str) -> None:
        """Address `<root>/docker/registry/v2`, the layout the registry serves from."""
        self.v2 = root / "docker" / "registry" / "v2"
        self.repository = self.v2 / "repositories" / repository

    def blob(self, data: bytes) -> str:
        """Store content-addressed bytes and return their `sha256:` digest."""
        hex_digest = hashlib.sha256(data).hexdigest()
        path = self.v2 / "blobs" / "sha256" / hex_digest[:2] / hex_digest / "data"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
        return f"sha256:{hex_digest}"

    def link(self, relative: str, digest: str) -> None:
        """Write one link file naming `digest`."""
        path = self.repository / relative / "link"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(digest)

    def layer(self, data: bytes) -> str:
        """Store a layer or config blob and link it into the repository."""
        digest = self.blob(data)
        self.link(f"_layers/sha256/{digest.removeprefix('sha256:')}", digest)
        return digest

    def tag(self, tag: str, manifest: bytes) -> str:
        """Store a manifest revision and point `tag` at it."""
        digest = self.blob(manifest)
        hex_digest = digest.removeprefix("sha256:")
        self.link(f"_manifests/revisions/sha256/{hex_digest}", digest)
        self.link(f"_manifests/tags/{tag}/current", digest)
        self.link(f"_manifests/tags/{tag}/index/sha256/{hex_digest}", digest)
        return digest


def layer_tar(version: str) -> bytes:
    """Build a reproducible single-file layer whose content names the release."""
    content = f"{version}\n".encode()
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w", format=tarfile.USTAR_FORMAT) as tar:
        info = tarfile.TarInfo("etc/harness-release")
        info.size = len(content)
        info.mode = 0o644
        tar.addfile(info, io.BytesIO(content))
    return buffer.getvalue()


def canonical(value: object) -> bytes:
    """Serialize JSON with sorted keys so every build hashes identically."""
    return json.dumps(value, sort_keys=True, separators=(",", ":")).encode()


def push(storage: Storage, version: str) -> str:
    """Store one image tagged `version` and return its manifest digest."""
    layer = layer_tar(version)
    layer_digest = storage.layer(layer)
    config = canonical(
        {
            "architecture": "amd64",
            "os": "linux",
            "rootfs": {"type": "layers", "diff_ids": [layer_digest]},
        },
    )
    config_digest = storage.layer(config)
    manifest = canonical(
        {
            "schemaVersion": 2,
            "mediaType": MANIFEST_TYPE,
            "config": {"mediaType": CONFIG_TYPE, "digest": config_digest, "size": len(config)},
            "layers": [{"mediaType": LAYER_TYPE, "digest": layer_digest, "size": len(layer)}],
        },
    )
    return storage.tag(version, manifest)


def main(argv: list[str]) -> int:
    """Seed `<root>` with `<repository>` tagged by each version argument."""
    if len(argv) < 4:
        print("usage: seed.py <storage-root> <repository> <version>...", file=sys.stderr)
        return 2
    storage = Storage(Path(argv[1]), argv[2])
    for version in argv[3:]:
        print(f"{argv[2]}:{version} {push(storage, version)}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
