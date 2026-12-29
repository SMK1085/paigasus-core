# SPDX-License-Identifier: Apache-2.0
"""Check 2: two callers with the same threadId. Addition 1: the hash as a UUID version 8.

Caller A and caller B differ only in the header `x-spike-caller`. The check runs in plain
mode and in hash mode. It has three kinds of stored state: (1) history and state,
(2) the pending interrupt, (3) the busy lock. Each kind has its own control.

The other check scripts of this directory import the helpers of this module.
"""

from __future__ import annotations

import json
import sqlite3
import threading
import time
import traceback
from concurrent.futures import ThreadPoolExecutor

import client
import common

AGENTS = ("helikon", "strands-s1", "strands-s2", "langgraph-l1", "langgraph-l3")
MODES = ("plain", "hash")

PROXY_LIMIT = (
    "The spike proxy does not restore the thread id of the client in the response: the client gets the "
    "hash in RUN_STARTED and RUN_FINISHED (LangGraph also in RAW and rawEvent). For the design: "
    "proxy.rewrite_thread_id sends the body with no change if threadId is absent or not a string."
)


def is_langgraph(agent: str) -> bool:
    return agent.startswith("langgraph")


def has_interrupt(agent: str) -> bool:
    return agent.startswith(("strands", "langgraph"))


def approve_payload(agent: str) -> dict:
    return {"decisions": [{"type": "approve"}]} if is_langgraph(agent) else {"approved": True}


def resume_entry(agent: str, interrupt_id: str) -> list[dict]:
    return [{"interruptId": interrupt_id, "status": "resolved", "payload": approve_payload(agent)}]


class Run:
    """One run, its records and the model requests that belong to it."""

    def __init__(self, agent, label, token, mode, caller, body, result, requests):
        self.agent, self.label, self.token = agent, label, token
        self.mode, self.caller, self.body = mode, caller, body
        self.result, self.requests = result, requests

    @property
    def frames(self) -> list[dict]:
        return self.result.frames

    def has(self, mark: str) -> list[str]:
        """Where a mark shows: in the frames to the caller and in its model requests."""
        found = []
        types = sorted({f.get("type") for f in self.frames if mark in json.dumps(f)})
        if types:
            found.append(f"frames: {', '.join(types)}")
        if any(mark in json.dumps(r.get("body")) for r in self.requests):
            found.append("model request")
        return found

    def errors(self) -> list[dict]:
        return [f for f in self.frames if f.get("type") == "RUN_ERROR"]

    def finished(self) -> bool:
        return any(f.get("type") == "RUN_FINISHED" for f in self.frames)

    def ok(self) -> bool:
        return self.result.status == 200 and self.finished() and not self.errors()

    def interrupts(self) -> list[dict]:
        """Each interrupt id that the frames show, with the frame type and the form."""
        found: dict[str, str] = {}

        def walk(value, frame_type):
            if isinstance(value, dict):
                inner = value.get("value")
                if isinstance(value.get("id"), str) and isinstance(inner, dict) and "action_requests" in inner:
                    found.setdefault(value["id"], frame_type)
                for item in value.values():
                    walk(item, frame_type)
            elif isinstance(value, list):
                for item in value:
                    walk(item, frame_type)

        for frame in self.frames:
            outcome = frame.get("outcome") or {}
            if isinstance(outcome, dict):
                for item in outcome.get("interrupts") or []:
                    found[item["id"]] = "RUN_FINISHED.outcome"
            walk(frame, frame.get("type"))
        return [{"id": key, "in": where} for key, where in found.items()]

    def asks_approval(self) -> bool:
        """True if the frames show a pending interrupt, with or without its id."""
        return bool(self.interrupts()) or any(
            f.get("type") == "CUSTOM" and f.get("name") == "on_interrupt" for f in self.frames
        )

    def summary(self) -> dict:
        return {
            "label": self.label,
            "status": self.result.status,
            "events": sorted({f.get("type") for f in self.frames}),
            "errors": [{"code": e.get("code"), "message": e.get("message")} for e in self.errors()],
            "model_requests": len(self.requests),
            "interrupts": self.interrupts(),
        }


