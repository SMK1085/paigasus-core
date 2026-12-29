# SPDX-License-Identifier: Apache-2.0
"""Check 1 of the SMA-1065 spike: the order of the events (spec section 7).

For each agent the script runs `text-tool` with a plain input, `text-tool` again on the
same thread, `text-tool` with a loaded input, `reasoning`, and `whoami`. It reads the
bytes that the proxy recorded, parses each frame with the `ag_ui.core` models, applies
the rules of `RULES`, and searches each frame for the thread id.

The control (hand-made streams) runs first. If it does not pass, each verdict is
"not conclusive".
"""

from __future__ import annotations

import json
import re
import sys
from concurrent.futures import ThreadPoolExecutor

from ag_ui.core import Event, EventType
from pydantic import BaseModel, TypeAdapter, ValidationError

import client
import common

CHECK = "check1_order"
SPEC = "https://docs.ag-ui.com/spec/1.0/"
READ_DATE = "2026-12-28"
PARALLEL = 3
AGENT_NAMES = [name for name, spec in common.AGENTS.items() if spec.process != "stub"]
KNOWN_TYPES = {member.value for member in EventType}
EVENT = TypeAdapter(Event)
BOUNDARY = re.compile(rb"\r\n\r\n|\n\n|\r\r")
TERMINAL = ("RUN_FINISHED", "RUN_ERROR")

# The events that open a message, with the kind of the message. A REASONING_START span is no message.
MESSAGE_OPENERS = {
    "TEXT_MESSAGE_START": "text",
    "REASONING_MESSAGE_START": "reasoning",
    "TOOL_CALL_RESULT": "tool",
}
TOOL_SCENARIO_RUNS = ("plain", "second-turn", "loaded", "whoami")

# (family, open type, content type or None, end type, identifier field)
FAMILIES = (
    ("text", "TEXT_MESSAGE_START", "TEXT_MESSAGE_CONTENT", "TEXT_MESSAGE_END", "messageId"),
    ("tool", "TOOL_CALL_START", "TOOL_CALL_ARGS", "TOOL_CALL_END", "toolCallId"),
    ("reasoning-message", "REASONING_MESSAGE_START", "REASONING_MESSAGE_CONTENT", "REASONING_MESSAGE_END", "messageId"),
    ("reasoning-span", "REASONING_START", None, "REASONING_END", "messageId"),
    ("step", "STEP_STARTED", None, "STEP_FINISHED", "stepName"),
)
FAMILY_PAGE = {
    "text": "basic/patterns/streaming (Open, content, close); events/text-messages",
    "tool": "basic/patterns/streaming (Open, content, close); events/tool-calls",
    "reasoning-message": "events/reasoning (Reasoning messages)",
    "reasoning-span": "events/reasoning (Spans)",
    "step": "events/lifecycle (Steps)",
}

