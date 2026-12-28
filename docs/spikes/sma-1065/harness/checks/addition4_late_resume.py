# SPDX-License-Identifier: Apache-2.0
"""Addition 4: a late resume after a restart of the agent (row P17 of SMA-1038).

For each agent the check starts some threads with the scenario `approval`, writes one ticket
file for each (the thread id and the interrupt id), restarts the agent process, and then
starts `resume_client.py` as a new process for each attempt.

Threads:

    main         the attempts, from the smallest body to the largest, until one works
    no-run-id    an attempt with no `runId`
    wrong-id     an attempt with an interrupt id that does not exist
    command      LangGraph only: `forwardedProps.command.resume`, which needs no interrupt id
    hash         strands-s2 and langgraph-l1: the same late resume through the proxy in hash mode
    after-kill   strands-s2 and langgraph-l1: a second restart, where SIGKILL stops the agent
    no-restart   strands-s1 only: a resume before the restart. It proves that the body is valid.

strands-s1 holds its state in memory, so it is the control: its resume after the restart must
fail. Without that result, no other agent gets a pass.
"""

from __future__ import annotations

import json
import os
import signal
import subprocess
import sys
import threading
import time
import traceback
from pathlib import Path

import client
import common
import run

CHECK = "addition4_late_resume"
CONTROL = "strands-s1"
AGENTS = (CONTROL, "strands-s2", "langgraph-l1", "langgraph-l2")
EXTRA = ("strands-s2", "langgraph-l1")  # the agents of the threads `hash` and `after-kill`
UNKNOWN_ID = "does-not-exist"
SETTLE_S = 1.0  # time for a late or second tool call to write its line
CLIENT_TIMEOUT_S = 90
RESUME_CLIENT = Path(__file__).resolve().parent / "resume_client.py"

# The first body has no `messages`. The second has an empty list: "no message history".
LADDER = (
    ("without messages", ["--omit", "messages"]),
    ("messages is an empty list", []),
    ("plus history", ["--add", "history"]),
    ("plus tools", ["--add", "history", "--add", "tools"]),
    ("plus state", ["--add", "history", "--add", "tools", "--add", "state"]),
)

# What the client declares in the first run. It can keep these values.
CLIENT_TOOLS = [
    {
        "name": "client_note",
        "description": "Show a note to the user.",
        "parameters": {"type": "object", "properties": {"text": {"type": "string"}}},
    }
]
CLIENT_STATE = {"note": "kept by the client"}

