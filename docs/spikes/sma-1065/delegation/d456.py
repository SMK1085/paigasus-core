# SPDX-License-Identifier: Apache-2.0
"""Tests 4, 5 and 6 of the delegation check.

d4_close: the client closes the AG-UI connection while the stub holds the call of B.
d5_pending: the stub answers "pending". Then a later run on the same thread calls B again.
d6_client_tool: B is a tool of the AG-UI client.
"""

from __future__ import annotations

import time

import client
import dlib

AGENTS = ("strands-d", "langgraph-d")
HOLD_S, CLOSE_S = 20, 5
CLIENT_TOOL = {
    "name": "agent_b_client",
    "description": "Ask agent B to do a task.",
    "parameters": {"type": "object", "properties": {"task": {"type": "string"}, "run": {"type": "string"}},
                   "required": ["task"]},
}


def d4(agent: str) -> None:
    rows = {}
    for name, close in (("closed", CLOSE_S), ("control", None)):
        run, token = client.new_token(""), dlib.new_delegation(agent, "d4_close")
        thread = client.new_token("thr")
        result = dlib.run_agent(agent, dlib.body(thread, run, f"agentb-hold-{HOLD_S}-json"),
                                token, f"d4-{name}-{run}", close_after_s=close)
        rows[name] = (run, result, thread)
    time.sleep(HOLD_S + 8)
    details = {}
    for name, (run, result, thread) in rows.items():
        calls = dlib.stub_calls(run)
        # A later run on the same thread shows if the thread kept the result of B.
        later_run = client.new_token("")
        later = dlib.run_agent(agent, dlib.body(thread, later_run, "reasoning"),
                               dlib.new_delegation(agent, "d4_close"), f"d4-{name}-later-{later_run}")
        later_text = str([r["body"].get("messages") for r in client.model_requests(later_run)])
        details[name] = {
            "later_run_last_event": dlib.event_types(later)[-1:],
            "later_run_error": [e.get("message") for e in later["events"] if e.get("type") == "RUN_ERROR"],
            "later_run_model_saw_result_of_b": f"B done after {HOLD_S} s" in later_text,
            "later_run_model_saw_call_of_b": "agent_b" in later_text,
            "run": run, "closed_by_client": result["closed_by_client"], "client_seconds": result["seconds"],
            "stub_calls": [{"outcome": c.get("outcome"), "held_s": c.get("held_s")} for c in calls],
            "model_requests": len(client.model_requests(run)),
            "model_saw_result": bool(dlib.tool_results_seen_by_model(run)),
        }
    closed, control = details["closed"], details["control"]
    control_ok = (control["model_requests"] == 2 and bool(control["stub_calls"])
                  and control["stub_calls"][0]["outcome"] == "answered")
    kept = closed["stub_calls"] and closed["stub_calls"][0]["outcome"] == "answered"
    continued = closed["model_requests"] >= 2
    reason = (f"after the client closed at {CLOSE_S} s: A kept the MCP call open = {bool(kept)}, "
              f"A sent the result to the model in that run = {continued}, a later run on the thread "
              f"shows the result to the model = {closed['later_run_model_saw_result_of_b']}")
    # The result counts only when the client did close and the closed run reached the held call.
    valid = control_ok and bool(closed["closed_by_client"]) and bool(closed["stub_calls"])
    dlib.verdict("d4_close", agent, "measured" if valid else "fail", reason, details)


def d5(agent: str) -> None:
    thread = client.new_token("thr")
    run1, token1 = client.new_token(""), dlib.new_delegation(agent, "d5_pending")
    first = dlib.run_agent(agent, dlib.body(thread, run1, "agentb-pending"), token1, f"d5-a-{run1}")
    run2, token2 = client.new_token(""), dlib.new_delegation(agent, "d5_pending")
    history = next((e["messages"] for e in reversed(first["events"]) if e.get("type") == "MESSAGES_SNAPSHOT"), [])
    payload = dlib.body(thread, run2, "agentb-one")
    payload["messages"] = [*history, *payload["messages"]]
    second = dlib.run_agent(agent, payload, token2, f"d5-b-{run2}")
    calls1, calls2 = dlib.stub_calls(run1), dlib.stub_calls(run2)
    seen = dlib.tool_results_seen_by_model(run1)
    text = [e.get("delta") for e in first["events"] if e.get("type") == "TEXT_MESSAGE_CONTENT"]
    ok = (dlib.event_types(first)[-1:] == ["RUN_FINISHED"] and dlib.event_types(second)[-1:] == ["RUN_FINISHED"]
          and len(calls1) == 1 and len(calls2) == 1 and dlib.sent_token(calls2[0]) == token2
          and any("Approval id" in str(b) for b in seen))
    dlib.verdict("d5_pending", agent, "pass" if ok else "fail",
                 "the model got the pending text, the run ended, and the next run on the thread sent the new token"
                 if ok else "see details",
                 {"run1_last_event": dlib.event_types(first)[-1:], "run1_text": "".join(t or "" for t in text),
                  "run1_tool_result_seen_by_model": seen,
                  "run1_tool_result_events": [e.get("content") for e in first["events"] if e.get("type") == "TOOL_CALL_RESULT"],
                  "run1_model_requests": len(client.model_requests(run1)),
                  "run2_last_event": dlib.event_types(second)[-1:], "run2_calls": len(calls2),
                  "run2_token_is_new": bool(calls2) and dlib.sent_token(calls2[0]) == token2,
                  "run2_token_is_old": bool(calls2) and dlib.sent_token(calls2[0]) == token1,
                  "model_decides_to_call_again": "not measured: the mock model follows a script"})