SPIKE = "spike spec section 7"
# rule id -> (text of the rule, source)
RULES: dict[str, tuple[str, str]] = {
    "parse": ("Each event parses with the ag-ui-protocol 1.0.0 models (strict mode).", "basic/processing (The rule)"),
    "known-type": ("The event type is in the 1.0 list.", "basic/processing (What a producer must not do)"),
    "null-field": ("An optional field with no value is omitted, not sent as null.", "basic/index (Absent means absent)"),
    "sse-lf": ("The stream uses LF line ends.", "basic/transports/http-sse (Response)"),
    "sse-data": ("The data of each SSE event is exactly one JSON object.", "basic/transports/http-sse (Response)"),
    "first": ("The first event is RUN_STARTED or RUN_ERROR.", "events/lifecycle (The run)"),
    "terminal-present": ("The stream ends a run with RUN_FINISHED or RUN_ERROR.", "basic/transports/http-sse (Errors)"),
    "after-close": (
        "After a run closes, only RUN_STARTED, or RUN_ERROR after RUN_FINISHED, can follow.",
        "events/lifecycle (After a run closes)",
    ),
    "one-terminal": ("The stream has only one of RUN_FINISHED and RUN_ERROR.", f"{SPIKE} (stricter than 1.0)"),
    "nested-run": ("RUN_STARTED does not come while a run is active.", "events/lifecycle (Several runs on one stream)"),
    "boundary-ids": (
        "RUN_STARTED and RUN_FINISHED carry the threadId of the input, and the runId of the requested run.",
        "basic/run-input (Identity)",
    ),
    "result-after-end": (
        "TOOL_CALL_RESULT names a known toolCallId and comes after its end.",
        f"{SPIKE}; events/tool-calls (TOOL_CALL_RESULT) gives no MUST for it",
    ),
    "message-id-unique": (
        "A messageId is unique within its thread: two different messages do not have one id.",
        "basic/index (Identifiers); events/text-messages permits a reopening of the same message",
    ),
}
for _family, _open, _content, _end, _key in FAMILIES:
    page = FAMILY_PAGE[_family]
    RULES[f"{_family}-reopen"] = (f"{_open} does not open an identifier that is open.", page)
    RULES[f"{_family}-orphan"] = (f"{_content or _end} and {_end} name an open identifier.", page)
    RULES[f"{_family}-unclosed"] = (f"Each {_open} has {_end} before RUN_FINISHED.", page)

# Parsing


def split_frames(raw: bytes) -> list[str]:
    return [part.decode("utf-8", "replace") for part in BOUNDARY.split(raw) if part.strip()]


def frame_data(frame: str) -> str | None:
    lines = [line[5:].removeprefix(" ") for line in frame.splitlines() if line.startswith("data:")]
    return "\n".join(lines) if lines else None


def walk_model(obj, raw, path: str, undeclared: list, nulls: list) -> None:
    """Compares the wire object with the model object. Open objects are not entered."""
    if isinstance(obj, BaseModel) and isinstance(raw, dict):
        fields = {(info.alias or name): (name, info) for name, info in type(obj).model_fields.items()}
        for key, value in raw.items():
            where = f"{path}.{key}"
            if key not in fields:
                undeclared.append(where)
                continue
            name, info = fields[key]
            if value is None and not info.is_required() and info.default is None:
                nulls.append(where)
                continue
            walk_model(getattr(obj, name, None), value, where, undeclared, nulls)
    elif isinstance(obj, list) and isinstance(raw, list):
        for index, (item, raw_item) in enumerate(zip(obj, raw)):
            walk_model(item, raw_item, f"{path}[{index}]", undeclared, nulls)


