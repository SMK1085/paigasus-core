# SPDX-License-Identifier: Apache-2.0
"""A real LangGraph agent on AG-UI, for the spike SMA-1065.

The script serves `POST /` and `GET /health` on 127.0.0.1. The model is the mock
model server of the harness. The adapter keeps its defaults. Only the variant
changes one adapter option.
"""

import argparse
import asyncio
import json
import os
import tempfile
import time
from contextlib import asynccontextmanager
from pathlib import Path

DEFAULT_SPIKE_HOME = os.path.join(tempfile.gettempdir(), "sma-1065-spike")
DENY_URL = os.environ.get("SPIKE_DENY_URL") or "http://127.0.0.1:18102"
API_KEY = "sk-spike-not-a-key"
RECURSION_LIMIT = 200
VARIANTS = {
    "l1": {},
    "l2": {"emit_interrupt_outcome": True},
    "l3": {"emit_raw_events": False},
}


def append_line(path: Path, record: dict) -> None:
    """Append one JSON line with one write call."""
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("a", encoding="utf-8") as handle:
        handle.write(json.dumps(record) + "\n")
        handle.flush()


def set_environment(otel: bool) -> None:
    """Set the environment before the script imports LangChain.

    The script removes the vendor and tracing variables of the caller. No key and
    no header of the caller can go to the mock server or to an outside host.
    """
    for key in list(os.environ):
        if key.startswith(("ANTHROPIC_", "OPENAI_", "LANGSMITH_", "LANGCHAIN_", "OTEL_")):
            del os.environ[key]
    os.environ["LANGSMITH_TRACING"] = "false"
    os.environ["LANGCHAIN_TRACING_V2"] = "false"
    if otel:
        os.environ["LANGSMITH_TRACING"] = "true"
        os.environ["LANGCHAIN_TRACING_V2"] = "true"
        os.environ["LANGSMITH_TRACING_MODE"] = "otel"
        os.environ["LANGSMITH_ENDPOINT"] = DENY_URL
        os.environ["LANGSMITH_API_KEY"] = "ls-spike-not-a-key"


def set_up_otel(spike_home: Path, name: str) -> None:
    """Set a global tracer provider that writes scope names and span names to a file.

    LangSmith uses a global tracer provider that exists. So it does not make its
    own OTLP exporter.
    """
    try:
        from opentelemetry import trace
        from opentelemetry.sdk.trace import TracerProvider
        from opentelemetry.sdk.trace.export import (
            SimpleSpanProcessor,
            SpanExporter,
            SpanExportResult,
        )
    except ImportError as error:
        print(f"--otel does nothing: {error}", flush=True)
        os.environ["LANGSMITH_TRACING"] = "false"
        os.environ["LANGCHAIN_TRACING_V2"] = "false"
        return

    path = spike_home / "otel" / f"{name}.ndjson"

    class FileExporter(SpanExporter):
        def export(self, spans):
            for span in spans:
                append_line(path, {"scope": span.instrumentation_scope.name, "name": span.name})
            return SpanExportResult.SUCCESS

    provider = TracerProvider()
    provider.add_span_processor(SimpleSpanProcessor(FileExporter()))
    trace.set_tracer_provider(provider)


