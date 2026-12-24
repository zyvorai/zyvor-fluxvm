#!/usr/bin/env python3
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
"""The host side of the native egress test: every server logs what reaches it, so "blocked" is observed, not assumed."""

import socket
import socketserver
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

LOG = open(sys.argv[1], "a", buffering=1)


class Http(BaseHTTPRequestHandler):
    def answer(self, body):
        LOG.write(f"{self.server.server_address[0]}:{self.server.server_address[1]} {self.command} {self.path}\n")
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        self.answer(self.headers["Host"].encode() if self.path == "/host" else b"served\n")

    def do_POST(self):
        self.answer(self.rfile.read(int(self.headers["Content-Length"])))

    def log_message(self, *args):
        pass


class Echo(socketserver.BaseRequestHandler):
    def handle(self):
        LOG.write(f"{self.server.server_address[0]}:{self.server.server_address[1]} tcp\n")
        while data := self.request.recv(4096):
            self.request.sendall(data)


def serve(kind, handler, addr, port):
    class Server(kind):
        address_family = socket.AF_INET6 if ":" in addr else socket.AF_INET
        allow_reuse_address = True
        daemon_threads = True

    threading.Thread(target=Server((addr, port), handler).serve_forever, daemon=True).start()


for addr in ["203.0.113.10", "203.0.113.11", "2001:db8:f::10", "2001:db8:f::11", "127.0.0.1"]:
    serve(ThreadingHTTPServer, Http, addr, 80)
for addr in ["203.0.113.10", "203.0.113.11", "2001:db8:f::10"]:
    serve(socketserver.ThreadingTCPServer, Echo, addr, 443)
serve(ThreadingHTTPServer, Http, "203.0.113.10", 8080)
LOG.write("ready\n")
threading.Event().wait()
