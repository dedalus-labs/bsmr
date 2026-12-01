# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Builds the concurrent state-machine driver image with the reference fixture.

FROM rust:1-trixie AS build

WORKDIR /src
COPY driver/ .

RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    CARGO_INCREMENTAL=0 \
    cargo build --release \
      --config 'build.target = "x86_64-unknown-linux-gnu"' \
    && mkdir -p /out \
    && cp target/x86_64-unknown-linux-gnu/release/bsmr-harness-driver /out/bsmr-driver

FROM bsmr-harness-toolchain:latest

COPY --from=bsmr-harness-bsmr:latest /usr/local/bin/bsmr /usr/local/bin/bsmr
COPY --from=bsmr-harness-bsmr:latest /usr/local/bin/bsmr-cargo /usr/local/bin/bsmr-cargo
COPY --from=build /out/bsmr-driver /usr/local/bin/bsmr-driver
RUN mkdir -p /clients /var/lib/bsmr-driver/local-cache /workspace/project

COPY fixture/ /workspace/project/
RUN chmod 755 /workspace/project/make_commits.sh \
    && /workspace/project/make_commits.sh /workspace/project \
    && rm -f /workspace/project/make_commits.sh

# Install the native Cargo workspace and fetch its Rust toolchain archives while the build has network.
# Building the plain library needs no sandbox, which image builds lack.
COPY fixtures/cargo/ /workspace/cargo/
COPY scripts/make-cargo-workspace.sh /tmp/make-cargo-workspace.sh
RUN /tmp/make-cargo-workspace.sh /workspace/cargo \
    && rm -f /tmp/make-cargo-workspace.sh \
    && mkdir -p /tmp/warm-cargo && cd /workspace/cargo \
    && HOME=/tmp/warm-cargo BSMR_HTTP_CACHE_DIR=/var/lib/bsmr-cargo/http-cache \
       bsmr build crates/core --console simple \
    && HOME=/tmp/warm-cargo bsmr kill \
    && rm -rf /tmp/warm-cargo

ENV HOME=/var/lib/bsmr-driver
ENV BSMR_LOCAL_CACHE_DIR=/var/lib/bsmr-driver/local-cache

CMD ["/usr/local/bin/bsmr-driver"]
