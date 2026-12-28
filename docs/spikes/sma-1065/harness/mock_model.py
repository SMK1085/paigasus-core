# SPDX-License-Identifier: Apache-2.0
"""Mock model server: Anthropic Messages and OpenAI Chat Completions.

The server has no state. It selects the answer from the request.

Each request gives two lines with the same "id": one with "phase" "start" when the
request arrives, and one with "phase" "end" when the answer ends. If the mock stops
before the end of an answer, it writes no end line.

Scenarios (k = number of tool results after the newest marker):

    scenario          k = 0                                      k >= 1
    text-tool         text and lookup(q="spike")                 text "Done."
    reasoning         thinking block and text "Done."            the same
    steps             text and step(n), while k < 8              at k = 8 text "Done."
    long-step-sync    long_step_sync                             text "Done."
    long-step-async   long_step_async                            text "Done."
    silent            wait                                       text "Done."
    approval          guarded(target="original")                 text "Done."
    approval-fixed-id guarded(target="original"), with the      text "Done."
                      fixed tool call id FIXED_TOOL_ID
    approval-two      guarded(target="first") and                text "Done."
                      guarded(target="second") in one answer
    open-effect       open_effect(target="original")             text "Done."
    whoami            whoami                                     text "Done."
    model-error       HTTP 500                                   HTTP 500
    no marker         text "ok"                                  text "ok"

Each tool call also has the argument `run`.
"""

from __future__ import annotations

import asyncio
import json
import re
import secrets
import time
import uuid

import uvicorn
from starlette.applications import Starlette
from starlette.requests import Request
from starlette.responses import JSONResponse
from starlette.routing import Route

import common

MARKER = re.compile(r"\[run:([^\]\s]+)\]\[scenario:([a-z0-9-]+)\]")

SINGLE_TOOL = {
    "long-step-sync": "long_step_sync",
    "long-step-async": "long_step_async",
    "silent": "wait",
    "approval": "guarded",
    "open-effect": "open_effect",
    "whoami": "whoami",
}
# The tools that change something get a target. The agents write it in the effects line.
TOOL_ARGS = {"guarded": {"target": "original"}, "open_effect": {"target": "original"}}
# A model can repeat a tool call id. This id tests what an agent does then.
FIXED_TOOL_ID = "toolu_spikefixedid"
STEP_TURNS = 8
PIECE_GAP_S = 0.2
# The least time between two SSE events, so that an early close is visible.
EVENT_GAP_S = 0.02


def find_marker(fmt: str, body: dict) -> tuple[str | None, str | None, int]:
    """Returns run, scenario and the number of tool results after the newest marker."""
    run = scenario = None
    results = 0
    for message in body.get("messages") or []:
        role = message.get("role")
        content = message.get("content")
        if fmt == "openai" and role == "tool":
            results += 1
            continue
        if role != "user":
            continue
        blocks = [{"type": "text", "text": content}] if isinstance(content, str) else content or []
        for block in blocks:
            if block.get("type") == "tool_result":
                results += 1
            elif block.get("type") == "text":
                found = MARKER.findall(block.get("text") or "")
                if found:
                    run, scenario = found[-1]
                    results = 0
    return run, scenario, results


def plan_turn(run: str | None, scenario: str | None, k: int) -> list[tuple] | None:
    """The parts of one assistant turn. None means an unknown scenario."""

    def tool(name: str, **extra) -> tuple:
        return ("tool", name, {"run": run, **extra})

    def text(*pieces: str, gap: float = 0.0) -> tuple:
        return ("text", list(pieces), gap)

    done = [text("Do", "ne.")]
    if scenario is None:
        return [text("ok")]
    if scenario == "reasoning":
        return [("thinking", "The mock model thinks about the request."), *done]
    if scenario == "steps":
        if k >= STEP_TURNS:
            return done
        pieces = (f"Turn {k + 1}: ", "I ", "do ", "one ", "step. ")
        return [text(*pieces, gap=PIECE_GAP_S), tool("step", n=k + 1)]
    if scenario == "text-tool":
        return done if k else [text("Check", "ing."), tool("lookup", q="spike")]
    if scenario in SINGLE_TOOL:
        name = SINGLE_TOOL[scenario]
        return done if k else [tool(name, **TOOL_ARGS.get(name, {}))]
    if scenario == "approval-fixed-id":
        return done if k else [(*tool("guarded", target="original"), FIXED_TOOL_ID)]
    # Scenarios of the delegation check. `agent_b` is the MCP tool of the stub gateway.
    if scenario == "agentb-mix":
        if k == 0:
            return [tool("agent_b", task=f"delay {n}") for n in (1, 2, 3)]
        return [tool("agent_b", task=f"delay {k + 1}")] if k < 5 else done
    if scenario == "agentb-one":
        return done if k else [tool("agent_b", task="delay 1")]
    if scenario == "agentb-pending":
        return done if k else [tool("agent_b", task="pending")]
    if scenario and scenario.startswith("agentb-hold-"):
        seconds, mode = scenario.removeprefix("agentb-hold-").split("-")
        return done if k else [tool("agent_b", task=f"hold:{seconds}:{mode}")]
    if scenario == "client-tool":
        return done if k else [tool("agent_b_client", task="client")]
    if scenario == "approval-two":
        return done if k else [tool("guarded", target="first"), tool("guarded", target="second")]
    return None


