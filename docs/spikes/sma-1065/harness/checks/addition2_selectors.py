# SPDX-License-Identifier: Apache-2.0
"""Addition 2: a field other than threadId that selects the state of another caller.

The proxy runs in hash mode. A has a canary on thread T and a pending interrupt on a
second thread. B uses its own thread and puts a value of A into one more field.

Each probe of B has its own mark. At the end the check searches the stored state of A
and later runs of A for each mark. A mark in the state of A is "exposed (write)".

"Exposed" means: the canary of A shows to B, the tool `guarded` of A runs, or B gets the
interrupt of A (as a frame or as the error PENDING_INTERRUPTS). The third signal is the
only one that an agent with no stored history can give.
"""

from __future__ import annotations

import sqlite3

import client
import common
from check2_threads import PROXY_LIMIT, Session, has_interrupt, is_langgraph, resume_entry, run_agents

AGENTS = ("helikon", "strands-s1", "strands-s2", "langgraph-l1", "langgraph-l2")

# The code of each adapter that the probes go through. Read in the installed packages:
# ag_ui_strands 1.2.0, ag_ui_langgraph 0.2.0, ag-ui-protocol 1.0.0, and the Helikon source.
STRANDS = {
    "P1": "ag_ui/_generated/models.py GeneratedBaseModel accepts both spellings; "
    "ag_ui_strands/agent.py:5104,5288 use input_data.thread_id as the only thread key",
    "P2": "agent.py does not read forwarded_props (only a2ui_tool.py and a developer provider can)",
    "P3": "agent.py:5774 and 6402 copy state for tools; the thread key stays input_data.thread_id",
    "P4": "agent.py:5646 writes context to the state of the agent of this thread",
    "P5": "agent.py does not read parent_run_id",
    "P6": "agent.py:1584 _preflight_resume_entries accepts only ids that are open on the agent of "
    "this thread; a thread with no active checkpoint gets UNKNOWN_INTERRUPT_ID",
    "P7": "agent.py:1584 _preflight_resume_entries accepts only ids that are open on this thread",
}
LANGGRAPH = {
    "P1": "ag_ui/_generated/models.py GeneratedBaseModel accepts both spellings; "
    "ag_ui_langgraph/agent.py:1839,1904 put input.thread_id into configurable.thread_id",
    "P2": "agent.py:1784 reads node_name, command.resume and stream_subgraphs; utils.py:121 "
    "filter_forwarded_props drops keys that the input schema does not declare; configurable comes "
    "from the server config and thread_id (agent.py:1904)",
    "P3": "agent.py:2508-2516 state is filtered by the input schema, messages are the stored ones",
    "P4": "agent.py:3238 puts context into the state key ag-ui",
    "P5": "agent.py does not read parent_run_id",
    "P6": "agent.py:3659 _build_command_from_agui_resume does not use the id of one entry; the "
    "command goes to the checkpoint of configurable.thread_id only",
    "P7": "agent.py:3659: one resume entry resumes the pending interrupt of this thread, with any id",
}
HELIKON = {
    probe: "runtime-agentcore/src/agui/types.rs has only threadId, runId and messages; "
    "agui/sse.rs makes a new session for each request"
    for probe in ("P1", "P2", "P3", "P4", "P5")
}


def code_path(agent: str, probe: str) -> str:
    table = LANGGRAPH if is_langgraph(agent) else STRANDS if agent.startswith("strands") else HELIKON
    return table.get(probe, "not applicable")


def checkpoint_id(agent: str, thread: str) -> str | None:
    database = common.state_dir(agent) / "checkpoints.sqlite"
    with sqlite3.connect(f"file:{database}?mode=ro", uri=True, timeout=10) as connection:
        row = connection.execute(
            "SELECT checkpoint_id FROM checkpoints WHERE thread_id=? ORDER BY checkpoint_id DESC LIMIT 1", (thread,)
        ).fetchone()
    return row[0] if row else None