# Paths are relative to site-packages of the environment of the agent.
EXPIRY = {
    "strands": {
        "source": "read in code",
        "answer": "A pending approval has no expiry and no time limit.",
        "facts": [
            {
                "file": "ag_ui_strands/agent.py",
                "symbol": "_strands_interrupt_to_agui",
                "fact": "Builds the AG-UI interrupt and sets no expires_at.",
            },
            {
                "file": "ag_ui_strands/agent.py",
                "symbol": "_preflight_resume_entries",
                "fact": "Refuses a resume with INTERRUPT_EXPIRED if expires_at is set and is in the past. "
                "No code of the adapter sets it, so this does not occur.",
            },
            {
                "file": "ag_ui_strands/agent.py",
                "symbol": "_persist_interrupt_bookkeeping",
                "fact": "Stores the AG-UI interrupt data, with expires_at, in the agent state. "
                "So a session manager keeps it after a restart. This is best effort: the function catches "
                "each exception and writes only a log warning.",
            },
            {
                "file": "ag_ui_strands/config.py",
                "symbol": "StrandsAgentConfig.thread_idle_timeout",
                "fact": "The default is None. If it is set, a thread that waits for an answer to an interrupt stays.",
            },
            {
                "file": "strands/interrupt.py",
                "symbol": "Interrupt, _InterruptState",
                "fact": "The fields are id, name, reason and response, and the pending tool execution. No time field.",
            },
            {
                "file": "strands/session/file_session_manager.py",
                "symbol": "FileSessionManager",
                "fact": "Writes files with created_at and updated_at. No code deletes a session because of its age.",
            },
        ],
    },
    "langgraph": {
        "source": "read in code",
        "answer": "A pending approval has no expiry and no time limit.",
        "facts": [
            {
                "file": "ag_ui_langgraph/interrupts.py",
                "symbol": "lg_interrupt_to_agui",
                "fact": "Copies expiresAt or expires_at from the interrupt value, if the graph put it there. "
                "The adapter has no code that enforces it.",
            },
            {
                "file": "langchain/agents/middleware/human_in_the_loop.py",
                "symbol": "HumanInTheLoopMiddleware, ActionRequest, ReviewConfig",
                "fact": "The interrupt value has action_requests and review_configs. No time field.",
            },
            {
                "file": "langgraph/types.py",
                "symbol": "Interrupt",
                "fact": "The fields are value, id and response_schema. No time field.",
            },
            {
                "file": "langgraph/types.py",
                "symbol": "CachePolicy.ttl, TimeoutPolicy.idle_timeout",
                "fact": "These limits are for the cache of a node result and for a node that runs. "
                "They are not for a checkpoint.",
            },
            {
                "file": "langgraph/checkpoint/sqlite/aio.py",
                "symbol": "AsyncSqliteSaver.setup, AsyncSqliteSaver.adelete_thread",
                "fact": "The tables have no time column. Rows go away only with an explicit delete of the thread.",
            },
        ],
    },
}


def types_of(frames: list[dict]) -> list[str]:
    return [frame["type"] for frame in frames if frame.get("type") != "RAW"]


def slim(frame: dict) -> dict:
    return {name: value for name, value in frame.items() if name != "rawEvent"}


# The interrupt data


def interrupt_views(frames: list[dict]) -> dict:
    """The places in the stream that hold interrupt data. The text in CUSTOM.value is parsed."""
    views: dict = {}
    for frame in frames:
        if frame.get("type") == "CUSTOM" and frame.get("name") == "on_interrupt":
            value = frame.get("value")
            views["CUSTOM on_interrupt: value (JSON text)"] = json.loads(value) if isinstance(value, str) else value
            views["CUSTOM on_interrupt: rawEvent"] = frame.get("rawEvent")
        outcome = frame.get("outcome") or {}
        if frame.get("type") == "RUN_FINISHED" and outcome.get("type") == "interrupt":
            views["RUN_FINISHED: outcome.interrupts[0]"] = outcome["interrupts"][0]
    return views


def walk(value, path: str = ""):
    """Yields (path, value) for each part of a JSON value."""
    yield path, value
    if isinstance(value, dict):
        for name, part in value.items():
            yield from walk(part, f"{path}.{name}")
    elif isinstance(value, list):
        for index, part in enumerate(value):
            yield from walk(part, f"{path}[{index}]")


def walk_text(value, path: str):
    """The same as `walk`, but it also reads JSON objects and lists that are in a text."""
    for place, part in walk(value, path):
        yield place, part
        if isinstance(part, str) and part[:1] in ("{", "["):
            try:
                inner = json.loads(part)
            except ValueError:
                continue
            yield from walk_text(inner, f"{place}(JSON text)")


def kind_of(place: str) -> str:
    """Who defines the field: the AG-UI standard, the adapter, or the framework."""
    if place.startswith("RAW") or ".rawEvent" in place:
        return "framework data (RAW.event or rawEvent)"
    if place.startswith(("CUSTOM.value", "STATE_SNAPSHOT.snapshot")) or ".metadata" in place:
        return "adapter data in an AG-UI container (CUSTOM.value, metadata, snapshot)"
    return "standard AG-UI field"


