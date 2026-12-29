# SPDX-License-Identifier: Apache-2.0
"""Detection signals for SMA-1038 (spec section 9).

For each agent: the `GET` probes through the proxy, and an inventory of event fields,
`CUSTOM` names, error codes, id forms, response headers, model request headers and
OpenTelemetry scope names. The inventory comes from the runs that this script makes.

Control: a probe of a random path must get 404 (so another status shows that a path
exists), and each run must send at least one model request.
"""

from __future__ import annotations

import json
import re
import sys
from collections import Counter
from concurrent.futures import ThreadPoolExecutor

import httpx

import client
import common

CHECK = "signals"
PARALLEL = 3
AGENT_NAMES = [name for name, spec in common.AGENTS.items() if spec.process != "stub"]
PROBES = ("/", "/ping", "/health", "/capabilities", "/info", "/openapi.json", "/docs", "/.well-known/agent-card.json")
SCENARIOS = ("text-tool", "reasoning", "approval", "whoami", "model-error")
BODY_LIMIT = 2048
# Values of these model request headers are kept. Other headers keep only the name.
VALUE_HEADERS = re.compile(r"^(user-agent|x-stainless-.*|anthropic-.*|content-type|accept|accept-encoding|x-app)$")
# The source of each path that answers. Read in the installed packages and the agent scripts.
ORIGIN = {
    ("helikon", "/ping"): "adapter (agui_router of Helikon)",
    ("strands", "/ping"): "adapter (create_strands_app, ping_path)",
    ("strands", "/openapi.json"): "FastAPI application that create_strands_app makes",
    ("strands", "/docs"): "FastAPI application that create_strands_app makes",
    ("langgraph", "/health"): "adapter (add_langgraph_fastapi_endpoint)",
    ("langgraph", "/openapi.json"): "FastAPI application of the developer (the agent script)",
    ("langgraph", "/docs"): "FastAPI application of the developer (the agent script)",
}


def probe(agent: str, path: str) -> dict:
    with httpx.Client(timeout=30, trust_env=False) as http:
        response = http.get(f"{common.PROXY_URL}/probe/{agent}{path}")
    out = {
        "status": response.status_code,
        "headers": {k: v for k, v in response.headers.items() if k not in ("date", "x-spike-record")},
        "record": response.headers.get("x-spike-record"),
        "body_first_2k": response.content[:BODY_LIMIT].decode("utf-8", "replace"),
        "body_bytes": len(response.content),
    }
    if path == "/openapi.json" and response.status_code == 200:
        document = response.json()
        out["openapi"] = {
            "title": document.get("info", {}).get("title"),
            "paths": {p: sorted(ops) for p, ops in document.get("paths", {}).items()},
        }
    if response.status_code != 404:
        process = common.AGENTS[agent].process
        out["origin (read in code)"] = ORIGIN.get((process, path), "server or framework of the agent")
    return out


def one_run(agent: str, scenario: str) -> dict:
    run, thread, run_id = client.new_token(""), client.new_token("thr"), client.new_token("run")
    body = {
        "threadId": thread,
        "runId": run_id,
        "messages": [client.user_message("Please do it.", run, scenario)],
        "tools": [],
        "context": [],
        "state": {},
        "forwardedProps": {},
    }
    label = f"sig-{scenario}-{run}"
    answer = client.run_agent(agent, body, label=label, timeout_s=90)
    directory = answer.record_dir
    head = json.loads((directory / "response-head.json").read_text())
    upstream = json.loads((directory / "upstream-request.json").read_text())
    lines = common.read_ndjson(directory / "frames.ndjson")
    events = [client.parse_frame(l["text"].splitlines()) for l in lines if l["kind"] == "event"]
    return {
        "scenario": scenario,
        "label": label,
        "thread_id": thread,
        "run_id": run_id,
        "status": answer.status,
        "response_headers": head["headers"],
        "request_headers_to_agent": sorted(upstream["headers"]),
        "events": [e for e in events if e is not None],
        "comments": [l["text"] for l in lines if l["kind"] == "comment"],
        "frame_head": lines[0]["text"][:60] if lines else None,
        "model_requests": client.model_requests(run),
    }


def id_form(value: str, run: dict) -> str:
    if value == run["run_id"]:
        return "<runId of the client>"
    if value == run["thread_id"]:
        return "<threadId of the client>"
    value = re.sub(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}", "<uuid>", value)
    value = re.sub(r"(?<![0-9a-zA-Z])[0-9a-f]{16,}", lambda m: f"<hex{len(m.group())}>", value)
    value = re.sub(r"(?<=_)[0-9a-zA-Z]{20,}", lambda m: f"<alnum{len(m.group())}>", value)
    return re.sub(r"\d+", "<n>", value)


