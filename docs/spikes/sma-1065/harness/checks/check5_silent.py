# SPDX-License-Identifier: Apache-2.0
"""Check 5: a run with no event for 5 minutes.

The two stub controls run first. Then the scenario `silent` runs one time on
`helikon`, `strands-s1` and `langgraph-l1` at the same time. The script takes about
320 s. With `--dry`, the agents run the short scenario `text-tool` with a small
limit. This tests the script only, and the verdicts go to `check5-dry`.

The proxy records one time for each frame: the arrival time of the chunk that ended
the frame. So "no byte" means: no chunk that ended an event or a comment.
"""

from __future__ import annotations

import json
import statistics
import sys
import time
from concurrent.futures import ThreadPoolExecutor

import client
import common

AGENTS = ("helikon", "strands-s1", "langgraph-l1")
PASS_GAP_S = 300.0
TIMEOUT_S = 400
DRY = "--dry" in sys.argv
CHECK = "check5-dry" if DRY else "check5"


def do_run(agent: str, scenario: str) -> dict:
    run = client.new_token("")
    label = f"{CHECK}-{run}"
    body = {
        "threadId": client.new_token("thr"),
        "runId": client.new_token("run"),
        "messages": [client.user_message("go", run, scenario)],
        "tools": [],
        "context": [],
        "state": {},
        "forwardedProps": {},
    }
    out = {"agent": agent, "run": run, "label": label, "result": None, "exception": None}
    try:
        out["result"] = client.run_agent(agent, body, label=label, timeout_s=TIMEOUT_S)
    except Exception as error:  # a broken run must not stop the other runs
        out["exception"] = f"{type(error).__name__}: {error}"
    return out


def longest(times: list[float]) -> float | None:
    """The longest distance in seconds between two neighbours of `times` (in ms)."""
    gaps = [b - a for a, b in zip(times, times[1:])]
    return round(max(gaps) / 1000, 3) if gaps else None


def measure(info: dict) -> dict:
    agent = info["agent"]
    directory = common.record_dir(agent, info["label"])
    frames = common.read_ndjson(directory / "frames.ndjson")
    head_path = directory / "response-head.json"
    head = json.loads(head_path.read_text()) if head_path.exists() else {}
    close_path = directory / "close.json"
    close = json.loads(close_path.read_text()) if close_path.exists() else {}
    events, comments = [], []
    for frame in frames:
        if frame["kind"] == "comment":
            comments.append(frame)
            continue
        if frame.get("partial"):
            continue  # an incomplete last event. An SSE client discards it.
        event = client.parse_frame(frame["text"].splitlines())
        events.append((frame["t_ms"], (event or {}).get("type"), frame))
    start = [head["t_ms"]] if "t_ms" in head else []
    end = [close["upstream_closed_ms"]] if close.get("upstream_closed_ms") is not None else []
    periods = [round((b["t_ms"] - a["t_ms"]) / 1000, 3) for a, b in zip(comments, comments[1:])]
    types = [kind for _, kind, _ in events]
    return {
        "label": f"{agent}/{info['label']}",
        "status": head.get("status"),
        "events": len(events),
        "event_types_without_raw": [t for t in types if t != "RAW"],
        "last_event": types[-1] if types else None,
        "run_finished": "RUN_FINISHED" in types,
        "run_error": next((f["text"][:500] for _, kind, f in events if kind == "RUN_ERROR"), None),
        "longest_gap_between_two_events_s": longest([t for t, _, _ in events]),
        "longest_time_with_no_event_s": longest(start + [t for t, _, _ in events] + end),
        "longest_time_with_no_byte_s": longest(start + [f["t_ms"] for f in frames] + end),
        "comments": len(comments),
        "comment_texts": sorted({c["text"].strip() for c in comments}),
        "comment_times_s": [round(c["t_ms"] / 1000, 3) for c in comments],
        "comment_period_s": (
            {"min": min(periods), "median": round(statistics.median(periods), 3), "max": max(periods)}
            if periods
            else None
        ),
        "ended_by": close.get("ended_by"),
        "closed_at_s": round(close["upstream_closed_ms"] / 1000, 3) if end else None,
        "transport_error": info["result"].transport_error if info["result"] else None,
        "proxy_error": info["result"].error if info["result"] else None,
        "exception": info["exception"],
        "progress": client.progress(agent, info["run"]),
    }