def check_stream(raw: bytes, thread_id: str, run_id: str) -> dict:
    """Applies all rules that need one stream. Returns findings, events and field lists."""
    findings: list[dict] = []
    events: list[dict] = []
    undeclared: list[dict] = []
    notes: list[str] = []

    def add(rule: str, index: int | None, frame: str, why: str) -> None:
        findings.append({"rule": rule, "frame_index": index, "why": why, "frame": frame[:700]})

    if b"\r" in raw:
        add("sse-lf", None, repr(raw[:200]), "the stream holds a CR byte")
    if raw and not BOUNDARY.search(raw[-4:]):
        add("sse-data", None, repr(raw[-200:]), "the last SSE event has no blank line")

    open_items: dict[str, set] = {family: set() for family, *_ in FAMILIES}
    content_seen: set = set()
    ended_tools: set = set()
    messages: dict[str, tuple] = {}  # messageId -> (kind, role, name) of the first opening
    active = False
    closed_by: str | None = None
    terminals = 0
    for index, frame in enumerate(split_frames(raw)):
        data = frame_data(frame)
        if data is None:
            continue  # a comment or another SSE field: a consumer ignores it
        try:
            event = json.loads(data)
        except ValueError:
            event = None
        if not isinstance(event, dict):
            add("sse-data", index, frame, "the data is not one JSON object")
            continue
        kind = event.get("type")
        first = not events
        events.append(event)

        if kind not in KNOWN_TYPES:
            add("known-type", index, frame, f"event type {kind!r}")
        else:
            try:
                model = EVENT.validate_json(data, strict=True)
            except ValidationError as error:
                problems = [f"{'.'.join(map(str, e['loc']))}: {e['msg']}" for e in error.errors()[:5]]
                add("parse", index, frame, "; ".join(problems))
            else:
                extra: list[str] = []
                nulls: list[str] = []
                walk_model(model, event, "$", extra, nulls)
                undeclared += [{"type": kind, "path": p, "frame_index": index} for p in extra]
                for path in nulls:
                    add("null-field", index, frame, f"null at {path}")

        if first and kind not in ("RUN_STARTED", "RUN_ERROR"):
            add("first", index, frame, f"the first event is {kind}")
        if first and kind == "RUN_ERROR":
            notes.append("RUN_ERROR is the first event: 1.0 permits it, the spike rule does not")
        if closed_by and kind != "RUN_STARTED" and not (closed_by == "RUN_FINISHED" and kind == "RUN_ERROR"):
            add("after-close", index, frame, f"{kind} after {closed_by}")
        if kind == "RUN_STARTED":
            if active:
                add("nested-run", index, frame, "a run is active")
            active, closed_by = True, None
        if kind in ("RUN_STARTED", "RUN_FINISHED"):
            got = (event.get("threadId"), event.get("runId"))
            if got != (thread_id, run_id):
                add("boundary-ids", index, frame, f"got {got}, sent {(thread_id, run_id)}")
        if kind in TERMINAL:
            terminals += 1
            if terminals > 1:
                add("one-terminal", index, frame, f"terminal event number {terminals}")
            if kind == "RUN_FINISHED":
                for family, start, _content, end, key in FAMILIES:
                    for item in sorted(open_items[family]):
                        add(f"{family}-unclosed", index, frame, f"{key} {item!r} is open at RUN_FINISHED")
            active, closed_by = False, kind

        if kind in MESSAGE_OPENERS and event.get("messageId") is not None:
            item = str(event["messageId"])
            what = MESSAGE_OPENERS[kind]
            identity = (what, event.get("role") if what == "text" else None, event.get("name"))
            if identity[:2] == ("text", None):
                identity = (what, "assistant", identity[2])  # an absent role means assistant
            if item not in messages:
                messages[item] = identity
            elif what == "tool" or messages[item] != identity:
                add("message-id-unique", index, frame, f"messageId {item!r} is {messages[item]}, now {identity}")
            else:
                notes.append(f"messageId {item} is opened again for the same {what} message: 1.0 permits it")

        for family, start, content, end, key in FAMILIES:
            if kind not in (start, content, end):
                continue
            item = str(event.get(key))
            if kind == start:
                if item in open_items[family]:
                    add(f"{family}-reopen", index, frame, f"{key} {item!r} is open")
                open_items[family].add(item)
            elif item not in open_items[family]:
                add(f"{family}-orphan", index, frame, f"{key} {item!r} is not open")
            elif kind == content:
                content_seen.add((family, item))
            else:
                open_items[family].discard(item)
                if family == "tool":
                    ended_tools.add(item)
                if family == "text" and (family, item) not in content_seen:
                    notes.append(f"message {item} has no content: 1.0 permits it, the spike rule does not")
        if kind == "TOOL_CALL_RESULT" and str(event.get("toolCallId")) not in ended_tools:
            add("result-after-end", index, frame, f"toolCallId {event.get('toolCallId')!r} did not end before")
        if kind and kind.endswith("_CHUNK"):
            notes.append(f"{kind}: this checker does not expand chunks, so the order rules are not conclusive")

    if events and not terminals:
        add("terminal-present", None, json.dumps(events[-1]), "the stream ends with no terminal event")
    return {"findings": findings, "events": events, "undeclared": undeclared, "notes": notes}


