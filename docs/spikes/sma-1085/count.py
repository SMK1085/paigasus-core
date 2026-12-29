# SPDX-License-Identifier: Apache-2.0
"""Counts the results from the record files. Usage: count.py [directory]. Default: `fixtures/`.

It prints Markdown tables. It uses only the standard library, and no process of the test.
Each number is "refused calls / all calls" if the table does not say something else.
"""

from __future__ import annotations

import json
import sys
from collections import Counter, defaultdict
from dataclasses import dataclass, field
from pathlib import Path

import match

WAIT_MS = 2000
# (rule, wait in ms). A wait of 0 is a check at the time when the call arrives.
POLICIES = [
    ("end", 0),
    ("fields", 0),
    ("args", WAIT_MS),
    ("fields", WAIT_MS),
    ("fields+release", WAIT_MS),
    ("name", WAIT_MS),
    ("id", WAIT_MS),
    ("id-many", WAIT_MS),
]
# Calls at the tool server for each run of a scenario. A lost call must not look like a good result.
EXPECTED = {"mix": 5, "same-parallel": 3, "same-serial": 3, "fixed-id": 2, "retry": 2, "own-calls": 2}


@dataclass
class RunRecord:
    head: dict
    stream: match.Stream = field(default_factory=match.Stream)
    closed: float | None = None
    last: str | None = None


def load(path: Path) -> tuple[dict[str, RunRecord], list[dict], list[dict]]:
    runs, calls, snapshots = {}, [], []
    lines = [json.loads(line) for line in path.read_text().splitlines()]
    for line in lines:
        if line["k"] == "run":
            runs[line["run"]] = RunRecord(line)
    for line in lines:
        kind = line["k"]
        if kind == "event":
            run = runs[line["run"]]
            run.stream.feed(line, line["t"])
            if line["type"].startswith("RUN_"):
                run.last = line["type"]
        elif kind == "closed":
            runs[line["run"]].closed = line["t"]
        elif kind == "call":
            calls.append(line)
        elif kind == "snapshot":
            snapshots.append(line)
    return runs, sorted(calls, key=lambda c: c["t"]), snapshots


def apply(rule: str, wait_ms: float, runs: dict, calls: list[dict], carry: bool = False) -> dict[str, str | None]:
    """The matched event id for each call, or None. An event after the answer does not count: if the
    gateway holds the call, the answer does not exist yet, and A cannot send what follows it.
    With "+release", a call that got a planned error gives its event back."""
    rule, _, release = rule.partition("+")
    for run in runs.values():
        for event in run.stream.calls:
            event.used = False
    result = {}
    for call in calls:
        run = runs.get(call["token_run"])
        events = list(run.stream.calls) if run else []
        if run and carry and run.head.get("carry_from"):
            events += runs[run.head["carry_from"]].stream.calls
        found = match.find(rule, events, call, min(call["t"] + wait_ms, call["answered"]))
        if found:
            found[0].used = not (release and call["outcome"] == "failed")
        result[call["n"]] = found[0].id if found else None
    return result


def table_of(rows: list[list], head: list[str]) -> None:
    print("| " + " | ".join(head) + " |")
    print("|" + "---|" * len(head))
    for row in rows:
        print("| " + " | ".join(str(c) for c in row) + " |")
    print()


def problems(name: str, runs: dict, calls: list[dict]) -> None:
    """Missing calls and runs with no good end. These make a count wrong."""
    seen = Counter(c["true_run"] for c in calls)
    for run_name, run in runs.items():
        scenario = run.head.get("scenario") or ""
        expected = 0 if scenario == "approval" else 2 if scenario.startswith("pick-") else EXPECTED.get(scenario, 1)
        if scenario in ("victim",) or scenario.startswith("forge"):
            continue
        # With a refusal, A can make more or fewer calls.
        if run.head["mode"] == "observe" and seen[run_name] != expected:
            print(f"PROBLEM {name}: {run_name} ({scenario}) has {seen[run_name]} calls, not {expected}")
        if run.last != "RUN_FINISHED":
            print(f"PROBLEM {name}: {run_name} ({scenario}) ended with {run.last}")