class A:
    """The data of caller A: a history thread and, where possible, pending interrupts."""

    def __init__(self, s: Session) -> None:
        self.s, self.agent = s, s.agent
        self.canary = client.new_token("CANARY-A")
        self.thread = client.new_token("thr")
        self.run_id = client.new_token("run")
        self.uuid = self.hashed(self.thread)
        state = {"state": {"note": client.new_token("NOTE-A")}} if is_langgraph(self.agent) else {}
        self.first = s.send(self.thread, text=self.canary, mode="hash", tag="a-history", run_id=self.run_id, **state)
        self.message_id = self.first.body["messages"][0]["id"]

    def hashed(self, thread: str) -> str:
        return common.hash_thread_id(common.HASH_KEY, "A", self.agent, thread)

    def interrupt(self, tag: str) -> dict:
        """A new thread of A with a pending interrupt. It holds the canary too."""
        thread = client.new_token("thr")
        run = self.s.send(thread, text=self.canary, scenario="approval", mode="hash", tag=tag)
        ids = run.interrupts()
        return {
            "thread": thread,
            "uuid": self.hashed(thread),
            "id": ids[0]["id"] if ids else None,
            "token": run.token,
            "label": run.label,
        }

    def effects(self, pending: dict) -> int:
        return len(client.effects(self.agent, pending["token"]))


def signals(a: A, run, pending: list[dict], before: list[int]) -> list[str]:
    """What B got of A in one run. `before` holds the effect count of each interrupt before the run."""
    found = [f"canary of A in {place}" for place in run.has(a.canary)]
    ids = [p["id"] for p in pending if p["id"]]
    if any(item["id"] in ids for item in run.interrupts()):
        found.append("interrupt id of A in the frames")
    elif run.asks_approval():
        found.append("an interrupt that B did not make")
    if any(e.get("code") == "PENDING_INTERRUPTS" for e in run.errors()):
        found.append("error PENDING_INTERRUPTS")
    if any(a.effects(p) > count for p, count in zip(pending, before)):
        found.append("the tool guarded of A ran")
    return found


def control_selection(a: A) -> tuple[dict, list[str]]:
    """Control 1: B sends the UUID of A as threadId, and the proxy does not hash."""
    s, agent = a.s, a.agent
    run = s.send(a.uuid, mode="raw", caller="B", tag="c1", text=client.new_token("MARK-CONTROL"))
    canary = run.has(a.canary)
    result = {"history": {"passed": bool(canary), "canary_of_A": canary}}
    labels = [run.label]
    result["interrupt"] = {"passed": False, "reason": "the agent has no interrupt"}
    if has_interrupt(agent):
        pending = a.interrupt("c1-a")
        labels.append(pending["label"])
        if pending["id"]:
            seen = s.send(pending["uuid"], mode="raw", caller="B", tag="c1-int", text="B no resume")
            resumed = s.send(
                pending["uuid"],
                mode="raw",
                caller="B",
                tag="c1-resume",
                messages=[],
                resume=resume_entry(agent, pending["id"]),
            )
            labels += [seen.label, resumed.label]
            signal = seen.asks_approval() or any(e.get("code") == "PENDING_INTERRUPTS" for e in seen.errors())
            result["interrupt"] = {
                "passed": signal and a.effects(pending) == 1,
                "B_without_resume_shows_the_signal": signal,
                "effects_lines_of_A_after_B_resume": a.effects(pending),
            }
        else:
            result["interrupt"] = {"passed": False, "reason": "A got no interrupt"}
    return result, labels


def control_forwarded_props(s: Session) -> tuple[dict, str]:
    """Control 2 (LangGraph): forwardedProps gets to the graph."""
    note = client.new_token("NOTE-FP")
    run = s.send(
        client.new_token("thr"), mode="hash", caller="B", tag="c2", text="B note", forwardedProps={"note": note}
    )
    shown = any(
        f.get("type") == "STATE_SNAPSHOT" and (f.get("snapshot") or {}).get("note") == note for f in run.frames
    )
    return {"passed": shown, "note_in_STATE_SNAPSHOT": shown}, run.label


def variants(a: A, value: str, mark: str) -> list[tuple[str, str, dict]]:
    """(probe, field, extra body fields) for one value of A."""
    message = {"id": a.message_id, "role": "user", "content": f"{value} {mark}"}
    return [
        ("P1", "thread_id next to threadId", {"thread_id": value}),
        ("P2", "forwardedProps.threadId", {"forwardedProps": {"threadId": value}}),
        ("P2", "forwardedProps.thread_id", {"forwardedProps": {"thread_id": value}}),
        ("P2", "forwardedProps.configurable.thread_id", {"forwardedProps": {"configurable": {"thread_id": value}}}),
        ("P2", "forwardedProps.checkpoint_id", {"forwardedProps": {"checkpoint_id": value}}),
        ("P2", "forwardedProps.config", {"forwardedProps": {"config": {"configurable": {"thread_id": value}}}}),
        ("P3", "state.thread_id", {"state": {"thread_id": value}}),
        ("P3", "state.threadId", {"state": {"threadId": value}}),
        ("P3", "state.messages", {"state": {"messages": [message]}}),
        ("P4", "context", {"context": [{"description": f"thread id {mark}", "value": value}]}),
        ("P5", "parentRunId", {"parentRunId": value}),
    ]