def judge(m: dict, pass_gap_s: float) -> tuple[str, str]:
    """The same rule for the stubs and for the agents."""
    complete = m["run_finished"] and m["last_event"] == "RUN_FINISHED" and not m["run_error"]
    broken = m["transport_error"] or m["proxy_error"] or m["exception"]
    if complete and not broken and m["ended_by"] == "agent":
        gap = m["longest_gap_between_two_events_s"]
        if gap is not None and gap >= pass_gap_s:
            return "pass", f"RUN_FINISHED after a gap of {gap} s; the connection stayed open"
        return "not conclusive", f"RUN_FINISHED, but the longest gap is only {gap} s"
    if m["run_error"]:
        return "fail", f"error event; the stream ended at {m['closed_at_s']} s, side: {m['ended_by']}"
    if m["exception"] and m["ended_by"] != "agent":
        return "not conclusive", f"the client failed: {m['exception']}"
    side = {"agent": "closed by the agent", "error": "connection broken on the agent side",
            "client": "closed by the client"}.get(m["ended_by"], "side unknown")
    return "fail", f"{side} at {m['closed_at_s']} s with no final event"


def refine(verdict: str, reason: str, m: dict) -> tuple[str, str]:
    """A "fail" of an agent counts only if the silent run started.

    An agent that is down (502) or an HTTP 4xx or 5xx answer says nothing about silence.
    """
    started = any(l["tool"] == "wait" and l["phase"] == "start" for l in m["progress"])
    if verdict == "fail" and (m["status"] != 200 or not started):
        return "not conclusive", f"the silent run did not start (status {m['status']}, wait start: {started}); {reason}"
    return verdict, reason


def report(info: dict, controls: dict, controls_ok: bool, pass_gap: float) -> None:
    agent = info["agent"]
    m = measure(info)
    verdict, reason = judge(m, pass_gap)
    if not controls_ok:
        verdict, reason = "not conclusive", "a stub control did not pass"
    if not DRY:
        verdict, reason = refine(verdict, reason, m)
    waited = [l for l in m["progress"] if l["tool"] == "wait"]
    if not DRY and verdict == "pass" and [l["phase"] for l in waited] != ["start", "end"]:
        verdict, reason = "not conclusive", "the tool wait has no start and end line"
    if agent == "helikon":
        keep_alive = "not measurable: the comments cannot be turned off"
    else:
        keep_alive = f"{m['comments']} comments; longest time with no byte {m['longest_time_with_no_byte_s']} s"
    details = {"measured": m, "keep_alive": keep_alive, "controls": controls,
               "limit": "the proxy has no idle limit; this is true only for this path. "
                        "'No byte' uses the times of complete frames, not of raw chunks."}
    client.write_verdict(CHECK, agent, verdict, reason, [m["label"]], details)
    print(
        f"\n== {agent}: {verdict}: {reason}\n"
        f"  events={m['events']} last={m['last_event']} ended_by={m['ended_by']} closed_at={m['closed_at_s']} s\n"
        f"  gap(two events)={m['longest_gap_between_two_events_s']} s "
        f"no-event={m['longest_time_with_no_event_s']} s no-byte={m['longest_time_with_no_byte_s']} s\n"
        f"  comments={m['comments']} texts={m['comment_texts']} period={m['comment_period_s']}\n"
        f"  transport_error={m['transport_error']} proxy_error={m['proxy_error']} exception={m['exception']}",
        flush=True,
    )


def main() -> None:
    started = time.monotonic()
    controls = {}
    with ThreadPoolExecutor(2) as pool:
        infos = list(pool.map(lambda a: do_run(a, "text-tool"), ("stub-close", "stub-comment")))
    for info in infos:
        measured = measure(info)
        controls[info["agent"]] = {"verdict": judge(measured, 0.0), "measured": measured}
    close, comment = controls["stub-close"], controls["stub-comment"]
    # The stub closes after 3 s of silence. An earlier close is a different failure.
    close_ok = (
        close["verdict"][0] == "fail"
        and close["verdict"][1].startswith("closed by the agent")
        and (close["measured"]["closed_at_s"] or 0) >= 3
    )
    period = comment["measured"]["comment_period_s"]
    comment_ok = bool(period) and 0.9 <= period["median"] <= 1.1 and comment["verdict"][0] == "pass"
    controls["stub-close"]["passed"] = close_ok
    controls["stub-comment"]["passed"] = comment_ok
    print(f"control stub-close: passed={close_ok} {close['verdict']} "
          f"no-byte={close['measured']['longest_time_with_no_byte_s']} s")
    print(f"control stub-comment: passed={comment_ok} comments={comment['measured']['comments']} period={period}",
          flush=True)

    pass_gap = 0.0 if DRY else PASS_GAP_S
    scenario = "text-tool" if DRY else "silent"
    with ThreadPoolExecutor(len(AGENTS)) as pool:
        infos = list(pool.map(lambda a: do_run(a, scenario), AGENTS))

    for info in infos:
        try:
            report(info, controls, close_ok and comment_ok, pass_gap)
        except Exception as error:  # one bad record must not stop the other agents
            reason = f"the check script failed: {type(error).__name__}: {error}"
            client.write_verdict(CHECK, info["agent"], "not conclusive", reason, [], {})
            print(f"{info['agent']}: {reason}")
    print(f"\n{CHECK}: {time.monotonic() - started:.0f} s")


if __name__ == "__main__":
    main()