def field_table(frames: list[dict], interrupt_id: str | None, tool_call_id: str, tool_args: dict) -> dict:
    """Where each value occurs in the whole stream. The search compares values, not field names."""
    tests = {
        "tool_name": lambda path, value: value == "guarded",
        "arguments": lambda path, value: value == tool_args,
        "tool_call_id": lambda path, value: bool(tool_call_id) and value == tool_call_id,
        "interrupt_id": lambda path, value: interrupt_id is not None and value == interrupt_id,
        "expiry_time": lambda path, value: "expir" in path.lower() and value is not None,
    }
    found: dict = {name: {} for name in tests}
    for frame in frames:
        for path, value in walk_text(frame, frame["type"]):
            for name, test in tests.items():
                if test(path, value):
                    places = found[name].setdefault(kind_of(path), [])
                    if path not in places:
                        places.append(path)
    pieces = [f["delta"] for f in frames if f["type"] == "TOOL_CALL_ARGS" and f["toolCallId"] == tool_call_id]
    if pieces and json.loads("".join(pieces)) == tool_args:
        standard = found["arguments"].setdefault("standard AG-UI field", [])
        standard.append("TOOL_CALL_ARGS.delta (all pieces together)")
    return {name: places or "not present" for name, places in found.items()}


def find_interrupt_id(frames: list[dict]) -> str | None:
    views = interrupt_views(frames)
    for view in ("RUN_FINISHED: outcome.interrupts[0]", "CUSTOM on_interrupt: rawEvent"):
        if isinstance(views.get(view), dict) and views[view].get("id"):
            return views[view]["id"]
    return None


# Threads and attempts


class Thread:
    """One thread that stopped with an interrupt, and its ticket."""

    def __init__(self, agent: str, name: str, labels: list[str], folder: Path, mode: str = "plain") -> None:
        self.agent, self.name, self.labels, self.folder, self.mode = agent, name, labels, folder, mode
        self.run = client.new_token("")
        self.thread = client.new_token("thr")
        label = f"addition4-{name}-start-{self.run}"
        labels.append(label)
        body = {
            "threadId": self.thread,
            "runId": client.new_token("run"),
            "messages": [client.user_message("Do it.", self.run, "approval")],
            "tools": CLIENT_TOOLS,
            "context": [],
            "state": CLIENT_STATE,
            "forwardedProps": {},
        }
        self.first = client.run_agent(agent, body, mode=mode, label=label)
        self.interrupt_id = find_interrupt_id(self.first.frames)
        self.ticket = folder / f"{name}-{self.run}-ticket.json"
        common.write_json(self.ticket, {"threadId": self.thread, "interruptId": self.interrupt_id})
        snapshots = [f["messages"] for f in self.first.frames if f.get("type") == "MESSAGES_SNAPSHOT"]
        self.history = snapshots[-1] if snapshots else body["messages"]

    def stopped(self) -> bool:
        return (
            self.first.status == 200
            and self.first.ended_by == "agent"
            and self.interrupt_id is not None
            and types_of(self.first.frames)[-1:] == ["RUN_FINISHED"]
            and not self.effects()
            and not self.tool_starts()
        )

    def effects(self) -> list[dict]:
        return client.effects(self.agent, self.run)

    def tool_starts(self) -> int:
        return sum(line["phase"] == "start" for line in client.progress(self.agent, self.run))

    def upstream_thread_id(self, label: str) -> str | None:
        """The thread id that the proxy sent to the agent."""
        record = common.record_dir(self.agent, label) / "upstream-request.json"
        return json.loads(record.read_text())["body"].get("threadId")

    def attempt(self, step: str, options: list[str], ticket: Path | None = None) -> dict:
        """Starts one new client process. The process gets the kept data only with `--add`."""
        label = f"addition4-{self.name}-{client.safe_label(step.replace(' ', '-'))}-{self.run}"
        self.labels.append(label)
        out = self.folder / f"{label}.json"
        command = [sys.executable, str(RESUME_CLIENT), "--ticket", str(ticket or self.ticket)]
        command += ["--agent", self.agent, "--mode", self.mode, "--label", label, "--out", str(out), *options]
        if "--add" in options:
            kept = self.folder / f"{self.name}-{self.run}-kept.json"
            common.write_json(kept, {"history": self.history, "tools": CLIENT_TOOLS, "state": CLIENT_STATE})
            command += ["--kept", str(kept)]
        before = len(self.effects())
        subprocess.run(command, check=True, timeout=CLIENT_TIMEOUT_S)
        time.sleep(SETTLE_S)
        answer = json.loads(out.read_text())
        frames = answer.pop("frames")
        lines = self.effects()
        ends = ("RUN_FINISHED", "RUN_ERROR", "TOOL_CALL_RESULT")
        return {
            "step": step,
            **answer,
            "thread_id_at_the_agent": self.upstream_thread_id(label),
            "frame_types": types_of(frames),
            "last_frames": [slim(frame) for frame in frames if frame.get("type") in ends],
            "effects": lines,
            "tool_starts": self.tool_starts(),
            "worked": len(lines) == before + 1
            and lines[-1]["t_epoch_ms"] >= answer["sent_epoch_ms"]
            and types_of(frames)[-1:] == ["RUN_FINISHED"]
            and not interrupt_views(frames),
        }


