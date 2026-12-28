# SPDX-License-Identifier: Apache-2.0
"""Agent A on Strands for the delegation check of the SMA-1065 spike. Throwaway code.

A calls the subagent B as the MCP tool `agent_b` of the stub gateway. The gateway gives a
delegation token in a header of the AG-UI request. A must send the token of the run with
each call of B.

Variants: "function" (a tool function, public API only), "subclass" (a subclass of the
MCP tool, which finds the tools itself), "shared" (the control: a deliberately wrong
developer code that keeps the token in a module variable).
"""

import argparse
import os
import tempfile
from datetime import timedelta
from pathlib import Path

import uvicorn
from ag_ui_strands import StrandsAgent, StrandsAgentConfig, create_strands_app
from strands import Agent, ToolContext, tool
from strands.models.anthropic import AnthropicModel
from strands.session.file_session_manager import FileSessionManager
from strands.tools.mcp import MCPAgentTool, MCPClient

parser = argparse.ArgumentParser()
parser.add_argument("--name", required=True)
parser.add_argument("--port", type=int, required=True)
parser.add_argument("--variant", choices=["function", "subclass", "shared"], required=True)
parser.add_argument("--model-base", required=True)
parser.add_argument("--gateway-url", required=True)
parser.add_argument("--mcp-timeout", type=float, help="read timeout of a tool call, in seconds")
args = parser.parse_args()

home = Path(os.environ.get("SPIKE_HOME", os.path.join(tempfile.gettempdir(), "sma-1065-spike")))
timeout = timedelta(seconds=args.mcp_timeout) if args.mcp_timeout else None

# --- developer code: start (variant "function") ---
HEADER = "paigasus-delegation"
META = "io.paigasus/delegation"

gateway = MCPClient(url=args.gateway_url, headers={"authorization": "Bearer spike-agent-key"})
gateway.start()


@tool(context=True)
async def agent_b(task: str, tool_context: ToolContext, run: str = "") -> dict:
    """Ask agent B to do a task.

    Args:
        task: The task.
        run: The run token.
    """
    return await gateway.call_tool_async(
        tool_use_id=tool_context.tool_use["toolUseId"],
        name="agent_b",
        arguments={"task": task, "run": run},
        read_timeout_seconds=timeout,
        meta={META: tool_context.invocation_state["delegation"]},
    )


def delegation_state(request, input_data) -> dict:
    return {"delegation": request.headers.get(HEADER)}
# --- developer code: end ---


# --- developer code: start (variant "subclass") ---
class DelegatingTool(MCPAgentTool):
    async def stream(self, tool_use, invocation_state, **kwargs):
        yield await self.mcp_client.call_tool_async(
            tool_use_id=tool_use["toolUseId"],
            name=self.mcp_tool.name,
            arguments=tool_use["input"],
            read_timeout_seconds=self.timeout,
            meta={META: invocation_state["delegation"]},
        )
# --- developer code: end ---


# The control. One variable for all runs: a run can send the token of a different run.
SHARED = {"token": None}


def shared_state(request, input_data) -> dict:
    SHARED["token"] = request.headers.get(HEADER)
    return {}


@tool(name="agent_b")
async def agent_b_shared(task: str, run: str = "") -> dict:
    """Ask agent B to do a task.

    Args:
        task: The task.
        run: The run token.
    """
    return await gateway.call_tool_async(
        tool_use_id="shared", name="agent_b", arguments={"task": task, "run": run},
        meta={META: SHARED["token"]},
    )


if args.variant == "function":
    tools, provider = [agent_b], delegation_state
elif args.variant == "subclass":
    tools = [DelegatingTool(t.mcp_tool, t.mcp_client, timeout=timeout) for t in gateway.list_tools_sync()]
    provider = delegation_state
else:
    tools, provider = [agent_b_shared], shared_state

template = Agent(
    model=AnthropicModel(
        client_args={"base_url": args.model_base, "api_key": "sk-spike-not-a-key"},
        model_id="claude-spike",
        max_tokens=1024,
    ),
    system_prompt="You are a test agent.",
    tools=tools,
)
state_dir = home / "state" / args.name
state_dir.mkdir(parents=True, exist_ok=True)
config = StrandsAgentConfig(
    session_manager_provider=lambda input_data: FileSessionManager(
        session_id=input_data.thread_id, storage_dir=str(state_dir)
    )
)
app = create_strands_app(
    StrandsAgent(template, name=args.name, config=config),
    invocation_state_provider=provider,
)
uvicorn.run(app, host="127.0.0.1", port=args.port, log_level="warning")
