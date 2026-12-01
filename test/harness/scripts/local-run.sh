#!/usr/bin/env bash
# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Runs the containerized fault-injection harness locally and checks exit status and assertion events.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
HARNESS_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
DURATION_SECS="${1:-60}"
OUT_DIR="$(mktemp -d "${TMPDIR:-/tmp}/bsmr-harness-local-XXXXXX")"

export COMPOSE_FILE="${HARNESS_DIR}/config/docker-compose.yaml"
export COMPOSE_PROJECT_NAME="bsmr-harness-local"

cleanup() {
	docker compose down -v >/dev/null 2>&1 || true
}
trap cleanup EXIT

echo "==> Running local harness (duration=${DURATION_SECS}s, output=${OUT_DIR})"
docker compose down -v >/dev/null 2>&1 || true
EVENTUALLY_AFTER_SECS="${DURATION_SECS}" HARNESS_LOG_PATH="/tmp/harness-events.jsonl" \
	docker compose up -d

# The driver ends its own run after the workload and the fault-free checks, so its exit is the event to wait on.
exit_code="$(docker wait driver)"
docker compose cp driver:/tmp/harness-events.jsonl "${OUT_DIR}/harness-events.jsonl" || true
docker compose logs > "${OUT_DIR}/compose.log" 2>&1 || true

echo "Driver exit code: ${exit_code}"
if [ "${exit_code}" -ne 0 ]; then
	docker compose logs --no-color driver | tail -n 200
fi
if [ -f "${OUT_DIR}/harness-events.jsonl" ]; then
	jq -rs '[.[] | select(.event == "assert")] | group_by(.message)[]
	  | "\(.[0].kind)\tpass=\([.[] | select(.ok)] | length)\tfail=\([.[] | select(.ok | not)] | length)\t\(.[0].message)"' \
	  "${OUT_DIR}/harness-events.jsonl"
	# CI keeps only this log, so print each failed assertion's details, not just its count.
	jq -cs '[.[] | select(.event == "assert" and (.kind == "always" or .kind == "unreachable") and (.ok | not))][:20][]' \
	  "${OUT_DIR}/harness-events.jsonl"
	failed="$(jq -rs '[.[] | select(.event == "assert" and (.kind == "always" or .kind == "unreachable") and (.ok | not))] | length' "${OUT_DIR}/harness-events.jsonl")"
	echo "Failed always/unreachable assertions: ${failed}"
	test "${failed}" -eq 0
fi
test "${exit_code}" -eq 0
echo "==> Local run logs saved to ${OUT_DIR}"
