# SPDX-License-Identifier: Apache-2.0
"""Helpers of the delegation checks."""

from __future__ import annotations

import asyncio
import json
import secrets
import time
from pathlib import Path

import httpx

import client
import common

STUB_RECORDS = common.SPIKE_HOME / "stub-mcp.ndjson"


TOKENS = common.SPIKE_HOME / "tokens.ndjson"


def new_delegation(agent: str = "", purpose: str = "") -> str:
    """A token in the form of the design. It has no content: the stub only records it."""
    token = "pgd1." + secrets.token_urlsafe(45)
    common.append_ndjson(TOKENS, {"token": token, "agent": agent, "purpose": purpose})
    return token


def tool_results_seen_by_model(run: str) -> list:
    """The tool result blocks in the model requests of a run, in the order of the requests."""
    seen = []
    for request in client.model_requests(run):
        for message in request["body"].get("messages") or []:
            content = message.get("content")
            for block in content if isinstance(content, list) else []:
                if block.get("type") == "tool_result" and block not in seen:
                    seen.append(block)
    return seen


def body(thread: str, run: str, scenario: str, **extra) -> dict:
    return {
        "threadId": thread, "runId": client.new_token("run"), "state": {}, "tools": [],
        "context": [], "forwardedProps": {},
        "messages": [client.user_message("Do the task.", run, scenario)], **extra,
    }


def run_agent(agent: str, payload: dict, token: str | None, label: str,
              close_after_s: float | None = None, timeout_s: float = 60) -> dict:
    """One run through the proxy, with the delegation header. Returns events and timing."""
    headers = {"content-type": "application/json", "accept": "text/event-stream", common.CALLER_HEADER: "A"}
    if token is not None:
        headers[common.DELEGATION_HEADER] = token
    events, started, state = [], time.monotonic(), {"status": None, "error": None}

    async def read() -> None:
        try:
            async with httpx.AsyncClient(timeout=None, trust_env=False) as http:
                async with http.stream("POST", f"{common.PROXY_URL}/run/{agent}",
                                       params={"mode": "plain", "label": client.safe_label(label)},
                                       headers=headers, content=json.dumps(payload).encode()) as response:
                    state["status"] = response.status_code
                    async for line in response.aiter_lines():
                        if line.startswith("data:"):
                            try:
                                events.append(json.loads(line[5:]))
                            except ValueError:
                                pass
        except httpx.HTTPError as failure:
            state["error"] = f"{type(failure).__name__}: {failure}"

    async def main() -> bool:
        task = asyncio.create_task(read())
        done, _ = await asyncio.wait({task}, timeout=timeout_s if close_after_s is None else close_after_s)
        if done:
            return False
        task.cancel()  # this closes the connection to the proxy
        try:
            await task
        except asyncio.CancelledError:
            pass
        return True

    closed = asyncio.run(main())
    if closed and close_after_s is None:
        state["error"] = f"no end of the run in {timeout_s} s"
    return {"status": state["status"], "events": events, "error": state["error"], "closed_by_client": closed,
            "seconds": round(time.monotonic() - started, 2), "label": client.safe_label(label)}


def stub_calls(run: str | None = None) -> list[dict]:
    """The `tools/call` requests at the stub, each merged with its end line."""
    merged: dict[str, dict] = {}
    for line in common.read_ndjson(STUB_RECORDS):
        merged.setdefault(line["id"], {}).update(line)
    calls = [c for c in merged.values() if c.get("rpc_method") == "tools/call"]
    return [c for c in calls if run is None or c.get("run") == run]


def sent_token(call: dict) -> str | None:
    return call.get("token_header") or call.get("token_meta")


def event_types(result: dict) -> list[str]:
    return [e.get("type") for e in result["events"]]


def verdict(check: str, agent: str, result: str, reason: str, details: dict) -> None:
    client.write_verdict(check, agent, result, reason, [], details)
    print(f"{check} {agent}: {result} - {reason}", flush=True)
