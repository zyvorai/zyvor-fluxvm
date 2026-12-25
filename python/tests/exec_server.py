# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
"""A stand-in FluxVM API that really runs commands and file I/O **on this machine**.

For the OpenAI Agents provider tests only: the SDK drives a sandbox through shell scripts and tar, which a
canned mock cannot check. It is not a sandbox. Use it only with a temporary workspace root. Every "sandbox"
shares the host filesystem, so deleting one removes ``workspace`` to model a discarded VM disk.
Route shapes and the two guest-agent error forms follow the server source.
"""
import base64
import json
import os
import shutil
import subprocess
import threading
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


class ExecServer:
    def __init__(self, workspace):
        self.workspace = workspace
        self.sandboxes = {}
        self.created = []  # create request bodies
        self.commands = []
        self.boot_failures = 0  # process calls to refuse, as a booting guest would
        server = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def _send(self, status, body=None):
                raw = b"" if body is None else json.dumps(body).encode()
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)

            def _vm(self, sid):
                if sid in server.sandboxes:
                    return self._send(200, server.sandboxes[sid])
                return self._send(400, {"error": "VM not found"})

            def do_GET(self):
                self._vm(self.path.rsplit("/", 1)[1])

            def do_DELETE(self):
                sid = self.path.rsplit("/", 1)[1]
                if server.sandboxes.pop(sid, None) is None:
                    return self._vm(sid)
                shutil.rmtree(server.workspace, ignore_errors=True)
                self._send(204)

            def do_POST(self):
                body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                if self.path == "/v1/sandboxes":
                    sid = str(uuid.uuid4())
                    server.created.append(body)
                    server.sandboxes[sid] = {"id": sid, "name": "s", "status": "running"}
                    return self._send(201, server.sandboxes[sid])
                parts = self.path.split("/")
                if parts[3] not in server.sandboxes:
                    return self._send(400, {"error": "VM not found"})
                op = "/".join(parts[4:])
                if op == "process":
                    return self._process(body)
                if op == "fs/write":
                    os.makedirs(os.path.dirname(body["path"]), exist_ok=True)
                    with open(body["path"], "wb") as f:
                        f.write(base64.b64decode(body["content_base64"]))
                    return self._send(200, {"result": "file-written"})
                if op == "fs/read":
                    try:
                        with open(body["path"], "rb") as f:
                            data = f.read()
                    except OSError as e:
                        message = "reading {}: {}".format(body["path"], e.strerror)
                        return self._send(200, {"result": "error", "message": message})
                    return self._send(200, {"result": "file-content", "mode": 0o644,
                                            "content_base64": base64.b64encode(data).decode()})
                self._send(404, {"error": "no such route"})

            def _process(self, body):
                if server.boot_failures:
                    server.boot_failures -= 1
                    return self._send(400, {"error": "connecting to vsock proxy socket"})
                server.commands.append(body["command"])
                timeout = body.get("timeout_seconds") or 30
                try:
                    r = subprocess.run(["/bin/sh", "-c", body["command"]], capture_output=True,
                                       timeout=timeout, stdin=subprocess.DEVNULL, cwd="/")
                except subprocess.TimeoutExpired:
                    return self._send(200, {"result": "error", "message":
                                            "command exceeded {}s timeout and was killed".format(timeout)})
                self._send(200, {"result": "exec", "exit_code": r.returncode,
                                 "stdout": r.stdout.decode(errors="replace"),
                                 "stderr": r.stderr.decode(errors="replace")})

        self._httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = "http://127.0.0.1:{}".format(self._httpd.server_address[1])
        threading.Thread(target=self._httpd.serve_forever, daemon=True).start()

    def close(self):
        self._httpd.shutdown()
        self._httpd.server_close()
