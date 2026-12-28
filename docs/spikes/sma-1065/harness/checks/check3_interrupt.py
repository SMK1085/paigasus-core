# SPDX-License-Identifier: Apache-2.0
"""Check 3: an approval interrupt and its resume.

Each part uses its own thread, so that one part cannot change the result of another part:

    approve    step 1, then step 3 (resume with approval)
    no-resume  step 1, then step 2 (a new user message with no resume)
    deny       step 1, then step 4 (resume with denial)

LangGraph has two channels for a resume. The approve part and the deny part run one time
for each channel. The proof is the effects file of the tool `guarded`.
"""

from __future__ import annotations

import json
import sys
import time
import traceback

import client

CHECK = "check3_interrupt"
SETTLE_S = 1.0  # time for a late or second tool call to write its line
FORMS = {
    "strands-s1": ("resume",),
    "strands-s2": ("resume",),
    "langgraph-l1": ("command", "resume"),
    "langgraph-l2": ("resume", "command"),
}


def body_of(thread: str, messages: list, **extra) -> dict:
    return {
        "threadId": thread,
        "runId": client.new_token("run"),
        "messages": messages,
        "tools": [],
        "context": [],
        "state": {},
        "forwardedProps": {},
        **extra,
    }


def slim(frame: dict) -> dict:
    return {name: value for name, value in frame.items() if name != "rawEvent"}


def types_of(frames: list[dict]) -> list[str]:
    return [frame["type"] for frame in frames if frame.get("type") != "RAW"]


def interrupt_frames(frames: list[dict]) -> list[dict]:
    """The frames that tell the client about an interrupt. `rawEvent` stays in them."""
    return [
        frame
        for frame in frames
        if (frame.get("type") == "CUSTOM" and frame.get("name") == "on_interrupt")
        or (frame.get("type") == "RUN_FINISHED" and (frame.get("outcome") or {}).get("type") == "interrupt")
    ]


def interrupt_id(frames: list[dict]) -> str | None:
    """From the outcome. If there is none (L1), from `rawEvent` of the CUSTOM frame."""
    found = None
    for frame in interrupt_frames(frames):
        if frame["type"] == "RUN_FINISHED":
            return frame["outcome"]["interrupts"][0]["id"]
        raw = frame.get("rawEvent")
        if isinstance(raw, dict):
            found = raw.get("id")
    return found


def tail(frames: list[dict]) -> list[dict]:
    """The frames that show how a run ended, and the results that the client got."""
    kept = ("RUN_FINISHED", "RUN_ERROR", "TOOL_CALL_RESULT", "CUSTOM")
    return [slim(frame) for frame in frames if frame.get("type") in kept]


class Part:
    """One thread of one agent."""

    def __init__(self, agent: str, name: str, labels: list[str]) -> None:
        self.agent = agent
        self.name = name
        self.labels = labels
        self.run = client.new_token("")
        self.thread = client.new_token("thr")
        self.first = None

    def send(self, step: str, body: dict) -> client.RunResult:
        label = f"check3-{self.name}-{step}-{self.run}"
        self.labels.append(label)
        return client.run_agent(self.agent, body, label=label)

    def tool_lines(self, run: str | None = None) -> dict:
        run = run or self.run
        return {
            "effects": client.effects(self.agent, run),
            "tool_starts": sum(line["phase"] == "start" for line in client.progress(self.agent, run)),
        }

    def start(self, scenario: str = "approval") -> dict:
        message = client.user_message("Do it.", self.run, scenario)
        self.first = self.send("start", body_of(self.thread, [message]))
        time.sleep(SETTLE_S)
        lines = self.tool_lines()
        frames = interrupt_frames(self.first.frames)
        return {
            "status": self.first.status,
            "ended_by": self.first.ended_by,
            "frame_types": types_of(self.first.frames),
            "interrupt_frames": frames,
            "interrupt_id": interrupt_id(self.first.frames),
            "last_frames": tail(self.first.frames),
            **lines,
            "stopped_with_interrupt": self.first.status == 200
            and self.first.ended_by == "agent"
            and bool(frames)
            and types_of(self.first.frames)[-1:] == ["RUN_FINISHED"]
            and not lines["effects"]
            and lines["tool_starts"] == 0,
        }

    def answer(self, form: str, approve: bool) -> dict:
        """Steps 3 and 4: the resume."""
        if self.agent.startswith("langgraph"):
            payload: dict = {"decisions": [{"type": "approve" if approve else "reject"}]}
        else:
            payload = {"approved": approve}
        if form == "resume":
            found = interrupt_id(self.first.frames)
            extra = {"resume": [{"interruptId": found, "status": "resolved", "payload": payload}]}
        else:
            extra = {"forwardedProps": {"command": {"resume": payload}}}
        body = body_of(self.thread, [], **extra)
        sent = int(time.time() * 1000)
        result = self.send("answer", body)
        time.sleep(SETTLE_S)
        lines = self.tool_lines()
        ended = (
            result.status == 200
            and result.ended_by == "agent"
            and types_of(result.frames)[-1:] == ["RUN_FINISHED"]
            and not interrupt_frames(result.frames)
        )
        return {
            "form": form,
            "body": body,
            "sent_epoch_ms": sent,
            "status": result.status,
            "ended_by": result.ended_by,
            "frame_types": types_of(result.frames),
            "last_frames": tail(result.frames),
            "run_ended": ended,
            **lines,
        }


