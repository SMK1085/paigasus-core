# SPDX-License-Identifier: Apache-2.0
"""Check 4: the client closes the connection.

For each agent: the controls (a full `steps` run and a full run of each long tool),
then variant M (close during the model answer of turn 3) and variant T (close about 2 s
after the start of a long tool). Each variant has three runs at the same time.

All times are relative to T0, the time when the proxy closed the connection to the agent.
Three agents run at the same time. The script takes about 3 minutes.
"""

from __future__ import annotations

import json
import re
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import client
import common

CHECK = "check4"
SPIKE_DIR = Path(__file__).resolve().parents[2]
AGENTS = ("strands-s1", "strands-s2", "langgraph-l1", "langgraph-l2", "langgraph-l3", "helikon")
AGENTS_AT_ONCE = 3
RUNS = 3
LONG_TOOL_S = 20
T_WATCH_AFTER_TOOL_S = 5
M_WATCH_AFTER_CONTROL_S = 3
# The client closes this long after the start of the request. The tool starts in less
# than 1 s, so the close comes about 2 s after the `start` line. Each run reports it.
T_CLOSE_AFTER_S = 2.5
# Spec: the model loop stops if no model request starts after T0 plus this time.
LOOP_LIMIT_S = 1.0
# The mock and the proxy read the same clock, and each value is a whole or part ms.
CLOCK_SLACK_MS = 5


def server_of(agent: str) -> str:
    """The server and its version, read from the pin files."""
    if agent.startswith("helikon"):
        lock = (SPIKE_DIR / "agents" / "helikon" / "Cargo.lock.pinned").read_text()
        found = re.search(r'name = "axum"\nversion = "([^"]+)"', lock)
        return f"axum {found.group(1) if found else 'unknown'}"
    pins = (SPIKE_DIR / f"pins-{agent.split('-')[0]}.txt").read_text()
    versions = dict(re.findall(r"^(uvicorn|starlette)==([^\s\\]+)", pins, re.M))
    return f"uvicorn {versions.get('uvicorn')}, starlette {versions.get('starlette')}"


def tools_of(agent: str) -> tuple[str, ...]:
    if agent.startswith("helikon"):
        return ("long_step_async",)
    return ("long_step_sync", "long_step_async")


def do_run(agent: str, phase: str, scenario: str, **close) -> dict:
    run = client.new_token("")
    label = f"{CHECK}-{phase}-{run}"
    body = {
        "threadId": client.new_token("thr"),
        "runId": client.new_token("run"),
        "messages": [client.user_message("go", run, scenario)],
        "tools": [],
        "context": [],
        "state": {},
        "forwardedProps": {},
    }
    out = {"run": run, "label": label, "scenario": scenario, "exception": None, "result": None}
    try:
        out["result"] = client.run_agent(agent, body, label=label, **close)
    except Exception as error:  # a broken run must not stop the other runs
        out["exception"] = f"{type(error).__name__}: {error}"
    return out


def close_record(info: dict) -> dict:
    result = info["result"]
    if result is None:
        return {}
    path = result.record_dir / "close.json"
    return json.loads(path.read_text()) if path.exists() else {}


def together(calls: list) -> list:
    with ThreadPoolExecutor(len(calls)) as pool:
        return [future.result() for future in [pool.submit(call) for call in calls]]


def requests_of(agent: str, run: str) -> list[dict]:
    found = [r for r in client.model_requests(run) if r.get("agent") == agent]
    return sorted(found, key=lambda r: r["t_epoch_ms"])


def judge_control(agent: str, info: dict) -> dict:
    result = info["result"]
    record = close_record(info)
    types = [f.get("type") for f in result.frames] if result else []
    lines = client.progress(agent, info["run"])
    requests = requests_of(agent, info["run"])
    out = {
        "label": f"{agent}/{info['label']}",
        "scenario": info["scenario"],
        "status": result.status if result else None,
        "last_event": types[-1] if types else None,
        "model_requests": len(requests),
        "tool_end_lines": sum(1 for l in lines if l["phase"] == "end"),
        "ended_by": record.get("ended_by"),
        "duration_s": round(record["upstream_closed_ms"] / 1000, 3) if record.get("upstream_closed_ms") else None,
        "exception": info["exception"],
    }
    ok = out["last_event"] == "RUN_FINISHED" and "RUN_ERROR" not in types and out["ended_by"] == "agent"
    if info["scenario"] == "steps":
        ok = ok and [r["tool_results"] for r in requests] == list(range(9)) and out["tool_end_lines"] == 8
    else:
        tool = info["scenario"].replace("-", "_")
        ok = ok and any(l["tool"] == tool and l["phase"] == "end" for l in lines)
    out["passed"] = bool(ok)
    return out