def inventory(runs: list[dict]) -> dict:
    keys: dict[str, set] = {}
    counts: Counter = Counter()
    custom: set = set()
    raw_sources: set = set()
    errors: list = []
    ids: dict[str, set] = {}
    interrupts: list = []
    id_keys = ("messageId", "toolCallId", "runId", "parentMessageId", "parentRunId", "stepName")
    for run in runs:
        for event in run["events"]:
            kind = str(event.get("type"))
            counts[kind] += 1
            keys.setdefault(kind, set()).update(event)
            if kind == "CUSTOM":
                custom.add(event.get("name"))
            if kind == "RAW":
                raw_sources.add(str(event.get("source")))
            if kind == "RUN_ERROR":
                error = {"code": event.get("code"), "message": str(event.get("message"))[:300]}
                errors.append({"scenario": run["scenario"], **error})
            for key in id_keys:
                if isinstance(event.get(key), str):
                    ids.setdefault(key, set()).add(id_form(event[key], run))
            for item in (event.get("outcome") or {}).get("interrupts", []):
                interrupts.append({k: item.get(k) for k in ("id", "reason")} | {"keys": sorted(item)})
                ids.setdefault("interrupt.id", set()).add(id_form(item["id"], run))
    return {
        "event_types": dict(sorted(counts.items())),
        "keys_by_type": {kind: sorted(value) for kind, value in sorted(keys.items())},
        "custom_names": sorted(map(str, custom)),
        "raw_sources": sorted(raw_sources),
        "run_errors": errors,
        "interrupts": interrupts,
        "id_forms": {key: sorted(value) for key, value in sorted(ids.items())},
    }


def model_headers(runs: list[dict]) -> dict:
    names: set = set()
    values: dict[str, set] = {}
    paths: set = set()
    for run in runs:
        for request in run["model_requests"]:
            paths.add(request.get("path"))
            for name, value in (request.get("headers") or {}).items():
                names.add(name)
                if VALUE_HEADERS.match(name):
                    values.setdefault(name, set()).add(value)
    return {
        "request_paths": sorted(paths),
        "header_names": sorted(names),
        "values": {name: sorted(value) for name, value in sorted(values.items())},
    }


def otel_scopes(agent: str) -> dict:
    process = common.AGENTS[agent].process
    lines = common.read_ndjson(common.otel_path(agent))
    if lines:
        spans: dict[str, set] = {}
        for line in lines:
            spans.setdefault(line["scope"], set()).add(line["name"])
        counts = Counter(line["scope"] for line in lines)
        scopes = {s: {"spans": counts[s], "names": sorted(n)} for s, n in sorted(spans.items())}
        return {"source": "measured", "note": "All spans of the agent process since the stack started.", "scopes": scopes}
    if process == "helikon":
        return {"source": "read in code", "note": "No scope from the framework. The binary adds no exporter."}
    return {"source": "not measured", "note": "This agent process has no span exporter."}


def weak_runs(agent: str, runs: list[dict]) -> list[str]:
    """The runs that cannot support the inventory."""
    helikon = common.AGENTS[agent].process == "helikon"
    stop_names = {"helikon.permission_denied"} if helikon else {"on_interrupt"}
    weak = []
    for run in runs:
        name, events = run["scenario"], run["events"]
        if run["status"] != 200:
            weak.append(f"{name}: status {run['status']}")
        if not run["model_requests"] or not events:
            weak.append(f"{name}: no event or no model request")
        if name == "approval":
            stopped = any(
                (e.get("outcome") or {}).get("type") == "interrupt"
                or (e.get("type") == "CUSTOM" and e.get("name") in stop_names)
                for e in events
            )
            if not stopped:
                weak.append(f"{name}: no interrupt and no {', '.join(sorted(stop_names))}")
    return weak


def check_agent(agent: str) -> bool:
    probes = {path: probe(agent, path) for path in PROBES}
    control = probe(agent, f"/spike-absent-{client.new_token('')}")
    runs = [one_run(agent, scenario) for scenario in SCENARIOS
            if not (scenario == "whoami" and common.AGENTS[agent].process == "helikon")]
    first_headers = runs[0]["response_headers"]
    details = {
        "probes": probes,
        "probe_control_status": control["status"],
        "response_headers": {
            "text-tool": first_headers,
            "names_in_all_runs": sorted({name for run in runs for name in run["response_headers"]}),
        },
        "request_headers_to_agent": runs[0]["request_headers_to_agent"],
        "sse": {
            "first_frame_starts_with": runs[0]["frame_head"],
            "comment_lines": sum(len(r["comments"]) for r in runs),
        },
        "model_requests": model_headers(runs),
        "events": inventory(runs),
        "otel": otel_scopes(agent),
        "runs": {r["scenario"]: {"label": r["label"], "status": r["status"]} for r in runs},
        "deny_listener_records": len(common.read_ndjson(common.deny_path())),
    }
    weak = weak_runs(agent, runs)
    details["weak_runs"] = weak
    agents = details["model_requests"]["values"].get("user-agent", [])
    found = [path for path, p in probes.items() if p["status"] != 404]
    if control["status"] != 404:
        result, reason = "not conclusive", f"The control probe got {control['status']}, not 404."
    elif weak:
        result, reason = "not conclusive", f"The inventory is not conclusive: {'; '.join(weak)}."
    else:
        result = "captured"
        answered = ", ".join(f"{path} {probes[path]['status']}" for path in found) or "none"
        reason = f"paths with no 404: {answered}; model User-Agent: {', '.join(agents) or 'none'}"
    labels = [r["label"] for r in runs] + [p["record"] for p in probes.values()]
    client.write_verdict(CHECK, agent, result, reason, labels, details)
    print(f"{agent}: {result}: {reason}")
    return result == "captured"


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
