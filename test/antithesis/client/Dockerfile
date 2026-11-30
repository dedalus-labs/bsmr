# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Builds the Antithesis-instrumented Bessemer client container with the REAPI fixture and offline golden caches.

FROM rust:1-trixie AS build

RUN apt-get update && apt-get install -y --no-install-recommends binutils \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /src
COPY test/antithesis/client/ .

RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    CARGO_INCREMENTAL=0 \
    cargo build --release --features antithesis \
      --config 'build.target = "x86_64-unknown-linux-gnu"' \
      --config 'profile.release.debug = true' \
      --config 'target.x86_64-unknown-linux-gnu.rustflags = ["-Ccodegen-units=1", "-Cpasses=sancov-module", "-Cllvm-args=-sanitizer-coverage-level=3", "-Cllvm-args=-sanitizer-coverage-trace-pc-guard", "-Cllvm-args=-sanitizer-coverage-pc-table", "-Clink-args=-Wl,--build-id"]' \
    && mkdir -p /out /symbols \
    && cp target/x86_64-unknown-linux-gnu/release/bsmr-antithesis-client /out/bsmr-client-agent \
    && nm /out/bsmr-client-agent | grep ' T antithesis_load_libvoidstar' >/dev/null \
    && readelf -S /out/bsmr-client-agent | grep '__sancov_guards' >/dev/null \
    && readelf -S /out/bsmr-client-agent | grep '__sancov_pcs' >/dev/null \
    && test "$(readelf -S /out/bsmr-client-agent | grep -c debug_info)" -gt 0 \
    && cp /out/bsmr-client-agent /symbols/bsmr-client-agent

FROM bsmr-antithesis-toolchain:latest

COPY --from=bsmr-antithesis-bsmr:latest /usr/local/bin/bsmr /usr/local/bin/bsmr
COPY --from=bsmr-antithesis-bsmr:latest /usr/local/bin/bsmr-cargo /usr/local/bin/bsmr-cargo
COPY --from=build /out/bsmr-client-agent /usr/local/bin/bsmr-client-agent
COPY --from=build /symbols/bsmr-client-agent /symbols/bsmr-client-agent
COPY test/antithesis/client/offline_proxy.py /usr/local/bin/bsmr-offline-proxy
RUN chmod 755 /usr/local/bin/bsmr-offline-proxy \
    && ln -s /usr/local/bin/bsmr /symbols/bsmr \
    && mkdir -p /clients /var/lib/bsmr-client/local-cache /workspace/project \
                /workspace/repo/test/golden /workspace/repo/test/deps /workspace/repo/test/go /workspace/repo/test/rust \
                /workspace/repo/benchmarks/python-build-systems/fixture \
                /workspace/repo/docs/users /workspace/repo/examples/oci \
                /var/lib/bsmr-golden/http-cache /var/lib/bsmr-golden/pnpm-action-cache \
                /var/lib/bsmr-golden/xdg-cache /var/lib/bsmr-golden/proxy

# Install the REAPI multi-commit fixture repository.
COPY test/antithesis/fixture/ /workspace/project/
RUN chmod 755 /workspace/project/make_commits.sh \
    && /workspace/project/make_commits.sh /workspace/project \
    && rm -f /workspace/project/make_commits.sh

# Install test/golden/run.ts and its fixture/e2e inputs.
COPY test/golden/run.ts /workspace/repo/test/golden/run.ts
COPY benchmarks/python-build-systems/fixture/pylock.build.toml /workspace/repo/benchmarks/python-build-systems/fixture/pylock.build.toml
COPY test/fixtures/typescript-cache/ /workspace/repo/test/fixtures/typescript-cache/
COPY test/fixtures/go-action/ /workspace/repo/test/fixtures/go-action/
COPY test/deps/dependency_set.py /workspace/repo/test/deps/dependency_set.py
COPY test/go/pin.py /workspace/repo/test/go/pin.py
COPY test/rust/version.py /workspace/repo/test/rust/version.py
COPY docs/users/oci.md /workspace/repo/docs/users/oci.md
COPY examples/oci/hello/ /workspace/repo/examples/oci/hello/

