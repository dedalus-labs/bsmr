# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

"""Verify that a daemon exits when its bsmr executable is replaced or removed."""

import fcntl
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
from pathlib import Path
from types import FrameType

ISOLATION = "replaced-exe"
EXIT_TIMEOUT_S = 10


def _raise_exit_timeout(_signum: int, _frame: FrameType | None) -> None:
    """Abort a blocking daemon lock wait when the daemon fails to exit in time."""
    raise TimeoutError(f"daemon did not release its lock within {EXIT_TIMEOUT_S}s")


class Project:
    """Own an isolated bsmr binary copy, project directory, and daemon state."""

    def __init__(self, source_binary: Path, temp_root: Path) -> None:
        """Install a mutable binary copy beside a fresh project and isolated HOME."""
        self.source_binary = source_binary
        self.bin_dir = temp_root / "bin"
        self.bin_dir.mkdir()
        self.binary = self.bin_dir / "bsmr"
        shutil.copy2(source_binary, self.binary)
        self.root = temp_root / "project"
        self.root.mkdir()
        self.home = temp_root / "home"
        self.home.mkdir()
        self.daemon = self.home / ".bsmr" / "bsmrd" / self.root.relative_to("/") / ISOLATION
        self.env = os.environ | {"HOME": str(self.home)}
        self.env.pop("BSMR_ISOLATION_DIR", None)
        (self.root / "data.txt").write_text("payload\n")
        (self.root / "BUILD.bsmr").write_text('filegroup(name = "data", srcs = ["data.txt"])\n')

    def run(self, *args: str) -> subprocess.CompletedProcess[str]:
        """Run one bounded CLI command against the mutable binary copy."""
        command = [str(self.binary), "--isolation-dir", ISOLATION, *args]
        result = subprocess.run(
            command, cwd=self.root, env=self.env, capture_output=True, text=True, timeout=180
        )
        assert result.returncode == 0, f"bsmr {' '.join(args)}:\n{result.stdout}{result.stderr}"
        return result

    def daemon_pid(self) -> int:
        """Read the PID recorded by the active daemon."""
        info = json.loads((self.daemon / "bsmrd.info").read_text())
        pid = int(info["pid"])
        return pid

    def replace_binary(self) -> None:
        """Atomically replace the executable with a fresh inode at the same path."""
        staged = self.bin_dir / "bsmr.staged"
        shutil.copy2(self.source_binary, staged)
        os.replace(staged, self.binary)

    def wait_for_daemon_exit(self) -> None:
        """Wait in the kernel for the daemon to release bsmrd.lock without polling."""
        lock_path = self.daemon / "bsmrd.lock"
        previous_handler = signal.signal(signal.SIGALRM, _raise_exit_timeout)
        signal.alarm(EXIT_TIMEOUT_S)
        try:
            with lock_path.open("rb") as lock_file:
                fcntl.flock(lock_file.fileno(), fcntl.LOCK_SH)
                fcntl.flock(lock_file.fileno(), fcntl.LOCK_UN)
        finally:
            signal.alarm(0)
            signal.signal(signal.SIGALRM, previous_handler)


def pid_alive(pid: int) -> bool:
    """Return whether a process with `pid` still exists."""
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        alive = False
    else:
        alive = True
    return alive


def qualify(project: Project) -> None:
    """Verify idle exit on replace, immediate restart on build, and exit on unlink."""
    project.run("init")
    project.run("build", "//:data")
    pid_initial = project.daemon_pid()
    assert pid_alive(pid_initial), "initial daemon should be running"

    # Idle daemon exits on its own when its executable is replaced in place.
    project.replace_binary()
    project.wait_for_daemon_exit()
    project.run("build", "//:data")
    pid_after_idle_replace = project.daemon_pid()
    assert pid_after_idle_replace != pid_initial, "expected new daemon after idle replacement"
    assert not pid_alive(pid_initial), "replaced daemon PID should no longer exist"

    # Immediate command right after replacement restarts cleanly with no race failure.
    project.replace_binary()
    project.run("build", "//:data")
    pid_after_immediate_build = project.daemon_pid()
    assert pid_after_immediate_build != pid_after_idle_replace, (
        "expected new daemon after immediate build following replacement"
    )

    # Removing the executable also causes the idle daemon to exit.
    project.binary.unlink()
    project.wait_for_daemon_exit()
    shutil.copy2(project.source_binary, project.binary)
    project.run("build", "//:data")
    pid_after_unlink = project.daemon_pid()
    assert pid_after_unlink != pid_after_immediate_build, "expected new daemon after unlink"


def main() -> None:
    """Run the executable replacement end-to-end checks against the supplied bsmr binary."""
    binary = Path(sys.argv[1]).resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="bsmr-replaced-exe-") as temporary:
        project = Project(source_binary=binary, temp_root=Path(temporary).resolve())
        try:
            qualify(project)
        finally:
            if project.binary.exists():
                project.run("kill")
    print("ok: daemon exits when executable is replaced or removed and next command starts fresh")


if __name__ == "__main__":
    main()
