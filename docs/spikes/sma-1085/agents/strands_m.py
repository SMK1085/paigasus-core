# SPDX-License-Identifier: Apache-2.0
"""Agent A on Strands for the SMA-1085 test. Throwaway code.

The tools follow variant "function" of the delegation check of SMA-1065: public API only.
`--token shared` and `--token other` are wrong developer code: `shared` keeps the token in one
variable for all runs, and `other` always takes the newest token of a different run.
"""

import argparse
import os
import time
from pathlib import Path

import uvicorn
from ag_ui_strands import StrandsAgent, StrandsAgentConfig, ToolBehavior, create_strands_app
from strands import Agent, ToolContext, tool
from strands.models.anthropic import AnthropicModel
from strands.session.file_session_manager import FileSessionManager
from strands.tools.mcp import MCPClient

parser = argparse.ArgumentParser()
parser.add_argument("--name", required=True)
parser.add_argument("--port", type=int, required=True)
parser.add_argument("--token", choices=["context", "shared", "other"], required=True)
parser.add_argument("--model-base", required=True)
parser.add_argument("--gateway-url", required=True)
args = parser.parse_args()

gateway = MCPClient(url=args.gateway_url)
gateway.start()
TOKENS: list[str] = []  # the tokens of all runs, for the wrong developer code


def run_state(request, input_data) -> dict:
    token = request.headers.get("paigasus-delegation")
    TOKENS.append(token)
    return {"delegation": token, "true_run": request.headers.get("x-spike-true-run")}


def select_token(own: str) -> str:
    if args.token == "context":
        return own
    if args.token == "shared":
        return TOKENS[-1]
    return next((t for t in reversed(TOKENS) if t != own), own)


async def call_b(ctx: ToolContext, name: str, arguments: dict) -> dict:
    state = ctx.invocation_state
    meta = {
        "io.paigasus/delegation": select_token(state["delegation"]),
        "io.paigasus/tool-call-id": ctx.tool_use["toolUseId"],
        "spike/true-run": state["true_run"],
        "spike/tool-started-epoch-ms": time.time() * 1000,
    }

    async def once() -> dict:
        return await gateway.call_tool_async(
            tool_use_id=ctx.tool_use["toolUseId"], name=name, arguments=arguments, meta=meta
        )

    result = await once()
    if arguments["task"].startswith("retry:") and result["status"] == "error":
        result = await once()  # developer code that tries again one time
    return result


@tool(context=True)
async def agent_b(task: str, tool_context: ToolContext, thread: str | None = None) -> dict:
    """Ask agent B to do a task.

    Args:
        task: The task.
        thread: The name of the thread.
    """
    if task.startswith("rewrite:"):
        task += " Answer in English."  # developer code that changes the text
    return await call_b(tool_context, "agent_b", {"task": task, "thread": thread})


@tool(context=True)
async def agent_c(task: str, tool_context: ToolContext) -> dict:
    """Ask agent C to do a task. The user must approve it.

    Args:
        task: The task.
    """
    return await call_b(tool_context, "agent_c", {"task": task})


@tool(context=True)
async def ask_b(question: str, tool_context: ToolContext) -> dict:
    """Ask a question.

    Args:
        question: The question.
    """
    return await call_b(tool_context, "agent_b", {"task": question})


@tool(context=True)
async def research(topic: str, tool_context: ToolContext) -> dict:
    """Do research.

    Args:
        topic: The topic.
    """
    await call_b(tool_context, "agent_b", {"task": f"Find sources for {topic}"})
    return await call_b(tool_context, "agent_b", {"task": f"Write a summary of {topic}"})


template = Agent(
    model=AnthropicModel(
        client_args={"base_url": args.model_base, "api_key": "sk-spike-not-a-key"},
        model_id="claude-spike",
        max_tokens=1024,
    ),
    system_prompt="You are a test agent.",
    tools=[agent_b, agent_c, ask_b, research],
)
state_dir = Path(os.environ["SPIKE_HOME"]) / "state" / args.name
state_dir.mkdir(parents=True, exist_ok=True)
config = StrandsAgentConfig(
    tool_behaviors={"agent_c": ToolBehavior(interrupt_on_call=True)},
    session_manager_provider=lambda input_data: FileSessionManager(
        session_id=input_data.thread_id, storage_dir=str(state_dir)
    ),
)
app = create_strands_app(StrandsAgent(template, name=args.name, config=config), invocation_state_provider=run_state)
uvicorn.run(app, host="127.0.0.1", port=args.port, log_level="warning")