def new_message_ids(events: list[dict]) -> set:
    """The messageIds that a stream mints. A snapshot can restate old ids, so it does not count."""
    minting = ("TEXT_MESSAGE_START", "TOOL_CALL_RESULT", "REASONING_MESSAGE_START")
    return {e["messageId"] for e in events if e.get("type") in minting and e.get("messageId") is not None}


def failures(run: dict) -> list[str]:
    """Why a run cannot support "no deviation". An empty list means that the run is complete."""
    events = run["events"]
    types = [e.get("type") for e in events]
    why = []
    if run["status"] != 200:
        why.append(f"status {run['status']}")
    if not events or types[-1] != "RUN_FINISHED":
        why.append(f"the last event is {types[-1] if types else None}")
    if "RUN_ERROR" in types:
        why.append("RUN_ERROR")
    if run["ended_by"] != "agent":
        why.append(f"ended by {run['ended_by']}")
    if run["error"]:
        why.append(f"error {run['error']}")
    if not run["model_requests"]:
        why.append("no model request")
    if run["name"] in TOOL_SCENARIO_RUNS:
        for needed in ("TOOL_CALL_START", "TOOL_CALL_RESULT", "TEXT_MESSAGE_CONTENT"):
            if needed not in types:
                why.append(f"no {needed}")
        if len(run["model_requests"]) < 2:
            why.append("fewer than 2 model requests")
    return why


def check_thread_ids(first: list[dict], second: list[dict]) -> list[dict]:
    reused = sorted(map(str, new_message_ids(first) & new_message_ids(second)))
    if not reused:
        return []
    why = f"two runs of one thread both use: {', '.join(reused)}"
    return [{"rule": "message-id-unique", "frame_index": None, "why": why, "frame": ""}]


# Control


def sse(events: list, newline: str = "\n") -> bytes:
    return "".join(f"data: {e if isinstance(e, str) else json.dumps(e)}{newline}{newline}" for e in events).encode()