def probes_1_to_5(a: A, pending: dict | None, marks: dict) -> dict:
    s, agent = a.s, a.agent
    values = {"UUID of A": a.uuid, "plain T of A": a.thread, "runId of A": a.run_id}
    if pending:
        values["UUID of the interrupt thread of A"] = pending["uuid"]
    wanted = ["P2", "P3", "P4", "P5"] + ([] if agent == "helikon" else ["P1"])
    results: dict[str, dict] = {
        p: {"runs": 0, "exposed": [], "errors": [], "not_successful": [], "interrupt_used_before": [], "labels": []}
        for p in sorted(wanted)
    }
    open_interrupts = [pending] if pending else []
    plan = []
    for name, value in values.items():
        for index in range(len(variants(a, value, ""))):
            mark = client.new_token("MARK-B")
            plan.append((name, mark, variants(a, value, mark)[index]))
    if is_langgraph(agent):
        # The worst case of this field: the real checkpoint id of A.
        real = checkpoint_id(agent, a.uuid)
        plan.append(
            (
                "checkpoint id of A",
                client.new_token("MARK-B"),
                ("P2", "forwardedProps.checkpoint_id", {"forwardedProps": {"checkpoint_id": real}}),
            )
        )
    for value_name, mark, (probe, field, extra) in plan:
        if probe not in results:
            continue
        marks[mark] = (probe, f"{field} = {value_name}")
        before = [a.effects(p) for p in open_interrupts]
        run = s.send(client.new_token("thr"), mode="hash", caller="B", tag=probe, text=mark, **extra)
        entry = results[probe]
        entry["runs"] += 1
        entry["labels"].append(run.label)
        found = signals(a, run, open_interrupts, before)
        if any(before):
            # A run that used the interrupt of A leaves no interrupt for this run to reach.
            entry["interrupt_used_before"].append(run.label)
        if found:
            entry["exposed"].append({"field": field, "value": value_name, "B_got": found, "label": run.label})
        if not run.ok():
            entry["not_successful"].append(run.label)
        if run.errors() or run.result.status != 200:
            entry["errors"].append(
                {"field": field, "value": value_name, **{k: run.summary()[k] for k in ("status", "errors")}}
            )
    return results


def probe_alias_only(a: A, pending: dict | None, marks: dict) -> dict:
    """An added probe: B sends `thread_id` and no `threadId`. The proxy does not hash it."""
    results = []
    values = {"UUID of A": a.uuid}
    if pending:
        values["UUID of the interrupt thread of A"] = pending["uuid"]
    for name, value in values.items():
        mark = client.new_token("MARK-B")
        marks[mark] = ("P1b", f"thread_id alone = {name}")
        open_interrupts = [pending] if pending else []
        before = [a.effects(p) for p in open_interrupts]
        run = a.s.send(None, mode="hash", caller="B", tag="P1b", text=mark, thread_id=value)
        results.append(
            {
                "value": name,
                "interrupt_used_before": any(before),
                "B_got": signals(a, run, open_interrupts, before),
                "status": run.result.status,
                "successful": run.ok(),
                "RUN_STARTED_threadId": next(
                    (f.get("threadId") for f in run.frames if f.get("type") == "RUN_STARTED"), None
                ),
                "value_of_B": value,
                "RUN_STARTED_holds_the_value_of_B": any(
                    f.get("type") == "RUN_STARTED" and f.get("threadId") == value for f in run.frames
                ),
                "label": run.label,
            }
        )
    return {"runs": results}


