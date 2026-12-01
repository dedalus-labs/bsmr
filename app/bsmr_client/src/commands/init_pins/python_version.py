# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

"""Print the running interpreter's version as JSON for `bsmr init` to pin."""

import json
import sys


def main() -> None:
    version = {"major": sys.version_info.major, "minor": sys.version_info.minor}
    json.dump(version, sys.stdout)


if __name__ == "__main__":
    main()
