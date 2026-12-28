# SPDX-License-Identifier: Apache-2.0
"""Client of the recording proxy, and readers of the records.

`run_agent` uses its own event loop. Do not call it from a running event loop.
To make runs overlap, call it from threads.
"""

from __future__ import annotations

import asyncio
import json
import re
import secrets
import time
from collections.abc import Callable
from dataclasses import dataclass, field
from pathlib import Path

import httpx

import common

CLOSE_RECORD_WAIT_S = 10


@dataclass
class RunResult:
    status: int | None
    headers: dict
    frames: list[dict] = field(default_factory=list)
    record_dir: Path = Path()
    closed_by_client: bool = False
    ended_by: str | None = None  # from close.json: "agent", "client" or "error"
    error: str | None = None  # why the connection from the proxy to the agent failed
    transport_error: str | None = None  # the answer of the proxy broke off
    partial_tail: str | None = None  # the lines of a last event with no blank line after it


class RecordExistsError(RuntimeError):
    """The label was used before. Use a new label for each run."""


def new_token(prefix: str) -> str:
    """`<prefix>-<16 hex>`. With an empty prefix, only the 16 hex digits (a run token)."""
    token = secrets.token_hex(8)
    return f"{prefix}-{token}" if prefix else token


def user_message(text: str, run: str, scenario: str) -> dict:
    return {"id": new_token("msg"), "role": "user", "content": f"[run:{run}][scenario:{scenario}] {text}"}


def safe_label(label: str) -> str:
    safe = re.sub(r"[^A-Za-z0-9._-]", "-", label)[:200].lstrip(".-")
    return safe or "run"


def parse_frame(lines: list[str]) -> dict | None:
    data = "\n".join(line[5:].removeprefix(" ") for line in lines if line.startswith("data:"))
    if not data:
        return None
    try:
        event = json.loads(data)
    except ValueError:
        return None
    return event if isinstance(event, dict) else None


def run_agent(
    agent: str,
    body: dict,
    *,
    mode: str = "plain",
    caller: str = "A",
    label: str,
    close_when: Callable[[dict], bool] | None = None,
    close_after_s: float | None = None,
    session_header: str | None = None,
    timeout_s: float = 60,
) -> RunResult:
    """Sends one run through the proxy.

    `close_after_s` counts from the start of the request. If the run does not end in
    `timeout_s`, the call raises TimeoutError. The call returns after the proxy wrote
    `close.json`. A label that was used before raises RecordExistsError.
    """
    label = safe_label(label)
    result = RunResult(status=None, headers={}, record_dir=common.record_dir(agent, label))
    close_record = result.record_dir / "close.json"
    used = f"the record {result.record_dir} exists. Use a new label."
    if result.record_dir.exists():
        raise RecordExistsError(used)
    headers = {"content-type": "application/json", "accept": "text/event-stream", common.CALLER_HEADER: caller}
    if session_header is not None:
        headers[common.SESSION_HEADER_IN] = session_header

    async def read() -> None:
        async with httpx.AsyncClient(timeout=None, trust_env=False) as client:
            async with client.stream(
                "POST",
                f"{common.PROXY_URL}/run/{agent}",
                params={"mode": mode, "label": label},
                headers=headers,
                content=json.dumps(body).encode(),
            ) as response:
                result.status = response.status_code
                result.headers = dict(response.headers)
                if response.headers.get(common.REFUSAL_HEADER) == "record-exists":
                    raise RecordExistsError(used)
                lines: list[str] = []
                try:
                    async for line in response.aiter_lines():
                        if line:
                            lines.append(line)
                            continue
                        event, lines = parse_frame(lines), []
                        if event is None:
                            continue
                        result.frames.append(event)
                        if close_when and close_when(event):
                            result.closed_by_client = True
                            return
                except (httpx.RemoteProtocolError, httpx.ReadError) as error:
                    result.transport_error = f"{type(error).__name__}: {error}"
                # An SSE client discards an incomplete event, so it is not in `frames`.
                result.partial_tail = "\n".join(lines) or None

    async def main() -> None:
        task = asyncio.create_task(read())
        limit = timeout_s if close_after_s is None else min(close_after_s, timeout_s)
        done, _ = await asyncio.wait({task}, timeout=limit)
        if done:
            task.result()
            return
        task.cancel()
        try:
            await task
        except asyncio.CancelledError:
            pass
        if close_after_s is None or close_after_s > timeout_s:
            raise TimeoutError(f"run {agent}/{label} did not end in {timeout_s} s")
        result.closed_by_client = True

    asyncio.run(main())
    deadline = time.monotonic() + CLOSE_RECORD_WAIT_S
    # No status: the client closed before the response head, and the proxy still writes the file.
    # A status and no directory: the proxy refused the request and records nothing.
    while (result.status is None or result.record_dir.exists()) and not close_record.exists():
        if time.monotonic() > deadline:
            break
        time.sleep(0.02)
    if close_record.exists():
        result.ended_by = json.loads(close_record.read_text())["ended_by"]
    error_record = result.record_dir / "error.json"
    if error_record.exists():
        result.error = json.loads(error_record.read_text())["error"]
    return result


def _for_run(path: Path, run: str) -> list[dict]:
    return [line for line in common.read_ndjson(path) if line.get("run") == run]


def model_requests(run: str) -> list[dict]:
    """One dict for each request. `aborted` is None if the mock wrote no end line."""
    merged: dict[str, dict] = {}
    for number, line in enumerate(common.read_ndjson(common.model_requests_path())):
        merged.setdefault(line.get("id") or f"line-{number}", {"aborted": None}).update(line)
    return [record for record in merged.values() if record.get("run") == run]


def progress(agent: str, run: str) -> list[dict]:
    return _for_run(common.progress_path(agent), run)


def effects(agent: str, run: str) -> list[dict]:
    return _for_run(common.effects_path(agent), run)


def write_verdict(
    check: str,
    agent: str,
    result: str,
    reason: str,
    evidence: list,
    details: dict,
    source: str = "measured",
) -> None:
    common.write_json(
        common.verdict_path(check, agent),
        {
            "check": check,
            "agent": agent,
            "result": result,
            "source": source,
            "reason": reason,
            "evidence": evidence,
            "details": details,
        },
    )