def control() -> dict:
    thread, run = "thr-control", "run-control"
    started = {"type": "RUN_STARTED", "threadId": thread, "runId": run}
    finished = {"type": "RUN_FINISHED", "threadId": thread, "runId": run}
    error = {"type": "RUN_ERROR", "message": "m"}
    triads = {
        "text": [
            {"type": "TEXT_MESSAGE_START", "messageId": "m1", "role": "assistant"},
            {"type": "TEXT_MESSAGE_CONTENT", "messageId": "m1", "delta": "x"},
            {"type": "TEXT_MESSAGE_END", "messageId": "m1"},
        ],
        "tool": [
            {"type": "TOOL_CALL_START", "toolCallId": "c1", "toolCallName": "lookup"},
            {"type": "TOOL_CALL_ARGS", "toolCallId": "c1", "delta": "{}"},
            {"type": "TOOL_CALL_END", "toolCallId": "c1"},
        ],
        "reasoning-message": [
            {"type": "REASONING_MESSAGE_START", "messageId": "r1", "role": "reasoning"},
            {"type": "REASONING_MESSAGE_CONTENT", "messageId": "r1", "delta": "x"},
            {"type": "REASONING_MESSAGE_END", "messageId": "r1"},
        ],
        "reasoning-span": [
            {"type": "REASONING_START", "messageId": "s1"},
            {"type": "REASONING_END", "messageId": "s1"},
        ],
        "step": [{"type": "STEP_STARTED", "stepName": "a"}, {"type": "STEP_FINISHED", "stepName": "a"}],
    }
    result = {"type": "TOOL_CALL_RESULT", "messageId": "m2", "toolCallId": "c1", "content": "ok"}
    body = [e for family, *_ in FAMILIES for e in triads[family]] + [result]
    good = [started, *body, finished]
    snake = {"type": "TEXT_MESSAGE_END", "message_id_wrong": "m1"}
    broken: dict[str, bytes] = {
        "parse": sse([started, {"type": "TEXT_MESSAGE_START", "messageId": 5}, finished]),
        "known-type": sse([started, {"type": "THINKING_TEXT_MESSAGE_START"}, finished]),
        "null-field": sse([{**started, "parentRunId": None}, finished]),
        "sse-lf": sse(good, "\r\n"),
        "sse-data": sse([started, "[1,2]", finished]),
        "first": sse([{"type": "CUSTOM", "name": "n", "value": 1}, started, finished]),
        "terminal-present": sse([started, *body]),
        "after-close": sse([started, finished, {"type": "CUSTOM", "name": "n", "value": 1}]),
        "one-terminal": sse([started, finished, error]),
        "nested-run": sse([started, started, finished]),
        "boundary-ids": sse([started, {**finished, "threadId": "thr-other"}]),
        "result-after-end": sse([started, result, finished]),
    }
    for family, *_ in FAMILIES:
        parts = triads[family]
        broken[f"{family}-reopen"] = sse([started, parts[0], parts[0], parts[-1], finished])
        broken[f"{family}-orphan"] = sse([started, parts[-1], finished])
        broken[f"{family}-unclosed"] = sse([started, parts[0], finished])

    # More broken streams for a rule that has one already. The key is `<rule>/<case>`.
    broken["boundary-ids/runId"] = sse([started, {**finished, "runId": "run-other"}])
    again = triads["text"]
    as_reasoning = [{**e, "messageId": "m1"} for e in triads["reasoning-message"]]
    broken["message-id-unique/two-kinds"] = sse([started, *again, *as_reasoning, finished])
    broken["message-id-unique/result"] = sse([started, *again, *triads["tool"], {**result, "messageId": "m1"}, finished])

    outcome: dict = {}
    good_result = check_stream(sse(good), thread, run)
    outcome["good"] = {"findings": good_result["findings"], "undeclared": good_result["undeclared"]}
    refused = {}
    for case, raw in broken.items():
        rules = sorted({f["rule"] for f in check_stream(raw, thread, run)["findings"]})
        refused[case] = {"findings": rules, "refused": case.split("/")[0] in rules}
    mint = [{"type": "TEXT_MESSAGE_START", "messageId": "msg-0"}]
    rules = [f["rule"] for f in check_thread_ids(mint, mint)]
    refused["message-id-unique/two-runs"] = {"findings": rules, "refused": "message-id-unique" in rules}
    outcome["good"]["message_id_findings"] = check_thread_ids(mint, [{**mint[0], "messageId": "msg-1"}])
    extra = check_stream(sse([started, {**snake, "messageId": "m1"}, finished]), thread, run)["undeclared"]
    outcome["undeclared_field_seen"] = [e["path"] for e in extra]
    planted = paths_with({"a": [{"b": f"x {thread} y"}], thread: 1}, thread)
    outcome["id_search_seen"] = planted
    outcome["broken"] = refused
    # A same-kind reopening is legal: no finding, one note.
    reopened = check_stream(sse([started, *again, *again, finished]), thread, run)
    outcome["legal_reopening"] = {"findings": reopened["findings"], "notes": reopened["notes"]}
    # The completeness test: it accepts a complete run and refuses each failed run.
    types = ("TOOL_CALL_START", "TOOL_CALL_RESULT", "TEXT_MESSAGE_CONTENT", "RUN_FINISHED")
    complete = {
        "name": "plain", "status": 200, "ended_by": "agent", "error": None,
        "model_requests": [{}, {}], "events": [{"type": t} for t in types],
    }
    failed = {
        "run-error": {"events": [*complete["events"][:-1], {"type": "RUN_ERROR"}]},
        "cut-stream": {"events": complete["events"][:-1]},
        "ended-by-error": {"ended_by": "error"},
        "no-tool-call": {"events": complete["events"][2:]},
        "one-model-request": {"model_requests": [{}]},
    }
    outcome["completeness"] = {
        "complete_run": failures(complete),
        "failed_runs": {name: failures({**complete, **change}) for name, change in failed.items()},
    }
    outcome["passed"] = (
        not outcome["good"]["findings"]
        and not outcome["good"]["undeclared"]
        and not outcome["good"]["message_id_findings"]
        and all(entry["refused"] for entry in refused.values())
        and {case.split("/")[0] for case in refused} == set(RULES)
        and not outcome["legal_reopening"]["findings"]
        and len(outcome["legal_reopening"]["notes"]) == 1
        and not outcome["completeness"]["complete_run"]
        and all(outcome["completeness"]["failed_runs"].values())
        and outcome["undeclared_field_seen"] == ["$.message_id_wrong"]
        and planted == ["$.a[0].b", f"$.{thread} (key)"]
    )
    return outcome