def tool_call_id(part: tuple, prefix: str) -> str:
    """The fixed id of the part, or a new random id."""
    return part[3] if len(part) > 3 else f"{prefix}_{secrets.token_hex(12)}"


def split_json(args: dict) -> list[str]:
    raw = json.dumps(args)
    half = len(raw) // 2
    return [raw[:half], raw[half:]]


def anthropic_events(parts: list[tuple], model: str):
    """Yields (delay_s, event name, data)."""
    message = {
        "id": f"msg_{secrets.token_hex(12)}",
        "type": "message",
        "role": "assistant",
        "model": model,
        "content": [],
        "stop_reason": None,
        "stop_sequence": None,
        "usage": {"input_tokens": 10, "output_tokens": 1},
    }
    yield 0, "message_start", {"type": "message_start", "message": message}
    stop_reason = "end_turn"
    for index, part in enumerate(parts):
        if part[0] == "text":
            block = {"type": "text", "text": ""}
            deltas = [(part[2], {"type": "text_delta", "text": p}) for p in part[1]]
        elif part[0] == "thinking":
            block = {"type": "thinking", "thinking": "", "signature": ""}
            deltas = [
                (0, {"type": "thinking_delta", "thinking": part[1]}),
                (0, {"type": "signature_delta", "signature": "c3Bpa2Utc2lnbmF0dXJl"}),
            ]
        else:
            stop_reason = "tool_use"
            block = {"type": "tool_use", "id": tool_call_id(part, "toolu"), "name": part[1], "input": {}}
            deltas = [(0, {"type": "input_json_delta", "partial_json": p}) for p in split_json(part[2])]
        yield 0, "content_block_start", {"type": "content_block_start", "index": index, "content_block": block}
        for delay, delta in deltas:
            yield delay, "content_block_delta", {"type": "content_block_delta", "index": index, "delta": delta}
        yield 0, "content_block_stop", {"type": "content_block_stop", "index": index}
    yield 0, "message_delta", {
        "type": "message_delta",
        "delta": {"stop_reason": stop_reason, "stop_sequence": None},
        "usage": {"output_tokens": 20},
    }
    yield 0, "message_stop", {"type": "message_stop"}


def anthropic_message(parts: list[tuple], model: str) -> dict:
    content = []
    stop_reason = "end_turn"
    for part in parts:
        if part[0] == "text":
            content.append({"type": "text", "text": "".join(part[1])})
        elif part[0] == "thinking":
            content.append({"type": "thinking", "thinking": part[1], "signature": "c3Bpa2Utc2lnbmF0dXJl"})
        else:
            stop_reason = "tool_use"
            content.append(
                {"type": "tool_use", "id": tool_call_id(part, "toolu"), "name": part[1], "input": part[2]}
            )
    return {
        "id": f"msg_{secrets.token_hex(12)}",
        "type": "message",
        "role": "assistant",
        "model": model,
        "content": content,
        "stop_reason": stop_reason,
        "stop_sequence": None,
        "usage": {"input_tokens": 10, "output_tokens": 20},
    }


OPENAI_USAGE = {"prompt_tokens": 10, "completion_tokens": 20, "total_tokens": 30}