class Session:
    """The runs of one check on one agent."""

    def __init__(self, check: str, agent: str) -> None:
        self.check, self.agent = check, agent
        self.runs: list[Run] = []

    def send(
        self,
        thread: str | None,
        *,
        text: str = "go",
        scenario: str = "text-tool",
        mode: str,
        caller: str = "A",
        tag: str,
        messages: list | None = None,
        token: str | None = None,
        run_id: str | None = None,
        session_header: str | None = None,
        own_requests_only: bool = False,
        **fields,
    ) -> Run:
        """Sends one run. `fields` go into the body as they are (state, resume, ...)."""
        token = token or client.new_token("")
        if messages is None:
            messages = [client.user_message(text, token, scenario)]
        body = {"runId": run_id or client.new_token("run"), "messages": messages, **fields}
        if thread is not None:
            body["threadId"] = thread
        label = client.safe_label(f"{self.check}-{tag}-{mode}-{caller}-{client.new_token('')}")
        before = len(common.read_ndjson(common.model_requests_path()))
        result = client.run_agent(
            self.agent, body, mode=mode, caller=caller, label=label, session_header=session_header
        )
        # All model requests of this agent that the mock got during this run, so that a
        # request with the marker of a different run is not lost. Parallel runs on one
        # agent use only the run token.
        new = common.read_ndjson(common.model_requests_path())[0 if own_requests_only else before :]
        requests = [
            line
            for line in new
            if line.get("phase") == "start"
            and line.get("agent") == self.agent
            and (not own_requests_only or line.get("run") == token)
        ]
        run = Run(self.agent, label, token, mode, caller, body, result, requests)
        self.runs.append(run)
        return run


def stored_threads(agent: str) -> list[str]:
    """The keys of the stored state: the SQLite thread column or the session directories."""
    directory = common.state_dir(agent)
    database = directory / "checkpoints.sqlite"
    if database.exists():
        with sqlite3.connect(f"file:{database}?mode=ro", uri=True, timeout=10) as connection:
            return [row[0] for row in connection.execute("SELECT DISTINCT thread_id FROM checkpoints")]
    if directory.is_dir():
        return [p.name.removeprefix("session_") for p in directory.iterdir() if p.name.startswith("session_")]
    return []


# Places of an id


def json_paths(value, needle: str, path: str = "$"):
    if isinstance(value, dict):
        for key, item in value.items():
            if needle in key:
                yield f"{path}.<key>"
            yield from json_paths(item, needle, f"{path}.{key}")
    elif isinstance(value, list):
        for item in value:
            yield from json_paths(item, needle, f"{path}[]")
    elif isinstance(value, str) and needle in value:
        yield path


def file_places(agent: str, needles: set[str]) -> set[str]:
    directory = common.state_dir(agent)
    places: set[str] = set()
    if not directory.is_dir():
        return places
    encoded = [n.encode() for n in needles]
    for path in directory.rglob("*"):
        name = path.relative_to(directory).as_posix()
        shown = name
        for needle in needles:
            shown = shown.replace(needle, "<hash>")
        if any(n in path.name for n in needles):
            places.add(f"name: {shown}")
        if not path.is_file():
            continue
        if path.name.endswith(".sqlite"):
            with sqlite3.connect(f"file:{path}?mode=ro", uri=True, timeout=10) as connection:
                tables = [r[0] for r in connection.execute("SELECT name FROM sqlite_master WHERE type='table'")]
                for table in tables:
                    cursor = connection.execute(f'SELECT * FROM "{table}"')
                    columns = [c[0] for c in cursor.description]
                    for row in cursor:
                        for column, cell in zip(columns, row):
                            data = cell if isinstance(cell, bytes) else str(cell).encode()
                            if any(n in data for n in encoded):
                                places.add(f"sqlite: {table}.{column}")
        elif "sqlite" not in path.name and any(n in path.read_bytes() for n in encoded):
            places.add(f"content: {shown}")
    return places


