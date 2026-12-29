# SPDX-License-Identifier: Apache-2.0
"""Test 2: the token shows in no model request, AG-UI event, checkpoint, session file or log.

The check searches each file of SPIKE_HOME for each token of the other checks. Run it last.
Expected places are not a leak: the records of the stub, and the request records of the
proxy (the proxy has the role of the gateway, which sends the header).

Control: one run for each framework has a token in `context`, a second token in `state`
and a third token in the text of the user message. The search must find the third token
in a model request, an AG-UI event and a checkpoint or session file. The other two show
what each framework does with `context` and `state`.
"""

from __future__ import annotations

import re
import sys
import time
from collections import defaultdict

import client
import common
import dlib

CHECK = "d2_leak"
AGENTS = ("strands-d", "langgraph-d")
TOKEN = re.compile(rb"pgd1\.[A-Za-z0-9_-]{60}")
EXPECTED_NAMES = {"request.json", "upstream-request.json"}


def place(relative: str) -> str | None:
    """The kind of place, or None for a place where the token must be."""
    parts = relative.split("/")
    if parts[0] in ("venvs", "tokens.ndjson", "stub-mcp.ndjson", "pids.json"):
        return None
    if parts[0] == "records":
        if parts[-1] in EXPECTED_NAMES:
            return None
        return "model request" if parts[-1] == "model-requests.ndjson" else "AG-UI event"
    return {"state": "checkpoint or session file", "logs": "log", "otel": "telemetry"}.get(parts[0], f"other: {parts[0]}")


def control_runs() -> None:
    for agent in AGENTS:
        run = client.new_token("")
        in_context = dlib.new_delegation(agent, "control-context")
        in_state = dlib.new_delegation(agent, "control-state")
        in_message = dlib.new_delegation(agent, "control-message")
        payload = dlib.body(client.new_token("thr"), run, "agentb-one",
                            context=[{"description": "delegation", "value": in_context}],
                            state={"delegation": in_state})
        payload["messages"][0]["content"] += f" {in_message}"
        dlib.run_agent(agent, payload, dlib.new_delegation(agent, CHECK), f"d2-control-{run}")
    time.sleep(2)


if __name__ == "__main__":
    control_runs()
    owner = {line["token"].encode(): line for line in common.read_ndjson(dlib.TOKENS)}
    found: dict[tuple[str, str], dict[str, set]] = defaultdict(lambda: defaultdict(set))
    files = 0
    for path in sorted(common.SPIKE_HOME.rglob("*")):
        relative = path.relative_to(common.SPIKE_HOME).as_posix()
        if not path.is_file() or relative.startswith("venvs/"):
            continue
        kind = place(relative)
        if kind is None:
            continue
        files += 1
        for token in set(TOKEN.findall(path.read_bytes())):
            line = owner.get(token)
            if line is None:
                continue
            group = "control" if line["purpose"].startswith("control") else "real"
            found[(line["agent"], group)][f"{line['purpose']}: {kind}" if group == "control" else kind].add(
                relative.split("/")[0] + "/.../" + relative.split("/")[-1])
    result = 0
    for agent in sorted({line["agent"] for line in owner.values()}):
        real = {kind: sorted(paths) for kind, paths in found[(agent, "real")].items()}
        control = {kind: sorted(paths) for kind, paths in found[(agent, "control")].items()}
        tokens = sum(1 for line in owner.values() if line["agent"] == agent and not line["purpose"].startswith("control"))
        has_control = agent in AGENTS
        needed = {f"control-message: {kind}" for kind in ("model request", "AG-UI event", "checkpoint or session file")}
        ok = not real and (needed <= set(control) or not has_control)
        reason = f"{tokens} tokens, {files} files searched: " + ("no token outside the expected places" if not real else f"token found in: {sorted(real)}")
        if has_control:
            reason += f"; control found in: {sorted(control) or 'nothing (the check proves nothing)'}"
        dlib.verdict(CHECK, agent, "pass" if ok else "fail", reason,
                     {"tokens": tokens, "files_searched": files, "leaks": real, "control": control})
        result = result or (0 if ok else 1)
    sys.exit(result)
