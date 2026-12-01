# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Shared Debian Trixie toolchain image used by NativeLink, Bessemer clients, and the driver.

FROM debian:trixie-slim

RUN apt-get update && apt-get install -y --no-install-recommends \
      bash \
      bubblewrap \
      ca-certificates \
      coreutils \
      curl \
      gawk \
      gcc \
      g++ \
      git \
      golang-go \
      iproute2 \
      jq \
      libc6-dev \
      openssl \
      pipx \
      procps \
      python3 \
      python3-venv \
      socat \
      xz-utils \
      zstd \
    && rm -rf /var/lib/apt/lists/*

# Install pinned Node.js 26.5.1 for native TypeScript execution of test/golden/run.ts.
ARG NODE_VERSION=26.5.1
ARG NODE_SHA256=2b07f09c218d473a26442bff5a90151f53f7b7c0a23bad244eda2c26303a2ba7
RUN curl --proto =https --tlsv1.2 --fail --location --silent --show-error \
      "https://nodejs.org/dist/v${NODE_VERSION}/node-v${NODE_VERSION}-linux-x64.tar.gz" \
      --output /tmp/node.tar.gz \
    && echo "${NODE_SHA256}  /tmp/node.tar.gz" | sha256sum -c - \
    && tar -xzf /tmp/node.tar.gz -C /usr/local --strip-components=1 \
    && rm -f /tmp/node.tar.gz \
    && node --version

# Install rustup with pinned 1.98.0 toolchain so both REAPI fixture and golden Rust builds run offline.
ENV RUSTUP_HOME=/usr/local/rustup
ENV CARGO_HOME=/usr/local/cargo
ENV PATH="/usr/local/cargo/bin:/usr/local/bin:/usr/bin:/bin"
RUN curl --proto =https --tlsv1.2 --fail --location --silent --show-error \
      https://sh.rustup.rs \
    | sh -s -- -y --profile minimal --default-toolchain 1.98.0 --component llvm-tools-preview --no-modify-path \
    && chmod -R a+rX "${RUSTUP_HOME}" "${CARGO_HOME}" \
    && for tool in rustc cargo rustup; do \
         printf '#!/bin/sh\nexport RUSTUP_HOME=/usr/local/rustup\nexport CARGO_HOME=/usr/local/cargo\nexec /usr/local/cargo/bin/%s "$@"\n' "${tool}" > "/usr/local/bin/${tool}"; \
         chmod 755 "/usr/local/bin/${tool}"; \
         ln -sf "/usr/local/bin/${tool}" "/usr/bin/${tool}"; \
       done \
    && ln -sf /usr/local/bin/node /usr/bin/node \
    && env -i PATH=/usr/bin:/bin rustc --version

ENV SOURCE_DATE_EPOCH=1700000000
ENV TZ=UTC
ENV LC_ALL=C
