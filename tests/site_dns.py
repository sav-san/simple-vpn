"""Run the real FakeIP policy on loopback. No TUN, public DNS or public sites."""
from http.client import HTTPConnection
from ipaddress import ip_address, ip_network
import json
import socket
import socketserver
import ssl
import struct
import sys
import threading
from proxy_routes import LOCAL, run_core, header


class Resolver(socketserver.BaseRequestHandler):
    def handle(self):
        packet, sock = self.request
        end = packet.index(b"\x00", 12)
        labels = []
        pos = 12
        while pos < end:
            size = packet[pos]
            labels.append(packet[pos + 1:pos + 1 + size].decode())
            pos += 1 + size
        self.server.names.add(".".join(labels))
        qtype = struct.unpack_from("!H", packet, end + 1)[0]
        answer = b""
        if qtype == 1:
            answer = struct.pack("!HHHIH", 0xc00c, 1, 1, 30, 4) + socket.inet_aton(LOCAL)
        response = packet[:2] + struct.pack("!HHHHH", 0x8180, 1, int(bool(answer)), 0, 0)
        sock.sendto(response + packet[12:end+5] + answer, self.client_address)


def lookup(port, name, kind):
    query = struct.pack("!HHHHHH", 555, 256, 1, 0, 0, 0)
    for label in name.split("."):
        query += bytes([len(label)]) + label.encode()
    query += struct.pack("!BHH", 0, kind, 1)
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
        sock.settimeout(3)
        sock.sendto(query, (LOCAL, port))
        reply = sock.recv(2048)
    assert struct.unpack_from("!H", reply, 6)[0] == 1, (name, reply)
    # Skip question, allow both compressed and uncompressed owner names.
    pos = len(query)
    pos = pos + 2 if reply[pos] == 192 else reply.index(0, pos) + 1
    rtype, _, ttl, size = struct.unpack_from("!HHIH", reply, pos)
    assert rtype == kind
    return ip_address(reply[pos+10:pos+10+size]), ttl


def port(sock):
    sock.bind((LOCAL, 0))
    return sock.getsockname()[1]


def exercise(cfg, resolver, peer):
    controller = cfg["experimental"]["clash_api"]
    cfg["route"]["auto_detect_interface"] = False
    cfg["log"]["level"] = "fatal"
    for idx, server in enumerate(cfg["dns"]["servers"]):
        if server["type"] != "fakeip":
            cfg["dns"]["servers"][idx] = dict(type="udp", tag=server["tag"], server=LOCAL,
                server_port=resolver.server_address[1] if server["tag"] == "bypass-dns" else 1)
    with socket.socket() as tcp, socket.socket(type=socket.SOCK_DGRAM) as udp, socket.socket() as other:
        proxy_port, dns_port, socks_port = port(tcp), port(udp), port(other)
        with socket.socket() as control:
            api_port = port(control)
            controller["external_controller"] = f"{LOCAL}:{api_port}"
    # Split the adapter into a DNS listener and an IP-only SOCKS test input.
    cfg["route"]["rules"][0]["inbound"] = "dns-adapter"
    cfg["inbounds"][1]["listen_port"] = proxy_port
    cfg["inbounds"][0] = dict(type="direct", tag="dns-adapter", network="udp",
        listen=LOCAL, listen_port=dns_port, override_address=LOCAL, override_port=53)
    cfg["inbounds"].append(dict(type="socks", tag="adapter", listen=LOCAL, listen_port=socks_port))
    dest = peer.getsockname()[1]
    # The proxy can be ready before the controller accepts requests.
    with run_core(cfg, proxy_port, api_port, socks_port):
        api = HTTPConnection(LOCAL, api_port, timeout=3)
        api.request("GET", "/proxies/VPN", headers={"Authorization": "Bearer " + controller["secret"]})
        selector = json.load(api.getresponse())
        api.close()
        assert selector["now"] == "WAIT" and "guard" in selector["all"], selector
        for name in ("www.youtube.com", "r1.googlevideo.com", "i.ytimg.com"):
            for kind, network in [(1, "198.18.0.0/15"), (28, "fc00::/18")]:
                addr, ttl = lookup(dns_port, name, kind)
                assert addr in ip_network(network) and ttl <= 1, (addr, ttl)
        for name in ("music.youtube.com", "notyoutube.com"):
            assert str(lookup(dns_port, name, 1)[0]) == LOCAL
        # A real direct outbound can still resolve and open a connection.
        with socket.create_connection((LOCAL, proxy_port), timeout=3) as client:
            target = f"music.youtube.com:{dest}"
            client.sendall(f"CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n".encode())
            assert header(client).split()[1] == b"200"
            client.sendall(b"hello")
            with peer.accept()[0] as hit:
                hit.settimeout(2)
                assert hit.recv(5) == b"hello"
        # Deliver a numeric virtual address plus misleading direct SNI.
        # Neither the loopback resolver nor the direct server may see it.
        for kind in (1, 28):
            addr, _ = lookup(dns_port, "www.youtube.com", kind)
            with socket.create_connection((LOCAL, socks_port), timeout=3) as client:
                client.sendall(b"\x05\x01\x00")
                assert client.recv(2) == b"\x05\x00"
                client.sendall(bytes([5, 1, 0, 1 if kind == 1 else 4]) + addr.packed + struct.pack("!H", dest))
                try:
                    if client.recv(128)[1:2] == b"\x00":
                        with ssl.create_default_context().wrap_socket(client, server_hostname="music.youtube.com"):
                            raise AssertionError("Unexpected successful TLS")
                except (ConnectionError, ssl.SSLEOFError):
                    pass
        peer.settimeout(0.25)
        try:
            peer.accept()
        except TimeoutError:
            pass
        else:
            raise AssertionError("Protected FakeIP was sent to direct server")
        assert resolver.names == {"music.youtube.com", "notyoutube.com"}, resolver.names


if __name__ == "__main__":
    with socketserver.UDPServer((LOCAL, 0), Resolver) as resolver, socket.socket() as peer:
        resolver.names = set()
        threading.Thread(target=resolver.serve_forever, daemon=True).start()
        port(peer)
        peer.listen()
        peer.settimeout(2)
        try:
            exercise(json.load(sys.stdin), resolver, peer)
        finally:
            resolver.shutdown()
