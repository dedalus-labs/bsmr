#!/usr/bin/env bash
# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Validates and launches an Antithesis run of the Bessemer REAPI harness.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
HARNESS_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
REPO_ROOT="$(cd "${HARNESS_DIR}/../.." && pwd)"

FAULT_TOLERANCE="${1:?usage: launch.sh <resilient|high_availability> <max-compute-hours> [run-name]}"
MAX_COMPUTE_HOURS="${2:?usage: launch.sh <resilient|high_availability> <max-compute-hours> [run-name]}"
RUN_NAME="${3:-bsmr-reapi-${FAULT_TOLERANCE}}"
COMMIT_SHA="${COMMIT_SHA:-$(git -C "${REPO_ROOT}" rev-parse --short HEAD 2>/dev/null || echo unknown)}"

snouty validate "${HARNESS_DIR}/config" --timeout 5m

snouty launch \
	--launcher basic_test \
	--config "${HARNESS_DIR}/config" \
	--test-name "${RUN_NAME}" \
	--source "bsmr-reapi-antithesis" \
	--description "Bessemer + NativeLink v1.9.0 REAPI fault-injection run (${FAULT_TOLERANCE})" \
	--fault-tolerance "${FAULT_TOLERANCE}" \
	--fault-exclusions '^driver$' \
	--max-compute-hours "${MAX_COMPUTE_HOURS}" \
	--setup-timeout 5m \
	--param "attrs.plugin_version=0.2.4" \
	--param "attrs.sut_commit=${COMMIT_SHA}" \
	--param "attrs.fault_profile=${FAULT_TOLERANCE}"
