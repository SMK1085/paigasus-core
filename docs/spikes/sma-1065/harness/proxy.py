# SPDX-License-Identifier: Apache-2.0
"""Recording AG-UI proxy.

It forwards a run to an agent and records the request, the response head and each SSE
frame. When the client closes the connection, it closes the connection to the agent.
It has no read timeout and adds no keep-alive.
"""

from __future__ import annotations

import json
import re
import time

import httpx
import uvicorn
from starlette.applications import Starlette
from starlette.requests import Request
from starlette.responses import PlainTextResponse
from starlette.routing import Route

import common

SAFE_LABEL = re.compile(r"[A-Za-z0-9_][A-Za-z0-9._-]{0,199}")
BOUNDARY = re.compile(rb"\r\n\r\n|\n\n|\r\r")
# The server of the proxy sets these headers itself.
DROPPED_RESPONSE_HEADERS = {"connection", "content-length", "date", "keep-alive", "server", "transfer-encoding"}
MODES = ("plain", "hash", "raw")


class Recorder:
    """Writes the files of one record directory."""

    def __init__(self, directory) -> None:
        # Raises FileExistsError: a new run must not change the record of an old run.
        directory.mkdir(parents=True)
        self.dir = directory
        self.start = time.monotonic()
        self.start_epoch_ms = int(time.time() * 1000)
        self.client_closed_ms = None
        self.upstream_closed_ms = None
        self.failed = False
        self.sse = False
        self.buffer = b""
        self.chunk_ms = None  # arrival time of the last chunk
        (directory / "stream.sse").write_bytes(b"")
        (directory / "frames.ndjson").write_bytes(b"")

    def now_ms(self) -> float:
        return round((time.monotonic() - self.start) * 1000, 3)

    def client_gone(self) -> None:
        self.client_closed_ms = self.now_ms()

    def chunk(self, data: bytes) -> None:
        self.chunk_ms = self.now_ms()
        with (self.dir / "stream.sse").open("ab") as stream:
            stream.write(data)
        if not self.sse:
            return
        self.buffer += data
        while match := BOUNDARY.search(self.buffer):
            frame = self.buffer[: match.start()]
            self.buffer = self.buffer[match.end() :]
            self.frame(frame)

    def frame(self, frame: bytes, partial: bool = False) -> None:
        text = frame.decode("utf-8", "replace")
        lines = [line for line in text.splitlines() if line]
        if not lines:
            return
        kind = "comment" if all(line.startswith(":") for line in lines) else "event"
        line = {"t_ms": self.chunk_ms, "kind": kind, "text": text}
        if partial:
            line["partial"] = True
        common.append_ndjson(self.dir / "frames.ndjson", line)

    def close(self, completed: bool) -> None:
        if self.buffer:
            self.frame(self.buffer, partial=True)  # no blank line after it
            self.buffer = b""
        if self.client_closed_ms is not None:
            ended_by = "client"
        elif self.failed or not completed:
            ended_by = "error"
        else:
            ended_by = "agent"
        common.write_json(
            self.dir / "close.json",
            {
                "start_epoch_ms": self.start_epoch_ms,
                "client_closed_ms": self.client_closed_ms,
                "upstream_closed_ms": self.upstream_closed_ms,
                "ended_by": ended_by,
            },
        )


def slug(text: str, limit: int) -> str:
    return re.sub(r"[^A-Za-z0-9]+", "-", text).strip("-")[:limit]


def probe_recorder(agent: str, path: str, query: str) -> Recorder:
    """A new directory for each probe: probe-<path>[-q-<query>][-<counter>]."""
    name = f"probe-{slug(path, 100) or 'root'}"
    if query:
        name += f"-q-{slug(query, 60)}"
    count = 1
    while True:
        try:
            return Recorder(common.record_dir(agent, name if count == 1 else f"{name}-{count}"))
        except FileExistsError:
            count += 1