def d6(agent: str) -> None:
    thread = client.new_token("thr")
    run, token = client.new_token(""), dlib.new_delegation(agent, "d6_client_tool")
    payload = dlib.body(thread, run, "client-tool", tools=[CLIENT_TOOL])
    first = dlib.run_agent(agent, payload, token, f"d6-a-{run}")
    types1 = dlib.event_types(first)
    starts = [e for e in first["events"] if e.get("type") == "TOOL_CALL_START"]
    requests1 = len(client.model_requests(run))
    placeholder = dlib.tool_results_seen_by_model(run)
    history = next((e["messages"] for e in reversed(first["events"]) if e.get("type") == "MESSAGES_SNAPSHOT"), None)
    details = {"run1_event_types": [t for t in types1 if t != "RAW"], "run1_last_event": types1[-1:],
               "run1_tool_call_names": [e.get("toolCallName") for e in starts],
               "run1_model_requests": requests1, "run1_result_seen_by_model_in_run1": placeholder,
               "run1_finish": next((e for e in reversed(first["events"]) if e.get("type") in ("RUN_FINISHED", "RUN_ERROR")), None),
               "run1_snapshot_roles": [m.get("role") for m in history or []], "stub_calls": len(dlib.stub_calls(run))}
    right_tool = bool(starts) and starts[0].get("toolCallName") == CLIENT_TOOL["name"]
    stopped = right_tool and types1[-1:] == ["RUN_FINISHED"] and requests1 == 1
    details["run1_stopped_at_tool_call"] = stopped
    if not starts:
        dlib.verdict("d6_client_tool", agent, "fail", "the model call of the client tool gave no TOOL_CALL_START", details)
        return
    call_id = starts[0]["toolCallId"]
    if history is None:
        history = [*payload["messages"], {
            "id": client.new_token("msg"), "role": "assistant",
            "toolCalls": [{"id": call_id, "type": "function",
                           "function": {"name": starts[0].get("toolCallName"), "arguments": '{"run": "%s", "task": "client"}' % run}}]}]
    history = [m for m in history if not (m.get("role") == "tool" and m.get("toolCallId") == call_id)]
    result_text = f"B result from the client {client.new_token('')}"
    history.append({"id": client.new_token("msg"), "role": "tool", "toolCallId": call_id, "content": result_text})
    second_payload = dlib.body(thread, run, "client-tool", tools=[CLIENT_TOOL])
    second_payload["messages"] = history
    before = len(client.model_requests(run))
    second = dlib.run_agent(agent, second_payload, dlib.new_delegation(agent, "d6_client_tool"), f"d6-b-{run}")
    types2 = dlib.event_types(second)
    seen = [b for b in dlib.tool_results_seen_by_model(run) if result_text in str(b)]
    text = "".join(e.get("delta") or "" for e in second["events"] if e.get("type") == "TEXT_MESSAGE_CONTENT")
    details.update({"run2_last_event": types2[-1:], "run2_model_requests": len(client.model_requests(run)) - before,
                    "run2_model_saw_client_result": bool(seen), "run2_text": text,
                    "run2_error": [e for e in second["events"] if e.get("type") == "RUN_ERROR"],
                    "run2_tool_calls": [e.get("toolCallName") for e in second["events"] if e.get("type") == "TOOL_CALL_START"]})
    continued = types2[-1:] == ["RUN_FINISHED"] and bool(seen) and "Done." in text
    ok = stopped and continued
    dlib.verdict("d6_client_tool", agent, "pass" if ok else "fail",
                 f"run 1 stopped at the tool call = {stopped}; run 2 continued with the result of the client = {continued}",
                 details)


if __name__ == "__main__":
    import sys
    from concurrent.futures import ThreadPoolExecutor

    tests = {"d4": d4, "d5": d5, "d6": d6}
    names = sys.argv[1:] or list(tests)
    with ThreadPoolExecutor(8) as pool:
        jobs = [pool.submit(tests[n], a) for n in names for a in AGENTS]
        for job in jobs:
            job.result()