def openai_chunks(parts: list[tuple], model: str, include_usage: bool):
    """Yields (delay_s, chunk). A thinking part has no form in this API, so it is left out."""
    base = {
        "id": f"chatcmpl-{secrets.token_hex(12)}",
        "object": "chat.completion.chunk",
        "created": int(time.time()),
        "model": model,
    }

    def chunk(delta: dict, finish: str | None = None) -> dict:
        return {**base, "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]}

    yield 0, chunk({"role": "assistant", "content": ""})
    finish = "stop"
    tool_index = 0
    for part in parts:
        if part[0] == "text":
            for piece in part[1]:
                yield part[2], chunk({"content": piece})
        elif part[0] == "tool":
            finish = "tool_calls"
            first, second = split_json(part[2])
            call = {
                "index": tool_index,
                "id": tool_call_id(part, "call"),
                "type": "function",
                "function": {"name": part[1], "arguments": first},
            }
            yield 0, chunk({"tool_calls": [call]})
            yield 0, chunk({"tool_calls": [{"index": tool_index, "function": {"arguments": second}}]})
            tool_index += 1
    yield 0, chunk({}, finish)
    if include_usage:
        yield 0, {**base, "choices": [], "usage": OPENAI_USAGE}


def openai_completion(parts: list[tuple], model: str) -> dict:
    text = "".join("".join(p[1]) for p in parts if p[0] == "text")
    calls = [
        {
            "id": tool_call_id(p, "call"),
            "type": "function",
            "function": {"name": p[1], "arguments": json.dumps(p[2])},
        }
        for p in parts
        if p[0] == "tool"
    ]
    message = {"role": "assistant", "content": text or None}
    if calls:
        message["tool_calls"] = calls
    return {
        "id": f"chatcmpl-{secrets.token_hex(12)}",
        "object": "chat.completion",
        "created": int(time.time()),
        "model": model,
        "choices": [{"index": 0, "message": message, "finish_reason": "tool_calls" if calls else "stop"}],
        "usage": OPENAI_USAGE,
    }


def sse_frames(fmt: str, parts: list[tuple], body: dict):
    """Yields (delay_s, bytes)."""
    model = body.get("model") or "mock-model"
    if fmt == "anthropic":
        for delay, name, data in anthropic_events(parts, model):
            yield delay, f"event: {name}\ndata: {json.dumps(data)}\n\n".encode()
    else:
        include_usage = bool((body.get("stream_options") or {}).get("include_usage"))
        for delay, chunk in openai_chunks(parts, model, include_usage):
            yield delay, f"data: {json.dumps(chunk)}\n\n".encode()
        yield 0, b"data: [DONE]\n\n"


async def handle(request: Request):
    agent = request.path_params["agent"]
    path = request.url.path
    raw = await request.body()
    try:
        body = json.loads(raw)
    except ValueError:
        body = raw.decode("utf-8", "replace")

    if path.endswith("/v1/messages"):
        fmt = "anthropic"
    elif path.endswith("/chat/completions"):
        fmt = "openai"
    else:
        fmt = None

    run = scenario = None
    results = 0
    if fmt and isinstance(body, dict):
        run, scenario, results = find_marker(fmt, body)

    record_id = uuid.uuid4().hex
    common.append_ndjson(
        common.model_requests_path(),
        {
            "id": record_id,
            "phase": "start",
            "t_epoch_ms": int(time.time() * 1000),
            "agent": agent,
            "format": fmt,
            "path": path,
            "headers": dict(request.headers),
            "body": body,
            "run": run,
            "scenario": scenario,
            "tool_results": results,
        },
    )
    client_gone = False

    def note_client_gone() -> None:
        nonlocal client_gone
        client_gone = True

    def finish(completed: bool) -> None:
        # aborted: the agent closed the connection before the end of the answer.
        # `aborted` false on a short answer is weak evidence: the agent can close
        # after the mock sent all events, and the mock cannot see that.
        # No end line: the mock stopped the answer (shutdown or defect), not the agent.
        if completed or client_gone:
            end = {"id": record_id, "phase": "end", "t_end_epoch_ms": int(time.time() * 1000)}
            common.append_ndjson(common.model_requests_path(), {**end, "aborted": not completed})

    def fail(status: int, message: str) -> JSONResponse:
        finish(True)
        error = {"type": "api_error", "message": message}
        return JSONResponse({"type": "error", "error": error}, status_code=status)

    if fmt is None or not isinstance(body, dict):
        return fail(404, "The mock model does not serve this request.")
    if scenario == "model-error":
        return fail(500, "Planned error of the scenario model-error.")
    parts = plan_turn(run, scenario, results)
    if parts is None:
        return fail(400, f"Unknown scenario: {scenario}")

    if not body.get("stream"):
        finish(True)
        build = anthropic_message if fmt == "anthropic" else openai_completion
        return JSONResponse(build(parts, body.get("model") or "mock-model"))

    async def work(send) -> None:
        headers = [(b"content-type", b"text/event-stream"), (b"cache-control", b"no-cache")]
        await send({"type": "http.response.start", "status": 200, "headers": headers})
        for delay, data in sse_frames(fmt, parts, body):
            await asyncio.sleep(max(delay, EVENT_GAP_S))
            if await request.is_disconnected():
                note_client_gone()
                return
            await send({"type": "http.response.body", "body": data, "more_body": True})
        await send({"type": "http.response.body", "body": b"", "more_body": False})

    return common.DisconnectAwareResponse(work, finish, note_client_gone)


app = Starlette(routes=[Route("/{agent}/{rest:path}", handle, methods=["POST"])])


if __name__ == "__main__":
    uvicorn.run(app, host=common.HOST, port=common.MOCK_PORT, log_level="warning", timeout_graceful_shutdown=2)
