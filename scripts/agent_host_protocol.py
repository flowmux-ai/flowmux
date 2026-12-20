# SPDX-License-Identifier: GPL-3.0-or-later
"""The Agent Host protocol version of this checkout, for fixtures that speak it directly."""

import re
import socket
import json
import time
import uuid
from pathlib import Path


def protocol_version():
    source = (Path(__file__).resolve().parents[1] / "crates/flowmux-core/src/lib.rs").read_text()
    match = re.search(r"^pub const AGENT_HOST_PROTOCOL_VERSION: u32 = (\d+);", source, re.M)
    assert match, "AGENT_HOST_PROTOCOL_VERSION not found"
    return int(match.group(1))


PROTOCOL_VERSION = protocol_version()
SOCKET_NAME = f"flowmux-agent-host.v{PROTOCOL_VERSION}.sock"


def launch_request_id():
    # UUIDv7 timestamp stays fixed when replaying an evicted launch request.
    value = ((time.time_ns() // 1_000_000) << 80) | (uuid.uuid4().int & ((1 << 80) - 1))
    return str(uuid.UUID(int=(value & ~(0xf << 76) & ~(3 << 62)) | (7 << 76) | (2 << 62)))


class HostClient:
    def __init__(self, path, role):
        self.stream = socket.socket(socket.AF_UNIX)
        self.stream.settimeout(10)
        self.stream.connect(str(path))
        self.reader = self.stream.makefile("rb")
        self.identifier = 0
        self.call("hello", version=PROTOCOL_VERSION, role=role)

    def call(self, op, **fields):
        self.identifier += 1
        request = {"id": self.identifier, "kind": "request", "verb": "agent_host",
                   "request": {"op": op, **fields}}
        self.stream.sendall((json.dumps(request) + "\n").encode())
        response = json.loads(self.reader.readline())
        assert response["id"] == self.identifier, response
        assert "error" not in response, response
        return response["agent_host"]["response"]

    def close(self):
        self.reader.close()
        self.stream.close()