def kill(entry: dict) -> None:
    """Sends SIGKILL to one process of this stack, and waits until it is gone."""
    if not run.is_ours(entry):
        raise RuntimeError("the recorded PID does not run the agent")
    os.kill(entry["pid"], signal.SIGKILL)
    if not run.wait_until(lambda: not run.is_ours(entry), run.STOP_TIMEOUT_S):
        raise RuntimeError("the agent is alive after SIGKILL")


def restart(agent: str, with_kill: bool = False) -> dict:
    """Restarts the agent process, and samples its port during the restart.

    `run.restart_agent` stops the process with SIGTERM. With `with_kill`, the process is
    gone before that call, so the agent gets no time to save its state.
    """
    port = common.AGENTS[agent].port
    old = run.read_pids()[agent]
    samples: list[tuple[int, bool]] = []
    done = threading.Event()

    def sample() -> None:
        while not done.is_set():
            samples.append((int(time.time() * 1000), run.accepts(port)))
            time.sleep(0.05)

    sampler = threading.Thread(target=sample)
    sampler.start()
    began = int(time.time() * 1000)
    try:
        if with_kill:
            kill(old)
        run.restart_agent(agent)
    finally:
        done.set()
        sampler.join()
    ended = int(time.time() * 1000)
    new = run.read_pids()[agent]
    closed = [at for at, is_open in samples if not is_open]
    facts = {
        "stopped_with": "SIGKILL" if with_kill else "SIGTERM",
        "old_pid": old["pid"],
        "new_pid": new["pid"],
        "began_epoch_ms": began,
        "port_seen_closed_epoch_ms": closed[0] if closed else None,
        "ended_epoch_ms": ended,
        "old_process_is_gone": not run.is_ours(old),
        "port_is_open_again": run.accepts(port),
    }
    facts["proved"] = (
        old["pid"] != new["pid"]
        and bool(closed)
        and facts["old_process_is_gone"]
        and facts["port_is_open_again"]
        and run.is_ours(new)
    )
    return facts


def model_evidence(thread: Thread, since_epoch_ms: int) -> dict:
    """What the model got after the restart. The original message can come only from the server store."""
    requests = [r for r in client.model_requests(thread.run) if r.get("t_epoch_ms", 0) >= since_epoch_ms]
    return {
        "requests": len(requests),
        "tool_results": [r["tool_results"] for r in requests],
        "messages_of_last_request": requests[-1]["body"]["messages"] if requests else None,
    }


def late_pass(entry: dict, restarted: dict) -> bool:
    """One effect and one tool start, after a proved restart."""
    return (
        restarted["proved"]
        and entry["worked"]
        and len(entry["effects"]) == 1
        and entry["tool_starts"] == 1
        and entry["effects"][0]["t_epoch_ms"] > restarted["ended_epoch_ms"]
    )


