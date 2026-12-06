# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Parses Rust libtest listings and execution results and validates rust.* test options.

_RUST_COVERAGE = read_root_config("rust", "coverage", None)
_RUST_TEST_THREADS = read_root_config("rust", "test_threads", None)
_RUST_TEST_FILTER = read_root_config("rust", "test_filter", None)
_RUST_PARTITION = read_root_config("rust", "partition", None)

def _parse_bool_config(property: str, raw: str | None) -> bool:
    """Strictly validate a boolean property from the root [rust] section."""
    if raw == None:
        return False
    value = raw.strip().lower()
    if value in ("true", "1"):
        return True
    if value in ("false", "0"):
        return False
    fail("Invalid rust.{} config value '{}': expected 'true' or 'false'".format(property, raw))

def rust_coverage_enabled() -> bool:
    """Return whether root configuration enables Rust LLVM source coverage."""
    return _parse_bool_config("coverage", _RUST_COVERAGE)

def _parse_test_filter(raw: str | None) -> str | None:
    """Normalize an optional substring filter for focused Rust test execution."""
    if raw == None:
        return None
    value = raw.strip()
    return value if value else None

def rust_test_filter() -> str | None:
    """Return an optional substring filter for focused Rust test execution."""
    return _parse_test_filter(_RUST_TEST_FILTER)

def _parse_test_threads(raw: str | None) -> str | None:
    """Validate root rust.test_threads as a positive integer string."""
    if raw == None:
        return None
    value = raw.strip()
    if not value.isdigit() or int(value) < 1:
        fail("Invalid rust.test_threads config value '{}': expected a positive integer".format(raw))
    return str(int(value))

def rust_test_threads() -> str | None:
    """Return validated root rust.test_threads when configured."""
    return _parse_test_threads(_RUST_TEST_THREADS)

def _parse_test_partition(raw: str | None) -> (str, int, int) | None:
    """Validate nextest-style rust.partition (count:m/n or hash:m/n)."""
    if raw == None:
        return None
    value = raw.strip()
    parts = value.split(":", 1)
    if len(parts) != 2 or parts[0] not in ("count", "hash"):
        fail("Invalid rust.partition config value '{}': expected 'count:<m>/<n>' or 'hash:<m>/<n>'".format(raw))
    strategy = parts[0]
    fraction = parts[1].split("/", 1)
    if len(fraction) != 2 or not fraction[0].isdigit() or not fraction[1].isdigit():
        fail("Invalid rust.partition config value '{}': expected 'count:<m>/<n>' or 'hash:<m>/<n>'".format(raw))
    index = int(fraction[0])
    total = int(fraction[1])
    if total < 1 or index < 1 or index > total:
        fail("Invalid rust.partition config value '{}': shard index must satisfy 1 <= m <= n".format(raw))
    return (strategy, index, total)

def rust_test_partition() -> (str, int, int) | None:
    """Return validated nextest-style rust.partition when configured."""
    return _parse_test_partition(_RUST_PARTITION)

def make_libtest_listing_parser(
    target_prefix: str,
    partition: (str, int, int) | None = None,
    test_filter: str | None = None,
):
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
            if test_filter != None and test_filter not in name:
                continue
            names.append(name)

        names = sorted(names)
        if partition != None:
            strategy, index, total = partition
            selected = []
            for pos, name in enumerate(names):
                if strategy == "count":
                    bucket = pos % total
                else:
                    digest = hash(target_prefix + "::" + name)
                    if digest < 0:
                        digest = -digest
                    bucket = digest % total
                if bucket == index - 1:
                    selected.append(name)
            names = selected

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
