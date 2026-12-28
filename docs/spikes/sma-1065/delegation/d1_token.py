# SPDX-License-Identifier: Apache-2.0
"""Test 1: each call of B at the stub holds the token of its own run.

Two users run A at the same time on two threads, for many rounds. Then eight runs start
at the same time, for some rounds. Each run makes five calls of B: three in one model
answer, then two single calls. A run on a thread follows a run on the same thread, so a
token of an earlier run on the thread is visible too.

The agents with "shared" in the name are the control: they must fail.
"""

from __future__ import annotations

import random
import sys
import time
from concurrent.futures import ThreadPoolExecutor

import client
import common
import dlib

CHECK = "d1_token"
ROUNDS, BURSTS, BURST_SIZE, CALLS = 30, 5, 8, 5
AGENTS = [name for name, spec in common.AGENTS.items() if spec.process == "delegation" and "short" not in name]


def one_run(agent: str, thread: str, stagger: float) -> dict:
    time.sleep(stagger)
    run, token = client.new_token(""), dlib.new_delegation(agent, CHECK)
    result = dlib.run_agent(agent, dlib.body(thread, run, "agentb-mix"), token, f"d1-{run}")
    return {"run": run, "token": token, "thread": thread, "status": result["status"],
            "last_event": (dlib.event_types(result) or [None])[-1], "error": result["error"]}


def check_agent(agent: str) -> bool:
    runs: list[dict] = []
    threads = [client.new_token("thr") for _ in range(BURST_SIZE)]
    with ThreadPoolExecutor(BURST_SIZE) as pool:
        for _ in range(ROUNDS):
            jobs = [pool.submit(one_run, agent, t, random.uniform(0, 0.15)) for t in threads[:2]]
            runs += [job.result() for job in jobs]
        for _ in range(BURSTS):
            jobs = [pool.submit(one_run, agent, t, random.uniform(0, 0.05)) for t in threads]
            runs += [job.result() for job in jobs]

    token_owner = {r["token"]: r for r in runs}
    wrong, missing, places, not_finished = [], [], set(), []
    for r in runs:
        if r["last_event"] != "RUN_FINISHED":
            not_finished.append({"run": r["run"], "last_event": r["last_event"], "error": r["error"]})
        calls = dlib.stub_calls(r["run"])
        if len(calls) != CALLS:
            missing.append({"run": r["run"], "calls": len(calls)})
        for call in calls:
            sent = dlib.sent_token(call)
            places.add("header" if call.get("token_header") else "meta" if call.get("token_meta") else "none")
            if sent != r["token"]:
                owner = token_owner.get(sent)
                wrong.append({
                    "run": r["run"], "task": call["task"], "thread": r["thread"],
                    "sent_token_of_run": owner["run"] if owner else None,
                    "same_thread": bool(owner) and owner["thread"] == r["thread"],
                    "no_token": sent is None,
                })
    control = "shared" in agent
    correct = not wrong and not missing and not not_finished
    details = {"runs": len(runs), "calls_expected": len(runs) * CALLS, "wrong_calls": len(wrong),
               "wrong_from_same_thread": sum(w["same_thread"] for w in wrong),
               "token_place": sorted(places), "wrong_examples": wrong[:5], "missing": missing[:5],
               "not_finished": not_finished[:5], "control": control}
    if control:
        ok = bool(wrong)
        reason = (f"control: {len(wrong)} calls had the token of a different run, so the check can fail"
                  if ok else "control: the shared token gave no wrong call, so the check proves nothing")
    else:
        ok = correct
        reason = (f"each of {len(runs) * CALLS} calls of {len(runs)} runs had the token of its run"
                  if ok else f"{len(wrong)} wrong calls, {len(missing)} runs with a wrong call count")
    dlib.verdict(CHECK, agent, "pass" if ok else "fail", reason, details)
    return ok


if __name__ == "__main__":
    with ThreadPoolExecutor(len(AGENTS)) as outer:
        results = list(outer.map(check_agent, AGENTS))
    sys.exit(0 if all(results) else 1)