def observe(path: Path, carry: bool = False) -> None:
    runs, calls, snapshots = load(path)
    problems(path.stem, runs, calls)
    by_scenario = defaultdict(list)
    for call in calls:
        by_scenario[runs[call["token_run"]].head["scenario"]].append(call)
    has_id = any(c.get("call_id") for c in calls)
    policies = [p for p in POLICIES if not p[0].startswith("id") or has_id]
    results = {p: apply(*p, runs, calls) for p in policies}
    if carry:
        for rule in ("fields", "id-many"):
            policies.append((f"{rule}+carry", WAIT_MS))
            results[policies[-1]] = apply(rule, WAIT_MS, runs, calls, carry=True)
    print(f"### {path.stem}\n")
    rows = []
    for scenario, items in [*sorted(by_scenario.items()), ("all", calls)]:
        rows.append([scenario, *(f"{sum(results[p][c['n']] is None for c in items)} / {len(items)}" for p in policies)])
    table_of(rows, ["Scenario", *(f"{r}, {'at arrival' if w == 0 else 'wait 2 s'}" for r, w in policies)])
    if not has_id:
        print("No call has a tool call id.\n")
    timing(runs, calls, snapshots)


def timing(runs: dict, calls: list[dict], snapshots: list[dict]) -> None:
    """The order of the events and the calls, for the calls that the rule `fields` can match at any time."""
    counts, waits, margins, total = Counter(), {"complete arguments": [], "the end event": []}, [], 0
    for run in runs.values():
        for event in run.stream.calls:
            event.used = False
    for call in calls:
        found = match.find("fields", runs[call["token_run"]].stream.calls, call, float("inf"))
        if not found:
            continue
        event, total = found[0], total + 1
        event.used = True
        started = call.get("tool_started") or call["t"]
        ended = event.ended if event.ended is not None else float("inf")
        counts["the tool starts before the end event"] += started < ended
        counts["the tool starts before the arguments are complete"] += started < event.complete
        counts["the call arrives before the end event"] += call["t"] < ended
        counts["the call arrives before the arguments are complete"] += call["t"] < event.complete
        counts["the arguments are complete only after the answer"] += event.complete > call["answered"]
        counts["a snapshot shows the call before the answer"] += any(
            s["run"] == call["token_run"] and event.id in s["ids"] and s["t"] < call["answered"] for s in snapshots
        )
        if event.complete <= call["answered"]:
            waits["complete arguments"].append(max(0, event.complete - call["t"]))
            margins.append(call["t"] - event.complete)
        if ended <= call["answered"]:
            waits["the end event"].append(max(0, ended - call["t"]))
    table_of([[k, f"{v} / {total}"] for k, v in counts.items()], ["Order at the gateway", "Calls"])
    for name, values in waits.items():
        if values:
            print(f"Longest wait for {name}: {max(values):.1f} ms ({len(values)} calls)\n")
    if margins:
        margins.sort()
        print(
            f"Time from the complete arguments to the call: shortest {margins[0]:.1f} ms, "
            f"median {margins[len(margins) // 2]:.1f} ms\n"
        )


def enforce(path: Path) -> None:
    runs, calls, _ = load(path)
    problems(path.stem, runs, calls)
    by_group = defaultdict(Counter)
    for call in calls:
        head = runs[call["token_run"]].head
        name = head["scenario"] + (f", delay {head['delay_s']} s" if head["delay_s"] else "")
        by_group[name][call["outcome"]] += 1
        by_group["all"][call["outcome"]] += 1
    print(f"### {path.stem}\n")
    rows = [[n, c["refused"], sum(c.values()), c["run-closed"]] for n, c in sorted(by_group.items())]
    table_of(rows, ["Scenario", "Refused", "Calls", "Run closed"])


def attack(paths: list[Path], title: str, live: str) -> None:
    rows = []
    for path in paths:
        runs, calls, _ = load(path)
        problems(path.stem, runs, calls)
        wrong = [c for c in calls if c["token_run"] != c["true_run"]]
        active = [c for c in wrong if c["outcome"] != "run-closed" and runs[c["true_run"]].closed > c["t"]]
        right = [c for c in calls if c["token_run"] == c["true_run"]]
        with_id = apply("id-many", WAIT_MS, runs, calls) if any(c.get("call_id") for c in calls) else None
        framework, kind, parallel, tasks = path.stem.split("-")[1:]
        rows.append(
            [
                framework,
                kind,
                parallel,
                tasks,
                len(calls),
                len(wrong) - len(active),
                len(active),
                f"{sum(c['outcome'] == 'refused' for c in active)} / {len(active)}",
                f"{sum(c['outcome'] == 'refused' for c in right)} / {len(right)}",
                f"{sum(with_id[c['n']] is None for c in active)} / {len(active)}" if with_id else "no id",
                f"{sum(with_id[c['n']] is None for c in right)} / {len(right)}" if with_id else "no id",
            ]
        )
    print(f"### {title}\n")
    rows.sort(key=lambda r: (r[1] == "other", r[2], r[0], r[3] == "unique", r[3].zfill(3)))
    table_of(
        rows,
        [
            "Agent",
            "Token",
            "Runs at the same time",
            "Different tasks",
            "Calls",
            "Wrong, run closed",
            "Wrong, two active runs",
            f"Found by `{live}`, live",
            f"Correct calls that `{live}` refused, live",
            "Found by `id-many`, count",
            "Correct calls that `id-many` refused, count",
        ],
    )


