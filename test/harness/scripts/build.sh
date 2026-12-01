#!/usr/bin/env bash
# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Builds all linux/amd64 images for the Bessemer containerized fault-injection harness.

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
	-t bsmr-harness-toolchain:latest \
	"${HARNESS_DIR}"

echo "==> Building NativeLink v1.9.0 image"
docker build --platform linux/amd64 \
	-f "${HARNESS_DIR}/nativelink/Dockerfile" \
	-t bsmr-harness-nativelink:latest \
	"${HARNESS_DIR}"

echo "==> Building Git dependency server image"
docker build --platform linux/amd64 \
	-f "${HARNESS_DIR}/gitserver/Dockerfile" \
	-t bsmr-harness-gitserver:latest \
	"${HARNESS_DIR}"

echo "==> Building seeded registry image"
docker build --platform linux/amd64 \
	-f "${HARNESS_DIR}/registry/Dockerfile" \
	-t bsmr-harness-registry:latest \
	"${HARNESS_DIR}"

echo "==> Building Bessemer binary image"
docker build --platform linux/amd64 \
	--build-arg "CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS}" \
	-f "${HARNESS_DIR}/sut/Dockerfile" \
	-t bsmr-harness-bsmr:latest \
	"${REPO_ROOT}"

echo "==> Building harness client image"
docker build --platform linux/amd64 \
	-f "${HARNESS_DIR}/client/Dockerfile" \
	-t bsmr-harness-client:latest \
	"${REPO_ROOT}"

echo "==> Building harness driver image"
docker build --platform linux/amd64 \
	-f "${HARNESS_DIR}/driver/Dockerfile" \
	-t bsmr-harness-driver:latest \
	"${HARNESS_DIR}"

echo "==> Build complete"
