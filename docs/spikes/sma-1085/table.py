# SPDX-License-Identifier: Apache-2.0
"""Agent table and paths of the SMA-1085 test. It makes the SMA-1065 harness importable."""

from __future__ import annotations

import sys
from dataclasses import dataclass
from pathlib import Path

DIR = Path(__file__).resolve().parent
SPIKE_1065 = DIR.parent / "sma-1065"
sys.path.insert(0, str(SPIKE_1065 / "harness"))

import common

GATEWAY_PORT = 18160 + common.PORT_OFFSET
GATEWAY_URL = f"http://{common.HOST}:{GATEWAY_PORT}"
# The gateway gives the true run to agent A in this header. Agent A sends it back in `_meta`, on
# a path that is always correct. The rules never read it: it is only for the count.
TRUTH_HEADER = "x-spike-true-run"
TRUTH_META = "spike/true-run"
CALL_ID_META = "io.paigasus/tool-call-id"
STARTED_META = "spike/tool-started-epoch-ms"
FIXTURES = DIR / "fixtures"
RECORDS = common.SPIKE_HOME / "match-records"


@dataclass(frozen=True)
class Agent:
    name: str
    port: int
    framework: str  # "strands", "langgraph", "helikon" or "hostile"
    # "shared" and "other" are wrong developer code: one variable for all runs, or the newest token
    # of a different run. "none" sends no token.
    token: str = "context"
    extra: tuple[str, ...] = ()
    path: str = "/"


AGENTS = {
    a.name: a
    for a in (
        Agent("strands", 18161 + common.PORT_OFFSET, "strands"),
        Agent("strands-shared", 18162 + common.PORT_OFFSET, "strands", "shared"),
        Agent("langgraph", 18163 + common.PORT_OFFSET, "langgraph"),
        Agent("langgraph-shared", 18164 + common.PORT_OFFSET, "langgraph", "shared"),
        # The model does not stream, so the adapter gives the tool call events only after the tool.
        Agent("langgraph-nostream", 18165 + common.PORT_OFFSET, "langgraph", extra=("--no-stream",)),
        Agent("helikon", 18166 + common.PORT_OFFSET, "helikon", path="/invocations"),
        Agent("helikon-shared", 18167 + common.PORT_OFFSET, "helikon", "shared", path="/invocations"),
        # The published MCP client of Helikon. It cannot send a token for each call.
        Agent("helikon-packaged", 18168 + common.PORT_OFFSET, "helikon", "none", path="/invocations"),
        Agent("strands-other", 18170 + common.PORT_OFFSET, "strands", "other"),
        Agent("langgraph-other", 18171 + common.PORT_OFFSET, "langgraph", "other"),
        Agent("helikon-other", 18172 + common.PORT_OFFSET, "helikon", "other", path="/invocations"),
        Agent("hostile", 18169 + common.PORT_OFFSET, "hostile"),
    )
}
