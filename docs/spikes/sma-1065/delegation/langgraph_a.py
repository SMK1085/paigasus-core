# SPDX-License-Identifier: Apache-2.0
"""Agent A on LangGraph for the delegation check of the SMA-1065 spike. Throwaway code.

A calls the subagent B as the MCP tool `agent_b` of the stub gateway. The gateway gives a
delegation token in a header of the AG-UI request. A must send the token of the run with
each call of B.

Variants: "contextvar" (ASGI middleware, a ContextVar and a tool call interceptor),
"shared" (the control: a deliberately wrong developer code with a module variable).
"""

import argparse
import os
import tempfile
from contextlib import asynccontextmanager
from contextvars import ContextVar
from pathlib import Path

for key in list(os.environ):
    if key.startswith(("ANTHROPIC_", "OPENAI_", "LANGSMITH_", "LANGCHAIN_", "OTEL_")):
        del os.environ[key]
os.environ["LANGSMITH_TRACING"] = "false"
os.environ["LANGCHAIN_TRACING_V2"] = "false"

import uvicorn  # noqa: E402
from ag_ui_langgraph import LangGraphAgent, add_langgraph_fastapi_endpoint  # noqa: E402
from fastapi import FastAPI  # noqa: E402
from langchain.agents import create_agent  # noqa: E402
from langchain.agents.middleware import AgentMiddleware, AgentState, hook_config  # noqa: E402
from langchain_anthropic import ChatAnthropic  # noqa: E402
from langchain_mcp_adapters.client import MultiServerMCPClient  # noqa: E402
from langgraph.checkpoint.sqlite.aio import AsyncSqliteSaver  # noqa: E402
from typing_extensions import NotRequired  # noqa: E402

parser = argparse.ArgumentParser()
parser.add_argument("--name", required=True)
parser.add_argument("--port", type=int, required=True)
parser.add_argument("--variant", choices=["contextvar", "shared"], required=True)
parser.add_argument("--model-base", required=True)
parser.add_argument("--gateway-url", required=True)
parser.add_argument("--mcp-timeout", type=float, help="SSE read timeout of the MCP client, in seconds")
args = parser.parse_args()

home = Path(os.environ.get("SPIKE_HOME", os.path.join(tempfile.gettempdir(), "sma-1065-spike")))

# --- developer code: start (variant "contextvar") ---
HEADER = "paigasus-delegation"
delegation: ContextVar[str | None] = ContextVar("delegation", default=None)


class DelegationHeader:
    """ASGI middleware. It keeps the token of the request for the tasks of this run."""

    def __init__(self, app):
        self.app = app

    async def __call__(self, scope, receive, send):
        if scope["type"] == "http":
            value = dict(scope["headers"]).get(HEADER.encode())
            delegation.set(value.decode() if value else None)
        await self.app(scope, receive, send)


async def add_delegation(request, handler):
    return await handler(request.override(headers={HEADER: delegation.get()}))
# --- developer code: end ---


# The control. One variable for all runs: a run can send the token of a different run.
SHARED = {"token": None}


class SharedHeader:
    def __init__(self, app):
        self.app = app

    async def __call__(self, scope, receive, send):
        if scope["type"] == "http" and scope["method"] == "POST":
            value = dict(scope["headers"]).get(HEADER.encode())
            SHARED["token"] = value.decode() if value else None
        await self.app(scope, receive, send)


async def add_shared(request, handler):
    return await handler(request.override(headers={HEADER: SHARED["token"]}))


# --- developer code: start (client tools, the alternative) ---
class ClientToolsState(AgentState):
    tools: NotRequired[list]


class ClientTools(AgentMiddleware):
    """Gives the tools of the AG-UI client to the model. The graph does not run them."""

    state_schema = ClientToolsState

    async def awrap_model_call(self, request, handler):
        client_tools = [
            {"type": "function", "function": {
                "name": t["name"], "description": t["description"], "parameters": t["parameters"]}}
            for t in request.state.get("tools") or []
        ]
        return await handler(request.override(tools=[*request.tools, *client_tools]))

    @hook_config(can_jump_to=["end"])
    def after_model(self, state, runtime):
        """Ends the run when the model calls a tool of the client. The client runs it."""
        names = {t["name"] for t in state.get("tools") or []}
        if any(call["name"] in names for call in state["messages"][-1].tool_calls):
            return {"jump_to": "end"}
        return None
# --- developer code: end ---


connection = {
    "transport": "http",
    "url": args.gateway_url,
    "headers": {"authorization": "Bearer spike-agent-key"},
}
if args.mcp_timeout:
    connection["sse_read_timeout"] = args.mcp_timeout
    connection["timeout"] = args.mcp_timeout
interceptor = add_delegation if args.variant == "contextvar" else add_shared
client = MultiServerMCPClient({"gateway": connection}, tool_interceptors=[interceptor])
model = ChatAnthropic(
    model="claude-spike", base_url=args.model_base, api_key="sk-spike-not-a-key", max_tokens=1024
)
database = home / "state" / args.name / "checkpoints.sqlite"
database.parent.mkdir(parents=True, exist_ok=True)


@asynccontextmanager
async def lifespan(app: FastAPI):
    tools = await client.get_tools()
    async with AsyncSqliteSaver.from_conn_string(str(database)) as saver:
        graph = create_agent(
            model, tools, system_prompt="You are a test agent.",
            middleware=[ClientTools()], checkpointer=saver,
        )
        add_langgraph_fastapi_endpoint(app, LangGraphAgent(name=args.name, graph=graph), path="/")
        yield


app = FastAPI(lifespan=lifespan)
app.add_middleware(DelegationHeader if args.variant == "contextvar" else SharedHeader)
uvicorn.run(app, host="127.0.0.1", port=args.port, log_level="warning")
