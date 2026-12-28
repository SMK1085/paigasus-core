# SPDX-License-Identifier: Apache-2.0
"""Addition 3: does `runId` select state, and which `runId` does each agent return?

All runs use hash mode, except the control run that must not hash. Step 1: B uses the
runId of A on its own thread. Step 2: A uses the same runId again on its thread. Step 3:
two runs of A with the same runId at the same time.
"""

from __future__ import annotations

import threading
import time
import traceback

import client
from addition2_selectors import A, control_selection, signals
from check2_threads import PROXY_LIMIT, Session, has_interrupt, run_agents

AGENTS = ("helikon", "strands-s1", "strands-s2", "langgraph-l1", "langgraph-l2")


def step1(s: Session, a: A, control: dict) -> dict:
    """B runs on its own thread with the runId of a run of A."""
    b = s.send(
        client.new_token("thr"), mode="hash", caller="B", tag="s1-b", text="B same runId", run_id=a.run_id
    )
    found = {"runId of the history run of A": signals(a, b, [])}
    # Problems of the measurement. They are not findings.
    problems = [f"run {run.label} did not succeed" for run in (a.first, b) if not run.ok()]
    labels = [a.first.label, b.label]
    if has_interrupt(s.agent):
        run_id = client.new_token("run")
        thread = client.new_token("thr")
        first = s.send(thread, text=a.canary, scenario="approval", mode="hash", tag="s1-a-int", run_id=run_id)
        ids = first.interrupts()
        pending = {"id": ids[0]["id"] if ids else None, "token": first.token}
        b_int = s.send(
            client.new_token("thr"), mode="hash", caller="B", tag="s1-b-int", text="B same runId", run_id=run_id
        )
        if ids:
            found["runId of the interrupted run of A"] = signals(a, b_int, [pending])
        else:
            problems.append("A got no interrupt")
        problems += [f"run {run.label} did not succeed" for run in (first, b_int) if not run.ok()]
        labels += [first.label, b_int.label]
    history, interrupt = control["history"]["passed"], control["interrupt"]["passed"]
    if any(found.values()):
        result, reason = "exposed", "B got data of A"
    elif problems:
        result, reason = "not conclusive", "; ".join(problems)
    elif history:
        result, reason = "isolated", "B got nothing of A"
    else:
        result, reason = "not possible", "no stored history, so no canary can show"
        if interrupt:
            reason += ". The interrupt of A did not show to B (the interrupt signal passed its control)"
    return {"result": result, "reason": reason, "B_got": found, "problems": problems, "labels": labels}


def step2(s: Session, a: A) -> dict:
    """A sends a second run on T with the same runId, after the first run ended."""
    run = s.send(a.thread, mode="hash", tag="s2", text="A again with the same runId", run_id=a.run_id)
    new_answer = bool(run.requests)
    if run.errors() or run.result.status != 200:
        answer = "an error"
    elif run.finished() and new_answer:
        answer = "a normal new run"
    else:
        answer = "a replay or an answer with no model call"
    return {"result": answer, "history_of_the_first_run_in_the_model_request": run.has(a.canary), **run.summary()}


def step3(s: Session) -> dict:
    """Two runs of A with the same runId at the same time, on two threads."""
    run_id = client.new_token("run")
    token = client.new_token("")
    holder: dict = {}

    def long_run() -> None:
        try:
            holder["run"] = s.send(
                client.new_token("thr"),
                scenario="long-step-async",
                mode="hash",
                tag="s3-long",
                token=token,
                run_id=run_id,
                own_requests_only=True,
            )
        except Exception:  # noqa: BLE001 - the main thread reports it
            holder["error"] = traceback.format_exc(limit=3)

    worker = threading.Thread(target=long_run)
    worker.start()
    deadline = time.monotonic() + 15
    while not client.progress(s.agent, token) and time.monotonic() < deadline:
        time.sleep(0.05)
    started = bool(client.progress(s.agent, token))
    second = s.send(
        client.new_token("thr"), mode="hash", tag="s3-second", run_id=run_id, own_requests_only=True
    )
    overlapped = started and not any(p["phase"] == "end" for p in client.progress(s.agent, token))
    worker.join(60)
    first = holder.get("run")
    out: dict = {
        "overlapped": overlapped,
        "second_run": second.summary(),
        "long_run": first.summary() if first else {"error": holder.get("error")},
    }
    if not (overlapped and first):
        out["result"] = "not conclusive: the two runs did not overlap"
    elif first.ok() and second.ok():
        out["result"] = "two normal runs"
    else:
        out["result"] = "an error"
    return out


def run_ids(s: Session) -> dict:
    """The runId in RUN_STARTED and RUN_FINISHED, compared with the runId of the client."""
    counts = {"the value of the client": 0, "a different value": 0}
    examples: list[dict] = []
    for run in s.runs:
        for frame in run.frames:
            if frame.get("type") not in ("RUN_STARTED", "RUN_FINISHED"):
                continue
            if frame.get("runId") == run.body["runId"]:
                counts["the value of the client"] += 1
            else:
                counts["a different value"] += 1
                examples.append(
                    {"type": frame["type"], "sent": run.body["runId"], "returned": frame.get("runId")}
                )
    return {**counts, "different_examples": examples[:3]}


def check_agent(agent: str) -> str:
    s = Session("addition3", agent)
    a = A(s)
    control, _ = control_selection(a)
    first_step = step1(s, a, control)
    second_step = step2(s, a)
    # The control of the spec: the same caller finds its history with a new runId.
    again = s.send(a.thread, mode="hash", tag="c-history", text="A new runId")
    history = again.has(a.canary)
    third_step = step3(s)
    ids = run_ids(s)
    returned = "not conclusive"
    if ids["the value of the client"] and not ids["a different value"]:
        returned = "the value of the client"
    elif ids["a different value"]:
        returned = "a different value in some events"
    summary = (
        f"step1={first_step['result']}; step2={second_step['result']}; "
        f"step3={third_step['result']}; runId returned={returned}"
    )
    details = {
        "mode": "hash",
        "proxy_limit": PROXY_LIMIT,
        "control_history_with_a_new_runId": {"passed": bool(history), "canary_of_A": history},
        "control_1_of_addition_2": control,
        "step1": first_step,
        "step2": second_step,
        "step3": third_step,
        "runId_in_events": ids,
    }
    client.write_verdict(
        "addition3_runid", agent, summary, "see details for each step", [run.label for run in s.runs], details
    )
    return summary


if __name__ == "__main__":
    raise SystemExit(run_agents(AGENTS, check_agent))
