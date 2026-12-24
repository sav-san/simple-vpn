"""Two independent loopback VLESS exits for the live browser switch test."""
from contextlib import ExitStack
import json
import socket
import socketserver
import subprocess
import sys
import threading
import time
import uuid

LOCAL = "127.0.0.1"


class Marker(socketserver.StreamRequestHandler):
    def handle(self):
        # No idle timeout. Only a client-side disconnect may end a valid tunnel.
        while self.rfile.readline(64) == b"exit?\n":
            self.wfile.write(self.server.marker)


def main():
    config = {"log": {"level": "fatal"}, "inbounds": [],
              "outbounds": [{"type": "direct", "tag": "marker"},
                            {"type": "block", "tag": "deny"}],
              "route": {"rules": [], "final": "deny"}}
    fixture = {"uuid": str(uuid.uuid4())}
    with ExitStack() as stack:
        with ExitStack() as sockets:
            for name in ("one", "two"):
                peer = stack.enter_context(socketserver.ThreadingTCPServer((LOCAL, 0), Marker))
                peer.daemon_threads = True
                peer.marker = (name + "\n").encode()
                threading.Thread(target=peer.serve_forever, args=(0.05,), daemon=True).start()
                stack.callback(peer.shutdown)
                sock = sockets.enter_context(socket.socket())
                sock.bind((LOCAL, 0))
                fixture[name] = sock.getsockname()[1]
                config["inbounds"].append({
                    "type": "vless", "tag": name, "listen": LOCAL,
                    "listen_port": fixture[name], "users": [{"uuid": fixture["uuid"]}]})
                # Never contact a requested origin. Both listeners terminate
                # exclusively at their own marker, regardless of the destination.
                config["route"]["rules"].append({
                    "inbound": name, "action": "route", "outbound": "marker",
                    "override_address": LOCAL, "override_port": peer.server_address[1]})
        with subprocess.Popen([sys.argv[1], "run", "-c", "stdin"],
                              stdin=subprocess.PIPE, stdout=subprocess.DEVNULL) as core:
            try:
                core.stdin.write(json.dumps(config).encode())
                core.stdin.close()
                deadline = time.monotonic() + 4
                for name in ("one", "two"):
                    while True:
                        try:
                            with socket.create_connection((LOCAL, fixture[name]), timeout=0.1):
                                break
                        except OSError:
                            if core.poll() is not None or time.monotonic() > deadline:
                                raise
                            time.sleep(0.03)
                print(json.dumps(fixture), flush=True)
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