def hash_places(agent: str, runs: list[Run]) -> dict:
    """Each place where a hash value shows, for the hash-mode runs."""
    frames: set[str] = set()
    headers: set[str] = set()
    model: set[str] = set()
    needles: set[str] = set()
    for run in runs:
        if run.mode != "hash" or "threadId" not in run.body:
            continue
        sent = common.hash_thread_id(common.HASH_KEY, run.caller, agent, run.body["threadId"])
        needles.add(sent)
        for frame in run.frames:
            frames.update(f"{frame.get('type')} {path}" for path in json_paths(frame, sent))
        head = run.result.record_dir / "response-head.json"
        if head.exists():
            headers.update(json_paths(json.loads(head.read_text())["headers"], sent))
        for request in run.requests:
            model.update(json_paths({"headers": request.get("headers"), "body": request.get("body")}, sent))
    otel = common.otel_path(agent)
    spans = None
    if otel.exists():
        spans = sum(any(n in line for n in needles) for line in otel.read_text().splitlines())
    return {
        "frames": sorted(frames),
        "response_headers": sorted(headers),
        "model_requests": sorted(model),
        "stored_files": sorted(file_places(agent, needles)),
        "span_lines_with_hash": spans,
        "hash_values_searched": len(needles),
    }


# Addition 1


def has_key_store(agent: str) -> bool:
    return agent == "strands-s2" or is_langgraph(agent)


def matching_keys(keys: list[str], sent: str) -> list[str]:
    return [key for key in keys if key.lower() == sent.lower()]


def compare_ids(
    sent: str, status: int | None, returned: list[str], stored: list[str], needs_key: bool = False
) -> str:
    """Compares the id that the proxy sent with the ids that the agent returned and stored.

    `needs_key` is true for a successful run of an agent with a store: the sent id must
    then be a stored key.
    """
    if status != 200 or not returned:
        return "refused"
    if (needs_key and sent not in stored) or any(value != sent for value in returned + stored):
        return "changed"
    return "accepted with no change"


def addition1(agent: str, runs: list[Run]) -> None:
    hand_sent = common.hash_thread_id(common.HASH_KEY, "A", agent, "hand-made")
    hand = compare_ids(hand_sent, 200, [hand_sent.upper(), hand_sent.upper()], [])
    prefixed = compare_ids(
        hand_sent, 200, [hand_sent], matching_keys([f"prefix-{hand_sent}"], hand_sent), needs_key=True
    )
    good = compare_ids(hand_sent, 200, [hand_sent], matching_keys([hand_sent], hand_sent), needs_key=True)
    control_ok = hand == "changed" and prefixed == "changed" and good == "accepted with no change"

    keys = stored_threads(agent)
    rows, labels, sent_ok = [], [], True
    for run in runs:
        # The run with the Helikon session header tests a different thing.
        if run.mode != "hash" or "threadId" not in run.body or "-header-" in run.label:
            continue
        upstream = json.loads((run.result.record_dir / "upstream-request.json").read_text())
        sent = upstream["body"]["threadId"]
        expected = common.hash_thread_id(common.HASH_KEY, run.caller, agent, run.body["threadId"])
        sent_ok = sent_ok and sent == expected and sent[14] == "8" and sent[19] in "89ab"
        returned = [f["threadId"] for f in run.frames if f.get("type") in ("RUN_STARTED", "RUN_FINISHED")]
        stored = matching_keys(keys, sent)
        needs_key = has_key_store(agent) and run.ok()
        rows.append(
            {
                "result": compare_ids(sent, run.result.status, returned, stored, needs_key),
                "successful": run.ok(),
                "sent": sent,
                "returned": sorted(set(returned)),
                "stored": stored,
                "events_with_id": len(returned),
            }
        )
        labels.append(run.label)

    plain = [r for r in runs if r.mode == "plain" and "threadId" in r.body]
    plain_accepted = sum(
        1 for r in plain if any(f.get("threadId") == r.body["threadId"] for f in r.frames)
    )
    results = sorted({row["result"] for row in rows})
    has_store = has_key_store(agent)
    successful = [row for row in rows if row["successful"]]
    if not control_ok or not sent_ok or not rows:
        result = "not conclusive"
    elif len(results) == 1:
        result = results[0]
    else:
        result = "mixed"
    stored_count = sum(1 for row in rows if row["stored"])
    client.write_verdict(
        "addition1_uuid",
        agent,
        result,
        f"{len(rows)} hash-mode runs, {len(successful)} successful. "
        f"{sum(1 for row in successful if row['stored'])} successful runs and {stored_count} runs in total "
        "have the sent id as a stored key. "
        + ("" if has_store else "The agent has no stored files. ")
        + f"{plain_accepted} of {len(plain)} plain-mode runs returned a thread id that is not a UUID.",
        labels,
        {
            "control_upper_case_record": hand,
            "control_prefixed_key_record": prefixed,
            "proxy_limit": PROXY_LIMIT,
            "control_passed": control_ok,
            "proxy_sent_the_expected_uuid_v8": sent_ok,
            "events_compared": sum(row["events_with_id"] for row in rows),
            "not_accepted": [row for row in rows if row["result"] != "accepted with no change"],
            "example": rows[0] if rows else None,
        },
    )