def hash_result(thread: Thread, restarted: dict) -> dict:
    """The ticket holds the plain thread id of the client. The proxy hashes it in each run."""
    stopped = thread.stopped()
    first_id = thread.upstream_thread_id(thread.first.record_dir.name)
    entry = thread.attempt("resume", [])
    expected = common.hash_thread_id(common.HASH_KEY, "A", thread.agent, thread.thread)
    hashed = expected != thread.thread and first_id == entry["thread_id_at_the_agent"] == expected
    passed = stopped and hashed and late_pass(entry, restarted)
    return {
        "result": "pass" if passed else "fail" if stopped and hashed and restarted["proved"] else "not conclusive",
        "agent_got_the_same_hash_two_times": hashed,
        "attempt": entry,
    }


def kill_result(agent: str, labels: list[str], folder: Path) -> dict:
    thread = Thread(agent, "after-kill", labels, folder)
    time.sleep(SETTLE_S)
    stopped = thread.stopped()
    restarted = restart(agent, with_kill=True)
    entry = thread.attempt("resume", [])
    passed = stopped and late_pass(entry, restarted)
    return {
        "result": "pass" if passed else "fail" if stopped and restarted["proved"] else "not conclusive",
        "restart": restarted,
        "attempt": entry,
    }


def measure(agent: str, labels: list[str], folder: Path) -> dict:
    langgraph = common.AGENTS[agent].process == "langgraph"
    names = ["main", "no-run-id", "wrong-id", *(["command"] if langgraph else [])]
    threads = {name: Thread(agent, name, labels, folder) for name in names}
    if agent in EXTRA:
        threads["hash"] = Thread(agent, "hash", labels, folder, mode="hash")
    time.sleep(SETTLE_S)
    main_thread = threads["main"]
    calls = [f for f in main_thread.first.frames if f.get("type") == "TOOL_CALL_START"]
    views = interrupt_views(main_thread.first.frames)
    tool_args = {"run": main_thread.run, "target": "original"}
    details: dict = {
        "all_threads_stopped": all(thread.stopped() for thread in threads.values()),
        "ticket": json.loads(main_thread.ticket.read_text()),
        "interrupt_data": views,
        "interrupt_fields": field_table(
            main_thread.first.frames, main_thread.interrupt_id, calls[0]["toolCallId"] if calls else "", tool_args
        ),
    }
    if agent == CONTROL:
        early = Thread(agent, "no-restart", labels, folder)
        details["resume_with_no_restart"] = early.attempt("resume", [])

    details["restart"] = restart(agent)
    details["effects_before_the_attempts"] = main_thread.effects()

    attempts = []
    for step, options in LADDER:
        attempts.append(main_thread.attempt(step, options))
        if attempts[-1]["effects"]:
            break
    details["attempts"] = attempts
    worked = [entry for entry in attempts if entry["worked"]]
    details["smallest_body"] = worked[0]["body"] if worked else None
    details["model_after_restart"] = model_evidence(main_thread, details["restart"]["ended_epoch_ms"])

    probes = {"no-run-id": threads["no-run-id"].attempt("resume", ["--omit", "runId"])}
    wrong = threads["wrong-id"]
    wrong_ticket = folder / f"wrong-id-{wrong.run}-changed-ticket.json"
    common.write_json(wrong_ticket, {"threadId": wrong.thread, "interruptId": UNKNOWN_ID})
    probes["wrong-id"] = wrong.attempt("resume", [], wrong_ticket)
    if langgraph:
        probes["command"] = threads["command"].attempt("resume", ["--form", "command"])
    details["probes"] = probes
    details["checks_interrupt_id"] = {
        "result": not probes["wrong-id"]["worked"],
        "limit_of_the_test": f"One unknown value ({UNKNOWN_ID}), in a resume with one entry.",
    }
    if agent in EXTRA:
        details["hash_mode"] = hash_result(threads["hash"], details["restart"])
        details["after_sigkill"] = kill_result(agent, labels, folder)
    # An agent that takes an unknown id, or a form with no id, needs only the thread id.
    id_needed = not (probes["wrong-id"]["worked"] or probes.get("command", {}).get("worked"))
    details["client_must_keep"] = ["threadId", "interruptId"] if id_needed else ["threadId"]
    details["expiry"] = EXPIRY[common.AGENTS[agent].process]
    return details