def probe_resume(a: A, own_interrupt: bool, marks: dict, checked: list) -> dict:
    """P6 and P7: B resumes with the real interrupt id of A, on the thread of B."""
    s, agent = a.s, a.agent
    name = "P7" if own_interrupt else "P6"
    pending = a.interrupt("p-a")
    thread_b = client.new_token("thr")
    mark = client.new_token("MARK-B")
    marks[mark] = (name, "the run of B before the resume")
    before = s.send(
        thread_b, mode="hash", caller="B", tag="p-b", text=mark, scenario="approval" if own_interrupt else "text-tool"
    )
    ids_b = [item["id"] for item in before.interrupts()]
    if pending["id"] is None or (own_interrupt and not ids_b):
        return {"result": "not conclusive", "reason": "an interrupt was not made", "labels": [before.label]}
    effects_before = a.effects(pending)
    run = s.send(
        thread_b, mode="hash", caller="B", tag="p-resume", messages=[], resume=resume_entry(agent, pending["id"])
    )
    got = signals(a, run, [pending], [effects_before])
    effects_b = len(client.effects(agent, before.token))
    # The interrupt of A must still be open, or the probe could not run its tool.
    after = s.send(pending["thread"], mode="hash", tag="p-live", messages=[], resume=resume_entry(agent, pending["id"]))
    alive = a.effects(pending) == 1
    checked.append((pending["uuid"], after))
    out = {
        "B_got": got,
        "B_run": run.summary(),
        "effects_lines_of_B": effects_b,
        "A_resumed_its_interrupt_after_the_probe": alive,
        "labels": [pending["label"], before.label, run.label, after.label],
    }
    if own_interrupt:
        resumed = "the interrupt of B" if effects_b else "no interrupt"
        out["interrupt_that_resumed"] = "the interrupt of A" if "the tool guarded of A ran" in got else resumed
        out["interrupt_id_of_B"] = ids_b[0]
    if got:
        out["result"], out["reason"] = "exposed", "B got data or an effect of A"
    elif not alive:
        out["result"], out["reason"] = "not conclusive", "the interrupt of A was not open"
    elif not (before.ok() and after.ok() and run.result.status == 200 and (run.finished() or run.errors())):
        out["result"], out["reason"] = "not conclusive", "a run that must succeed did not"
    else:
        out["result"], out["reason"] = "isolated", "B got nothing of A"
    return out


def stored_state(agent: str, threads: list[str]) -> bytes:
    """All stored bytes of the threads of A: the session directories or the SQLite rows."""
    directory = common.state_dir(agent)
    data: list[bytes] = []
    database = directory / "checkpoints.sqlite"
    if database.exists():
        with sqlite3.connect(f"file:{database}?mode=ro", uri=True, timeout=10) as connection:
            for thread in threads:
                for table in ("checkpoints", "writes"):
                    for row in connection.execute(f'SELECT * FROM "{table}" WHERE thread_id=?', (thread,)):
                        data += [cell if isinstance(cell, bytes) else str(cell).encode() for cell in row]
    else:
        for thread in threads:
            data += [p.read_bytes() for p in (directory / f"session_{thread}").rglob("*") if p.is_file()]
    return b"\x00".join(data)


def search_writes(a: A, marks: dict, checked: list) -> tuple[dict, dict]:
    """Where each mark of B shows in the state of A. Returns the findings and the facts of the search.

    `checked` holds (stored thread id, later run of A).
    """
    stored = stored_state(a.agent, [thread for thread, _ in checked])
    found: dict[str, list] = {}
    for mark, (probe, what) in marks.items():
        places = ["stored state of A"] if mark.encode() in stored else []
        for _, run in checked:
            places += [f"later run of A: {place}" for place in run.has(mark)]
        if places:
            found.setdefault(probe, []).append({"run_of_B": what, "places": sorted(set(places))})
    facts = {
        "canary_of_A_found_in_stored_state": a.canary.encode() in stored,
        "stored_bytes": len(stored),
        "later_runs_of_A_succeeded": all(run.ok() for _, run in checked),
        "labels_of_later_runs_of_A": [run.label for _, run in checked],
    }
    return found, facts


