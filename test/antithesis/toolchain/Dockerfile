# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Shared Debian Trixie toolchain image used by NativeLink, Bessemer clients, and the driver.

FROM debian:trixie-slim

RUN apt-get update && apt-get install -y --no-install-recommends \
      bash \
      ca-certificates \
      coreutils \
      curl \
      gawk \
      gcc \
      git \
      golang-go \
      iproute2 \
      jq \
      libc6-dev \
      procps \
      python3 \
      rustc \
      socat \
    && rm -rf /var/lib/apt/lists/*

ENV SOURCE_DATE_EPOCH=1700000000
ENV TZ=UTC
ENV LC_ALL=C
ENV PATH="/usr/local/bin:/usr/bin:/bin"