# Text search


def paths_with(value, token: str, path: str = "$") -> list[str]:
    found: list[str] = []
    if isinstance(value, dict):
        for key, item in value.items():
            if token in key:
                found.append(f"{path}.{key} (key)")
            found += paths_with(item, token, f"{path}.{key}")
    elif isinstance(value, list):
        for index, item in enumerate(value):
            found += paths_with(item, token, f"{path}[{index}]")
    elif isinstance(value, str) and token in value:
        found.append(path)
    return found


def normal(path: str) -> str:
    return re.sub(r"\[\d+\]", "[*]", path)


def is_top_id(kind: str, path: str) -> bool:
    return kind in ("RUN_STARTED", "RUN_FINISHED") and path == "$.threadId"


def id_places(events: list[dict], thread_id: str) -> dict[str, int]:
    """`<event type> <path>` -> count, for each place that is outside the two boundary fields."""
    places: dict[str, int] = {}
    for event in events:
        kind = str(event.get("type"))
        for path in paths_with(event, thread_id):
            if not is_top_id(kind, path):
                key = f"{kind} {normal(path)}"
                places[key] = places.get(key, 0) + 1
    return places


# Runs


def one_run(agent: str, name: str, scenario: str, thread_id: str, extra: dict | None = None, before=()) -> dict:
    run = client.new_token("")
    run_id = client.new_token("run")
    body = {
        "threadId": thread_id,
        "runId": run_id,
        "messages": [*before, client.user_message("Please do it.", run, scenario)],
        "tools": [],
        "context": [],
        "state": {},
        "forwardedProps": {},
        **(extra or {}),
    }
    label = f"c1-{name}-{run}"
    answer = client.run_agent(agent, body, label=label)
    raw = (answer.record_dir / "stream.sse").read_bytes()
    is_stream = "text/event-stream" in answer.headers.get("content-type", "")
    checked = check_stream(raw if is_stream else b"", thread_id, run_id)
    return {
        "name": name,
        "label": label,
        "run": run,
        "thread_id": thread_id,
        "status": answer.status,
        "is_stream": is_stream,
        "http_body": None if is_stream else raw.decode("utf-8", "replace")[:1500],
        "ended_by": answer.ended_by,
        "error": answer.error or answer.transport_error,
        "model_requests": client.model_requests(run),
        "raw": raw,
        **checked,
    }


def loaded_input() -> tuple[dict, dict, list]:
    """The canaries, the extra body fields and the messages before the user message."""
    canaries = {
        name: f"canary-{name}-{client.new_token('')}"
        for name in ("system", "developer", "tool_name", "tool_description", "state_note", "state_undeclared")
    }
    before = [
        {"id": client.new_token("msg"), "role": "system", "content": canaries["system"]},
        {"id": client.new_token("msg"), "role": "developer", "content": canaries["developer"]},
    ]
    tool = {
        "name": canaries["tool_name"],
        "description": canaries["tool_description"],
        "parameters": {"type": "object", "properties": {}},
    }
    extra = {"tools": [tool], "state": {"note": canaries["state_note"], "undeclared": canaries["state_undeclared"]}}
    return canaries, extra, before


