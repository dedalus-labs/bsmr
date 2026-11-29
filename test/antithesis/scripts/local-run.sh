#!/usr/bin/env bash
# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Runs the local verification loop and checks SDK assertion outcomes without Antithesis faults.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
HARNESS_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
DURATION_SECS="${1:-90}"
OUT_DIR="$(mktemp -d "${TMPDIR:-/tmp}/bsmr-antithesis-local-XXXXXX")"

export COMPOSE_FILE="${HARNESS_DIR}/config/docker-compose.yaml:${HARNESS_DIR}/docker-compose.coverage.yaml"
export COMPOSE_PROJECT_NAME="bsmr-antithesis-local"

cleanup() {
	docker compose down -v >/dev/null 2>&1 || true
}
trap cleanup EXIT

echo "==> Starting local workload (duration=${DURATION_SECS}s, output=${OUT_DIR})"
docker compose down -v >/dev/null 2>&1 || true
docker compose up -d
docker compose exec -T driver /opt/antithesis/test/v1/main/first_start_workload

echo "==> Waiting for setup_complete"
timeout 300 sh -c 'until docker compose exec -T driver grep -qs antithesis_setup /tmp/sdk.jsonl 2>/dev/null; do sleep 2; done'
echo "==> Setup complete; exercising workload for ${DURATION_SECS}s"
sleep "${DURATION_SECS}"

docker compose cp driver:/tmp/sdk.jsonl "${OUT_DIR}/sdk.jsonl"
docker compose logs > "${OUT_DIR}/compose.log" 2>&1 || true

echo "==> Verifying debug tools in containers"
docker compose exec -T nativelink jq --version >/dev/null
docker compose exec -T client1 socat -V >/dev/null
docker compose exec -T driver curl --version >/dev/null

docker compose stop

echo "==> Assertions that would fail without faults (only fault-dependent assertions expected):"
jq -rs '[.[].antithesis_assert // empty] | group_by(.message)[]
  | select(if .[0].assert_type == "sometimes" then any(.hit and .condition) | not
           else any(.hit and (.condition | not)) or (.[0].must_hit and (any(.hit) | not)) end)
  | "\(.[0].display_type)\t\(.[0].message)"' "${OUT_DIR}/sdk.jsonl"

echo "==> Testing eventually rule directly"
docker compose down -v >/dev/null 2>&1 || true
DISABLE_EVENTUALLY=0 EVENTUALLY_AFTER_SECS=25 docker compose up -d
docker compose exec -T driver /opt/antithesis/test/v1/main/first_start_workload
timeout 300 sh -c 'until [ "$(docker inspect -f "{{.State.Running}}" driver 2>/dev/null)" = "false" ]; do sleep 2; done'
exit_code="$(docker inspect -f '{{.State.ExitCode}}' driver)"
docker compose cp driver:/tmp/sdk.jsonl "${OUT_DIR}/sdk-eventually.jsonl"
echo "Eventually driver exit code: ${exit_code}"
test "${exit_code}" -eq 0
echo "==> Local run logs saved to ${OUT_DIR}"
