# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Builds a registry:2 container pre-seeded with tagged images for image dependency pins.

FROM bsmr-harness-toolchain:latest AS seed

COPY registry/seed.py /seed.py
RUN python3 /seed.py /var/lib/registry harness/base 1.0.0 1.1.0 2.0.0

FROM registry:2@sha256:a3d8aaa63ed8681a604f1dea0aa03f100d5895b6a58ace528858a7b332415373

COPY --from=seed /var/lib/registry /var/lib/registry
