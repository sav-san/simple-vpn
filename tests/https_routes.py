"""Loopback-only HTTPS route test. No proxy ever forwards to a real origin."""
from contextlib import ExitStack, contextmanager
import ipaddress
import json
from pathlib import Path
import socket
import socketserver
import ssl
import subprocess
import sys
import tempfile
import threading
import time

LOCAL = "127.0.0.1"
USER = "12345678-9abc-4def-8123-456789abcdef"
MIREA = "online-edu.mirea.ru"
MICROSOFT = "go.microsoft.com"
OTHER = "other.example"
LOOKALIKE = MIREA + ".example"
SUBDOMAIN = "portal." + MIREA
# These addresses occur only as SOCKS request bytes and HTTP CONNECT text.
V4 = "93.184.216.34"
V6 = "2606:2800:220:1:248:1893:25c8:1946"


def header(sock):
    data = b""
    while b"\r\n\r\n" not in data:
        chunk = sock.recv(4096)
        if not chunk or len(data) > 16384:
            raise ValueError("incomplete HTTP request")
        data += chunk
    return data.split(b"\r\n", 1)[0]


class Peer(socketserver.BaseRequestHandler):
    def handle(self):
        self.request.settimeout(4)
        verb, target, _ = header(self.request).split()
        assert verb == b"CONNECT"
        self.request.sendall(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        # Terminate TLS here and return which route and destination we saw.
        with self.server.tls.wrap_socket(self.request, server_side=True) as conn:
            assert header(conn).startswith(b"GET / ")
            conn.sendall(b"HTTP/1.1 200 OK\r\nX-Route: " + self.server.route +
                         b" " + target + b"\r\nContent-Length: 0\r\n\r\n")


def tls_contexts(directory):
    cert = directory / "cert.pem"
    key = directory / "key.pem"
    names = ",".join("DNS:" + n for n in (MIREA, MICROSOFT, OTHER, LOOKALIKE, SUBDOMAIN))
    subprocess.run([
        "openssl", "req", "-new", "-x509", "-nodes", "-days", "1",
        "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1",
        "-keyout", key, "-out", cert, "-subj", "/CN=localhost",
        "-addext", "subjectAltName=" + names + ",IP:" + V4,
    ], check=True, stderr=subprocess.PIPE)
    server = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    server.load_cert_chain(cert, key)
    client = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    client.load_verify_locations(cafile=cert)
    return server, client


def simulate_browser(node):
    # The test runner isn't a Windows process. Substitute a matching SOCKS
    # inbound tag for each file/folder matcher, keeping rule order and actions.
    if isinstance(node, dict):
        if "process_path_regex" in node:
            del node["process_path_regex"]
            node["inbound"] = ["browser"]
        for value in node.values():
            simulate_browser(value)
    elif isinstance(node, list):
        for item in node:
            simulate_browser(item)


@contextmanager
def local_core(config, peers):
    with socket.socket() as reserve, socket.socket() as remote:
        reserve.bind((LOCAL, 0))
        port = reserve.getsockname()[1]
        remote.bind((LOCAL, 0))
        vless_port = remote.getsockname()[1]
    config["inbounds"] = [{"type": "socks", "tag": "browser",
                           "listen": LOCAL, "listen_port": port}]
    # Keep the generated selector and route rules. Both exits are local HTTP
    # mocks, and even an unexpected resolver lookup could only hit loopback.
    config.pop("experimental", None)
    config["dns"] = {"servers": [{"type": "udp", "tag": "bootstrap",
                                  "server": LOCAL, "server_port": 1}]}
    config["route"].update(auto_detect_interface=False, find_process=False)
    simulate_browser(config["route"]["rules"])
    # Send the VPN path through a real VLESS TCP hop. The simulated server
    # forwards strictly to the recording proxy, without applying client rules.
    config["inbounds"].append({"type": "vless", "tag": "remote", "listen": LOCAL,
                               "listen_port": vless_port, "users": [{"uuid": USER}]})
    config["route"]["rules"].insert(0, {"inbound": "remote", "action": "route",
                                         "outbound": "capture"})
    for outbound in config["outbounds"]:
        tag = outbound["tag"]
        if tag == "fixture":
            outbound.update(type="vless", server=LOCAL, server_port=vless_port, uuid=USER)
        elif tag in peers:
            outbound.update(type="http", server=LOCAL,
                            server_port=peers[tag].server_address[1])
        elif tag == "VPN":
            outbound["default"] = "fixture"
        else:
            assert outbound["type"] == "block"
    config["outbounds"].append({"type": "http", "tag": "capture", "server": LOCAL,
                                "server_port": peers["fixture"].server_address[1]})
    with subprocess.Popen([sys.argv[1], "run", "-c", "stdin"], stdin=subprocess.PIPE) as core:
        try:
            core.stdin.write(json.dumps(config).encode())
            core.stdin.close()
            deadline = time.monotonic() + 4
            while True:
                try:
                    with socket.create_connection((LOCAL, port), timeout=0.1):
                        break
                except OSError:
                    if core.poll() is not None or time.monotonic() > deadline:
                        raise
                    time.sleep(0.03)
            yield port
        finally:
            core.terminate()
            try:
                core.wait(timeout=3)
            except subprocess.TimeoutExpired:
                core.kill()
                core.wait()


def exact(sock, n):
    result = b""
    while len(result) < n:
        chunk = sock.recv(n - len(result))
        if not chunk:
            raise ConnectionError("short SOCKS reply")
        result += chunk
    return result


def probe(client, proxy, name, addr=V4, port=443):
    ip = ipaddress.ip_address(addr)
    with socket.create_connection((LOCAL, proxy), timeout=5) as conn:
        conn.sendall(b"\x05\x01\x00")
        assert exact(conn, 2) == b"\x05\x00"
        kind = 1 if ip.version == 4 else 4
        conn.sendall(bytes([5, 1, 0, kind]) + ip.packed + port.to_bytes(2, "big"))
        reply = exact(conn, 4)
        assert reply[:2] == b"\x05\x00", reply
        exact(conn, {1: 4, 4: 16}[reply[3]] + 2)
        # Python verifies IP SAN and sends no SNI if server_hostname is numeric.
        with client.wrap_socket(conn, server_hostname=name or addr) as tls:
            tls.sendall(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
            with tls.makefile("rb") as response:
                assert response.readline().startswith(b"HTTP/1.1 200")
                return response.readline().decode().strip()


def main():
    configs = json.load(sys.stdin)
    with tempfile.TemporaryDirectory(prefix="simplevpn-https-") as directory:
        server, client = tls_contexts(Path(directory))
        with ExitStack() as stack:
            peers = {tag: stack.enter_context(socketserver.ThreadingTCPServer((LOCAL, 0), Peer))
                     for tag in ("fixture", "direct")}
            for tag, peer in peers.items():
                peer.tls = server
                peer.route = tag.encode()
                peer.daemon_threads = True
                worker = threading.Thread(target=peer.serve_forever, args=(0.05,), daemon=True)
                worker.start()
                stack.callback(worker.join)
                stack.callback(peer.shutdown)
            for mode, config in configs.items():
                routed = mode not in ("direct", "mixed_direct")
                exit_tag = "fixture" if routed else "direct"
                with local_core(config, peers) as proxy:
                    for name, addr, port, matches in [
                        (MIREA, V4, 443, True), (MICROSOFT, V6, 443, True),
                        (MIREA, V6, 443, True), (MICROSOFT, V4, 443, True),
                        (OTHER, V4, 443, False), (LOOKALIKE, V4, 443, False),
                        (SUBDOMAIN, V4, 443, False), (None, V4, 443, False),
                        (MIREA, V4, 8443, False), (MIREA, "192.168.10.1", 443, False),
                    ]:
                        if mode == "cleared":
                            matches = False
                        if mode == "custom":
                            matches = name == OTHER
                        expected = name if routed and matches else addr
                        if ":" in expected:
                            expected = "[" + expected + "]"
                        result = probe(client, proxy, name, addr, port)
                        want = f"X-Route: {exit_tag} {expected}:{port}"
                        assert result == want, (mode, name, result, want)


if __name__ == "__main__":
    main()