def control(path: Path) -> None:
    runs, calls, _ = load(path)
    counts = defaultdict(Counter)
    for call in calls:
        head = runs[call["token_run"]].head
        kind = call["true_run"] if call["true_run"].startswith("control-") else "a call of A"
        if head["scenario"].startswith("forge") or head["scenario"] == "victim":
            attacker = runs[call["true_run"]].head["scenario"]
            kind = "hostile, " + ("false event" if attacker == "forge-1" else "no false event")
        elif head["blind"]:
            kind = "a call of A, no event for the matcher"
        if head.get("test") == "copy" and call["args"]["task"].endswith("task 5"):
            kind = "the copy" if call["true_run"].startswith("control-") else "the call of A that has a copy"
        elif head.get("test"):
            kind += f", test {head['test']}" if kind == "a call of A" else ""
        counts[kind][call["outcome"]] += 1
    print(f"### {path.stem}\n")
    table_of([[k, c["refused"], sum(c.values())] for k, c in sorted(counts.items())], ["Call", "Refused", "Calls"])


def packaged(directory: Path) -> None:
    """The published Helikon client sends no token. The text of the task names the run here."""
    path = directory / "no-token.ndjson"
    if not path.exists():
        return
    runs, _, _ = load(directory / "observe-helikon-packaged.ndjson")
    calls = [json.loads(line) for line in path.read_text().splitlines()]
    for call in calls:
        call["token_run"] = call["args"]["task"].split()[0]
    calls.sort(key=lambda c: c["t"])
    result = apply("fields", WAIT_MS, runs, calls)
    print("### observe-helikon-packaged\n")
    print(
        f"Calls: {len(calls)}. Calls with a token or an id: {sum(bool(c.get('call_id') or c.get('true_run')) for c in calls)}. "
        f"With the run from the text of the task, `fields` refuses {sum(v is None for v in result.values())} / {len(calls)}.\n"
    )


def old_order() -> None:
    """The order in the LangGraph fixtures of SMA-1065: the start of a local tool, and the end event."""
    late, early = [], []
    for directory in sorted((Path(__file__).resolve().parent.parent / "sma-1065" / "fixtures").glob("langgraph-*/*/")):
        progress, frames = directory / "progress.ndjson", directory / "frames.ndjson"
        if not progress.exists() or not frames.exists():
            continue
        origin = json.loads((directory / "close.json").read_text())["start_epoch_ms"]
        starts = [
            r["t_epoch_ms"] - origin
            for r in map(json.loads, progress.read_text().splitlines())
            if r["phase"] == "start" and r["t_epoch_ms"] >= origin
        ]
        ends = [
            f["t_ms"]
            for f in map(json.loads, frames.read_text().splitlines())
            if json.loads(f["text"].partition("data:")[2] or "{}").get("type") == "TOOL_CALL_END"
        ]
        for start, end in zip(starts, ends):
            (late if end > start else early).append((directory.name, round(end - start, 1)))
    print("### LangGraph fixtures of SMA-1065: local tools\n")
    print(f"The tool starts before the end event: {len(late)} / {len(late) + len(early)}\n")
    for name, difference in late:
        print(f"- `{name}`: the end event is {difference} ms after the start of the tool")
    print()


def main() -> int:
    directory = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).resolve().parent / "fixtures"
    names = sorted(directory.glob("*.ndjson"))
    for path in names:
        if path.stem.startswith("observe-") and path.stem != "observe-helikon-packaged":
            observe(path)
        if path.stem.startswith("approval-") and path.stem.endswith("-observe"):
            observe(path, carry=True)
    packaged(directory)
    old_order()
    for path in names:
        if path.stem.startswith(("enforce-", "delay-")) or (
            path.stem.startswith("approval-") and "enforce" in path.stem
        ):
            enforce(path)
    attack([p for p in names if p.stem.startswith("attack-")], "Attack", "fields")
    attack([p for p in names if p.stem.startswith("liveid-")], "Attack, with the id rule in the gateway", "id-many")
    for path in names:
        if path.stem.startswith("control-") or path.stem == "hostile":
            control(path)
    return 0


if __name__ == "__main__":
    sys.exit(main())