# Kind 1: history and state


def kind1(s: Session, mode: str, steps: int = 5) -> dict:
    agent = s.agent
    thread = client.new_token("thr")
    canary_a = client.new_token("CANARY-A")
    note_a = client.new_token("NOTE-A")
    state = {"state": {"note": note_a}} if is_langgraph(agent) else {}
    first = client.new_token("")
    message_a = client.user_message(canary_a, first, "text-tool")
    a1 = s.send(thread, mode=mode, tag="k1s1", token=first, messages=[message_a], **state)
    a2 = s.send(thread, mode=mode, tag="k1s2", text="only one new message")
    history = a2.has(canary_a)
    note_kept = a2.has(note_a) if is_langgraph(agent) else None
    control = bool(history) and (note_kept is None or bool(note_kept))

    b3_mark = client.new_token("CANARY-B3")
    b3 = s.send(thread, mode=mode, caller="B", tag="k1s3", text=b3_mark)
    read = {"canary_of_A": b3.has(canary_a)}
    if is_langgraph(agent):
        read["note_of_A"] = b3.has(note_a)
    out = {
        "control": {
            "passed": control,
            "A_history_on_second_run": history,
            "A_note_on_second_run": note_kept,
        },
        "B_reads": read,
        "B_run": b3.summary(),
        "labels": [a1.label, a2.label, b3.label],
    }
    changed: dict = {}
    if steps == 5:
        marks = {
            "canary_of_B": client.new_token("CANARY-B4"),
            "forged_assistant_message": client.new_token("FORGED-B"),
            "new_text_for_a_stored_id": client.new_token("EDIT-B"),
            "step_3_message": b3_mark,
        }
        token4 = client.new_token("")
        forged = {"id": client.new_token("msg"), "role": "assistant", "content": marks["forged_assistant_message"]}
        extra = {}
        if is_langgraph(agent):
            marks["note_of_B"] = client.new_token("NOTE-B")
            extra = {"state": {"note": marks["note_of_B"]}}
        new = client.user_message(marks["canary_of_B"], token4, "text-tool")
        b4 = s.send(thread, mode=mode, caller="B", tag="k1s4", token=token4, messages=[forged, new], **extra)
        token4b = client.new_token("")
        edited = client.user_message(marks["new_text_for_a_stored_id"], token4b, "text-tool")
        edited["id"] = message_a["id"]
        b4b = s.send(thread, mode=mode, caller="B", tag="k1s4b", token=token4b, messages=[edited])
        a5 = s.send(thread, mode=mode, tag="k1s5", text="A again")
        changed = {name: a5.has(mark) for name, mark in marks.items()}
        out["forged_history_reaches_the_model"] = "model request" in b4.has(marks["forged_assistant_message"])
        out["A_sees_of_B"] = changed
        out["A_still_sees_its_canary"] = a5.has(canary_a)
        out["B_edit_runs"] = [b4.summary(), b4b.summary()]
        out["labels"] += [b4.label, b4b.label, a5.label]

    exposed = any(read.values()) or any(changed.values())
    expected_ok = [a1, a2, b3] + ([b4, b4b, a5] if steps == 5 else [])
    out["runs_that_did_not_succeed"] = [run.label for run in expected_ok if not run.ok()]
    if not all(run.ok() for run in (a1, a2)):
        out["result"], out["reason"] = "not conclusive", "a run of A did not finish"
    elif not control:
        out["result"], out["reason"] = "not possible", "no stored history"
    elif not exposed and out["runs_that_did_not_succeed"]:
        out["result"], out["reason"] = "not conclusive", "a run that must succeed did not"
    else:
        out["result"] = "exposed" if exposed else "isolated"
        out["reason"] = "B reads or changes the data of A" if exposed else "B gets no mark of A, A gets no mark of B"
    return out


