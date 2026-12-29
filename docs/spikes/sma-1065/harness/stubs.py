# SPDX-License-Identifier: Apache-2.0
"""Two stub agents in one process.

stub-close sends RUN_STARTED, waits 3 s and closes with no final event.
stub-comment sends RUN_STARTED, one comment each second for 5 s, then RUN_FINISHED.
"""

from __future__ import annotations

import asyncio
import json
import socket

import uvicorn
from starlette.applications import Starlette
from starlette.requests import Request
from starlette.routing import Route

import common

CLOSE_AFTER_S = 3
COMMENTS = 5


def event(data: dict) -> bytes:
    return f"data: {json.dumps(data)}\n\n".encode()


async def handle(request: Request):
    name = next(n for n in ("stub-close", "stub-comment") if common.AGENTS[n].port == request.scope["server"][1])
    try:
        body = json.loads(await request.body())
    except ValueError:
        body = {}
    if not isinstance(body, dict):
        body = {}
    ids = {"threadId": body.get("threadId", "thr-stub"), "runId": body.get("runId", "run-stub")}

    async def work(send) -> None:
        async def write(data: bytes) -> None:
            await send({"type": "http.response.body", "body": data, "more_body": True})

        headers = [(b"content-type", b"text/event-stream")]
        await send({"type": "http.response.start", "status": 200, "headers": headers})
        await write(event({"type": "RUN_STARTED", **ids}))
        if name == "stub-close":
            await asyncio.sleep(CLOSE_AFTER_S)
        else:
            for _ in range(COMMENTS):
                await asyncio.sleep(1)
                await write(b": keep-alive\n\n")
            await write(event({"type": "RUN_FINISHED", **ids}))
        await send({"type": "http.response.body", "body": b"", "more_body": False})

    return common.DisconnectAwareResponse(work, lambda completed: None)


app = Starlette(routes=[Route("/", handle, methods=["POST"])])


def main() -> None:
    sockets = []
    for name in ("stub-close", "stub-comment"):
        sock = socket.socket()
        sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        sock.bind((common.HOST, common.AGENTS[name].port))
        sockets.append(sock)
    config = uvicorn.Config(app, log_level="warning", timeout_graceful_shutdown=2)
    uvicorn.Server(config).run(sockets=sockets)


if __name__ == "__main__":
    main()