def canary_report(canaries: dict, run: dict) -> dict:
    report = {}
    for name, canary in canaries.items():
        model = []
        for number, request in enumerate(run["model_requests"]):
            body = request.get("body")
            for path in paths_with(body, canary):
                role = None
                if found := re.match(r"\$\.messages\[(\d+)\]", path):
                    role = body["messages"][int(found.group(1))].get("role")
                model.append({"request": number, "path": path, "role": role})
        frames = sorted({f"{e.get('type')} {normal(p)}" for e in run["events"] for p in paths_with(e, canary)})
        report[name] = {"canary": canary, "model_request": model, "frames": frames}
    return report


def summary(run: dict) -> dict:
    types: list[list] = []
    for event in run["events"]:
        kind = event.get("type")
        if types and types[-1][0] == kind:
            types[-1][1] += 1
        else:
            types.append([kind, 1])
    errors = [{k: e.get(k) for k in ("code", "message")} for e in run["events"] if e.get("type") == "RUN_ERROR"]
    return {
        "label": run["label"],
        "status": run["status"],
        "ended_by": run["ended_by"],
        "error": run["error"],
        "http_body": run["http_body"],
        "run_errors": errors,
        "model_request_count": len(run["model_requests"]),
        "event_types": [f"{kind} x{count}" if count > 1 else kind for kind, count in types],
        "notes": sorted(set(run["notes"])),
    }


