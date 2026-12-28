# SPDX-License-Identifier: Apache-2.0
"""The gateway of the test: the AG-UI proxy and the agent tool server in one process.

One process gives one clock for the two sides. `POST /run/<agent>` proxies a run. `POST /mcp`
is the tool server. It records each tool call event and each call in one file for each set.

Query of `/run/<agent>`:

    set       the name of the record file
    run       the name of the run (for the count, and for the control client)
    mode      "observe": each call gets its answer after ANSWER_S. The count applies the rules later.
              "enforce": a call waits for its event for `wait` seconds. Then the gateway refuses it.
    rule      the rule of the enforce mode
    delay     seconds that each part of the stream arrives late at the gateway
    blind     1: the matcher gets no event (control)
    carry     1: the open event calls of the last run of the thread are also valid
"""

from __future__ import annotations

import asyncio
import json
import re
import secrets
import time

import table  # isort: skip  (it sets the import path, so it is first)

import common
import httpx
import match
import uvicorn
from starlette.applications import Starlette
from starlette.requests import Request
from starlette.responses import JSONResponse, PlainTextResponse, Response, StreamingResponse
from starlette.routing import Route

ANSWER_S = 0.3
KEPT = {
    "TOOL_CALL_START",
    "TOOL_CALL_ARGS",
    "TOOL_CALL_END",
    "TOOL_CALL_RESULT",
    "RUN_STARTED",
    "RUN_FINISHED",
    "RUN_ERROR",
}
FIELDS = ("type", "toolCallId", "toolCallName", "delta", "outcome", "message")
STARTED = time.monotonic()
EPOCH_AT_START_MS = time.time() * 1000


def now() -> float:
    """Milliseconds from the start of this process."""
    return round((time.monotonic() - STARTED) * 1000, 3)


class Run:
    def __init__(self, name: str, agent: str, thread: str, query):
        self.name, self.agent, self.thread = name, agent, thread
        self.set = query.get("set", "default")
        self.mode, self.rule = query.get("mode", "observe"), query.get("rule", "fields")
        self.wait_ms = float(query.get("wait", 2)) * 1000
        self.delay_s, self.blind = float(query.get("delay", 0)), query.get("blind") == "1"
        self.stream, self.open, self.changed = match.Stream(), True, asyncio.Event()
        self.carried: list[match.EventCall] = []
        previous = LAST_OF_THREAD.get(thread)
        if query.get("carry") == "1" and previous:
            self.carried = [c for c in previous.events() if not c.used]

    def events(self) -> list[match.EventCall]:
        return self.carried + self.stream.calls

    def wake(self) -> None:
        self.changed.set()
        self.changed = asyncio.Event()

    def record(self, line: dict) -> None:
        common.append_ndjson(table.RECORDS / f"{self.set}.ndjson", line)


RUNS: dict[str, Run] = {}  # by token
LAST_OF_THREAD: dict[str, Run] = {}


def snapshot_call_ids(value) -> list[str]:
    """The ids of the tool calls inside a state or messages snapshot."""
    found = []
    if isinstance(value, dict):
        for key, item in value.items():
            if key in ("toolCalls", "tool_calls") and isinstance(item, list):
                found += [c["id"] for c in item if isinstance(c, dict) and c.get("id")]
            else:
                found += snapshot_call_ids(item)
    elif isinstance(value, list):
        for item in value:
            found += snapshot_call_ids(item)
    return found


def take_frame(run: Run, frame: bytes) -> None:
    data = b"\n".join(line[5:].strip() for line in frame.splitlines() if line.startswith(b"data:"))
    try:
        event = json.loads(data)
    except ValueError:
        return
    at, kind = now(), event.get("type")
    if kind in ("STATE_SNAPSHOT", "MESSAGES_SNAPSHOT"):
        if ids := snapshot_call_ids(event):
            run.record({"k": "snapshot", "run": run.name, "t": at, "type": kind, "ids": ids})
        return
    if kind not in KEPT:
        return
    run.record({"k": "event", "run": run.name, "t": at, **{f: event[f] for f in FIELDS if event.get(f) is not None}})
    if not run.blind and run.stream.feed(event, at):
        run.wake()


async def agui(request: Request):
    agent = table.AGENTS.get(request.path_params["agent"])
    if agent is None:
        return PlainTextResponse("unknown agent", status_code=404)
    raw = await request.body()
    body = json.loads(raw)
    run = Run(request.query_params["run"], agent.name, body["threadId"], request.query_params)
    token = "pgd1." + secrets.token_urlsafe(32)
    RUNS[token] = LAST_OF_THREAD[run.thread] = run
    run.record(
        {
            "k": "run",
            "run": run.name,
            "t": now(),
            "agent": agent.name,
            "mode": run.mode,
            "rule": run.rule,
            "wait_ms": run.wait_ms,
            "delay_s": run.delay_s,
            "blind": run.blind,
            "carried": len(run.carried),
            "scenario": request.query_params.get("scenario"),
            "test": request.query_params.get("test"),
            "carry_from": request.query_params.get("carry_from"),
        }
    )
    headers = {
        "content-type": "application/json",
        "accept": "text/event-stream",
        common.DELEGATION_HEADER: token,
        table.TRUTH_HEADER: run.name,
    }

    async def answer():
        queue: asyncio.Queue = asyncio.Queue()

        async def read() -> None:
            try:
                async with httpx.AsyncClient(timeout=None, trust_env=False) as http:
                    url = f"http://{common.HOST}:{agent.port}{agent.path}"
                    async with http.stream("POST", url, headers=headers, content=raw) as upstream:
                        async for data in upstream.aiter_raw():
                            queue.put_nowait((time.monotonic(), data))
            except httpx.HTTPError as error:
                run.record({"k": "proxy-error", "run": run.name, "t": now(), "error": type(error).__name__})
            queue.put_nowait((time.monotonic(), None))

        reader, buffer = asyncio.create_task(read()), b""
        try:
            while True:
                arrived, data = await queue.get()
                if run.delay_s:
                    await asyncio.sleep(max(0, arrived + run.delay_s - time.monotonic()))
                if data is None:
                    return
                buffer = (buffer + data).replace(b"\r\n", b"\n")
                while b"\n\n" in buffer:
                    frame, buffer = buffer.split(b"\n\n", 1)
                    take_frame(run, frame)
                yield data
        finally:
            reader.cancel()
            run.open = False
            run.record({"k": "closed", "run": run.name, "t": now()})

    return StreamingResponse(answer(), media_type="text/event-stream")