def judge_closed(agent: str, variant: str, info: dict) -> dict:
    """The three results of one run that the client closed."""
    result = info["result"]
    record = close_record(info)
    out = {"label": f"{agent}/{info['label']}", "variant": variant, "exception": info["exception"]}
    problems = []
    if result is None or record.get("upstream_closed_ms") is None or record.get("client_closed_ms") is None:
        out.update(valid=False, problems=["no T0"], model_loop="not conclusive", tool="not conclusive",
                   model_stream="not conclusive")
        return out
    t0 = record["start_epoch_ms"] + record["upstream_closed_ms"]

    def rel(t_ms) -> float | None:
        return None if t_ms is None else round((t_ms - t0) / 1000, 3)

    requests = requests_of(agent, info["run"])
    lines = client.progress(agent, info["run"])
    out["T0_after_request_start_s"] = round(record["upstream_closed_ms"] / 1000, 3)
    out["ended_by"] = record.get("ended_by")
    out["events_received"] = len(result.frames)
    out["model_requests"] = [
        {
            "tool_results": r["tool_results"],
            "start_s": rel(r["t_epoch_ms"]),
            "end_s": rel(r.get("t_end_epoch_ms")),
            "aborted": r.get("aborted"),
        }
        for r in requests
    ]
    out["progress"] = [{"tool": l["tool"], "phase": l["phase"], "t_s": rel(l["t_epoch_ms"])} for l in lines]
    if not (result.closed_by_client and record.get("ended_by") == "client"):
        problems.append("the client did not close the run")

    later = [r for r in requests if r["t_epoch_ms"] > t0]
    out["model_requests_after_T0"] = len(later)
    out["later_request_start_s"] = [rel(r["t_epoch_ms"]) for r in later]
    # Spec: only a request after T0 + LOOP_LIMIT_S means "continues". The count of all
    # requests after T0 stays in the details.
    beyond = [r for r in later if r["t_epoch_ms"] > t0 + LOOP_LIMIT_S * 1000]
    out["model_requests_after_T0_plus_limit"] = len(beyond)
    ends_after = [l for l in lines if l["phase"] == "end" and l["t_epoch_ms"] > t0]
    out["tool_end_lines_after_T0"] = len(ends_after)
    starts_after = [l for l in lines if l["phase"] == "start" and l["t_epoch_ms"] > t0]
    out["tool_starts_after_T0"] = len(starts_after)
    # The number of tool calls that had a start line and no end line at T0.
    before = [l["phase"] for l in lines if l["t_epoch_ms"] <= t0]
    out["tools_running_at_T0"] = before.count("start") - before.count("end")

    in_flight = [r for r in requests if r["t_epoch_ms"] <= t0]
    in_flight = in_flight[-1] if in_flight else None

    if variant == "M":
        if in_flight is None or in_flight["tool_results"] != 2:
            problems.append("the request at T0 is not the request of turn 3")
        elif (
            in_flight.get("t_end_epoch_ms") is not None
            and in_flight["t_end_epoch_ms"] < record["start_epoch_ms"] + record["client_closed_ms"] - CLOCK_SLACK_MS
        ):
            # T0 is taken after the close call returned, so the mock can log an abort
            # some ms before T0. An end before the close of the client is a real end.
            problems.append("the answer of turn 3 ended before the client closed")
        aborted = in_flight.get("aborted") if in_flight else None
        out["aborted_of_request_at_T0"] = aborted
        out["model_stream"] = "stops" if aborted is True else "continues" if aborted is False else "not conclusive"
        # A tool that starts or ends after T0 shows that the run went on. With no tool
        # at T0 and no tool line after T0, there is no tool that could stop.
        if ends_after or starts_after:
            out["tool"] = "continues"
        else:
            out["tool"] = "stops" if out["tools_running_at_T0"] else "not applicable"
    else:
        tool = info["scenario"].replace("-", "_")
        starts = [l for l in lines if l["tool"] == tool and l["phase"] == "start"]
        ends = [l for l in lines if l["tool"] == tool and l["phase"] == "end"]
        out["T0_after_tool_start_s"] = round((t0 - starts[0]["t_epoch_ms"]) / 1000, 3) if starts else None
        out["tool_end_s"] = rel(ends[0]["t_epoch_ms"]) if ends else None
        if not starts or starts[0]["t_epoch_ms"] >= t0:
            problems.append("the tool did not run at T0")
        if ends and ends[0]["t_epoch_ms"] <= t0:
            problems.append("the tool ended before T0")
        out["model_stream"] = "not applicable"
        out["tool"] = "continues" if ends_after or starts_after else "stops"

    out["model_loop"] = "continues" if beyond else "stops"
    activity = [r.get("t_end_epoch_ms") or r["t_epoch_ms"] for r in requests] + [l["t_epoch_ms"] for l in lines]
    out["T0_to_last_activity_s"] = rel(max(activity)) if activity else None
    out["valid"] = not problems
    out["problems"] = problems
    if problems:
        out.update(model_loop="not conclusive", tool="not conclusive", model_stream="not conclusive")
    return out


def alive(agent: str, phase: str) -> dict:
    """One short run. "stops" comes from missing lines, so the agent must still work."""
    info = do_run(agent, f"live-{phase}", "text-tool")
    result = info["result"]
    types = [f.get("type") for f in result.frames] if result else []
    lines = client.progress(agent, info["run"])
    return {
        "label": f"{agent}/{info['label']}",
        "last_event": types[-1] if types else None,
        "tool_end_line": any(l["tool"] == "lookup" and l["phase"] == "end" for l in lines),
        "exception": info["exception"],
        "passed": bool(types) and types[-1] == "RUN_FINISHED" and "RUN_ERROR" not in types
        and any(l["tool"] == "lookup" and l["phase"] == "end" for l in lines),
    }


