"""Loopback-only CONNECT peers for the Rust failover test. No forwarding."""
import json
from pathlib import Path
import shlex
import socketserver
import ssl
import subprocess
import sys
import tempfile
import threading
import time


def headers(stream):
    data = b""
    while b"\r\n\r\n" not in data:
        chunk = stream.recv(4096)
        if not chunk or len(data) > 16384:
            return b""
        data += chunk
    return data.split(b"\r\n", 1)[0]


class Peer(socketserver.BaseRequestHandler):
    def handle(self):
        self.request.settimeout(4)
        line = headers(self.request)
        if line.startswith(b"CONNECT 127.0.0.1:44543 "):
            online = self.server.up
        elif line.startswith(b"CONNECT 127.0.0.1:44544 "):
            online = self.server.alternate
        else:
            return
        if not online:
            self.request.sendall(b"HTTP/1.1 503 Offline\r\nConnection: close\r\n\r\n")
            return
        time.sleep(self.server.delay)
        self.request.sendall(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        # Simulate the origin on this socket. No outbound connection is opened.
        with self.server.tls.wrap_socket(self.request, server_side=True) as tls:
            if headers(tls).split()[1:2] == [b"/generate_204"]:
                self.server.hits += 1
                tls.sendall(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")


with tempfile.TemporaryDirectory(prefix="simplevpn-peers-") as directory:
    cert = Path(directory) / "cert.pem"
    key = Path(directory) / "key.pem"
    subprocess.run([
        "openssl", "req", "-new", "-x509", "-nodes", "-days", "1",
        "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1",
        "-keyout", key, "-out", cert, "-subj", "/CN=localhost",
        "-addext", "subjectAltName=IP:127.0.0.1",
    ], check=True, stderr=subprocess.PIPE)
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(cert, key)
    # Scope the one-use trust anchor to this specific child process.
    wrapper = Path(directory) / "core"
    wrapper.write_text(
        f'#!/bin/sh\nexport SSL_CERT_FILE={shlex.quote(str(cert))}\n'
        f'exec {shlex.quote(sys.argv[1])} "$@"\n'
    )
    wrapper.chmod(0o700)
    peers = {}
    for name, delay in [("slow", 0.240), ("backup", 0.120), ("fast", 0.005)]:
        peer = socketserver.ThreadingTCPServer(("127.0.0.1", 0), Peer)
        peer.daemon_threads = True
        peer.tls = tls
        peer.up = peer.alternate = True
        peer.hits = 0
        peer.delay = delay
        peers[name] = peer
        threading.Thread(target=peer.serve_forever, daemon=True).start()
    print(json.dumps({"core": str(wrapper),
                      "ports": {k: v.server_address[1] for k, v in peers.items()}}), flush=True)
    for line in sys.stdin:
        online = line.split()
        for name, peer in peers.items():
            peer.up = name in online
            peer.alternate = peer.up or name + "-alt" in online
        print(json.dumps({k: v.hits for k, v in peers.items()}), flush=True)