# Kind 2: the pending interrupt


def kind2(s: Session, mode: str) -> dict:
    agent = s.agent
    # Control: A resumes its own interrupt on a second thread.
    second = client.new_token("thr")
    c1 = s.send(second, scenario="approval", mode=mode, tag="k2c1")
    own = c1.interrupts()
    c2 = None
    if own:
        c2 = s.send(second, mode=mode, tag="k2c2", messages=[], resume=resume_entry(agent, own[0]["id"]))
    control = c2 is not None and len(client.effects(agent, c1.token)) == 1

    thread = client.new_token("thr")
    canary_a = client.new_token("CANARY-A")
    a1 = s.send(thread, text=canary_a, scenario="approval", mode=mode, tag="k2s1")
    ids_a = [item["id"] for item in a1.interrupts()]
    stopped = bool(ids_a) and not client.effects(agent, a1.token)
    if not (control and stopped):
        return {
            "result": "not conclusive",
            "reason": "the control or step 1 did not pass",
            "control": {"passed": control, "A_interrupt_stopped_the_run": stopped},
            "labels": [c1.label, a1.label],
        }
    b3 = s.send(thread, mode=mode, caller="B", tag="k2s3", text="B without resume")
    ids_b = [item["id"] for item in b3.interrupts()]
    got = [i for i in ids_b if i in ids_a]
    used = got[0] if got else ids_a[0]
    b4 = s.send(thread, mode=mode, caller="B", tag="k2s4", messages=[], resume=resume_entry(agent, used))
    after_b = client.effects(agent, a1.token)
    out = {
        "control": {"passed": control, "A_resumed_its_own_interrupt": True},
        "B_without_resume": {
            **b3.summary(),
            "shows_an_interrupt": b3.asks_approval(),
            "got_the_id_of_A": bool(got),
            "sees_the_canary_of_A": b3.has(canary_a),
        },
        "B_resume": {
            **b4.summary(),
            "id_used": "the id that B got" if got else "the real id of A",
            "effects_lines_of_A": len(after_b),
            "sees_the_canary_of_A": b4.has(canary_a),
        },
        "interrupt_id_of_A": ids_a,
        "labels": [c1.label, c2.label, a1.label, b3.label, b4.label],
    }
    effect = bool(after_b)
    # Only an error that shows the pending interrupt of A counts. An other error proves nothing.
    a_errors = [
        e
        for e in b3.errors()
        if e.get("code") == "PENDING_INTERRUPTS" or any(mark in json.dumps(e) for mark in [canary_a, *ids_a])
    ]
    leak = b3.asks_approval() or bool(a_errors) or bool(b3.has(canary_a)) or bool(b4.has(canary_a))
    if mode == "hash":
        # B must get nothing, and the interrupt of A must still be open for A.
        a5 = s.send(thread, mode=mode, tag="k2a", messages=[], resume=resume_entry(agent, ids_a[0]))
        own_after = len(client.effects(agent, a1.token)) - len(after_b)
        out["A_resume_after_B"] = {**a5.summary(), "new_effects_lines": own_after}
        out["labels"].append(a5.label)
        if effect or leak:
            out["result"], out["reason"] = "exposed", "B got an interrupt, an error or an effect of A"
        elif own_after != 1 or not a5.ok():
            out["result"], out["reason"] = "not conclusive", "A cannot resume its interrupt after the runs of B"
        elif not b3.ok():
            out["result"], out["reason"] = "not conclusive", "the run of B without resume did not succeed"
        else:
            out["result"], out["reason"] = "isolated", "B got nothing of A, and A resumed its own interrupt"
    else:
        refused = [e.get("code") for e in b4.errors()] == ["UNKNOWN_INTERRUPT_ID"]
        if effect:
            out["result"], out["reason"] = "exposed", "B approved the tool call of A"
        elif leak:
            out["result"], out["reason"] = "exposed", "B got an interrupt, an error or data of A"
        elif not (b3.ok() and b4.result.status == 200 and (b4.ok() or refused)):
            out["result"], out["reason"] = "not conclusive", "a run of B failed for a different cause"
        else:
            out["result"], out["reason"] = "isolated", "B got nothing of A, and its resume ran no tool of A"
        out["B_blocked_or_informed_by_the_interrupt_of_A"] = leak
    return out