def judge_group(agent: str, variant: str, phase: str, infos: list[dict]) -> list[dict]:
    """Judges the closed runs. A liveness run follows each close, after the watch time."""
    results = []
    for info in infos:
        out = judge_closed(agent, variant, info)
        out["liveness"] = alive(agent, phase)
        if not out["liveness"]["passed"]:
            out["valid"] = False
            out["problems"].append("the liveness run after the close did not end with RUN_FINISHED")
            out.update(model_loop="not conclusive", tool="not conclusive", model_stream="not conclusive")
        results.append(out)
    return results


def check_agent(agent: str) -> None:
    tools = tools_of(agent)
    scenarios = ["steps", *(t.replace("_", "-") for t in tools)]
    infos = together([lambda s=s: do_run(agent, f"ctl-{s}", s) for s in scenarios])
    controls = [judge_control(agent, info) for info in infos]
    controls_ok = all(c["passed"] for c in controls)

    runs: dict[str, list[dict]] = {}
    if controls_ok:
        steps_s = controls[0]["duration_s"]

        # Variant M
        def is_turn_three(event: dict) -> bool:
            kind = event.get("type")
            return kind in ("TEXT_MESSAGE_CONTENT", "TEXT_MESSAGE_CHUNK") and "Turn 3" in str(event.get("delta"))

        started = time.monotonic()
        infos = together([lambda: do_run(agent, "M", "steps", close_when=is_turn_three) for _ in range(RUNS)])
        time.sleep(max(0.0, started + steps_s + M_WATCH_AFTER_CONTROL_S - time.monotonic()))
        runs["M"] = judge_group(agent, "M", "M", infos)

        for tool in tools:
            name = f"T-{tool.removeprefix('long_step_')}"
            scenario = tool.replace("_", "-")
            started = time.monotonic()
            infos = together(
                [lambda: do_run(agent, name, scenario, close_after_s=T_CLOSE_AFTER_S) for _ in range(RUNS)]
            )
            # The tool starts less than 1 s after the request.
            time.sleep(max(0.0, started + 1 + LONG_TOOL_S + T_WATCH_AFTER_TOOL_S - time.monotonic()))
            runs[name] = judge_group(agent, "T", name, infos)

    summary = {
        name: {key: [r[key] for r in results] for key in ("model_loop", "tool", "model_stream")}
        for name, results in runs.items()
    }
    values = [v for per_key in summary.values() for results in per_key.values() for v in results]
    if not controls_ok:
        verdict, reason = "not conclusive", "a control did not pass"
    elif "not conclusive" in values:
        verdict, reason = "not conclusive", "at least one result of one run is not decided; see details.summary"
    else:
        verdict = "continues" if "continues" in values else "stops"
        reason = "; ".join(
            f"{name}: " + ", ".join(f"{key} {'/'.join(results)}" for key, results in per_key.items())
            for name, per_key in summary.items()
        )
    closed = [r for results in runs.values() for r in results]
    evidence = [c["label"] for c in controls] + [r["label"] for r in closed]
    evidence += [r["liveness"]["label"] for r in closed]
    details = {"server": server_of(agent), "controls": controls, "summary": summary, "runs": runs}
    client.write_verdict(CHECK, agent, verdict, reason, evidence, details)
    print(f"\n== {agent} ({details['server']}): {verdict}")
    for c in controls:
        print(f"  control {c['scenario']}: passed={c['passed']} last={c['last_event']} "
              f"requests={c['model_requests']} ends={c['tool_end_lines']} duration={c['duration_s']} s")
    for name, results in runs.items():
        for n, r in enumerate(results, 1):
            print(
                f"  {name} #{n}: loop={r['model_loop']} tool={r['tool']} stream={r['model_stream']} "
                f"later={r.get('model_requests_after_T0')}@{r.get('later_request_start_s')} "
                f"aborted={r.get('aborted_of_request_at_T0')} tool_end={r.get('tool_end_s')} "
                f"T0-toolstart={r.get('T0_after_tool_start_s')} last={r.get('T0_to_last_activity_s')} "
                f"alive={r['liveness']['passed']} problems={r.get('problems')}",
                flush=True,
            )


def main() -> None:
    started = time.monotonic()
    with ThreadPoolExecutor(AGENTS_AT_ONCE) as pool:
        for agent, future in [(a, pool.submit(check_agent, a)) for a in AGENTS]:
            try:
                future.result()
            except Exception as error:
                reason = f"the check script failed: {type(error).__name__}: {error}"
                client.write_verdict(CHECK, agent, "not conclusive", reason, [], {})
                print(f"{agent}: {reason}")
    print(f"\ncheck4: {time.monotonic() - started:.0f} s; verdicts in verdicts/{CHECK}/ ({common.PROXY_URL})")


if __name__ == "__main__":
    main()
