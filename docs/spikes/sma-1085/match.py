# SPDX-License-Identifier: Apache-2.0
"""The match rules. The live gateway and the offline count use the same code.

A rule says when an event call is ready, and what must be equal:

    end      TOOL_CALL_END was seen. The tool name and all arguments are equal.
    args     the arguments are complete JSON (the end event is not necessary). The same comparison.
    fields   as "args", but it compares only the fields of the tool schema, `task` and `thread`. A
             missing `thread`, null and an empty text are equal.
    name     TOOL_CALL_START was seen. Only the tool name is equal.
    id       TOOL_CALL_START was seen. The tool call id that A sent for the call is equal.
    id-many  as "id", but one event permits more than one call.

In each other rule, one event call permits one call.
"""

from __future__ import annotations

import json
from dataclasses import dataclass, field
from decimal import Decimal


@dataclass
class EventCall:
    """One tool call in an AG-UI stream."""

    id: str
    name: str
    started: float
    text: str = ""
    complete: float | None = None  # when the arguments became complete JSON
    ended: float | None = None
    value: object = None
    used: bool = False

    def add(self, delta: str, now: float) -> None:
        self.text += delta
        self.value, self.complete = None, None  # more text can make the JSON not complete
        try:
            self.value = json.loads(self.text)
        except ValueError:
            return
        if isinstance(self.value, dict):
            self.complete = now

    def end(self, now: float) -> None:
        self.ended = now
        if self.complete is None and not self.text.strip():
            self.value, self.complete = {}, now  # a call with no arguments


@dataclass
class Stream:
    """The tool calls of one run, from its AG-UI events."""

    calls: list[EventCall] = field(default_factory=list)

    def feed(self, event: dict, now: float) -> bool:
        kind, call_id = event.get("type"), event.get("toolCallId")
        if kind == "TOOL_CALL_START":
            self.calls.append(EventCall(call_id, event.get("toolCallName"), now))
            return True
        if kind in ("TOOL_CALL_ARGS", "TOOL_CALL_END"):
            # The newest call with this id: a model can use an id again.
            for call in reversed(self.calls):
                if call.id == call_id:
                    call.add(event.get("delta") or "", now) if kind == "TOOL_CALL_ARGS" else call.end(now)
                    return True
        return False


def canonical(value):
    """A comparable form. 1 and 1.0 are equal, 1 and true are not. The key order has no effect."""
    if isinstance(value, bool) or value is None:
        return ("const", value)
    if isinstance(value, (int, float)):
        return ("number", Decimal(str(value)).normalize())
    if isinstance(value, str):
        return ("text", value)
    if isinstance(value, list):
        return ("list", tuple(canonical(v) for v in value))
    return ("object", tuple(sorted((k, canonical(v)) for k, v in value.items())))


def ready_at(rule: str, event: EventCall) -> float | None:
    if rule == "end":
        return event.ended if event.complete is not None else None
    if rule in ("args", "fields"):
        return event.complete
    return event.started


def same(rule: str, event: EventCall, call: dict) -> bool:
    if rule in ("id", "id-many"):
        return call.get("call_id") is not None and event.id == call["call_id"]
    if rule == "name":
        return event.name == call["tool"]
    if not isinstance(event.value, dict):
        return False
    if event.name != call["tool"]:
        return False
    if rule == "fields":
        return all(
            canonical(event.value.get(f) or "") == canonical(call["args"].get(f) or "") for f in ("task", "thread")
        )
    return canonical(event.value) == canonical(call["args"])


def find(rule: str, events: list[EventCall], call: dict, limit: float) -> tuple[EventCall, float] | None:
    """The unused event call that is equal and was ready first, not later than `limit`."""
    best = None
    for event in events:
        ready = ready_at(rule, event)
        if (event.used and rule != "id-many") or ready is None or ready > limit or not same(rule, event, call):
            continue
        if best is None or ready < best[1]:
            best = (event, ready)
    return best