def forward(recorder: Recorder, method: str, url: str, headers: dict, content: bytes | None, on_request=None, added=()):
    """The response that sends one request to the agent and passes the answer on.

    `added` holds headers that the proxy adds to its response.
    """

    async def work(send) -> None:
        started = False
        # trust_env=False: the proxy must not use HTTP_PROXY, which points to the deny listener.
        async with httpx.AsyncClient(timeout=None, trust_env=False) as client:
            client.headers.clear()  # forward only the headers of the allow list
            upstream = None
            try:
                request = client.build_request(method, url, headers=headers, content=content)
                if on_request:
                    on_request(request)
                upstream = await client.send(request, stream=True)
                recorder.sse = "text/event-stream" in upstream.headers.get("content-type", "")
                common.write_json(
                    recorder.dir / "response-head.json",
                    {"status": upstream.status_code, "headers": dict(upstream.headers), "t_ms": recorder.now_ms()},
                )
                passed = [
                    (name.lower(), value)
                    for name, value in upstream.headers.raw
                    if name.lower().decode("latin-1") not in DROPPED_RESPONSE_HEADERS
                ]
                passed += list(added)
                await send({"type": "http.response.start", "status": upstream.status_code, "headers": passed})
                started = True
                async for data in upstream.aiter_raw():
                    recorder.chunk(data)
                    await send({"type": "http.response.body", "body": data, "more_body": True})
            except httpx.HTTPError as error:
                recorder.failed = True
                reason = f"{type(error).__name__}: {error}"
                common.write_json(recorder.dir / "error.json", {"t_ms": recorder.now_ms(), "error": reason})
                if not started:
                    await send({"type": "http.response.start", "status": 502, "headers": list(added)})
            finally:
                if upstream is not None:
                    await upstream.aclose()
                recorder.upstream_closed_ms = recorder.now_ms()  # T0 if the client closed
            # The agent dropped a stream that had started. Do not send the last chunk:
            # the server then closes the connection, and the client sees a broken answer.
            if recorder.failed and started:
                return
            await send({"type": "http.response.body", "body": b"", "more_body": False})

    return common.DisconnectAwareResponse(work, recorder.close, recorder.client_gone)


def rewrite_thread_id(raw: bytes, caller: str, agent: str) -> bytes:
    """Replaces the top-level threadId. All other input stays as it is."""
    try:
        body = json.loads(raw)
    except ValueError:
        return raw
    if not isinstance(body, dict) or not isinstance(body.get("threadId"), str):
        return raw
    body["threadId"] = common.hash_thread_id(common.HASH_KEY, caller, agent, body["threadId"])
    return json.dumps(body, separators=(",", ":")).encode()


def describe(headers: dict, raw: bytes) -> dict:
    text = raw.decode("utf-8", "replace")
    try:
        body = json.loads(raw)
    except ValueError:
        body = text
    return {"headers": headers, "body": body, "body_text": text}


async def run(request: Request):
    spec = common.AGENTS.get(request.path_params["agent"])
    mode = request.query_params.get("mode", "plain")
    label = request.query_params.get("label", "")
    if spec is None:
        return PlainTextResponse("unknown agent", status_code=404)
    if mode not in MODES or not SAFE_LABEL.fullmatch(label):
        return PlainTextResponse("bad mode or label", status_code=400)
    raw = await request.body()
    try:
        recorder = Recorder(common.record_dir(spec.name, label))
    except FileExistsError:
        refused = {common.REFUSAL_HEADER: "record-exists"}
        return PlainTextResponse("the record directory exists", status_code=409, headers=refused)
    common.write_json(recorder.dir / "request.json", describe(dict(request.headers), raw))

    body = raw
    if mode == "hash":
        body = rewrite_thread_id(raw, request.headers.get(common.CALLER_HEADER, ""), spec.name)
    # The delegation check: the client has the role of the gateway and sends the token.
    passed = ("content-type", "accept", common.DELEGATION_HEADER)
    headers = {name: request.headers[name] for name in passed if name in request.headers}
    if common.SESSION_HEADER_IN in request.headers:
        headers[common.SESSION_HEADER_OUT] = request.headers[common.SESSION_HEADER_IN]

    def record_upstream(sent: httpx.Request) -> None:
        common.write_json(recorder.dir / "upstream-request.json", describe(dict(sent.headers), body))

    url = f"http://{common.HOST}:{spec.port}{spec.path}"
    return forward(recorder, "POST", url, headers, body, record_upstream)


async def probe(request: Request):
    spec = common.AGENTS.get(request.path_params["agent"])
    if spec is None:
        return PlainTextResponse("unknown agent", status_code=404)
    path = request.path_params["path"]
    recorder = probe_recorder(spec.name, path, request.url.query)
    url = f"http://{common.HOST}:{spec.port}/{path}"
    if request.url.query:
        url += f"?{request.url.query}"
    headers = {name: request.headers[name] for name in ("accept",) if name in request.headers}

    def record_upstream(sent: httpx.Request) -> None:
        common.write_json(
            recorder.dir / "upstream-request.json",
            {"method": "GET", "url": str(sent.url), "headers": dict(sent.headers)},
        )

    added = [(b"x-spike-record", recorder.dir.name.encode())]
    return forward(recorder, "GET", url, headers, None, record_upstream, added)


app = Starlette(
    routes=[
        Route("/run/{agent}", run, methods=["POST"]),
        Route("/probe/{agent}/{path:path}", probe, methods=["GET"]),
    ]
)


if __name__ == "__main__":
    uvicorn.run(app, host=common.HOST, port=common.PROXY_PORT, log_level="warning", timeout_graceful_shutdown=2)