SCHEMA = {
    "type": "object",
    "properties": {
        "task": {"type": "string"},
        "thread": {"anyOf": [{"type": "string"}, {"type": "null"}], "default": None},
    },
    "required": ["task"],
}
TOOLS = [{"name": n, "description": f"Ask {n} to do a task.", "inputSchema": SCHEMA} for n in ("agent_b", "agent_c")]
FAILED_ONCE: set[str] = set()


async def decide(run: Run, call: dict, arrived: float) -> match.EventCall | None:
    """Waits until an event call permits this call, or until the wait time ends."""
    limit = arrived + run.wait_ms
    while True:
        changed = run.changed
        if found := match.find(run.rule, run.events(), call, min(now(), limit)):
            found[0].used = True
            return found[0]
        left = (limit - now()) / 1000
        if left <= 0:
            return None
        try:
            await asyncio.wait_for(changed.wait(), left)
        except TimeoutError:
            pass


async def mcp(request: Request):
    if request.method != "POST":
        return Response(status_code=405)
    message = await request.json()
    arrived = now()
    method, rpc_id, params = message.get("method"), message.get("id"), message.get("params") or {}
    if rpc_id is None:
        return Response(status_code=202)

    def answer(result: dict) -> JSONResponse:
        return JSONResponse({"jsonrpc": "2.0", "id": rpc_id, "result": result})

    def fail(code: int, text: str) -> JSONResponse:
        return JSONResponse({"jsonrpc": "2.0", "id": rpc_id, "error": {"code": code, "message": text}})

    if method == "initialize":
        return answer(
            {
                "protocolVersion": params.get("protocolVersion"),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "sma-1085-gateway", "version": "0"},
            }
        )
    if method == "ping":
        return answer({})
    if method == "tools/list":
        return answer({"tools": TOOLS})
    if method != "tools/call":
        return fail(-32601, "Method not found")

    meta = params.get("_meta") or {}
    token = request.headers.get(common.DELEGATION_HEADER) or meta.get(common.DELEGATION_META)
    run = RUNS.get(token)
    args = params.get("arguments") or {}
    call = {
        "tool": params.get("name"),
        "args": args,
        "call_id": request.headers.get("x-spike-call-id") or meta.get(table.CALL_ID_META),
    }
    started = request.headers.get("x-spike-started") or meta.get(table.STARTED_META)
    line = {
        "k": "call",
        "n": secrets.token_hex(4),
        "t": arrived,
        "token_run": run.name if run else None,
        "token_run_open": bool(run and run.open),
        "true_run": request.headers.get(table.TRUTH_HEADER) or meta.get(table.TRUTH_META),
        # The start of the tool in agent A, on the clock of this process.
        "tool_started": round(float(started) - EPOCH_AT_START_MS, 3) if started else None,
        **call,
    }
    record = run.record if run else lambda x: common.append_ndjson(table.RECORDS / "no-token.ndjson", x)

    def close(outcome: str, **extra) -> None:
        record({**line, "answered": now(), "outcome": outcome, **extra})

    if run is None:
        await asyncio.sleep(ANSWER_S)
        close("no-token")  # answered, so that the test can see the events of the run
        return answer({"content": [{"type": "text", "text": "ok"}], "isError": False})
    if not run.open:
        close("run-closed")
        return answer({"content": [{"type": "text", "text": "The run of this token ended."}], "isError": True})
    task = str(args.get("task"))
    if run.mode == "enforce":
        found = await decide(run, call, arrived)
        if found is None:
            close("refused")
            return answer({"content": [{"type": "text", "text": "No such tool call in the stream."}], "isError": True})
        matched = {"matched_id": found.id}
    else:
        await asyncio.sleep(ANSWER_S)
        matched = {}
    if task.startswith("retry:") and task not in FAILED_ONCE:
        FAILED_ONCE.add(task)
        close("failed", **matched)
        return fail(-32000, "Planned error of the scenario retry.")
    close("answered", **matched)
    return answer({"content": [{"type": "text", "text": "B result"}], "isError": False})


async def tokens(request: Request):
    """For the control client and the hostile agent: the token of an open run."""
    name = re.sub(r"[^\w-]", "", request.query_params.get("run", ""))
    return JSONResponse([t for t, r in RUNS.items() if r.open and r.name == name])


app = Starlette(
    routes=[
        Route("/run/{agent}", agui, methods=["POST"]),
        Route("/mcp", mcp, methods=["GET", "POST", "DELETE"]),
        Route("/tokens", tokens),
    ]
)

if __name__ == "__main__":
    uvicorn.run(app, host=common.HOST, port=table.GATEWAY_PORT, log_level="warning", timeout_graceful_shutdown=2)
