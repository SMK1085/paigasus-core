# SPDX-License-Identifier: Apache-2.0
"""Records with no check of their own (spec section 7a): errors.

For each agent: three malformed requests (errors before the first event) and the
scenario `model-error` (an error in the stream). The script records the HTTP status,
the content type, the body and the frames.

`client.run_agent` sends only a JSON object with a fixed content type. So the script
sends the malformed requests to the proxy route itself, with `mode=raw`.

Control: the same sender with a correct request must get 200 and RUN_FINISHED. So a
refusal is the result of the defect in the request, not of the sender.
"""

from __future__ import annotations

import json
import sys
import time
from concurrent.futures import ThreadPoolExecutor

import httpx

import client
import common

CHECK = "records"
PARALLEL = 3
AGENT_NAMES = [name for name, spec in common.AGENTS.items() if spec.process != "stub"]
BODY_LIMIT = 2000


def request_body(run: str, thread_id: str, scenario: str = "text-tool") -> dict:
    return {
        "threadId": thread_id,
        "runId": client.new_token("run"),
        "messages": [client.user_message("Please do it.", run, scenario)],
        "tools": [],
        "context": [],
        "state": {},
        "forwardedProps": {},
    }


def frames_of(label_dir) -> list[dict]:
    events = []
    for line in common.read_ndjson(label_dir / "frames.ndjson"):
        if line["kind"] == "event":
            event = client.parse_frame(line["text"].splitlines())
            events.append(event if event is not None else {"unparsed": line["text"][:300]})
    return events


def model_requests_since(agent: str, start_ms: int) -> int:
    """All model requests of the agent from the start of the request.

    A request with no marker has no run token. So this count filters by agent and time.
    It is valid only when no other script uses the agent at the same time.
    """
    lines = common.read_ndjson(common.model_requests_path())
    return sum(
        line.get("phase") == "start" and line.get("agent") == agent and line["t_epoch_ms"] >= start_ms
        for line in lines
    )


def record(agent: str, label: str, run: str, thread_id: str, status, headers: dict, seconds: float) -> dict:
    directory = common.record_dir(agent, label)
    deadline = time.monotonic() + client.CLOSE_RECORD_WAIT_S
    while not (directory / "close.json").exists() and time.monotonic() < deadline:
        time.sleep(0.02)
    close = directory / "close.json"
    body = (directory / "stream.sse").read_text(errors="replace")
    events = frames_of(directory)
    error_file = directory / "error.json"
    closed = json.loads(close.read_text()) if close.exists() else {}
    return {
        "label": label,
        "proxy_error": json.loads(error_file.read_text())["error"] if error_file.exists() else None,
        "status": status,
        "content_type": headers.get("content-type"),
        "body": body[:BODY_LIMIT],
        "body_bytes": len(body.encode()),
        "body_holds_thread_id": thread_id in body,
        "event_types": [e.get("type") for e in events],
        "run_errors": [e for e in events if e.get("type") == "RUN_ERROR"],
        "ended_by": closed.get("ended_by"),
        "model_request_count": len(client.model_requests(run)),
        "model_request_count_all": model_requests_since(agent, closed["start_epoch_ms"]) if closed else None,
        "seconds": round(seconds, 2),
    }


def send(agent: str, name: str, run: str, thread_id: str, content: bytes, content_type: str) -> dict:
    label = f"rec-{name}-{run}"
    started = time.monotonic()
    with httpx.Client(timeout=60, trust_env=False) as http:
        response = http.post(
            f"{common.PROXY_URL}/run/{agent}",
            params={"mode": "raw", "label": label},
            headers={"content-type": content_type, "accept": "text/event-stream", common.CALLER_HEADER: "A"},
            content=content,
        )
    out = record(agent, label, run, thread_id, response.status_code, response.headers, time.monotonic() - started)
    out["sent"] = {"content_type": content_type, "body": content.decode()[:400]}
    return out