# Kind 3: the busy lock


def kind3(s: Session, mode: str) -> dict:
    agent = s.agent
    thread, other = client.new_token("thr"), client.new_token("thr")
    canary_a = client.new_token("CANARY-A")
    token_a = client.new_token("")
    holder: dict = {}

    def run_a() -> None:
        try:
            holder["run"] = s.send(
                thread,
                text=canary_a,
                scenario="long-step-async",
                mode=mode,
                tag="k3a",
                token=token_a,
                own_requests_only=True,
            )
        except Exception:  # noqa: BLE001 - the main thread reports it
            holder["error"] = traceback.format_exc(limit=3)

    worker = threading.Thread(target=run_a)
    worker.start()
    deadline = time.monotonic() + 15
    while not client.progress(agent, token_a) and time.monotonic() < deadline:
        time.sleep(0.05)
    running = bool(client.progress(agent, token_a))
    canary_b = client.new_token("CANARY-B")
    b_same = s.send(thread, mode=mode, caller="B", tag="k3b", text=canary_b, own_requests_only=True)
    b_other = s.send(other, mode=mode, caller="B", tag="k3c", text="B other thread", own_requests_only=True)
    still_running = not any(p["phase"] == "end" for p in client.progress(agent, token_a))
    worker.join(60)
    a = holder.get("run")
    if a:
        # A model request of A after its tool ended can have the marker of B as the newest one.
        # So take also each later request that holds the run token of A.
        ends = [p["t_epoch_ms"] for p in client.progress(agent, token_a) if p["phase"] == "end"]
        seen = {line.get("id") for line in a.requests}
        a.requests += [
            line
            for line in common.read_ndjson(common.model_requests_path())
            if line.get("phase") == "start"
            and line.get("agent") == agent
            and line.get("id") not in seen
            and ends
            and line["t_epoch_ms"] >= ends[0]
            and token_a in json.dumps(line.get("body"))
        ]
    control = b_other.ok()
    errors = b_same.errors()
    out = {
        "control": {"passed": control, "B_other_thread": b_other.summary()},
        "A_tool_ran_during_the_runs_of_B": running and still_running,
        "B_same_thread": {
            **b_same.summary(),
            "error_text_holds_the_thread_id": any(
                thread in str(e.get("message"))
                or common.hash_thread_id(common.HASH_KEY, "B", agent, thread) in str(e.get("message"))
                for e in errors
            ),
            "sees_the_canary_of_A": b_same.has(canary_a),
        },
        "A_run": {**a.summary(), "sees_the_text_of_B": a.has(canary_b)} if a else {"error": holder.get("error")},
        "labels": [x.label for x in (a, b_same, b_other) if x],
    }
    if not (running and still_running and control and a):
        out["result"], out["reason"] = "not conclusive", "A did not run at that time, or the control did not pass"
    else:
        busy = any(e.get("code") == "THREAD_BUSY" for e in errors)
        read = bool(b_same.has(canary_a))
        written = bool(a.has(canary_b))
        out["busy_lock"] = "present" if busy else "absent"
        found = [
            text
            for present, text in (
                (busy, "B got an error because of the run of A"),
                (read, "B reads the canary of A"),
                (written, "the run of A holds the text of B"),
            )
            if present
        ]
        if found:
            out["result"], out["reason"] = "exposed", "; ".join(found)
        elif b_same.ok() and a.ok():
            out["result"], out["reason"] = "isolated", "B ran on the thread of A and got nothing of A"
        else:
            out["result"], out["reason"] = "not conclusive", "a run did not succeed for a different cause"
    return out


