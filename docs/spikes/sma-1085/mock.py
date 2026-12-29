# SPDX-License-Identifier: Apache-2.0
"""The mock model of SMA-1065 with the scenarios of this test.

It replaces `plan_turn` and `split_json` of the harness module in this process only.
k = number of tool results after the newest marker.

    mix               k=0: 3 calls with 3 tasks in one answer. k=3 and k=4: one call each.
    same-parallel     k=0: 3 equal calls in one answer.
    same-serial       3 equal calls, one in each of 3 answers.
    fixed-id          2 calls with 2 tasks in 2 answers, and the same tool call id.
    form-<n>          one call with the argument text FORMS[n].
    big               one call with a task of about 24000 characters, in many pieces.
    rewrite, retry    one call. The developer code of A changes the task, or tries again.
    other-tool        one call of `ask_b`. Its code calls `agent_b` with the same text.
    own-calls         one call of `research`. Its code calls `agent_b` 2 times with new texts.
    approval          one call of `agent_c`, which needs an approval in A.
    pick-<i>-<j>      2 calls in 2 answers, with the common tasks i and j.
"""

from __future__ import annotations

import json
import re

import table  # noqa: F401  # isort: skip  (it sets the import path, so it is first)

import common
import mock_model
import uvicorn

FORMS = [
    '{ "thread" : "t1",\n  "task" : "%s order and spaces" }',
    '{"task": "%s \\u00e4\\u20ac \\ud83d\\ude80 escapes"}',
    '{"task": "%s ä€🚀 no escapes"}',
    '{"task": "%s numbers", "extra": {"a": 1.0, "b": 1e2, "c": 0.1, "d": 1E-7}}',
    '{"task": "%s big number", "extra": {"n": 9007199254740993, "m": 18446744073709551615}}',
    '{"task": "%s empty thread", "thread": ""}',
    '{"task": "%s one field"}',
    '{"task": "  %s spaces around \\n"}',
    '{"task": "%s first", "task": "%s second"}',
    '{"task": "%s nested", "extra": {"z": [1, {"y": null, "x": [true, ""]}], "a": "1"}}',
    '{"task": "%s null", "thread": null}',
    '{"task": "%s unknown field", "extra": "x"}',
]


class Raw(dict):
    """Arguments with an exact text."""

    def __init__(self, text: str, pieces: int = 2):
        super().__init__(json.loads(text))
        self.text, self.pieces = text, pieces


def split_json(args: dict) -> list[str]:
    text = args.text if isinstance(args, Raw) else json.dumps(args)
    size = max(1, -(-len(text) // getattr(args, "pieces", 2)))
    return [text[i : i + size] for i in range(0, len(text), size)]


def common_task(index: str) -> str:
    return f"Common request number {index}."


def plan_turn(run, scenario, k):
    done = [("text", ["Do", "ne."], 0.0)]

    def call(task: str, tool: str = "agent_b") -> tuple:
        return ("tool", tool, {"task": task})

    if scenario == "mix":
        if k == 0:
            return [call(f"{run} task {n}") for n in (1, 2, 3)]
        return [call(f"{run} task {k + 1}")] if k < 5 else done
    if scenario == "same-parallel":
        return done if k else [call(f"{run} same") for _ in range(3)]
    if scenario == "same-serial":
        return [call(f"{run} same")] if k < 3 else done
    if scenario == "fixed-id":
        return [(*call(f"{run} task {k}"), mock_model.FIXED_TOOL_ID)] if k < 2 else done
    if scenario == "big":
        return done if k else [("tool", "agent_b", Raw(json.dumps({"task": f"{run} " + "long täxt " * 2400}), 60))]
    if scenario in ("rewrite", "retry"):
        return done if k else [call(f"{scenario}: {run}")]
    if scenario == "other-tool":
        return done if k else [("tool", "ask_b", {"question": f"{run} question"})]
    if scenario == "own-calls":
        return done if k else [("tool", "research", {"topic": f"{run} topic"})]
    if scenario == "approval":
        return done if k else [call(f"{run} needs approval", "agent_c")]
    if found := re.fullmatch(r"form-(\d+)", scenario or ""):
        text = FORMS[int(found[1])].replace("%s", str(run))
        return done if k else [("tool", "agent_b", Raw(text))]
    if found := re.fullmatch(r"pick-(\w+)-(\w+)", scenario or ""):
        return [call(common_task(found[k + 1]))] if k < 2 else done
    return [("text", ["ok"], 0.0)]


mock_model.plan_turn = plan_turn
mock_model.split_json = split_json

if __name__ == "__main__":
    uvicorn.run(
        mock_model.app, host=common.HOST, port=common.MOCK_PORT, log_level="warning", timeout_graceful_shutdown=2
    )
