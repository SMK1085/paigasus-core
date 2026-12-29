# SPDX-License-Identifier: Apache-2.0
"""Writes the records into `fixtures/` in a shorter form. The rules give the same result on them.

- The text of the scenario `big` becomes its SHA-256 value, in the event and in the call.
- Not in the sets `observe-*`: the parts of the arguments of one call become one part, with the
  time of the last part.
- The result events and the start events of the runs are left out. A snapshot stays only in the sets
  `observe-*` and `approval-*`, and only if it shows a tool call for the first time.

It stops if a line has a token of the test or a local path.
"""

from __future__ import annotations

import hashlib
import json
import re
import sys

import table

FORBIDDEN = re.compile(r"pgd1\.|/Users/|/home/|/private/|sk-")
DROPPED = {"TOOL_CALL_RESULT", "RUN_STARTED"}


def short(args):
    if isinstance(args, dict) and isinstance(args.get("task"), str) and len(args["task"]) > 1000:
        return {**args, "task": "sha256:" + hashlib.sha256(args["task"].encode()).hexdigest()}
    return args


def convert(lines: list[dict], keep_parts: bool, keep_snapshots: bool) -> list[dict]:
    scenario = {line["run"]: line["scenario"] for line in lines if line["k"] == "run"}
    result, parts, shown = [], {}, set()
    for line in lines:
        if line["k"] == "event":
            if line["type"] in DROPPED:
                continue
            key = (line["run"], line.get("toolCallId"))
            merge = not keep_parts or scenario[line["run"]] == "big"
            if merge and line["type"] == "TOOL_CALL_ARGS":
                if key in parts:
                    # The merged part moves to the time of the last part.
                    line = {**line, "delta": parts[key]["delta"] + line["delta"]}
                    parts[key]["type"] = "merged"
                parts[key] = line
            elif line["type"] == "TOOL_CALL_END" and key in parts:
                part = parts.pop(key)
                if scenario[line["run"]] == "big":
                    part["delta"] = json.dumps(short(json.loads(part["delta"])))
        elif line["k"] == "snapshot":
            new = {(line["run"], i) for i in line["ids"]} - shown
            if not keep_snapshots or not new:
                continue
            shown |= new
        elif line["k"] == "call":
            line["args"] = short(line["args"])
        result.append(line)
    return [line for line in result if line.get("type") != "merged"]


def compact(line: dict) -> str:
    line = {k: v for k, v in line.items() if v is not None}
    return json.dumps(line, ensure_ascii=False, separators=(",", ":"))


def main() -> int:
    table.FIXTURES.mkdir(exist_ok=True)
    for path in sorted(table.RECORDS.glob("*.ndjson")):
        lines = [json.loads(line) for line in path.read_text().splitlines()]
        converted = convert(lines, path.stem.startswith("observe-"), path.stem.startswith(("observe-", "approval-")))
        text = "\n".join(compact(x) for x in converted) + "\n"
        if found := FORBIDDEN.search(text):
            print(f"{path.name}: the forbidden text {found[0]!r} is in the record", file=sys.stderr)
            return 1
        (table.FIXTURES / path.name).write_text(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
