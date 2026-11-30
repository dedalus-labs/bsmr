#!/usr/bin/env python3
# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

"""Serves cached go.dev metadata and nodejs.org HEAD size over local HTTPS CONNECT for offline Antithesis runs."""

import http.server
import os
import signal
import socketserver
import ssl
import sys


HOST = os.environ.get("OFFLINE_PROXY_HOST", "127.0.0.1")
PORT = int(os.environ.get("OFFLINE_PROXY_PORT", "18080"))
GO_DL_JSON_PATH = os.environ.get("GO_DL_JSON_PATH", "/var/lib/bsmr-golden/go-dl.json")
NODE_CACHE_BLOB = os.environ.get(
    "NODE_CACHE_BLOB",
    "/var/lib/bsmr-golden/http-cache/sha256/2b/2b07f09c218d473a26442bff5a90151f53f7b7c0a23bad244eda2c26303a2ba7",
)
CERT_FILE = os.environ.get("OFFLINE_PROXY_CERT", "/var/lib/bsmr-golden/proxy/offline.crt")
KEY_FILE = os.environ.get("OFFLINE_PROXY_KEY", "/var/lib/bsmr-golden/proxy/offline.key")

with open(GO_DL_JSON_PATH, "rb") as _f:
    GO_DL_JSON = _f.read()

TLS_CONTEXT = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
TLS_CONTEXT.load_cert_chain(certfile=CERT_FILE, keyfile=KEY_FILE)
TLS_CONTEXT.set_alpn_protocols(["http/1.1"])


def node_archive_size() -> int | None:
    try:
        return os.path.getsize(NODE_CACHE_BLOB)
    except OSError:
        return None


class OfflineProxyHandler(http.server.BaseHTTPRequestHandler):
    """Handles CONNECT go.dev:443 and nodejs.org:443 using only build-time cached metadata."""

    protocol_version = "HTTP/1.1"

    def log_message(self, format: str, *args: object) -> None:
        return

    def do_CONNECT(self) -> None:
        host = self.path.split(":", 1)[0].lower()
        if host not in ("go.dev", "nodejs.org"):
            self.send_error(403, f"offline proxy denies external host {self.path}")
            return

        self.wfile.write(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        self.wfile.flush()

        tls_sock = TLS_CONTEXT.wrap_socket(self.connection, server_side=True)
        try:
            tls_sock.settimeout(15.0)
            req = b""
            while b"\r\n\r\n" not in req and len(req) < 16384:
                chunk = tls_sock.recv(4096)
                if not chunk:
                    return
                req += chunk
            first_line = req.split(b"\r\n", 1)[0].decode("ascii", errors="replace")
            parts = first_line.split()
            method = parts[0] if len(parts) >= 1 else ""
            target = parts[1] if len(parts) >= 2 else ""

            if host == "go.dev" and method == "GET" and (
                target.startswith("/dl/") or target.startswith("https://go.dev/dl/")
            ):
                header = (
                    "HTTP/1.1 200 OK\r\n"
                    "Content-Type: application/json\r\n"
                    f"Content-Length: {len(GO_DL_JSON)}\r\n"
                    "Connection: close\r\n\r\n"
                ).encode("ascii")
                tls_sock.sendall(header + GO_DL_JSON)
            elif host == "nodejs.org" and method == "HEAD" and "node-v26.5.1-linux-x64.tar.gz" in target:
                size = node_archive_size()
                if size is not None:
                    header = (
                        "HTTP/1.1 200 OK\r\n"
                        "Content-Type: application/gzip\r\n"
                        f"Content-Length: {size}\r\n"
                        "Connection: close\r\n\r\n"
                    ).encode("ascii")
                    tls_sock.sendall(header)
                else:
                    tls_sock.sendall(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            else:
                body = f"offline proxy denies {method} {target}\n".encode("utf-8")
                header = (
                    "HTTP/1.1 404 Not Found\r\n"
                    "Content-Type: text/plain\r\n"
                    f"Content-Length: {len(body)}\r\n"
                    "Connection: close\r\n\r\n"
                ).encode("ascii")
                tls_sock.sendall(header + body)
        finally:
            try:
                tls_sock.shutdown(2)
            except OSError:
                pass
            tls_sock.close()
        self.close_connection = True

    def do_GET(self) -> None:
        if self.path == "/healthz":
            body = b"ok\n"
            self.send_response(200)
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(body)
            return
        self.send_error(403, f"offline proxy denies {self.path}")


class ThreadedHTTPServer(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = True
    allow_reuse_address = True


def main() -> None:
    server = ThreadedHTTPServer((HOST, PORT), OfflineProxyHandler)

    def _stop(_signum: int, _frame: object) -> None:
        sys.exit(0)

    signal.signal(signal.SIGTERM, _stop)
    signal.signal(signal.SIGINT, _stop)
    server.serve_forever()


if __name__ == "__main__":
    main()