def make_tools(spike_home: Path, name: str) -> list:
    """Make the spike tools. Each tool records its start and its end."""
    from langchain_core.runnables import RunnableConfig
    from langchain_core.tools import tool

    def record(
        folder: str, tool_name: str, run: str, phase: str | None = None, target: str | None = None
    ) -> None:
        line = {"t_epoch_ms": int(time.time() * 1000), "agent": name, "tool": tool_name}
        if phase is not None:
            line["phase"] = phase
        line["run"] = run
        if target is not None:
            line["target"] = target
        append_line(spike_home / folder / f"{name}.ndjson", line)

    async def timed(tool_name: str, run: str, seconds: float) -> str:
        record("progress", tool_name, run, "start")
        await asyncio.sleep(seconds)
        record("progress", tool_name, run, "end")
        return f"{tool_name} done"

    @tool
    async def lookup(run: str) -> str:
        """Look up a value."""
        return await timed("lookup", run, 0)

    @tool
    async def step(run: str) -> str:
        """Do one step that takes 1 s."""
        return await timed("step", run, 1)

    @tool
    def long_step_sync(run: str) -> str:
        """Do a long step with a blocking wait of 20 s."""
        record("progress", "long_step_sync", run, "start")
        time.sleep(20)
        record("progress", "long_step_sync", run, "end")
        return "long_step_sync done"

    @tool
    async def long_step_async(run: str) -> str:
        """Do a long step with an async wait of 20 s."""
        return await timed("long_step_async", run, 20)

    @tool
    async def wait(run: str) -> str:
        """Wait 310 s without output."""
        return await timed("wait", run, 310)

    async def effect(tool_name: str, run: str, target: str) -> str:
        record("progress", tool_name, run, "start")
        record("effects", tool_name, run, target=target)
        record("progress", tool_name, run, "end")
        return f"{tool_name} done"

    @tool
    async def guarded(run: str, target: str = "") -> str:
        """Do an effect that needs approval. The effects file records the target."""
        return await effect("guarded", run, target)

    @tool
    async def open_effect(run: str, target: str = "") -> str:
        """Do an effect that needs no approval. The effects file records the target."""
        return await effect("open_effect", run, target)

    @tool
    async def whoami(run: str, config: RunnableConfig) -> str:
        """Return the thread id of this run."""
        record("progress", "whoami", run, "start")
        thread_id = str(config["configurable"]["thread_id"])
        record("progress", "whoami", run, "end")
        return thread_id

    return [lookup, step, long_step_sync, long_step_async, wait, guarded, open_effect, whoami]


def make_model(model_format: str, model_base: str):
    """Make the chat model. The script keeps the default retries and timeouts."""
    if model_format == "anthropic":
        from langchain_anthropic import ChatAnthropic

        return ChatAnthropic(model="claude-spike", base_url=model_base, api_key=API_KEY, max_tokens=1024)

    from langchain_openai import ChatOpenAI

    return ChatOpenAI(model="gpt-spike", base_url=model_base + "/v1", api_key=API_KEY, use_responses_api=False)


def make_graph(model, tools: list, checkpointer):
    """Make the agent graph with approval for the tool `guarded`."""
    from typing_extensions import NotRequired

    from langchain.agents import create_agent
    from langchain.agents.middleware import AgentState, HumanInTheLoopMiddleware

    class SpikeState(AgentState):
        note: NotRequired[str]

    return create_agent(
        model,
        tools,
        system_prompt="You are a test agent.",
        middleware=[HumanInTheLoopMiddleware(interrupt_on={"guarded": True})],
        state_schema=SpikeState,
        checkpointer=checkpointer,
    )


def make_app(args: argparse.Namespace, spike_home: Path):
    """Make the FastAPI app. The checkpoint store stays open while the app runs."""
    from ag_ui_langgraph import LangGraphAgent, add_langgraph_fastapi_endpoint
    from fastapi import FastAPI
    from langgraph.checkpoint.sqlite.aio import AsyncSqliteSaver

    tools = make_tools(spike_home, args.name)
    model = make_model(args.model_format, args.model_base)
    database = spike_home / "state" / args.name / "checkpoints.sqlite"
    database.parent.mkdir(parents=True, exist_ok=True)

    @asynccontextmanager
    async def lifespan(app: FastAPI):
        # The saver needs the event loop. So the script adds the routes here,
        # before the server accepts a request.
        async with AsyncSqliteSaver.from_conn_string(str(database)) as saver:
            agent = LangGraphAgent(
                name=args.name,
                graph=make_graph(model, tools, saver),
                config={"recursion_limit": RECURSION_LIMIT},
                **VARIANTS[args.variant],
            )
            add_langgraph_fastapi_endpoint(app, agent, path="/")
            yield

    return FastAPI(lifespan=lifespan)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--name", required=True)
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--variant", choices=sorted(VARIANTS), required=True)
    parser.add_argument("--model-format", choices=["anthropic", "openai"], required=True)
    parser.add_argument("--model-base", required=True)
    parser.add_argument("--otel", action="store_true", help="write OpenTelemetry scope names")
    args = parser.parse_args()

    spike_home = Path(os.environ.get("SPIKE_HOME", DEFAULT_SPIKE_HOME))
    set_environment(args.otel)
    if args.otel:
        set_up_otel(spike_home, args.name)

    import uvicorn

    uvicorn.run(make_app(args, spike_home), host="127.0.0.1", port=args.port, log_level="warning")


if __name__ == "__main__":
    main()
