# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Parses Rust libtest listings and execution results for InternalRunnerTestInfo.

def make_libtest_listing_parser(target_prefix: str):
    """Build a Starlark callback that parses libtest --list --format terse output."""

    def _parse_listing(stdout: str) -> list[dict[str, str]]:
        names = []
        for raw_line in stdout.splitlines():
            line = raw_line.strip()
            if not line.endswith(": test"):
                continue
            name = line[:-len(": test")].strip()
            if not name:
                continue
            names.append(name)

        names = sorted(names)
        return [
            {
                "name": target_prefix + " - " + name,
                "filter": name,
            }
            for name in names
        ]

    return _parse_listing

def make_libtest_result_parser(target_prefix: str):
    """Build a Starlark callback that converts libtest stdout/stderr into per-test results."""

    def _parse_result(stdout: str, stderr: str, exit_code: int) -> list[dict[str, typing.Any]]:
        results = []
        has_failure = False
        details_text = "---- STDOUT ----\n" + stdout + "\n---- STDERR ----\n" + stderr
        for raw_line in stdout.splitlines():
            line = raw_line.strip()
            if not line.startswith("test "):
                continue
            marker = " ... "
            idx = line.find(marker)
            if idx == -1:
                continue
            test_name = line[len("test "):idx].strip()
            outcome = line[idx + len(marker):].strip()
            if not test_name:
                continue

            status = None
            message = None
            details = None
            if outcome == "ok":
                status = "PASS"
            elif outcome.startswith("FAILED"):
                status = "FAIL"
                message = "test failed"
                details = details_text
                has_failure = True
            elif outcome == "ignored" or outcome.startswith("ignored,"):
                status = "SKIP"
                if outcome.startswith("ignored,"):
                    message = outcome[len("ignored,"):].strip()
            else:
                continue

            results.append({
                "name": target_prefix + " - " + test_name,
                "status": status,
                "message": message,
                "duration": None,
                "details": details,
            })

        if exit_code != 0 and not has_failure:
            if results:
                results[-1]["status"] = "FAIL"
                results[-1]["message"] = "test binary exited with code {}".format(exit_code)
                results[-1]["details"] = details_text
            else:
                return []

        return results

    return _parse_result