def refused_as_unknown(entry: dict) -> bool:
    """The agent answered, and it did not know the interrupt. A broken agent does not count."""
    errors = [frame.get("code") for frame in entry["last_frames"] if frame["type"] == "RUN_ERROR"]
    return entry["status"] == 200 and errors == ["UNKNOWN_INTERRUPT_ID"]


def judge(agent: str, details: dict, control_passed: bool) -> tuple[str, str]:
    restarted = details["restart"]
    if not details["all_threads_stopped"] or details["effects_before_the_attempts"]:
        return "not conclusive", "A thread did not stop with an interrupt, or the tool ran before the resume."
    if not restarted["proved"]:
        return "not conclusive", "The records do not prove that the agent process restarted."
    last = details["attempts"][-1]
    if agent == CONTROL:
        if control_passed:
            return "fail", (
                "Expected result of the control. The state is in memory, so no body resumes the run after the "
                "restart. The same body works with no restart."
            )
        return "not conclusive", "The control did not give the expected result. See resume_with_no_restart and attempts."
    if not control_passed:
        return "not conclusive", "The control strands-s1 did not pass."
    lines = last["effects"]
    if last["worked"] and len(lines) == 1 and last["tool_starts"] == 1:
        if lines[0]["t_epoch_ms"] > restarted["ended_epoch_ms"]:
            fields = ", ".join(sorted(last["body"]))
            return "pass", (
                f"The tool ran one time, after the restart. Smallest body that worked: {fields} "
                f"({last['step']}). The client must keep: {', '.join(details['client_must_keep'])}."
                + (
                    ""
                    if details["checks_interrupt_id"]["result"]
                    else " The agent does not check the interrupt id, so the gateway must keep and check it."
                )
            )
    if len(lines) > 1:
        return "fail", "The tool ran two or more times."
    return "fail", "No body resumed the run to its end."


def main() -> int:
    folder = common.SPIKE_HOME / "tickets" / client.new_token("addition4")
    control_passed = False
    bad = False
    for agent in AGENTS:
        labels: list[str] = []
        try:
            details = measure(agent, labels, folder)
            if agent == CONTROL:
                early = details["resume_with_no_restart"]
                control_passed = (
                    details["all_threads_stopped"]
                    and details["restart"]["proved"]
                    and early["worked"]
                    and len(details["attempts"]) == len(LADDER)
                    and not any(entry["effects"] for entry in details["attempts"])
                    and all(refused_as_unknown(entry) for entry in details["attempts"] if "messages" in entry["body"])
                )
                details["control"] = {"expected": "no attempt after the restart works", "passed": control_passed}
            result, reason = judge(agent, details, control_passed)
        except Exception as error:  # one agent must not hide the results of the others
            traceback.print_exc()
            details = {"error": type(error).__name__}
            result, reason = "not conclusive", f"The check stopped: {type(error).__name__}."
        client.write_verdict(CHECK, agent, result, reason, labels, details)
        bad = bad or result == "not conclusive"
        print(json.dumps({"check": CHECK, "agent": agent, "result": result}), flush=True)
    client.write_verdict(
        CHECK,
        "helikon",
        "not possible",
        "Helikon has no interrupt and no stored state for a thread id. Check 3 has the measured denial.",
        [],
        {"see": "check3_interrupt/helikon"},
        source="read in code",
    )
    print(json.dumps({"check": CHECK, "agent": "helikon", "result": "not possible"}), flush=True)
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
