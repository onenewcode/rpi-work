#!/usr/bin/env python3
"""Exercise WorkrPi HTTPS and WebSocket through an unprivileged EasyTier relay."""

import argparse
import base64
from contextlib import ExitStack, closing
import hashlib
import http.client
import json
import os
import queue
from pathlib import Path
import secrets
import select
import socket
import ssl
import subprocess
import tempfile
import threading
import time
from urllib.parse import urlsplit


DESKTOP_IP = "10.201.17.2"


def bound_socket():
    sock = socket.socket()
    sock.bind(("127.0.0.1", 0))
    sock.listen()
    return sock


def free_port():
    with bound_socket() as sock:
        return sock.getsockname()[1]


def stop(process):
    if process.poll() is not None:
        return
    process.terminate()
    try:
        process.wait(timeout=5)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait()


def start_peer(stack, binary, folder, name, config):
    path = folder / f"{name}.toml"
    path.write_text(f'instance_name = "{name}"\n' + config, encoding="utf-8")
    # EasyTier prints the configuration on startup, including the network key.
    environment = {name: value for name, value in os.environ.items() if not name.startswith("ET_")}
    process = subprocess.Popen(
        [binary, "-c", path, "--rpc-portal", "0"],
        cwd=folder,
        env=environment,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    stack.callback(stop, process)
    return process


def peer_config(ip, listeners, network, key, relay=None):
    address = f'ipv4 = "{ip}"' if ip else "dhcp = true"
    config = f'''{address}
listeners = {json.dumps(listeners)}

[network_identity]
network_name = "{network}"
network_secret = "{key}"

[flags]
no_tun = true
disable_p2p = true
enable_ipv6 = false
disable_kcp_input = true
disable_quic_input = true
'''
    if relay is not None:
        config += f'\n[[peer]]\nuri = "{relay}"\n'
    return config


def forward(listen_port, target_port):
    return f'''
[[port_forward]]
bind_addr = "127.0.0.1:{listen_port}"
dst_addr = "{DESKTOP_IP}:{target_port}"
proto = "tcp"
'''


class PinnedConnection(http.client.HTTPSConnection):
    def __init__(self, origin, dial_port, pin):
        super().__init__(origin.hostname, origin.port, timeout=3)
        self.dial_port = dial_port
        self.pin = pin

    def connect(self):
        # Preserve the real WorkrPi authority while dialing a local TCP forward.
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        context.check_hostname = False
        context.verify_mode = ssl.CERT_NONE
        with socket.create_connection(("127.0.0.1", self.dial_port), timeout=self.timeout) as raw:
            tls = context.wrap_socket(raw, server_hostname=self.host)
        if hashlib.sha256(tls.getpeercert(binary_form=True)).hexdigest() != self.pin:
            tls.close()
            raise AssertionError("WorkrPi certificate fingerprint mismatch")
        self.sock = tls


def get_json(client, method, path, expected=200, body=None, headers=None):
    client.request(method, path, body, {"X-RPI-Web": "1", **(headers or {})})
    response = client.getresponse()
    assert response.status == expected, f"{method} {path}: HTTP {response.status}"
    return json.loads(response.read()), response.headers


def check_websocket(client, cookie, transport):
    key = base64.b64encode(secrets.token_bytes(16)).decode()
    client.request(
        "GET", transport["path"], headers={
            "Cookie": cookie,
            "X-RPI-Web": "1",
            "Connection": "Upgrade",
            "Upgrade": "websocket",
            "Sec-WebSocket-Version": "13",
            "Sec-WebSocket-Key": key,
            "Sec-WebSocket-Protocol": transport["subprotocol"],
        },
    )
    response = client.getresponse()
    assert response.status == 101, f"WebSocket upgrade: HTTP {response.status}"
    assert response.getheader("Sec-WebSocket-Protocol") == transport["subprotocol"]
    assert response.fp is not None
    opcode, length_byte = response.fp.read(2)
    assert opcode == 0x81 and length_byte <= 126, "Expected server text frame"
    size = length_byte if length_byte < 126 else int.from_bytes(response.fp.read(2), "big")
    assert json.loads(response.fp.read(size))["type"] == "hello"
    response.close()


def verify(args):
    with ExitStack() as stack:
        folder = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="work-easytier-smoke-")))
        fixture = subprocess.Popen(
            [args.node, args.rpc, "--web-proxy", "--mobile-tls"],
            cwd=folder,
            env={**os.environ, "WORK_FIXTURE_TLS_HOST": "127.0.0.1", "TMPDIR": str(folder)},
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
        )
        stack.callback(stop, fixture)
        output = queue.Queue(maxsize=1)
        assert fixture.stdout is not None
        threading.Thread(target=lambda: output.put(fixture.stdout.readline()), daemon=True).start()
        try:
            ready = json.loads(output.get(timeout=12))
        except queue.Empty as error:
            raise RuntimeError("WorkrPi fixture did not start") from error
        origin = urlsplit(ready["tlsUrl"])
        pin = ready["certSha256"]
        with closing(PinnedConnection(origin, origin.port, pin)) as client:
            health, _ = get_json(client, "GET", "/api/v1/health")
            assert health["nodeId"] == ready["nodeId"]
            _, headers = get_json(
                client, "POST", "/api/v1/auth/qr/redeem",
                body=json.dumps({"ticket": ready["tlsTicket"]}),
                headers={"Content-Type": "application/json"},
            )
            cookie = headers["Set-Cookie"].split(";", 1)[0]

        unrelated = stack.enter_context(closing(bound_socket()))
        relay = f"tcp://127.0.0.1:{free_port()}"
        allowed_port, denied_port = free_port(), free_port()
        network, key = f"work-smoke-{secrets.token_hex(8)}", secrets.token_hex(32)
        relay_config = peer_config("10.201.17.1", [relay], "work-relay", secrets.token_hex(32))
        desktop_config = peer_config(DESKTOP_IP, [], network, key, relay) + f'''
[[acl.acl_v1.chains]]
name = "workrpi_tls"
chain_type = 1
enabled = true
default_action = 2

[[acl.acl_v1.chains.rules]]
name = "allow_workrpi_app"
priority = 1000
protocol = 1
ports = ["{origin.port}"]
action = 1
enabled = true
'''
        app_config = (
            peer_config(None, [], network, key, relay)
            + forward(allowed_port, origin.port)
            + forward(denied_port, unrelated.getsockname()[1])
        )
        peers = {
            name: start_peer(stack, args.easytier, folder, name, config)
            for name, config in (("relay", relay_config), ("desktop", desktop_config), ("app", app_config))
        }

        deadline = time.monotonic() + 25
        while True:
            exited = {name: peer.returncode for name, peer in peers.items() if peer.poll() is not None}
            assert not exited, f"EasyTier peers exited: {exited}"
            try:
                with closing(PinnedConnection(origin, allowed_port, pin)) as client:
                    transport, _ = get_json(
                        client, "GET", "/api/v1/transports", headers={"Cookie": cookie}
                    )
                    check_websocket(client, cookie, transport)
                break
            except OSError:
                if time.monotonic() >= deadline:
                    raise
                time.sleep(0.25)

        # Opening a direct socket again must keep the same session credentials.
        with closing(PinnedConnection(origin, origin.port, pin)) as client:
            direct_transport, _ = get_json(
                client, "GET", "/api/v1/transports", headers={"Cookie": cookie}
            )
            check_websocket(client, cookie, direct_transport)

        with socket.create_connection(("127.0.0.1", denied_port), timeout=3) as connection:
            connection.sendall(b"unexpected service")
            assert not select.select([unrelated], [], [], 2)[0], "EasyTier reached another host port"
        print("Verified direct → EasyTier relay → direct WorkrPi HTTPS and WebSocket with one login. Other host ports were blocked.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("easytier", type=lambda value: Path(value).resolve(strict=True))
    parser.add_argument("node", type=lambda value: Path(value).resolve(strict=True))
    parser.add_argument("rpc", type=lambda value: Path(value).resolve(strict=True))
    verify(parser.parse_args())


if __name__ == "__main__":
    main()
