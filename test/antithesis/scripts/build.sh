#!/usr/bin/env bash
# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Builds all linux/amd64 images for the Bessemer Antithesis harness with disk-space and instrumentation checks.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
HARNESS_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
REPO_ROOT="$(cd "${HARNESS_DIR}/../.." && pwd)"

MIN_FREE_GIB="${MIN_FREE_GIB:-40}"
CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-16}"

avail_kib="$(df -Pk "${HOME}" | awk 'NR==2 {print $4}')"
avail_gib="$((avail_kib / 1024 / 1024))"
echo "Free disk space in ${HOME}: ${avail_gib} GiB (minimum required: ${MIN_FREE_GIB} GiB)"
if [ "${avail_gib}" -lt "${MIN_FREE_GIB}" ]; then
	echo "Refusing to build: free disk space (${avail_gib} GiB) is below ${MIN_FREE_GIB} GiB" >&2
	exit 1
fi

export DOCKER_BUILDKIT=1

echo "==> Building shared toolchain base image"
docker build --platform linux/amd64 \
	-f "${HARNESS_DIR}/toolchain/Dockerfile" \
	-t bsmr-antithesis-toolchain:latest \
	"${HARNESS_DIR}"

echo "==> Building NativeLink v1.9.0 image"
docker build --platform linux/amd64 \
	-f "${HARNESS_DIR}/nativelink/Dockerfile" \
	-t bsmr-antithesis-nativelink:latest \
	"${HARNESS_DIR}"

echo "==> Building Antithesis-instrumented bsmr binary image"
docker build --platform linux/amd64 \
	--build-arg "CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS}" \
	-f "${HARNESS_DIR}/sut/Dockerfile" \
	-t bsmr-antithesis-bsmr:latest \
	"${REPO_ROOT}"

echo "==> Building Antithesis-instrumented client image"
docker build --platform linux/amd64 \
	-f "${HARNESS_DIR}/client/Dockerfile" \
	-t bsmr-antithesis-client:latest \
	"${HARNESS_DIR}"

echo "==> Building Antithesis-instrumented driver image"
docker build --platform linux/amd64 \
	-f "${HARNESS_DIR}/driver/Dockerfile" \
	-t bsmr-antithesis-driver:latest \
	"${HARNESS_DIR}"

echo "==> Verifying snouty config validation"
snouty validate "${HARNESS_DIR}/config" --timeout 5m
echo "==> Build and validation complete"
