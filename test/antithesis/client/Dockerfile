# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Builds the Antithesis-instrumented Bessemer client container with the fixture repository.

FROM rust:1-trixie AS build

RUN apt-get update && apt-get install -y --no-install-recommends binutils \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /src
COPY client/ .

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
    && cp target/x86_64-unknown-linux-gnu/release/bsmr-antithesis-client /out/bsmr-client-agent \
    && nm /out/bsmr-client-agent | grep ' T antithesis_load_libvoidstar' >/dev/null \
    && readelf -S /out/bsmr-client-agent | grep '__sancov_guards' >/dev/null \
    && readelf -S /out/bsmr-client-agent | grep '__sancov_pcs' >/dev/null \
    && test "$(readelf -S /out/bsmr-client-agent | grep -c debug_info)" -gt 0 \
    && cp /out/bsmr-client-agent /symbols/bsmr-client-agent

FROM bsmr-antithesis-toolchain:latest

COPY --from=bsmr-antithesis-bsmr:latest /usr/local/bin/bsmr /usr/local/bin/bsmr
COPY --from=build /out/bsmr-client-agent /usr/local/bin/bsmr-client-agent
COPY --from=build /symbols/bsmr-client-agent /symbols/bsmr-client-agent
RUN ln -s /usr/local/bin/bsmr /symbols/bsmr \
    && mkdir -p /clients /var/lib/bsmr-client/local-cache /workspace/project

COPY fixture/ /workspace/project/
RUN chmod 755 /workspace/project/make_commits.sh \
    && /workspace/project/make_commits.sh /workspace/project \
    && rm -f /workspace/project/make_commits.sh

ENV HOME=/var/lib/bsmr-client
ENV BSMR_LOCAL_CACHE_DIR=/var/lib/bsmr-client/local-cache

CMD ["/usr/local/bin/bsmr-client-agent"]
