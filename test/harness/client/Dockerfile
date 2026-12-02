# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Builds the Bessemer harness client container with the REAPI fixture and offline golden caches.

FROM rust:1-trixie AS build

WORKDIR /src
COPY test/harness/client/ .

RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    CARGO_INCREMENTAL=0 \
    cargo build --release \
      --config 'build.target = "x86_64-unknown-linux-gnu"' \
    && mkdir -p /out \
    && cp target/x86_64-unknown-linux-gnu/release/bsmr-harness-client /out/bsmr-client-agent

FROM bsmr-harness-toolchain:latest

COPY --from=bsmr-harness-bsmr:latest /usr/local/bin/bsmr /usr/local/bin/bsmr
COPY --from=bsmr-harness-bsmr:latest /usr/local/bin/bsmr-cargo /usr/local/bin/bsmr-cargo
COPY test/harness/client/offline_proxy.py /usr/local/bin/bsmr-offline-proxy
RUN chmod 755 /usr/local/bin/bsmr-offline-proxy \
    && mkdir -p /clients /var/lib/bsmr-client/local-cache /workspace/project \
                /workspace/repo/test/golden /workspace/repo/test/deps /workspace/repo/test/go /workspace/repo/test/rust \
                /workspace/repo/benchmarks/python-build-systems/fixture \
                /workspace/repo/docs/users /workspace/repo/examples/oci \
                /var/lib/bsmr-golden/http-cache /var/lib/bsmr-golden/pnpm-action-cache \
                /var/lib/bsmr-golden/xdg-cache /var/lib/bsmr-golden/proxy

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
      -subj "/CN=Bessemer Harness Offline CA" \
      -addext "basicConstraints=critical,CA:TRUE" \
      -addext "keyUsage=critical,keyCertSign,cRLSign" \
      -keyout /var/lib/bsmr-golden/proxy/ca.key \
      -out /usr/local/share/ca-certificates/harness-offline-ca.crt \
    && openssl req -newkey rsa:2048 -nodes -sha256 \
      -subj "/CN=go.dev" \
      -keyout /var/lib/bsmr-golden/proxy/offline.key \
      -out /tmp/offline.csr \
    && printf 'subjectAltName=DNS:go.dev,DNS:nodejs.org\nbasicConstraints=CA:FALSE\nkeyUsage=digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\n' > /tmp/offline.ext \
    && openssl x509 -req -sha256 -days 3650 \
      -in /tmp/offline.csr \
      -CA /usr/local/share/ca-certificates/harness-offline-ca.crt \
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

# Run the golden path through the local proxy with zero external host access.
# Only the `bsmr init` steps gate the image: they prove the offline caches are complete. The e2e
# suites are the Golden path CI job's to gate, and the driver drops any step that fails its
# fault-free baseline. test/deps/dependency_set.py, for one, starts its registry with a container
# engine the clients lack.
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
    rm -rf /tmp/verify-action /tmp/verify-golden.out /tmp/verify-golden.err

# Install the native Cargo workspace and fetch its Rust toolchain archives while the build has network.
# Building the plain library needs no sandbox, which image builds lack.
COPY test/harness/fixtures/cargo/ /workspace/cargo/
COPY test/harness/scripts/make-cargo-workspace.sh /tmp/make-cargo-workspace.sh
RUN /tmp/make-cargo-workspace.sh /workspace/cargo \
    && rm -f /tmp/make-cargo-workspace.sh \
    && mkdir -p /tmp/warm-cargo && cd /workspace/cargo \
    && HOME=/tmp/warm-cargo BSMR_HTTP_CACHE_DIR=/var/lib/bsmr-cargo/http-cache \
       bsmr build crates/core --console simple \
    && HOME=/tmp/warm-cargo bsmr kill \
    && rm -rf /tmp/warm-cargo

# Install the dependency-pin project and the loopback registry forwarder it locks images through.
COPY test/harness/client/registry_proxy.py /usr/local/bin/bsmr-registry-proxy
COPY test/harness/fixtures/deps/ /workspace/deps/
RUN mkdir -p /tmp/warm-deps \
    && cd /workspace/deps \
    && HOME=/tmp/warm-deps bsmr init \
    && HOME=/tmp/warm-deps bsmr kill \
    && rm -rf /tmp/warm-deps

# Publish a Go module that pins only its toolchain in go.mod, with the .bsmr that `bsmr init` writes,
# as the origin a fresh checkout clones.
COPY test/harness/fixtures/go/ /tmp/go-module/
RUN mkdir -p /tmp/warm-go /var/lib/bsmr-fixtures \
    && cd /tmp/go-module \
    && HOME=/tmp/warm-go bsmr init \
    && HOME=/tmp/warm-go bsmr kill \
    && git init -q -b main \
    && git add -A \
    && git -c user.name="Harness Fixture" -c user.email=fixture@example.com commit -q -m "go module" \
    && git clone -q --bare /tmp/go-module /var/lib/bsmr-fixtures/go.git \
    && rm -rf /tmp/go-module /tmp/warm-go

# Install the agent and fixture last so changing them reuses the pre-warmed golden caches above.
COPY --from=build /out/bsmr-client-agent /usr/local/bin/bsmr-client-agent

# Install the REAPI multi-commit fixture repository.
COPY test/harness/fixture/ /workspace/project/
RUN chmod 755 /workspace/project/make_commits.sh \
    && /workspace/project/make_commits.sh /workspace/project \
    && rm -f /workspace/project/make_commits.sh

ENV HOME=/var/lib/bsmr-client
ENV BSMR_LOCAL_CACHE_DIR=/var/lib/bsmr-client/local-cache

CMD ["/usr/local/bin/bsmr-client-agent"]
