# SPDX-License-Identifier: Apache-2.0
"""A real Strands agent that serves AG-UI. It is part of the SMA-1065 spike.

The variant "s2" adds a file session manager. All other variants keep the
adapter defaults.
"""

import argparse
import asyncio
import json
import os
import tempfile
import time
from pathlib import Path

import uvicorn
from ag_ui_strands import (
    StrandsAgent,
    StrandsAgentConfig,
    ToolBehavior,
    create_strands_app,
)
from opentelemetry import trace
from opentelemetry.sdk.trace import TracerProvider
from opentelemetry.sdk.trace.export import (
    SimpleSpanProcessor,
    SpanExporter,
    SpanExportResult,
)
from strands import Agent, ToolContext, tool
from strands.models.anthropic import AnthropicModel
from strands.models.openai import OpenAIModel
from strands.session.file_session_manager import FileSessionManager

DEFAULT_SPIKE_HOME = os.path.join(tempfile.gettempdir(), "sma-1065-spike")
API_KEY = "sk-spike-not-a-key"

parser = argparse.ArgumentParser()
parser.add_argument("--name", required=True)
parser.add_argument("--port", type=int, required=True)
parser.add_argument("--variant", default="s1")
parser.add_argument("--model-format", choices=["anthropic", "openai"], required=True)
parser.add_argument("--model-base", required=True)
args = parser.parse_args()

home = Path(os.environ.get("SPIKE_HOME", DEFAULT_SPIKE_HOME))


def append_line(kind: str, record: dict) -> None:
    """Append one JSON line to SPIKE_HOME/<kind>/<name>.ndjson with one write."""
    path = home / kind / f"{args.name}.ndjson"
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("a", encoding="utf-8") as file:
        file.write(json.dumps(record) + "\n")
        file.flush()


def progress(tool_name: str, phase: str, run: str) -> None:
    append_line(
        "progress",
        {
            "t_epoch_ms": int(time.time() * 1000),
            "agent": args.name,
            "tool": tool_name,
            "phase": phase,
            "run": run,
        },
    )


def effect(tool_name: str, run: str, target: str) -> None:
    append_line(
        "effects",
        {
            "t_epoch_ms": int(time.time() * 1000),
            "agent": args.name,
            "tool": tool_name,
            "run": run,
            "target": target,
        },
    )


class ScopeExporter(SpanExporter):
    """Write the scope name and the span name of each span. No network call."""

    def export(self, spans) -> SpanExportResult:
        for span in spans:
            append_line(
                "otel",
                {"scope": span.instrumentation_scope.name, "name": span.name},
            )
        return SpanExportResult.SUCCESS


# Strands reads the global provider when it makes its tracer. Thus set it first.
provider = TracerProvider()
provider.add_span_processor(SimpleSpanProcessor(ScopeExporter()))
trace.set_tracer_provider(provider)


@tool
async def lookup(run: str) -> str:
    """Look up a value.

    Args:
        run: The run token.
    """
    progress("lookup", "start", run)
    progress("lookup", "end", run)
    return "found"


@tool
async def step(run: str) -> str:
    """Do one step of 1 second.

    Args:
        run: The run token.
    """
    progress("step", "start", run)
    await asyncio.sleep(1)
    progress("step", "end", run)
    return "step done"


@tool
def long_step_sync(run: str) -> str:
    """Do a long blocking step of 20 seconds.

    Args:
        run: The run token.
    """
    progress("long_step_sync", "start", run)
    time.sleep(20)
    progress("long_step_sync", "end", run)
    return "long step done"


@tool
async def long_step_async(run: str) -> str:
    """Do a long asynchronous step of 20 seconds.

    Args:
        run: The run token.
    """
    progress("long_step_async", "start", run)
    await asyncio.sleep(20)
    progress("long_step_async", "end", run)
    return "long step done"


@tool
async def wait(run: str) -> str:
    """Wait for 310 seconds.

    Args:
        run: The run token.
    """
    progress("wait", "start", run)
    await asyncio.sleep(310)
    progress("wait", "end", run)
    return "wait done"


@tool
async def guarded(run: str, target: str = "") -> str:
    """Do an action that needs approval.

    Args:
        run: The run token.
        target: The target of the action. The effects file records it.
    """
    progress("guarded", "start", run)
    effect("guarded", run, target)
    progress("guarded", "end", run)
    return "guarded done"


@tool
async def open_effect(run: str, target: str = "") -> str:
    """Do an action that has an effect and needs no approval.

    Args:
        run: The run token.
        target: The target of the action. The effects file records it.
    """
    progress("open_effect", "start", run)
    effect("open_effect", run, target)
    progress("open_effect", "end", run)
    return "open effect done"


@tool(context=True)
async def whoami(run: str, tool_context: ToolContext) -> str:
    """Tell the thread id of the current run.

    Args:
        run: The run token.
    """
    progress("whoami", "start", run)
    thread_id = tool_context.invocation_state.get("thread_id", "unknown")
    progress("whoami", "end", run)
    return str(thread_id)


def make_model():
    if args.model_format == "anthropic":
        return AnthropicModel(
            client_args={"base_url": args.model_base, "api_key": API_KEY},
            model_id="claude-spike",
            max_tokens=1024,
        )
    return OpenAIModel(
        client_args={"base_url": args.model_base + "/v1", "api_key": API_KEY},
        model_id="gpt-spike",
    )


template = Agent(
    model=make_model(),
    system_prompt="You are a test agent.",
    tools=[
        lookup,
        step,
        long_step_sync,
        long_step_async,
        wait,
        guarded,
        open_effect,
        whoami,
    ],
)

config_args = {"tool_behaviors": {"guarded": ToolBehavior(interrupt_on_call=True)}}
if args.variant == "s2":
    state_dir = home / "state" / args.name
    state_dir.mkdir(parents=True, exist_ok=True)
    config_args["session_manager_provider"] = lambda input_data: FileSessionManager(
        session_id=input_data.thread_id, storage_dir=str(state_dir)
    )

app = create_strands_app(
    StrandsAgent(template, name=args.name, config=StrandsAgentConfig(**config_args)),
    invocation_state_provider=lambda request, input_data: {
        "thread_id": input_data.thread_id
    },
)

uvicorn.run(app, host="127.0.0.1", port=args.port, log_level="warning")