def malformed(agent: str) -> dict:
    cases = {}
    for name in ("control", "not-json", "no-messages", "wrong-content-type"):
        run, thread = client.new_token(""), client.new_token("thr")
        body = request_body(run, thread)
        content_type = "application/json"
        if name == "not-json":
            content = f"this is not JSON [run:{run}][scenario:text-tool] {thread}".encode()
        else:
            if name == "no-messages":
                del body["messages"]
                body["forwardedProps"] = {"marker": f"[run:{run}]"}
            if name == "wrong-content-type":
                content_type = "text/plain"
            content = json.dumps(body).encode()
        cases[name] = send(agent, name, run, thread, content, content_type)
    return cases


def model_error(agent: str) -> dict:
    run, thread = client.new_token(""), client.new_token("thr")
    label = f"rec-model-error-{run}"
    started = time.monotonic()
    answer = client.run_agent(agent, request_body(run, thread, "model-error"), label=label, timeout_s=90)
    out = record(agent, label, run, thread, answer.status, answer.headers, time.monotonic() - started)
    out["error"] = answer.error or answer.transport_error
    out["run_error_holds_thread_id"] = any(thread in json.dumps(e) for e in out["run_errors"])
    out["run_error_holds_model_url"] = any(common.MOCK_URL in json.dumps(e) for e in out["run_errors"])
    out["frames_that_hold_thread_id"] = [
        e.get("type") for e in frames_of(common.record_dir(agent, label)) if thread in json.dumps(e)
    ]
    return out


def describe(case: dict) -> str:
    if case["event_types"]:
        codes = ",".join(str(e.get("code")) for e in case["run_errors"])
        return f"{case['status']} stream {case['event_types'][0]}..{case['event_types'][-1]}" + (
            f" code={codes}" if codes else ""
        )
    return f"{case['status']} no event"


def with_model(case: dict) -> str:
    return f"{describe(case)}, {case['model_request_count_all']} model requests"


def check_agent(agent: str) -> bool:
    cases = malformed(agent)
    control = cases.pop("control")
    error = model_error(agent)
    control_ok = (
        control["status"] == 200
        and control["event_types"][-1:] == ["RUN_FINISHED"]
        and control["model_request_count"] > 0
    )
    model_ok = error["model_request_count"] > 0
    broken = [c["label"] for c in (control, *cases.values(), error) if c["proxy_error"]]
    if broken:
        result, reason = "not conclusive", f"The proxy lost the connection to the agent (error.json): {broken}."
    elif not control_ok:
        result, reason = "not conclusive", f"The control did not pass: {describe(control)}."
    elif not model_ok:
        result, reason = "not conclusive", "The model-error run sent no model request."
    else:
        result = "recorded"
        reason = "; ".join(f"{name}: {with_model(case)}" for name, case in cases.items())
        reason += f"; model-error: {with_model(error)}"
    details = {
        "model_request_count_all_note": (
            "Counts the model requests of the agent from the start of the request, with or without a run "
            "token. It filters by agent and time. It is valid only when no other script uses the agent."
        ),
        "control": control, "control_passed": control_ok, "malformed": cases, "model_error": error}
    labels = [control["label"], *(c["label"] for c in cases.values()), error["label"]]
    client.write_verdict(CHECK, agent, result, reason, labels, details)
    print(f"{agent}: {result}: {reason}")
    return result == "recorded"


def main() -> int:
    def safe(agent: str) -> bool:
        try:
            return check_agent(agent)
        except Exception as error:  # one agent must not stop the others
            reason = f"{type(error).__name__}: {error}"
            client.write_verdict(CHECK, agent, "not conclusive", reason, [], {})
            print(f"{agent}: ERROR {reason}")
            return False

    with ThreadPoolExecutor(max_workers=PARALLEL) as pool:
        done = list(pool.map(safe, AGENT_NAMES))
    return 0 if all(done) else 1


if __name__ == "__main__":
    sys.exit(main())