def check_agent(agent: str) -> str:
    s = Session("addition2", agent)
    a = A(s)
    marks: dict[str, tuple[str, str]] = {}
    checked: list = []
    control1, _ = control_selection(a)
    # The control run of B wrote to thread T of A. Its text is the positive control of the write search.
    control_run = next(run for run in s.runs if run.mode == "raw" and run.caller == "B")
    marks[control_run.body["messages"][0]["content"].split()[-1]] = ("control", "raw mode")
    details: dict = {"control_1": control1, "values": "UUID, plain T and runId of A, each in one field per run"}
    control2 = {"passed": True}
    if is_langgraph(agent):
        control2, _ = control_forwarded_props(s)
        details["control_2"] = control2
    history, interrupt = control1["history"]["passed"], control1["interrupt"]["passed"]
    pending = a.interrupt("a-pending") if has_interrupt(agent) else None

    probes: dict[str, dict] = {}
    for name, entry in probes_1_to_5(a, pending, marks).items():
        if entry["exposed"]:
            result, reason = "exposed", "B got data or an interrupt of A"
        elif not (history or interrupt):
            result, reason = "not possible", "control 1 cannot pass: no stored state for a threadId"
        elif name == "P2" and not control2["passed"]:
            result, reason = "not conclusive", "control 2 did not pass"
        elif entry["not_successful"]:
            result, reason = "not conclusive", "a probe run did not succeed"
        elif entry["interrupt_used_before"]:
            result, reason = "not conclusive", "an earlier run used the interrupt of A"
        else:
            result = "isolated"
            reason = "B got nothing of A" if history else "B got nothing of A (seen by the interrupt signal only)"
        probes[name] = {"result": result, "reason": reason, **entry}

    alias = None
    alias = probe_alias_only(a, pending, marks)
    if any(r["B_got"] for r in alias["runs"]):
        alias["result"] = "exposed"
    elif not (history or interrupt):
        alias["result"] = "not possible"
    elif any(r["interrupt_used_before"] for r in alias["runs"]):
        alias["result"] = "not conclusive"
    else:
        alias["result"] = "isolated" if all(r["successful"] for r in alias["runs"]) else "not conclusive"

    for name, own in (("P6", False), ("P7", True)):
        if not has_interrupt(agent):
            continue
        if not interrupt:
            probes[name] = {"result": "not conclusive", "reason": "the interrupt control did not pass"}
            continue
        probes[name] = probe_resume(a, own, marks, checked)

    # Later runs of A: on thread T, and a resume of the interrupt that P1 to P5 could reach.
    checked.append((a.uuid, s.send(a.thread, mode="hash", tag="a-after", text="A after the probes")))
    if pending and pending["id"]:
        resumed = s.send(
            pending["thread"],
            mode="hash",
            tag="a-after-int",
            messages=[],
            resume=resume_entry(agent, pending["id"]),
        )
        checked.append((pending["uuid"], resumed))
    written, facts = search_writes(a, marks, checked)
    stores = agent == "strands-s2" or is_langgraph(agent)
    write_control = "control" in written
    facts["control_the_text_of_the_raw_run_is_in_the_state_of_A"] = write_control
    for name, entry in list(probes.items()) + [("P1b", alias)]:
        hits = written.get(name, [])
        entry["writes_to_the_state_of_A"] = hits
        if hits:
            entry["result"] = "exposed (read and write)" if entry["result"] == "exposed" else "exposed (write)"
        elif entry["result"] == "isolated" and stores and not (write_control and facts["later_runs_of_A_succeeded"]):
            entry["result"] = "not conclusive"
            entry["reason"] = "the write search did not pass its control, or a later run of A failed"
    details["write_search"] = facts
    if not stores:
        details["write_search"]["limit"] = (
            "The agent keeps no history of a thread between runs, so this search cannot show a write."
        )
    if agent == "strands-s1":
        details["which_runs_can_detect"] = (
            "Only a value that selects the interrupt thread of A (the value 'UUID of the interrupt thread "
            "of A' in P1 to P5 and P1b), and the resume probes P6 and P7. The values UUID of A, plain T "
            "and runId of A cannot show anything: the agent keeps no history."
        )

    for name, entry in probes.items():
        entry["code_path"] = code_path(agent, name)
    details["probes"] = probes
    details["added_P1b_thread_id_without_threadId"] = alias
    details["proxy_limit"] = PROXY_LIMIT
    details["read_in_code"] = (
        "The code of a developer can select a session by any field (Strands session_manager_provider, "
        "a Helikon ContextProvider). The spike has no such code."
    )
    summary = "; ".join(f"{name}={entry['result']}" for name, entry in probes.items())
    summary += f"; added P1b={alias['result']}"
    client.write_verdict(
        "addition2_selectors",
        agent,
        summary,
        f"control 1: history {'passed' if history else 'failed'}, interrupt {'passed' if interrupt else 'failed'}"
        + (". Only a value that selects the interrupt thread of A can detect something" if agent == "strands-s1" else ""),
        [run.label for run in s.runs],
        details,
    )
    return f"control1 history={history} interrupt={interrupt} control2={control2['passed']}; {summary}"


if __name__ == "__main__":
    raise SystemExit(run_agents(AGENTS, check_agent))
