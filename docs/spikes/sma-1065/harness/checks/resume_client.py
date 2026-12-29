# SPDX-License-Identifier: Apache-2.0
"""The late client of addition 4. It is not a check. `addition4_late_resume.py` starts it.

It is a new process that sends one resume. It knows only the ticket: the thread id and the
interrupt id. The agent name, the form of the resume and the record label come from the
command line, because they are not data of the interrupted run.

`--kept` and `--add` give it more data that a client could keep. The check uses them only
after a smaller body failed.
"""

from __future__ import annotations

import argparse
import json
import os
import sys
import time
from pathlib import Path

import client
import common

ADDABLE = ("history", "tools", "state")
OMITTABLE = ("messages", "runId")


def approval(agent: str) -> dict:
    """The approval payload that each adapter documents."""
    if common.AGENTS[agent].process == "langgraph":
        return {"decisions": [{"type": "approve"}]}
    return {"approved": True}


def make_body(ticket: dict, agent: str, form: str, add: list[str], kept: dict, omit: list[str]) -> dict:
    body: dict = {"threadId": ticket["threadId"], "runId": client.new_token("run"), "messages": []}
    if form == "resume":
        entry = {"interruptId": ticket["interruptId"], "status": "resolved", "payload": approval(agent)}
        body["resume"] = [entry]
    else:
        body["forwardedProps"] = {"command": {"resume": approval(agent)}}
    if "history" in add:
        body["messages"] = kept["history"]
    for name in ("tools", "state"):
        if name in add:
            body[name] = kept[name]
    for name in omit:
        body.pop(name, None)
    return body


def main() -> int:
    if len(sys.argv) == 1:
        print("resume_client is a helper of addition4_late_resume. It does nothing alone.")
        return 0
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ticket", type=Path, required=True)
    parser.add_argument("--agent", choices=sorted(common.AGENTS), required=True)
    parser.add_argument("--form", choices=("resume", "command"), default="resume")
    parser.add_argument("--mode", choices=("plain", "hash"), default="plain", help="the mode of the proxy")
    parser.add_argument("--label", required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--kept", type=Path)
    parser.add_argument("--add", choices=ADDABLE, action="append", default=[])
    parser.add_argument("--omit", choices=OMITTABLE, action="append", default=[])
    args = parser.parse_args()

    ticket = json.loads(args.ticket.read_text())
    if set(ticket) != {"threadId", "interruptId"}:
        raise SystemExit("the ticket must hold only threadId and interruptId")
    if args.add and args.kept is None:
        raise SystemExit("--add needs --kept")
    kept = json.loads(args.kept.read_text()) if args.kept else {}
    body = make_body(ticket, args.agent, args.form, args.add, kept, args.omit)

    sent = int(time.time() * 1000)
    result = client.run_agent(args.agent, body, mode=args.mode, label=args.label)
    answer = {
        "pid": os.getpid(),
        "sent_epoch_ms": sent,
        "body": body,
        "status": result.status,
        "ended_by": result.ended_by,
        "error": result.error or result.transport_error,
        "frames": [event for event in result.frames if event.get("type") != "RAW"],
    }
    if result.status != 200:
        answer["answer_text"] = (result.record_dir / "stream.sse").read_text(errors="replace")[:2000]
    common.write_json(args.out, answer)
    return 0


if __name__ == "__main__":
    sys.exit(main())