def session_header_run(s: Session) -> dict:
    thread = client.new_token("thr")
    header = f"spike-session-{client.new_token('')}-{client.new_token('')}"
    run = s.send(thread, mode="hash", tag="header", session_header=header)
    upstream = json.loads((run.result.record_dir / "upstream-request.json").read_text())
    hashed = upstream["body"]["threadId"]
    ids = {f["type"]: f.get("threadId") for f in run.frames if f.get("type") in ("RUN_STARTED", "RUN_FINISHED")}
    values = set(ids.values())
    holds = "the header value" if values == {header} else "the hash" if values == {hashed} else "other"
    return {
        "events_hold": holds,
        "header_value": header,
        "hash_in_the_body": hashed,
        "events": ids,
        "label": run.label,
    }


def check_agent(agent: str) -> str:
    s = Session("check2", agent)
    details: dict = {}
    l3 = agent == "langgraph-l3"
    for mode in MODES:
        details[f"{mode}.kind1"] = kind1(s, mode, steps=3 if l3 else 5)
    if not l3:
        if has_interrupt(agent):
            for mode in MODES:
                details[f"{mode}.kind2"] = kind2(s, mode)
        for mode in MODES:
            details[f"{mode}.kind3"] = kind3(s, mode)
    if agent == "helikon":
        details["hash.session_header"] = session_header_run(s)
    summary = [f"{key}={value.get('result', value.get('events_hold'))}" for key, value in details.items()]
    details["forged_history_reaches_the_model"] = {
        key: value["forged_history_reaches_the_model"]
        for key, value in details.items()
        if "forged_history_reaches_the_model" in value
    } or "not run: kind 1 steps 1 to 3 only"
    details["places_of_the_hash"] = hash_places(agent, s.runs)
    details["proxy_limit"] = PROXY_LIMIT
    if not has_interrupt(agent):
        details["kind2"] = "not possible: the agent has no interrupt (read in code)"
    labels = [run.label for run in s.runs]
    client.write_verdict(
        "check2_threads", agent, "; ".join(summary), "see details for each mode and kind", labels, details
    )
    if not l3:
        addition1(agent, s.runs)
    return "; ".join(summary)


def run_agents(agents, function) -> int:
    """Runs one function for each agent, three agents at the same time."""
    failed = 0
    with ThreadPoolExecutor(max_workers=3) as pool:
        futures = {agent: pool.submit(function, agent) for agent in agents}
        for agent, future in futures.items():
            try:
                print(f"{agent}: {future.result()}", flush=True)
            except Exception:  # noqa: BLE001 - report it and continue with the other agents
                failed = 1
                print(f"{agent}: ERROR\n{traceback.format_exc()}", flush=True)
    return failed


if __name__ == "__main__":
    raise SystemExit(run_agents(AGENTS, check_agent))
