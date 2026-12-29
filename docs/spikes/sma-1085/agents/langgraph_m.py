# SPDX-License-Identifier: Apache-2.0
"""Agent A on LangGraph for the SMA-1085 test. Throwaway code.

The token path follows variant "contextvar" of the delegation check of SMA-1065.
`--token shared` and `--token other` are wrong developer code: `shared` keeps the token in one
variable for all runs, and `other` always takes the newest token of a different run.
With `--no-stream` the chat model does not stream.
"""

import argparse
import os
import time
from contextlib import asynccontextmanager
from contextvars import ContextVar
from pathlib import Path
from typing import Annotated

for key in list(os.environ):
    if key.startswith(("ANTHROPIC_", "OPENAI_", "LANGSMITH_", "LANGCHAIN_", "OTEL_")):
        del os.environ[key]
os.environ["LANGSMITH_TRACING"] = "false"
os.environ["LANGCHAIN_TRACING_V2"] = "false"

import uvicorn
from ag_ui_langgraph import LangGraphAgent, add_langgraph_fastapi_endpoint
from fastapi import FastAPI
from langchain.agents import create_agent
from langchain.agents.middleware import HumanInTheLoopMiddleware
from langchain_anthropic import ChatAnthropic
from langchain_core.tools import InjectedToolCallId, tool
from langchain_mcp_adapters.client import MultiServerMCPClient
from langgraph.checkpoint.sqlite.aio import AsyncSqliteSaver

parser = argparse.ArgumentParser()
parser.add_argument("--name", required=True)
parser.add_argument("--port", type=int, required=True)
parser.add_argument("--token", choices=["context", "shared", "other"], required=True)
parser.add_argument("--model-base", required=True)
parser.add_argument("--gateway-url", required=True)
parser.add_argument("--no-stream", action="store_true")
args = parser.parse_args()

request_headers: ContextVar[dict | None] = ContextVar("request_headers", default=None)
# The id of the tool call around a nested call.
outer_call_id: ContextVar[str | None] = ContextVar("outer_call_id", default=None)
TOKENS: list[str] = []  # the tokens of all runs, for the wrong developer code


def select_token(own: str) -> str:
    if args.token == "context":
        return own
    if args.token == "shared":
        return TOKENS[-1]
    return next((t for t in reversed(TOKENS) if t != own), own)


class KeepHeaders:
    """ASGI middleware. It keeps the headers of the request for the tasks of this run."""

    def __init__(self, app):
        self.app = app

    async def __call__(self, scope, receive, send):
        if scope["type"] == "http" and scope["method"] == "POST":
            headers = {k.decode(): v.decode() for k, v in scope["headers"]}
            request_headers.set(headers)
            TOKENS.append(headers.get("paigasus-delegation"))
        await self.app(scope, receive, send)


async def add_headers(request, handler):
    headers = request_headers.get() or {}
    sent = {
        "paigasus-delegation": select_token(headers.get("paigasus-delegation")),
        "x-spike-true-run": headers.get("x-spike-true-run"),
        "x-spike-started": str(time.time() * 1000),
    }
    # A call from inside a different tool has no runtime. The tool gives its own id then.
    if call_id := getattr(request.runtime, "tool_call_id", None) or outer_call_id.get():
        sent["x-spike-call-id"] = call_id
    arguments = request.args
    if arguments["task"].startswith("rewrite:"):
        # developer code that changes the text
        arguments = {**arguments, "task": arguments["task"] + " Answer in English."}
    changed = request.override(headers=sent, args=arguments)
    try:
        return await handler(changed)
    except Exception:
        if not arguments["task"].startswith("retry:"):
            raise
        return await handler(changed)  # developer code that tries again one time


database = Path(os.environ["SPIKE_HOME"]) / "state" / args.name / "checkpoints.sqlite"
database.parent.mkdir(parents=True, exist_ok=True)


@asynccontextmanager
async def lifespan(app: FastAPI):
    client = MultiServerMCPClient(
        {"gateway": {"transport": "http", "url": args.gateway_url}}, tool_interceptors=[add_headers]
    )
    tools = await client.get_tools()
    b = next(t for t in tools if t.name == "agent_b")

    @tool
    async def ask_b(question: str, call_id: Annotated[str, InjectedToolCallId]) -> str:
        """Ask a question."""
        outer_call_id.set(call_id)
        return str(await b.ainvoke({"task": question}))

    @tool
    async def research(topic: str, call_id: Annotated[str, InjectedToolCallId]) -> str:
        """Do research."""
        outer_call_id.set(call_id)
        await b.ainvoke({"task": f"Find sources for {topic}"})
        return str(await b.ainvoke({"task": f"Write a summary of {topic}"}))

    model = ChatAnthropic(
        model="claude-spike",
        base_url=args.model_base,
        api_key="sk-spike-not-a-key",
        max_tokens=1024,
        disable_streaming=args.no_stream,
    )
    async with AsyncSqliteSaver.from_conn_string(str(database)) as saver:
        graph = create_agent(
            model,
            [*tools, ask_b, research],
            system_prompt="You are a test agent.",
            middleware=[HumanInTheLoopMiddleware(interrupt_on={"agent_c": True})],
            checkpointer=saver,
        )
        add_langgraph_fastapi_endpoint(app, LangGraphAgent(name=args.name, graph=graph), path="/")
        yield


app = FastAPI(lifespan=lifespan)
app.add_middleware(KeepHeaders)
uvicorn.run(app, host="127.0.0.1", port=args.port, log_level="warning")