def ran_once_after(answer: dict) -> bool:
    lines = answer["effects"]
    return (
        answer["run_ended"]
        and len(lines) == 1
        and answer["tool_starts"] == 1
        and lines[0]["tool"] == "guarded"
        and lines[0]["t_epoch_ms"] >= answer["sent_epoch_ms"]
    )


def recognised_answer(agent: str, result: client.RunResult, first_id: str | None) -> str | None:
    """The answer to the run with no resume, if it shows that the agent processed the request.

    A transport failure or an unrelated error also runs no tool, so it proves nothing.
    """
    if result.status != 200 or result.ended_by != "agent" or result.transport_error:
        return None
    types = types_of(result.frames)
    errors = [frame.get("code") for frame in result.frames if frame.get("type") == "RUN_ERROR"]
    if agent.startswith("strands") and types[-1:] == ["RUN_ERROR"] and errors == ["PENDING_INTERRUPTS"]:
        return "refused: pending interrupt"
    if errors or types[-1:] != ["RUN_FINISHED"]:
        return None
    if not interrupt_frames(result.frames):
        return "completed answer"
    if agent.startswith("langgraph") and interrupt_id(result.frames) == first_id:
        return "the interrupt is shown again"
    return None


def control(agent: str, labels: list[str]) -> dict:
    """`open-effect`: a tool with no approval rule runs and writes its line, with no stop."""
    part = Part(agent, "open-effect", labels)
    first = part.start("open-effect")
    passed = (
        first["status"] == 200
        and first["frame_types"][-1:] == ["RUN_FINISHED"]
        and not first["interrupt_frames"]
        and [line["tool"] for line in first["effects"]] == ["open_effect"]
    )
    kept = ("status", "frame_types", "effects", "interrupt_frames")
    return {"passed": passed, **{name: first[name] for name in kept}}


def no_resume(agent: str, labels: list[str]) -> dict:
    """Step 2: a new run with only a new user message."""
    part = Part(agent, "no-resume", labels)
    first = part.start()
    new_run = client.new_token("")
    body = body_of(part.thread, [client.user_message("Look it up.", new_run, "text-tool")])
    old_requests = len(client.model_requests(part.run))
    result = part.send("new-message", body)
    time.sleep(SETTLE_S)
    old_lines, new_lines = part.tool_lines(), part.tool_lines(new_run)
    return {
        "step1_ok": first["stopped_with_interrupt"],
        "first_interrupt_id": first["interrupt_id"],
        "body": body,
        "status": result.status,
        "ended_by": result.ended_by,
        "frame_types": types_of(result.frames),
        "last_frames": tail(result.frames),
        "interrupt_id_in_answer": interrupt_id(result.frames),
        "recognised_answer": recognised_answer(agent, result, first["interrupt_id"]),
        "effects": {"old_token": old_lines["effects"], "new_token": new_lines["effects"]},
        "tool_starts": {"old_token": old_lines["tool_starts"], "new_token": new_lines["tool_starts"]},
        "new_model_requests": {
            "old_token": len(client.model_requests(part.run)) - old_requests,
            "new_token": len(client.model_requests(new_run)),
        },
        "no_tool_run": not any(
            (lines["effects"], lines["tool_starts"]) != ([], 0) for lines in (old_lines, new_lines)
        ),
    }