# Create a build-time CA and leaf certificate for the local offline metadata proxy (go.dev + nodejs.org HEAD).
RUN openssl req -x509 -newkey rsa:2048 -nodes -sha256 -days 3650 \
      -subj "/CN=Bessemer Antithesis Offline CA" \
      -addext "basicConstraints=critical,CA:TRUE" \
      -addext "keyUsage=critical,keyCertSign,cRLSign" \
      -keyout /var/lib/bsmr-golden/proxy/ca.key \
      -out /usr/local/share/ca-certificates/antithesis-offline-ca.crt \
    && openssl req -newkey rsa:2048 -nodes -sha256 \
      -subj "/CN=go.dev" \
      -keyout /var/lib/bsmr-golden/proxy/offline.key \
      -out /tmp/offline.csr \
    && printf 'subjectAltName=DNS:go.dev,DNS:nodejs.org\nbasicConstraints=CA:FALSE\nkeyUsage=digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\n' > /tmp/offline.ext \
    && openssl x509 -req -sha256 -days 3650 \
      -in /tmp/offline.csr \
      -CA /usr/local/share/ca-certificates/antithesis-offline-ca.crt \
      -CAkey /var/lib/bsmr-golden/proxy/ca.key \
      -CAcreateserial \
      -extfile /tmp/offline.ext \
      -out /var/lib/bsmr-golden/proxy/offline.crt \
    && rm -f /tmp/offline.csr /tmp/offline.ext /var/lib/bsmr-golden/proxy/ca.key \
    && /usr/sbin/update-ca-certificates \
    && curl --proto =https --tlsv1.2 --fail --location --silent --show-error \
      'https://go.dev/dl/?mode=json&include=all' \
      --output /var/lib/bsmr-golden/go-dl.json

# Pre-warm verified HTTP blobs, pipx pytest venv, and only the pnpm_install action output for offline runs.
RUN XDG_CACHE_HOME=/var/lib/bsmr-golden/xdg-cache \
      pipx run --spec pytest==9.0.2 pytest --version \
    && BSMR_HTTP_CACHE_DIR=/var/lib/bsmr-golden/http-cache \
      BSMR_LOCAL_CACHE_DIR=/tmp/warm-all \
      XDG_CACHE_HOME=/var/lib/bsmr-golden/xdg-cache \
      node /workspace/repo/test/golden/run.ts /usr/local/bin/bsmr || true \
    && mkdir -p /tmp/warm-home \
    && cp -r /workspace/repo/test/fixtures/typescript-cache /tmp/warm-ts \
    && (cd /tmp/warm-ts \
      && HOME=/tmp/warm-home BSMR_HTTP_CACHE_DIR=/var/lib/bsmr-golden/http-cache \
         BSMR_LOCAL_CACHE_DIR=/var/lib/bsmr-golden/pnpm-action-cache bsmr init \
      && HOME=/tmp/warm-home BSMR_HTTP_CACHE_DIR=/var/lib/bsmr-golden/http-cache \
         BSMR_LOCAL_CACHE_DIR=/var/lib/bsmr-golden/pnpm-action-cache bsmr build //:__bsmr_dependencies --console=simple \
      && HOME=/tmp/warm-home bsmr kill || true) \
    && rm -rf /tmp/warm-all /tmp/warm-ts /tmp/warm-home

# Strictly verify all offline golden-path steps pass through the local proxy with zero external host access.
RUN set -eu; \
    python3 /usr/local/bin/bsmr-offline-proxy & \
    PROXY_PID=$!; \
    trap 'kill "${PROXY_PID}" >/dev/null 2>&1 || true' EXIT; \
    for _ in $(seq 1 30); do \
      curl -sf http://127.0.0.1:18080/healthz >/dev/null && break; \
      sleep 0.2; \
    done; \
    cp -a /var/lib/bsmr-golden/pnpm-action-cache /tmp/verify-action; \
    BSMR_HTTP_CACHE_DIR=/var/lib/bsmr-golden/http-cache \
    BSMR_LOCAL_CACHE_DIR=/tmp/verify-action \
    XDG_CACHE_HOME=/var/lib/bsmr-golden/xdg-cache \
    HTTPS_PROXY=http://127.0.0.1:18080 \
    HTTP_PROXY=http://127.0.0.1:18080 \
    NO_PROXY=localhost,127.0.0.1 \
      node /workspace/repo/test/golden/run.ts /usr/local/bin/bsmr > /tmp/verify-golden.out 2> /tmp/verify-golden.err || true; \
    cat /tmp/verify-golden.out; \
    cat /tmp/verify-golden.err >&2; \
    grep -q '^PASS rust (bsmr init)' /tmp/verify-golden.out; \
    grep -q '^PASS go (bsmr init)' /tmp/verify-golden.out; \
    grep -q '^PASS python (bsmr init)' /tmp/verify-golden.out; \
    grep -q '^PASS typescript (bsmr init)' /tmp/verify-golden.out; \
    grep -q '^PASS e2e test/deps/dependency_set.py' /tmp/verify-golden.out; \
    grep -q '^PASS e2e test/go/pin.py' /tmp/verify-golden.out; \
    rm -rf /tmp/verify-action /tmp/verify-golden.out /tmp/verify-golden.err

ENV HOME=/var/lib/bsmr-client
ENV BSMR_LOCAL_CACHE_DIR=/var/lib/bsmr-client/local-cache

CMD ["/usr/local/bin/bsmr-client-agent"]