def check_agent(agent: str, controls: dict) -> dict:
    spec = common.AGENTS[agent]
    thread = client.new_token("thr")
    canaries, extra, before = loaded_input()
    plain = one_run(agent, "plain", "text-tool", thread)
    second = one_run(agent, "second-turn", "text-tool", thread)
    loaded = one_run(agent, "loaded", "text-tool", client.new_token("thr"), extra, before)
    reasoning = one_run(agent, "reasoning", "reasoning", client.new_token("thr"))
    runs = [plain, second, loaded, reasoning]
    whoami = None
    if spec.process != "helikon":
        whoami = one_run(agent, "whoami", "whoami", client.new_token("thr"))
        runs.append(whoami)

    # Findings, grouped by rule.
    deviations: dict[str, dict] = {}
    extra_findings = check_thread_ids(plain["events"], second["events"])
    for run, finding in [(r, f) for r in runs for f in r["findings"]] + [(second, f) for f in extra_findings]:
        rule = finding["rule"]
        entry = deviations.setdefault(
            rule, {"rule": RULES[rule][0], "source": RULES[rule][1], "count": 0, "runs": [], "examples": []}
        )
        entry["count"] += 1
        if run["name"] not in entry["runs"]:
            entry["runs"].append(run["name"])
        if len(entry["examples"]) < 3:
            entry["examples"].append({"label": run["label"], **finding})

    undeclared: dict[str, dict] = {}
    for run in runs:
        for item in run["undeclared"]:
            key = f"{item['type']} {normal(item['path'])}"
            entry = undeclared.setdefault(key, {"count": 0, "label": run["label"], "frame_index": item["frame_index"]})
            entry["count"] += 1

    # The thread id.
    adapter: dict[str, dict] = {}
    for run in runs:
        if run is whoami:
            continue
        for place, count in id_places(run["events"], run["thread_id"]).items():
            entry = adapter.setdefault(place, {"count": 0, "runs": []})
            entry["count"] += count
            if run["name"] not in entry["runs"]:
                entry["runs"].append(run["name"])
    if whoami is None:
        whoami_report: dict = {
            "result": "not possible",
            "reason": "Helikon has no whoami tool: it gives a tool no thread id.",
            "source": "read in code",
        }
    else:
        places = id_places(whoami["events"], whoami["thread_id"])
        results = [e for e in whoami["events"] if e.get("type") == "TOOL_CALL_RESULT"]
        seen = any(whoami["thread_id"] in str(e.get("content")) for e in results)
        whoami_report = {
            "result": "measured" if seen else "not conclusive",
            "reason": "The tool result holds the thread id." if seen else "No tool result holds the thread id.",
            "label": whoami["label"],
            "tool_result_frames": results,
            "places_from_the_developer_tool": {p: c for p, c in places.items() if p not in adapter},
            "places_from_the_adapter_in_this_run": {p: c for p, c in places.items() if p in adapter},
        }
    outside_model = {
        run["name"]: sum(len(paths_with(r.get("body"), run["thread_id"])) for r in run["model_requests"])
        for run in runs
    }

    reasoning_types = [e.get("type") for e in reasoning["events"] if re.search("REASONING|THINKING", str(e.get("type")))]
    reasoning_report: dict = {"label": reasoning["label"], "event_types": reasoning_types}
    if reasoning_types:
        reasoning_report["source"] = "measured"
    elif spec.model_format == "openai":
        reasoning_report["source"] = "not measured"
        reasoning_report["reason"] = "The OpenAI route of the mock model sends no thinking block."
    else:
        reasoning_report["source"] = "read in code"
        reasoning_report["reason"] = "The run gave no reasoning event."

    incomplete = [
        f"{r['name']}: {', '.join(failures(r))} (status {r['status']}, {len(r['model_requests'])} model requests)"
        for r in runs
        if failures(r)
    ]
    chunks = any(e.get("type", "").endswith("_CHUNK") for r in runs for e in r["events"])
    if not controls["passed"]:
        result, reason = "not conclusive", "The control did not pass."
    elif deviations:
        result = "deviations"
        reason = "; ".join(f"{rule} ({entry['count']})" for rule, entry in sorted(deviations.items()))
    elif incomplete or chunks:
        result, reason = "not conclusive", "; ".join(incomplete) or "Chunk events are not expanded."
    else:
        result, reason = "no deviation", f"{len(runs)} runs, all rules hold."
    if incomplete and result == "deviations":
        reason += ". Incomplete runs: " + "; ".join(incomplete)
    if undeclared:
        reason += f". Undeclared fields: {', '.join(sorted(undeclared))}"

    details = {
        "runs": {r["name"]: summary(r) for r in runs},
        "deviations": deviations,
        "undeclared_fields": undeclared,
        "thread_id_outside": {
            "adapter": adapter,
            "whoami": whoami_report,
            "model_request_occurrences_by_run": outside_model,
        },
        "loaded": {
            "status": loaded["status"],
            "control_user_marker_reached_model": bool(loaded["model_requests"]),
            "canaries": canary_report(canaries, loaded),
        },
        "reasoning": reasoning_report,
        "rules": {rule: {"text": t, "source": s, "read": READ_DATE, "base_url": SPEC} for rule, (t, s) in RULES.items()},
        "control": controls,
    }
    client.write_verdict(CHECK, agent, result, reason, [r["label"] for r in runs], details)
    return {"agent": agent, "result": result, "reason": reason, "details": details}


def main() -> int:
    controls = control()
    refused = sum(entry["refused"] for entry in controls["broken"].values())
    print(f"control: passed={controls['passed']}, broken streams refused {refused}/{len(controls['broken'])}")

    def safe(agent: str) -> bool:
        try:
            out = check_agent(agent, controls)
        except Exception as error:  # one agent must not stop the others
            reason = f"{type(error).__name__}: {error}"
            client.write_verdict(CHECK, agent, "not conclusive", reason, [], {"control": controls})
            print(f"{agent}: ERROR {reason}")
            return False
        print(f"{agent}: {out['result']}: {out['reason']}")
        return True

    with ThreadPoolExecutor(max_workers=PARALLEL) as pool:
        done = list(pool.map(safe, AGENT_NAMES))
    return 0 if controls["passed"] and all(done) else 1


if __name__ == "__main__":
    sys.exit(main())
