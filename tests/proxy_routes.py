"""Loopback-only browser proxy test. No request goes to a real origin."""
from contextlib import ExitStack, contextmanager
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
HOST = "portal.example"
ALIAS = "alternate.example"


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
        self.server.hits += 1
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
    subprocess.run([
        "openssl", "req", "-new", "-x509", "-nodes", "-days", "1",
        "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1",
        "-keyout", key, "-out", cert, "-subj", "/CN=localhost",
        "-addext", f"subjectAltName=DNS:{HOST},DNS:{ALIAS}",
    ], check=True, stderr=subprocess.PIPE)
    server = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    server.load_cert_chain(cert, key)
    client = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    client.load_verify_locations(cafile=cert)
    return server, client


def simulate_browser(node):
    # The test runner isn't a Windows process. Substitute a matching HTTP
    # inbound tag for each file/folder matcher, keeping rule order and actions.
    if isinstance(node, dict):
        if "process_path_regex" in node:
            del node["process_path_regex"]
            node["inbound"] = ["browser-proxy"]
        for value in node.values():
            simulate_browser(value)
    elif isinstance(node, list):
        for item in node:
            simulate_browser(item)


@contextmanager
def local_core(config, peers, waiting):
    # Keep the actual HTTP inbound. TUN requires Windows or elevated privileges.
    [proxy] = [v for v in config["inbounds"] if v["type"] != "tun"]
    assert proxy["type"] == "http" and proxy["tag"] == "browser-proxy"
    assert proxy["listen"] == LOCAL and not proxy.get("set_system_proxy")
    assert 0 < proxy["listen_port"] <= 65535
    config["inbounds"] = [proxy]
    # Allocate fresh, independent listener ports for each run.
    with socket.socket() as reserve, socket.socket() as remote:
        reserve.bind((LOCAL, 0))
        proxy["listen_port"] = port = reserve.getsockname()[1]
        remote.bind((LOCAL, 0))
        vless_port = remote.getsockname()[1]
    # Keep the generated selector and route rules. Both exits are local HTTP
    # mocks, and even an unexpected resolver lookup could only hit loopback.
    config.pop("experimental", None)
    config["log"] = {"level": "fatal"}  # Readiness EOF and WAIT refusal are expected.
    for i, server in enumerate(config["dns"]["servers"]):
        config["dns"]["servers"][i] = {"type": "udp", "tag": server["tag"],
                                        "server": LOCAL, "server_port": 1}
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
        elif tag == "direct":
            outbound.clear()
            outbound.update(type="http", tag=tag, server=LOCAL,
                            server_port=peers[tag].server_address[1])
        elif tag == "VPN":
            assert outbound["default"] == "WAIT"
            if not waiting:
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


def probe(client, proxy, target, name, waiting=False):
    with socket.create_connection((LOCAL, proxy), timeout=5) as conn:
        conn.sendall(f"CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n".encode())
        try:
            status = header(conn).split()[1]
            if waiting and status in (b"502", b"503"):
                return
            assert status == b"200", status
            with client.wrap_socket(conn, server_hostname=name) as tls:
                tls.sendall(f"GET / HTTP/1.1\r\nHost: {name}\r\n\r\n".encode())
                with tls.makefile("rb") as response:
                    assert response.readline().startswith(b"HTTP/1.1 200")
                    return response.readline().decode().strip()
        except (ConnectionError, ssl.SSLEOFError, ValueError):
            # A blocked CONNECT may close before or after a 200 response.
            if not waiting:
                raise


def main():
    cases = json.load(sys.stdin)
    with tempfile.TemporaryDirectory(prefix="simplevpn-proxy-") as directory:
        server, client = tls_contexts(Path(directory))
        with ExitStack() as stack:
            peers = {tag: stack.enter_context(socketserver.ThreadingTCPServer((LOCAL, 0), Peer))
                     for tag in ("fixture", "direct")}
            for tag, peer in peers.items():
                peer.hits = 0
                peer.tls = server
                peer.route = tag.encode()
                peer.daemon_threads = True
                worker = threading.Thread(target=peer.serve_forever, args=(0.05,), daemon=True)
                worker.start()
                stack.callback(worker.join)
                stack.callback(peer.shutdown)
            for case in cases:
                expected = case["expected"]
                waiting = expected == "WAIT"
                with local_core(case["config"], peers, waiting) as proxy:
                    if waiting:
                        hits = [p.hits for p in peers.values()]
                        assert probe(client, proxy, HOST + ":443", HOST, True) is None
                        assert [p.hits for p in peers.values()] == hits
                        continue
                    # Even a different TLS SNI must not rewrite the CONNECT target.
                    for target, name in [(HOST + ":443", HOST), (HOST + ":8443", ALIAS),
                                         ("192.0.2.1:443", HOST), ("[2001:db8::1]:443", HOST)]:
                        got = probe(client, proxy, target, name)
                        want = f"X-Route: {expected} {target}"
                        assert got == want, (case["connection"], got, want)


if __name__ == "__main__":
    main()
