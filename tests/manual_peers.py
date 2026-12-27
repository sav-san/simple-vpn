"""Loopback-only VLESS exits for the disconnected manual ping test."""
from contextlib import ExitStack
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import shlex
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import time
import uuid

LOCAL = "127.0.0.1"


class Origin(BaseHTTPRequestHandler):
    def do_HEAD(self):
        if self.path != "/generate_204":
            self.send_error(404)
            return
        if self.headers["Host"] == "alternate.test":
            # Make the partial snapshot deterministic without sleeping in Rust.
            if not self.server.release.wait(3):
                return
        self.send_response(204)
        self.end_headers()

    def log_message(self, *args):
        pass


def main():
    with ExitStack() as stack:
        root = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="manual-ping-")))
        cert, key = root / "cert.pem", root / "key.pem"
        subprocess.run([
            "openssl", "req", "-new", "-x509", "-nodes", "-days", "1",
            "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1",
            "-keyout", key, "-out", cert, "-subj", "/CN=primary.test",
            "-addext", "subjectAltName=DNS:primary.test,DNS:alternate.test",
        ], check=True, stderr=subprocess.PIPE)
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.load_cert_chain(cert, key)
        origin = stack.enter_context(ThreadingHTTPServer((LOCAL, 0), Origin))
        origin.socket = tls.wrap_socket(origin.socket, server_side=True)
        origin.release = threading.Event()
        threading.Thread(target=origin.serve_forever, args=(0.05,), daemon=True).start()
        stack.callback(origin.shutdown)
        stack.callback(origin.release.set)

        # The test certificate is trusted only by the child doing URL tests.
        wrapper = root / "core" / "sing-box.exe"
        wrapper.parent.mkdir()
        wrapper.write_text(
            f'#!/bin/sh\nexport SSL_CERT_FILE={shlex.quote(str(cert))}\n'
            f'exec {shlex.quote(sys.argv[1])} "$@"\n'
        )
        wrapper.chmod(0o700)

        config = {"log": {"level": "fatal"}, "inbounds": [],
                  "outbounds": [{"type": "direct", "tag": "origin"},
                                {"type": "block", "tag": "deny"}],
                  "route": {"rules": [], "final": "deny"}}
        nodes = []
        with ExitStack() as sockets:
            for tag, domain in [("ok", "primary.test"), ("fallback", "alternate.test"),
                                ("down", None)]:
                sock = sockets.enter_context(socket.socket())
                sock.bind((LOCAL, 0))
                port, user = sock.getsockname()[1], str(uuid.uuid4())
                nodes.append({"id": tag, "name": tag, "outbound": {
                    "type": "vless", "uuid": user, "server": LOCAL, "server_port": port}})
                config["inbounds"].append({
                    "type": "vless", "tag": tag, "listen": LOCAL,
                    "listen_port": port, "users": [{"uuid": user}]})
                # Never forward a requested destination. The only allowed
                # requests terminate at our own loopback HTTPS responder.
                if domain:
                    config["route"]["rules"].append({
                        "inbound": tag, "domain": domain, "action": "route",
                        "outbound": "origin", "override_address": LOCAL,
                        "override_port": origin.server_port})
        nodes[1]["priority"] = "blocked"
        settings = {"groups": [{"id": "test", "servers": nodes}], "rules": [],
                    "mode": "mixed", "defaultRoute": "direct", "connection": "both",
                    "auto": False, "selectedId": None}
        (root / "private").mkdir()
        (root / "private/settings.json").write_text(json.dumps(settings))
        with subprocess.Popen([sys.argv[1], "run", "-c", "stdin"],
                              stdin=subprocess.PIPE, stdout=subprocess.DEVNULL) as core:
            try:
                core.stdin.write(json.dumps(config).encode())
                core.stdin.close()
                deadline = time.monotonic() + 4
                for inbound in config["inbounds"]:
                    while True:
                        try:
                            with socket.create_connection((LOCAL, inbound["listen_port"]), 0.1):
                                break
                        except OSError:
                            if core.poll() is not None or time.monotonic() > deadline:
                                raise
                            time.sleep(0.03)
                print(root, flush=True)
                sys.stdin.readline()
                origin.release.set()
                sys.stdin.read()
            finally:
                core.terminate()
                try:
                    core.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    core.kill()
                    core.wait()


if __name__ == "__main__":
    main()
