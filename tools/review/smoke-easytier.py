#!/usr/bin/env python3
"""Exercise WorkrPi HTTPS and WebSocket through an unprivileged EasyTier relay."""

import argparse
import base64
from contextlib import ExitStack, closing
import ctypes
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
        [binary, "-c", path, "--rpc-portal", "0", "--secure-mode", "true"],
        cwd=folder,
        env=environment,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    stack.callback(stop, process)
    return process


def peer_config(ip, listeners, network, key, relay=None, *, credential=None, storage=None):
    address = f'ipv4 = "{ip}"' if ip else "dhcp = true"
    config = f"{address}\nlisteners = {json.dumps(listeners)}\n"
    if storage is not None:
        config += f"credential_file = {json.dumps(str(storage))}\n"
    config += f'\n[network_identity]\nnetwork_name = "{network}"\n'
    if key is not None:
        config += f'network_secret = "{key}"\n'
    config += "\n[secure_mode]\nenabled = true\n"
    if credential is not None:
        config += f'local_private_key = "{credential}"\n'
    config += """
[flags]
no_tun = true
disable_p2p = true
enable_ipv6 = false
disable_kcp_input = true
disable_quic_input = true
"""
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


class SDK:
    def __init__(self, path):
        self.library = ctypes.CDLL(str(path))
        self.library.run_network_instance.argtypes = [ctypes.c_char_p]
        self.library.retain_network_instance.argtypes = [ctypes.POINTER(ctypes.c_char_p), ctypes.c_size_t]
        self.library.workrpi_easytier_credentials.argtypes = [ctypes.c_char_p, ctypes.c_void_p, ctypes.c_size_t]
        self.library.workrpi_easytier_credentials.restype = ctypes.c_ssize_t

    def start(self, name, config):
        assert self.library.run_network_instance(f'instance_name = "{name}"\n{config}'.encode()) == 0, name

    def retain(self, *names):
        array = (ctypes.c_char_p * len(names))(*(name.encode() for name in names))
        assert self.library.retain_network_instance(array if names else None, len(names)) == 0

    def credentials(self, op, **arguments):
        output = ctypes.create_string_buffer(8192)
        body = json.dumps({"op": op, **arguments}).encode()
        size = self.library.workrpi_easytier_credentials(body, output, len(output))
        if size < 0:
            raise OSError("EasyTier credential service unavailable")
        return json.loads(output.raw[:size])


def eventually(action, timeout=35):
    deadline = time.monotonic() + timeout
    while True:
        try:
            return action()
        except (OSError, http.client.HTTPException):
            if time.monotonic() >= deadline:
                raise
            time.sleep(0.25)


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
        allowed_port, second_port, outsider_port, denied_port, old_key_port = [
            free_port() for _ in range(5)
        ]
        network, key = f"work-smoke-{secrets.token_hex(8)}", secrets.token_hex(32)
        relay_config = peer_config("10.201.17.1", [relay], "work-relay", "")
        desktop_config = peer_config(DESKTOP_IP, [], network, key, relay, storage=folder / "credentials.json") + f'''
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
        shared = start_peer(stack, args.easytier, folder, "relay", relay_config)
        sdk = SDK(args.sdk)
        stack.callback(sdk.retain)
        sdk.start("work-node", desktop_config)
        first = eventually(lambda: sdk.credentials("issue"))
        second = sdk.credentials("issue")
        assert first["id"] != second["id"] and first["credential"] != second["credential"]
        assert len(sdk.credentials("list")) == 2

        def app_config(credential, port):
            return peer_config(None, [], network, None, relay, credential=credential) + forward(port, origin.port)

        sdk.start("app", app_config(first["credential"], allowed_port) + forward(denied_port, unrelated.getsockname()[1]))
        sdk.start("second", app_config(second["credential"], second_port))
        unknown = base64.b64encode(secrets.token_bytes(32)).decode()
        sdk.start("outsider", app_config(unknown, outsider_port))
        sdk.start("old-key", peer_config(None, [], network, secrets.token_hex(32), relay)
                  + forward(old_key_port, origin.port))

        def verify_https(port):
            with closing(PinnedConnection(origin, port, pin)) as client:
                transport, _ = get_json(client, "GET", "/api/v1/transports", headers={"Cookie": cookie})
                check_websocket(client, cookie, transport)

        def blocked(port):
            with closing(PinnedConnection(origin, port, pin)) as client:
                try:
                    get_json(client, "GET", "/api/v1/health")
                except (OSError, http.client.HTTPException):
                    return True
            return False

        eventually(lambda: verify_https(allowed_port))
        eventually(lambda: verify_https(second_port))
        assert shared.poll() is None, "Shared EasyTier relay exited"
        for _ in range(3):
            assert blocked(outsider_port), "An unregistered EasyTier credential reached App TLS"
        assert blocked(old_key_port), "An invalid network secret reached App TLS"

        with socket.create_connection(("127.0.0.1", denied_port), timeout=3) as connection:
            connection.sendall(b"unexpected service")
            assert not select.select([unrelated], [], [], 2)[0], "EasyTier reached another host port"

        sdk.credentials("revoke", id=first["id"])
        assert {entry["id"] for entry in sdk.credentials("list")} == {second["id"]}
        def check_revoked():
            if not blocked(allowed_port):
                raise OSError("Revoked credential still active")
        eventually(check_revoked)
        eventually(lambda: verify_https(second_port))

        sdk.retain()
        sdk.start("work-node", desktop_config)
        remaining = eventually(lambda: sdk.credentials("list"))
        assert {entry["id"] for entry in remaining} == {second["id"]}
        sdk.start("returning", app_config(second["credential"], second_port))
        sdk.start("revoked", app_config(first["credential"], allowed_port))
        eventually(lambda: verify_https(second_port))
        assert blocked(allowed_port), "Revoked credential rejoined after restart"

        # Opening a direct socket again must keep the same session credentials.
        with closing(PinnedConnection(origin, origin.port, pin)) as client:
            direct_transport, _ = get_json(
                client, "GET", "/api/v1/transports", headers={"Cookie": cookie}
            )
            check_websocket(client, cookie, direct_transport)

        print("Verified TLS and WebSocket access for approved peers, unknown and revoked peer rejection, persistent revocation, and unchanged direct access.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("easytier", type=lambda value: Path(value).resolve(strict=True))
    parser.add_argument("node", type=lambda value: Path(value).resolve(strict=True))
    parser.add_argument("rpc", type=lambda value: Path(value).resolve(strict=True))
    parser.add_argument("sdk", type=lambda value: Path(value).resolve(strict=True))
    verify(parser.parse_args())


if __name__ == "__main__":
    main()
