# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Builds an Antithesis-instrumented Bessemer binary, symbol file, and Cargo planner from the repository root.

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

# Wire antithesis-instrumentation only in the Antithesis build stage, leaving the repository clean.
RUN python3 -c '\
from pathlib import Path; \
cargo = Path("app/bsmr/Cargo.toml"); \
text = cargo.read_text(); \
assert "antithesis-instrumentation" not in text; \
cargo.write_text(text.replace("[dependencies]\n", "[dependencies]\nantithesis-instrumentation = \"0.1\"\n", 1)); \
main = Path("app/bsmr/bin/bsmr.rs"); \
mtext = main.read_text(); \
main.write_text(mtext.replace("#![feature(used_with_arg)]\n", "#![feature(used_with_arg)]\nuse antithesis_instrumentation as _;\n", 1))'

RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/target-antithesis \
    CARGO_INCREMENTAL=0 \
    CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS}" \
    CARGO_TARGET_DIR=/src/target-antithesis \
    cargo build --release --bin bsmr \
      --config 'build.target = "x86_64-unknown-linux-gnu"' \
      --config 'profile.release.debug = 1' \
      --config 'target.x86_64-unknown-linux-gnu.rustflags = ["--cfg", "tokio_unstable", "-Ccodegen-units=1", "-Cpasses=sancov-module", "-Cllvm-args=-sanitizer-coverage-level=3", "-Cllvm-args=-sanitizer-coverage-trace-pc-guard", "-Cllvm-args=-sanitizer-coverage-pc-table", "-Clink-args=-Wl,--build-id"]' \
    && mkdir -p /out /symbols \
    && cp /src/target-antithesis/x86_64-unknown-linux-gnu/release/bsmr /out/bsmr \
    && nm /out/bsmr | grep ' T antithesis_load_libvoidstar' >/dev/null \
    && readelf -S /out/bsmr | grep '__sancov_guards' >/dev/null \
    && readelf -S /out/bsmr | grep '__sancov_pcs' >/dev/null \
    && test "$(readelf -S /out/bsmr | grep -c debug_info)" -gt 0 \
    && cp /out/bsmr /symbols/bsmr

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
COPY --from=build /symbols/bsmr /symbols/bsmr
