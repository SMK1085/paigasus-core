# SPDX-License-Identifier: Apache-2.0
"""Shared table, paths, hash and file helpers of the SMA-1065 spike harness.

This module uses only the standard library. Each virtual environment can import it.
"""

from __future__ import annotations

import asyncio
import hashlib
import hmac
import json
import os
import tempfile
import uuid
from collections.abc import Awaitable, Callable
from dataclasses import dataclass, replace
from pathlib import Path

DEFAULT_SPIKE_HOME = Path(tempfile.gettempdir()) / "sma-1065-spike"
SPIKE_HOME = Path(os.environ.get("SPIKE_HOME") or DEFAULT_SPIKE_HOME)

HOST = "127.0.0.1"
# Added to every port, so that several full stacks can run at the same time.
PORT_OFFSET = int(os.environ.get("SPIKE_PORT_OFFSET") or 0)
MOCK_PORT = 18100 + PORT_OFFSET
PROXY_PORT = 18101 + PORT_OFFSET
DENY_PORT = 18102 + PORT_OFFSET
MOCK_URL = f"http://{HOST}:{MOCK_PORT}"
PROXY_URL = f"http://{HOST}:{PROXY_PORT}"
STUB_MCP_PORT = 18140 + PORT_OFFSET
STUB_MCP_URL = f"http://{HOST}:{STUB_MCP_PORT}/mcp"
DELEGATION_HEADER = "paigasus-delegation"
DELEGATION_META = "io.paigasus/delegation"

SESSION_HEADER_IN = "x-spike-session"
SESSION_HEADER_OUT = "X-Amzn-Bedrock-AgentCore-Runtime-Session-Id"
CALLER_HEADER = "x-spike-caller"
# The proxy sets this header when it refuses a run. An agent answer does not have it.
REFUSAL_HEADER = "x-spike-refused"

# A fixed key. The spike has no secret. The key only makes the hash repeatable.
HASH_KEY = b"sma-1065-spike-fixed-hash-key"


@dataclass(frozen=True)
class AgentSpec:
    name: str
    port: int
    path: str
    model_format: str | None  # "anthropic", "openai" or None
    process: str  # "helikon", "strands", "langgraph" or "stub"
    variant: str | None = None


AGENTS: dict[str, AgentSpec] = {
    spec.name: replace(spec, port=spec.port + PORT_OFFSET)
    for spec in (
        AgentSpec("helikon", 18110, "/invocations", "anthropic", "helikon"),
        AgentSpec("helikon-openai", 18111, "/invocations", "openai", "helikon"),
        AgentSpec("strands-s1", 18120, "/", "anthropic", "strands", "s1"),
        AgentSpec("strands-s2", 18121, "/", "anthropic", "strands", "s2"),
        AgentSpec("strands-openai", 18122, "/", "openai", "strands", "s1"),
        AgentSpec("langgraph-l1", 18130, "/", "anthropic", "langgraph", "l1"),
        AgentSpec("langgraph-l2", 18131, "/", "anthropic", "langgraph", "l2"),
        AgentSpec("langgraph-l3", 18132, "/", "anthropic", "langgraph", "l3"),
        AgentSpec("langgraph-openai", 18133, "/", "openai", "langgraph", "l1"),
        AgentSpec("stub-close", 18103, "/", None, "stub"),
        AgentSpec("stub-comment", 18104, "/", None, "stub"),
        # The agents of the delegation check. `delegation/run_d.py` starts them.
        AgentSpec("strands-d", 18141, "/", "anthropic", "delegation", "function"),
        AgentSpec("strands-d-sub", 18142, "/", "anthropic", "delegation", "subclass"),
        AgentSpec("strands-d-shared", 18143, "/", "anthropic", "delegation", "shared"),
        AgentSpec("langgraph-d", 18144, "/", "anthropic", "delegation", "contextvar"),
        AgentSpec("langgraph-d-shared", 18145, "/", "anthropic", "delegation", "shared"),
        AgentSpec("strands-d-short", 18146, "/", "anthropic", "delegation", "function"),
        AgentSpec("langgraph-d-short", 18147, "/", "anthropic", "delegation", "contextvar"),
    )
}


