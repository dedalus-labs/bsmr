# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Builds the pinned NativeLink v1.9.0 container (CAS, ActionCache, scheduler, local worker).

FROM bsmr-antithesis-toolchain:latest

ARG NATIVELINK_VERSION=v1.9.0
ARG NATIVELINK_SHA256=8ddf5f4de8c4488e8507c9f7b760a03f67902dbafea7a5bbaaac720e29e0be0f

RUN curl --proto '=https' --tlsv1.2 --fail --location --silent --show-error \
      "https://github.com/TraceMachina/nativelink/releases/download/${NATIVELINK_VERSION}/nativelink-1.9.0-x86_64-unknown-linux-musl.tar.gz" \
      --output /tmp/nativelink.tar.gz \
    && echo "${NATIVELINK_SHA256}  /tmp/nativelink.tar.gz" | sha256sum -c - \
    && tar -xzf /tmp/nativelink.tar.gz -C /usr/local/bin nativelink \
    && chmod 755 /usr/local/bin/nativelink \
    && rm -f /tmp/nativelink.tar.gz \
    && mkdir -p /var/lib/nativelink/ac/content /var/lib/nativelink/ac/tmp \
                /var/lib/nativelink/cas/content /var/lib/nativelink/cas/tmp \
                /var/lib/nativelink/work

ENTRYPOINT ["/usr/local/bin/nativelink", "/config/nativelink.json"]
