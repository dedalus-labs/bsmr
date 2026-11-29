# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Builds the Antithesis-instrumented Hegel driver image with its test template and reference fixture.

FROM rust:1-trixie AS build

RUN apt-get update && apt-get install -y --no-install-recommends binutils \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /src
COPY driver/ .

RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    CARGO_INCREMENTAL=0 \
    cargo build --release --features antithesis \
      --config 'build.target = "x86_64-unknown-linux-gnu"' \
      --config 'profile.release.debug = true' \
      --config 'target.x86_64-unknown-linux-gnu.rustflags = [
        "-Ccodegen-units=1",
        "-Cpasses=sancov-module",
        "-Cllvm-args=-sanitizer-coverage-level=3",
        "-Cllvm-args=-sanitizer-coverage-trace-pc-guard",
        "-Cllvm-args=-sanitizer-coverage-pc-table",
        "-Clink-args=-Wl,--build-id",
      ]' \
    && mkdir -p /out /symbols \
    && cp target/x86_64-unknown-linux-gnu/release/bsmr-antithesis-driver /out/bsmr-driver \
    && nm /out/bsmr-driver | grep ' T antithesis_load_libvoidstar' >/dev/null \
    && readelf -S /out/bsmr-driver | grep '__sancov_guards' >/dev/null \
    && readelf -S /out/bsmr-driver | grep '__sancov_pcs' >/dev/null \
    && test "$(readelf -S /out/bsmr-driver | grep -c debug_info)" -gt 0 \
    && cp /out/bsmr-driver /symbols/bsmr-driver

FROM bsmr-antithesis-toolchain:latest

COPY --from=bsmr-antithesis-bsmr:latest /usr/local/bin/bsmr /usr/local/bin/bsmr
COPY --from=build /out/bsmr-driver /usr/local/bin/bsmr-driver
COPY --from=build /symbols/bsmr-driver /symbols/bsmr-driver
RUN ln -s /usr/local/bin/bsmr /symbols/bsmr \
    && mkdir -p /clients /var/lib/bsmr-driver/local-cache /workspace/project /opt/antithesis/test/v1/main

COPY driver/first_start_workload driver/serial_driver_wait /opt/antithesis/test/v1/main/
RUN chmod 755 /opt/antithesis/test/v1/main/*

COPY fixture/ /workspace/project/
RUN chmod 755 /workspace/project/make_commits.sh \
    && /workspace/project/make_commits.sh /workspace/project \
    && rm -f /workspace/project/make_commits.sh

ENV HOME=/var/lib/bsmr-driver
ENV BSMR_LOCAL_CACHE_DIR=/var/lib/bsmr-driver/local-cache

CMD ["/usr/local/bin/bsmr-driver"]
