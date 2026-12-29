# SPDX-License-Identifier: Apache-2.0
"""Test 3: the stub holds `tools/call` for 30, 60, 120 and 180 s.

Each time runs in three answer forms: JSON, SSE with no byte, SSE with a progress
notification (or a comment) each 10 s. The agents with "short" in the name are the
control: their client timeout is 10 s, so each held call must fail there. One more hold of
330 s shows a default limit above 180 s. All runs are at the same time.
"""

from __future__ import annotations

import sys
import time
from concurrent.futures import ThreadPoolExecutor

import client
import dlib

CHECK = "d3_hold"
TIMES = (30, 60, 120, 180)
MODES = ("json", "sse", "progress")
AGENTS = ("strands-d", "langgraph-d", "strands-d-short", "langgraph-d-short")
LONGEST = 330


def start(agent: str, seconds: int, mode: str) -> dict:
    run, token = client.new_token(""), dlib.new_delegation(agent, CHECK)
    result = dlib.run_agent(agent, dlib.body(client.new_token("thr"), run, f"agentb-hold-{seconds}-{mode}"),
                            token, f"d3-{seconds}-{mode}-{run}", timeout_s=seconds + 60)
    return {"agent": agent, "seconds": seconds, "mode": mode, "run": run, "token": token, "result": result}


def evaluate(job: dict) -> dict:
    """Reads the records after each hold ended, so that a late end of a call is visible."""
    run, token, result, seconds = job["run"], job["token"], job["result"], job["seconds"]
    calls = dlib.stub_calls(run)
    errors = [e for e in result["events"] if e.get("type") == "RUN_ERROR"]
    tool_events = [e.get("content") for e in result["events"] if e.get("type") == "TOOL_CALL_RESULT"]
    seen = dlib.tool_results_seen_by_model(run)
    return {
        "hold_s": seconds, "mode": job["mode"], "run": run, "run_seconds": result["seconds"],
        "last_event": (dlib.event_types(result) or [None])[-1],
        "run_error": [{k: e.get(k) for k in ("message", "code")} for e in errors],
        "client_error": result["error"],
        "tool_result_events": tool_events,
        "tool_results_seen_by_model": seen,
        "model_requests": len(client.model_requests(run)),
        "stub_calls": [{"outcome": c.get("outcome"), "held_s": c.get("held_s"),
                        "keep_alives": c.get("keep_alives"), "progress_token": c.get("progress_token"),
                        "right_token": dlib.sent_token(c) == token} for c in calls],
        "call_count": len(calls),
        "passed": len(calls) == 1 and calls[0].get("outcome") == "answered"
                  and any(f"B done after {seconds} s" in str(b) for b in seen),
    }


def follow_up_works(job: dict) -> bool:
    """True only when the call reached the stub, got an answer, and the run ended with no error."""
    calls = dlib.stub_calls(job["run"])
    result = job["result"]
    return (bool(calls) and calls[0].get("outcome") == "answered" and not result["error"]
            and not any(e.get("type") == "RUN_ERROR" for e in result["events"]))


if __name__ == "__main__":
    jobs = [(a, s, m) for a in AGENTS for s in TIMES for m in MODES if "short" not in a or s <= 60]
    jobs += [(a, LONGEST, m) for a in AGENTS[:2] for m in MODES]
    with ThreadPoolExecutor(len(jobs)) as pool:
        started = list(pool.map(lambda job: start(*job), jobs))
    time.sleep(5)  # the longest run waits 60 s more than its hold, so each stub call ended
    rows = [(job["agent"], evaluate(job)) for job in started]
    usable = {}
    for agent in AGENTS:  # does a call of B still work after the failed calls?
        job = start(agent, 0, "json")
        usable[agent] = {"works": follow_up_works(job),
                         "tool_result": [e.get("content") for e in job["result"]["events"] if e.get("type") == "TOOL_CALL_RESULT"]}
    all_ok = True
    for agent in AGENTS:
        mine = [row for name, row in rows if name == agent]
        longest = {m: max([r["hold_s"] for r in mine if r["mode"] == m and r["passed"]], default=0) for m in MODES}
        repeats = sum(r["call_count"] > 1 for r in mine)
        control = "short" in agent
        ok = not any(r["passed"] for r in mine) if control else all(longest[m] >= 120 for m in MODES)
        all_ok = all_ok and ok
        reason = f"longest held call that passed, by answer form: {longest}; runs with a repeated call: {repeats}"
        if control:
            reason = f"control with a client timeout of 10 s: held calls that passed = {sum(r['passed'] for r in mine)}; runs with a repeated call: {repeats}"
        dlib.verdict(CHECK, agent, "pass" if ok else "fail", reason,
                     {"longest_pass_s": longest, "runs_with_repeated_call": repeats, "control": control,
                      "call_after_the_test": usable[agent], "runs": mine})
    sys.exit(0 if all_ok else 1)
