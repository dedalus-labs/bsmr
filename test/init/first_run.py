# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

"""Verify fresh `bsmr init` projects build standard prelude rules with no extra tree files."""

import json
import subprocess
import sys
import tempfile
from pathlib import Path

ISOLATION = "init-first-run"


class Project:
    """Drive one fresh `bsmr init` checkout through a single engine binary."""

    def __init__(self, binary: Path, root: Path) -> None:
        """Bind `binary` to an empty directory at `root`."""
        self.binary = binary
        self.root = root

    def run(self, *args: str) -> subprocess.CompletedProcess[str]:
        """Run one `bsmr` command in the project and require exit status 0."""
        cmd = [self.binary, "--isolation-dir", ISOLATION, *args]
        res = subprocess.run(cmd, cwd=self.root, capture_output=True, text=True, timeout=180)
        assert res.returncode == 0, f"bsmr {' '.join(args)}:\n{res.stdout}{res.stderr}"
        return res

    def init(self) -> None:
        """Initialize Git and create the minimal `.bsmr` marker."""
        git = subprocess.run(
            ["git", "init", "-q"], cwd=self.root, capture_output=True, text=True, timeout=30
        )
        assert git.returncode == 0, git.stdout + git.stderr
        self.run("init")

    def build_output(self, target: str) -> Path:
        """Build `target` and return its single materialized output path."""
        res = self.run("build", target, "--console", "simple", "--show-output=json")
        outputs: dict[str, str] = json.loads(res.stdout)
        assert len(outputs) == 1, outputs
        path = Path(next(iter(outputs.values())))
        return path

    def assert_clean_tree(self, expected: set[str]) -> None:
        """Require the checkout to hold only the authored files and `.bsmr`."""
        git = subprocess.run(
            ["git", "status", "--porcelain", "--ignored"],
            cwd=self.root,
            capture_output=True,
            text=True,
            timeout=30,
        )
        assert git.returncode == 0, git.stdout + git.stderr
        entries = {line[3:] for line in git.stdout.splitlines() if line}
        assert entries == expected, f"unexpected files in tree: {entries} != {expected}"
        assert (self.root / ".bsmr").read_text() == "[project]\n  root = .\n"


def run_binary(path: Path) -> str:
    """Execute one built target and return its standard output."""
    res = subprocess.run([path], capture_output=True, text=True, timeout=60)
    assert res.returncode == 0, f"{path}:\n{res.stdout}{res.stderr}"
    out = res.stdout
    return out


def verify_genrule(binary: Path, root: Path) -> None:
    """Build a standalone `genrule` in a fresh `bsmr init` repository."""
    project = Project(binary=binary, root=root)
    project.init()
    (root / "BUILD.bsmr").write_text('genrule(name="x", out="x.txt", cmd="echo hi > $OUT")\n')
    try:
        output = project.build_output(target="//:x")
        assert output.read_text() == "hi\n", output.read_text()
        project.assert_clean_tree(expected={".bsmr", "BUILD.bsmr"})
    finally:
        project.run("clean")
        project.run("kill")


def verify_executable(
    binary: Path,
    root: Path,
    source_name: str,
    source_text: str,
    build_text: str,
    expected_stdout: str,
) -> None:
    """Build and execute one prelude language hello world in a fresh `bsmr init` repository."""
    project = Project(binary=binary, root=root)
    project.init()
    (root / source_name).write_text(source_text)
    (root / "BUILD.bsmr").write_text(build_text)
    try:
        output = project.build_output(target="//:hello")
        actual = run_binary(path=output)
        assert actual == expected_stdout, f"{actual!r} != {expected_stdout!r}"
        project.assert_clean_tree(expected={".bsmr", "BUILD.bsmr", source_name})
    finally:
        project.run("clean")
        project.run("kill")


def main() -> None:
    """Qualify first-run genrule, Rust, Go, C++, and Python builds in fresh `bsmr init` repos."""
    binary = Path(sys.argv[1]).resolve(strict=True)
    cases = [
        (
            "rust",
            "main.rs",
            'fn main() { println!("hello rust"); }\n',
            'rust_binary(name="hello", srcs=["main.rs"], crate_root="main.rs")\n',
            "hello rust\n",
        ),
        (
            "go",
            "main.go",
            'package main\n\nimport "fmt"\n\nfunc main() { fmt.Println("hello go") }\n',
            'go_binary(name="hello", srcs=["main.go"])\n',
            "hello go\n",
        ),
        (
            "cxx",
            "main.cpp",
            '#include <iostream>\nint main() { std::cout << "hello cxx\\n"; return 0; }\n',
            'cxx_binary(name="hello", srcs=["main.cpp"])\n',
            "hello cxx\n",
        ),
        (
            "python",
            "main.py",
            'print("hello python")\n',
            'python_binary(name="hello", main="main.py")\n',
            "hello python\n",
        ),
    ]
    with tempfile.TemporaryDirectory(prefix="bsmr-init-first-run-") as temporary:
        base = Path(temporary).resolve()
        genrule_root = base / "genrule"
        genrule_root.mkdir()
        verify_genrule(binary=binary, root=genrule_root)
        for name, source_name, source_text, build_text, expected_stdout in cases:
            case_root = base / name
            case_root.mkdir()
            verify_executable(
                binary=binary,
                root=case_root,
                source_name=source_name,
                source_text=source_text,
                build_text=build_text,
                expected_stdout=expected_stdout,
            )
    print("ok: fresh `bsmr init` builds genrule, rust, go, cxx, and python with a clean tree")


if __name__ == "__main__":
    main()