def records_dir() -> Path:
    return SPIKE_HOME / "records"


def record_dir(agent: str, label: str) -> Path:
    return records_dir() / agent / label


def model_requests_path() -> Path:
    return records_dir() / "model-requests.ndjson"


def progress_path(agent: str) -> Path:
    return SPIKE_HOME / "progress" / f"{agent}.ndjson"


def effects_path(agent: str) -> Path:
    return SPIKE_HOME / "effects" / f"{agent}.ndjson"


def state_dir(agent: str) -> Path:
    return SPIKE_HOME / "state" / agent


def otel_path(agent: str) -> Path:
    return SPIKE_HOME / "otel" / f"{agent}.ndjson"


def deny_path() -> Path:
    return SPIKE_HOME / "deny.ndjson"


def verdict_path(check: str, agent: str) -> Path:
    return SPIKE_HOME / "verdicts" / check / f"{agent}.json"


def append_ndjson(path: Path, obj: object) -> None:
    """Appends one line. One write call keeps lines of parallel writers whole."""
    path.parent.mkdir(parents=True, exist_ok=True)
    line = (json.dumps(obj) + "\n").encode()
    fd = os.open(path, os.O_WRONLY | os.O_APPEND | os.O_CREAT, 0o644)
    try:
        os.write(fd, line)
    finally:
        os.close(fd)


def read_ndjson(path: Path) -> list[dict]:
    """Reads all complete lines. A missing file is an empty list."""
    try:
        text = path.read_text()
    except FileNotFoundError:
        return []
    return [json.loads(line) for line in text.split("\n")[:-1] if line]


def write_json(path: Path, obj: object) -> None:
    """Writes a file in one step, so that a reader never sees a part of it."""
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_name(f".{path.name}.{uuid.uuid4().hex}")
    tmp.write_text(json.dumps(obj, indent=2) + "\n")
    tmp.replace(path)


def hash_thread_id(key: bytes, caller: str, agent: str, thread_id: str) -> str:
    """HMAC-SHA256 over the three length-prefixed values, as a version 8 UUID.

    The UUID uses the first 16 bytes of the HMAC, and 6 bits are replaced by the
    version and the variant, so 122 bits come from the HMAC.
    """
    message = b""
    for value in (caller, agent, thread_id):
        data = value.encode("utf-8", "surrogatepass")
        message += len(data).to_bytes(4, "big") + data
    raw = bytearray(hmac.new(key, message, hashlib.sha256).digest()[:16])
    raw[6] = (raw[6] & 0x0F) | 0x80  # version 8
    raw[8] = (raw[8] & 0x3F) | 0x80  # RFC variant
    return str(uuid.UUID(bytes=bytes(raw)))


class DisconnectAwareResponse:
    """An ASGI response that stops its work when the client closes the connection.

    `work(send)` sends the whole response. `on_close(completed)` runs one time, after
    the work ended or after the work was cancelled. `completed` is false if the client
    went away or the work failed before the end of the answer. The request body must
    be read before this response starts.
    """

    def __init__(
        self,
        work: Callable[[Callable], Awaitable[None]],
        on_close: Callable[[bool], None],
        on_disconnect: Callable[[], None] | None = None,
    ) -> None:
        self.work = work
        self.on_close = on_close
        self.on_disconnect = on_disconnect

    async def __call__(self, scope, receive, send) -> None:
        completed = False

        async def tracked_send(message) -> None:
            nonlocal completed
            if message["type"] == "http.response.body" and not message.get("more_body"):
                completed = True
            await send(message)

        async def watch() -> None:
            while (await receive())["type"] != "http.disconnect":
                pass

        worker = asyncio.create_task(self.work(tracked_send))
        watcher = asyncio.create_task(watch())
        try:
            await asyncio.wait({worker, watcher}, return_when=asyncio.FIRST_COMPLETED)
            if not worker.done():
                if self.on_disconnect:
                    self.on_disconnect()
                worker.cancel()
            try:
                await worker
            except asyncio.CancelledError:
                if not watcher.done():
                    raise
        finally:
            worker.cancel()
            watcher.cancel()
            self.on_close(completed)
