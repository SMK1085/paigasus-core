# SPDX-License-Identifier: Apache-2.0
"""Stub MCP server with the role of the gateway. It is throwaway code of the SMA-1065 spike.

It speaks JSON-RPC on `POST /mcp` (streamable HTTP, no session). It records each HTTP
request with all headers and the body, and one more line when the answer ends.

The argument `task` of the tool `agent_b` selects the answer:

    delay ...            answer after 50 to 250 ms
    pending              a normal result that says "pending, approval id X"
    hold:<s>:json        hold the call for <s> seconds, then a JSON answer
    hold:<s>:sse         the same with an SSE answer and no byte during the hold
    hold:<s>:progress    the same with a progress notification (or a comment) each 10 s
"""

from __future__ import annotations

import asyncio
import json
import random
import secrets
import sys
import time
import uuid
from pathlib import Path

import uvicorn
from starlette.applications import Starlette
from starlette.requests import Request
from starlette.responses import JSONResponse, Response
from starlette.routing import Route

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "harness"))

import common  # noqa: E402

RECORDS = common.SPIKE_HOME / "stub-mcp.ndjson"
TOOL = {
    "name": "agent_b",
    "description": "Ask agent B to do a task.",
    "inputSchema": {
        "type": "object",
        "properties": {"task": {"type": "string"}, "run": {"type": "string"}},
        "required": ["task"],
    },
}
KEEP_ALIVE_S = 10


def now_ms() -> int:
    return int(time.time() * 1000)


def text_result(text: str, structured: dict | None = None) -> dict:
    result = {"content": [{"type": "text", "text": text}], "isError": False}
    if structured is not None:
        result["structuredContent"] = structured
    return result


async def handle(request: Request):
    record_id = uuid.uuid4().hex
    raw = await request.body()
    try:
        body = json.loads(raw) if raw else None
    except ValueError:
        body = raw.decode("utf-8", "replace")
    message = body if isinstance(body, dict) else {}
    params = message.get("params") if isinstance(message.get("params"), dict) else {}
    meta = params.get("_meta") if isinstance(params.get("_meta"), dict) else {}
    arguments = params.get("arguments") if isinstance(params.get("arguments"), dict) else {}
    line = {
        "id": record_id,
        "phase": "start",
        "t_epoch_ms": now_ms(),
        "http_method": request.method,
        "headers": dict(request.headers),
        "body": body,
        "rpc_method": message.get("method"),
        "rpc_id": message.get("id"),
        "meta": meta,
        "tool": params.get("name"),
        "run": arguments.get("run"),
        "task": arguments.get("task"),
        "token_header": request.headers.get(common.DELEGATION_HEADER),
        "token_meta": meta.get(common.DELEGATION_META),
    }
    common.append_ndjson(RECORDS, line)
    started = time.monotonic()

    def end(outcome: str, **extra) -> None:
        common.append_ndjson(
            RECORDS,
            {"id": record_id, "phase": "end", "t_end_epoch_ms": now_ms(),
             "held_s": round(time.monotonic() - started, 3), "outcome": outcome, **extra},
        )

    if request.method != "POST":
        end("405")
        return Response(status_code=405)
    method, rpc_id = message.get("method"), message.get("id")
    if rpc_id is None:  # a notification or a response
        end("202")
        return Response(status_code=202)

    def answer(result: dict) -> dict:
        return {"jsonrpc": "2.0", "id": rpc_id, "result": result}

    if method == "initialize":
        end("answered")
        return JSONResponse(answer({
            "protocolVersion": params.get("protocolVersion") or "2025-06-18",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "stub-gateway", "version": "0"},
        }))
    if method == "ping":
        end("answered")
        return JSONResponse(answer({}))
    if method == "tools/list":
        end("answered")
        return JSONResponse(answer({"tools": [TOOL]}))
    if method != "tools/call":
        end("method-not-found")
        error = {"code": -32601, "message": f"Method not found: {method}"}
        return JSONResponse({"jsonrpc": "2.0", "id": rpc_id, "error": error})

    task = str(arguments.get("task") or "")
    if task == "pending":
        approval = f"apr-{secrets.token_hex(6)}"
        end("answered", approval_id=approval)
        return JSONResponse(answer(text_result(
            f"Agent B waits for an approval of the user. Approval id {approval}. "
            "Call this tool again when the user decided.",
            {"state": "pending", "approval_id": approval},
        )))
    if not task.startswith("hold:"):
        await asyncio.sleep(random.uniform(0.05, 0.25))
        end("answered")
        return JSONResponse(answer(text_result(f"B result for {task}")))

    _, seconds, mode = task.split(":")
    hold_s = float(seconds)
    done = answer(text_result(f"B done after {seconds} s"))
    progress_token = meta.get("progressToken")

    async def wait(send=None) -> bool:
        """Holds the call. Returns False if the client closed the connection."""
        sent = 0
        while (passed := time.monotonic() - started) < hold_s:
            if await request.is_disconnected():
                end("client-gone", keep_alives=sent)
                return False
            if send and passed >= (sent + 1) * KEEP_ALIVE_S:
                sent += 1
                if progress_token is not None:
                    note = {"jsonrpc": "2.0", "method": "notifications/progress",
                            "params": {"progressToken": progress_token, "progress": sent}}
                    data = f"event: message\ndata: {json.dumps(note)}\n\n".encode()
                else:
                    data = b": keep-alive\n\n"
                await send({"type": "http.response.body", "body": data, "more_body": True})
            await asyncio.sleep(0.2)
        end("answered", keep_alives=sent, progress_token=progress_token is not None)
        return True

    if mode == "json":
        if not await wait():
            return Response(status_code=499)
        return JSONResponse(done)

    async def stream(scope, receive, send) -> None:
        headers = [(b"content-type", b"text/event-stream"), (b"cache-control", b"no-cache")]
        await send({"type": "http.response.start", "status": 200, "headers": headers})
        if await wait(send if mode == "progress" else None):
            data = f"event: message\ndata: {json.dumps(done)}\n\n".encode()
            await send({"type": "http.response.body", "body": data, "more_body": True})
        await send({"type": "http.response.body", "body": b"", "more_body": False})

    return stream


app = Starlette(routes=[Route("/mcp", handle, methods=["GET", "POST", "DELETE"])])

if __name__ == "__main__":
    uvicorn.run(app, host=common.HOST, port=common.STUB_MCP_PORT, log_level="warning", timeout_graceful_shutdown=2)