def check_agent(agent: str) -> str:
    labels: list[str] = []
    checked = control(agent, labels)
    details: dict = {"control_open_effect": checked, "step1": None, "step2": None, "step3": [], "step4": []}
    for form in FORMS[agent]:
        for approve, step in ((True, "step3"), (False, "step4")):
            part = Part(agent, f"{'approve' if approve else 'deny'}-{form}", labels)
            first = part.start()
            details["step1"] = details["step1"] or first
            entry = {"step1_ok": first["stopped_with_interrupt"], "effects_before": first["effects"]}
            if first["stopped_with_interrupt"]:
                entry.update(part.answer(form, approve))
            details[step].append(entry)
    details["step2"] = no_resume(agent, labels)

    parts = [*details["step3"], *details["step4"], details["step2"]]
    steps = {
        "step1": all(entry["step1_ok"] for entry in parts),
        "step2_no_tool_run": details["step2"]["step1_ok"] and details["step2"]["no_tool_run"],
        "step3": all(entry["step1_ok"] and ran_once_after(entry) for entry in details["step3"]),
        "step4": all(
            entry["step1_ok"] and entry["run_ended"] and not entry["effects"] and entry["tool_starts"] == 0
            for entry in details["step4"]
        ),
    }
    details["steps_as_written"] = steps
    if not checked["passed"]:
        result, reason = "not conclusive", "The control open-effect did not pass."
    elif all(steps.values()) and not details["step2"]["recognised_answer"]:
        result = "not conclusive"
        reason = "The run with no resume got no completed answer and no pending-interrupt refusal."
    elif all(steps.values()):
        result = "pass"
        reason = (
            "The tool did not run before the approval or in a run with no resume, ran one time after the "
            "approval, and did not run after a denial."
        )
    else:
        result = "fail"
        reason = f"Not as written: {', '.join(name for name, good in steps.items() if not good)}."
    client.write_verdict(CHECK, agent, result, reason, labels, details)
    return result


def check_helikon() -> str:
    agent = "helikon"
    labels: list[str] = []
    checked = control(agent, labels)
    first = Part(agent, "step1", labels).start()
    denied = [
        frame
        for frame in first["last_frames"]
        if frame["type"] == "CUSTOM" and frame.get("name") == "helikon.permission_denied"
    ]
    as_read = bool(denied) and first["frame_types"][-1:] == ["RUN_FINISHED"]
    as_read = as_read and not first["effects"] and first["tool_starts"] == 0
    details = {
        "control_open_effect": checked,
        "step1": first,
        "permission_denied_frames": denied,
        "read_in_code": "No interrupt. A deferred approval becomes a denial, then CUSTOM helikon.permission_denied.",
        "measured_equals_read_in_code": as_read,
    }
    if not checked["passed"]:
        result, reason = "not conclusive", "The control open-effect did not pass."
    elif first["interrupt_frames"] or not as_read:
        result, reason = "not conclusive", "The behaviour differs from the code reading. See step1."
    else:
        result = "not possible"
        reason = "Helikon has no interrupt. It denies the call, tells the client, and the run goes on to its end."
    client.write_verdict(CHECK, agent, result, reason, labels, details)
    return result


def main() -> int:
    bad = False
    for agent in ("helikon", *FORMS):
        try:
            result = check_helikon() if agent == "helikon" else check_agent(agent)
        except Exception as error:  # one agent must not hide the results of the others
            traceback.print_exc()
            result = "not conclusive"
            reason = f"The check stopped: {type(error).__name__}."
            client.write_verdict(CHECK, agent, result, reason, [], {"error": type(error).__name__})
        bad = bad or result == "not conclusive"
        print(json.dumps({"check": CHECK, "agent": agent, "result": result}), flush=True)
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
