# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Serves the Git dependency's bare repository over the git protocol.

FROM bsmr-harness-toolchain:latest

COPY gitserver/make-repo.sh /usr/local/bin/make-repo
RUN /usr/local/bin/make-repo /srv/git/lib.git

EXPOSE 9418
ENTRYPOINT ["git", "daemon", "--reuseaddr", "--export-all", "--base-path=/srv/git", "--listen=0.0.0.0", "--port=9418", "/srv/git"]
