# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

"""Expose the harness registry on loopback, optionally serving manifests that fail their digest."""

import argparse
import http.client
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

# Headers that describe the hop rather than the content, so the proxy recomputes them.
HOP_HEADERS = {"connection", "content-length", "keep-alive", "transfer-encoding"}


def handler(upstream: str, tamper: bool) -> type[BaseHTTPRequestHandler]:
    """Build a handler class bound to one upstream registry."""

    class Forward(BaseHTTPRequestHandler):
        """Forward each read to the upstream registry over plain HTTP."""

        def do_GET(self) -> None:
            """Relay a GET, flipping manifest bytes when tampering."""
            self.relay("GET")

        def do_HEAD(self) -> None:
            """Relay a HEAD unchanged."""
            self.relay("HEAD")

        def relay(self, method: str) -> None:
            """Send the request upstream and copy the answer back."""
            connection = http.client.HTTPConnection(upstream)
            headers = {k: v for k, v in self.headers.items() if k.lower() != "host"}
            connection.request(method, self.path, headers=headers)
            response = connection.getresponse()
            body = response.read()
            # The registry keeps reporting the digest of the bytes it stored, so a client
            # that trusts the header instead of hashing the body locks bytes it never saw.
            if tamper and "/manifests/" in self.path and body:
                body = body + b"\n"
            self.send_response(response.status)
            for key, value in response.getheaders():
                if key.lower() not in HOP_HEADERS:
                    self.send_header(key, value)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            if method == "GET":
                self.wfile.write(body)
            connection.close()

        def log_message(self, format: str, *args: object) -> None:
            """Keep request logs out of the agent's output."""

    return Forward


def main() -> int:
    """Bind, announce readiness on stdout, then serve until killed."""
    parser = argparse.ArgumentParser()
    parser.add_argument("--listen", required=True, help="loopback host:port to bind")
    parser.add_argument("--upstream", required=True, help="registry host:port to forward to")
    parser.add_argument("--tamper", action="store_true", help="append a byte to manifests")
    args = parser.parse_args()
    host, port = args.listen.rsplit(":", 1)
    server = ThreadingHTTPServer((host, int(port)), handler(args.upstream, args.tamper))
    print(f"listening {args.listen}", flush=True)
    server.serve_forever()
    return 0


if __name__ == "__main__":
    sys.exit(main())
