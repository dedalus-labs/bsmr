# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Builds the Bessemer binary and Cargo planner from the repository root for the fault-injection harness.

FROM rust:1-trixie AS build

RUN apt-get update && apt-get install -y --no-install-recommends \
      binutils \
      clang \
      cmake \
      g++ \
      pkg-config \
      protobuf-compiler \
      python3 \
    && rm -rf /var/lib/apt/lists/*

ARG BSMR_TOOLCHAIN=nightly-2026-04-11
ARG CARGO_PLANNER_TOOLCHAIN=1.98.0
ARG CARGO_BUILD_JOBS=16

RUN rustup toolchain install "${BSMR_TOOLCHAIN}" --profile minimal --no-self-update \
    && rustup toolchain install "${CARGO_PLANNER_TOOLCHAIN}" --profile minimal --component llvm-tools-preview --no-self-update \
    && rustup default "${BSMR_TOOLCHAIN}"

WORKDIR /src
COPY . .

RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/target-harness \
    CARGO_INCREMENTAL=0 \
    CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS}" \
    CARGO_TARGET_DIR=/src/target-harness \
    cargo build --release --bin bsmr \
      --config 'build.target = "x86_64-unknown-linux-gnu"' \
    && mkdir -p /out \
    && cp /src/target-harness/x86_64-unknown-linux-gnu/release/bsmr /out/bsmr

RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/target-cargo-planner \
    CARGO_INCREMENTAL=0 \
    CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS}" \
    rustup run "${CARGO_PLANNER_TOOLCHAIN}" cargo build --locked --release \
      --manifest-path tools/cargo/Cargo.toml \
      --target-dir /src/target-cargo-planner \
    && cp /src/target-cargo-planner/release/bsmr-cargo /out/bsmr-cargo

FROM scratch
COPY --from=build /out/bsmr /usr/local/bin/bsmr
COPY --from=build /out/bsmr-cargo /usr/local/bin/bsmr-cargo
