# LangGraph agent: notes

Packages: `langgraph` 1.3.6, `langchain` 1.7.1, `ag-ui-langgraph` 0.2.0, `langgraph-checkpoint-sqlite` 3.2.0.

## Differences from the code reading

- `from __future__ import annotations` breaks a tool that has a `RunnableConfig` parameter inside a function. LangChain raised `NameError`. The script does not use that import.
- `AsyncSqliteSaver` needs the event loop. The script opens it in the FastAPI `lifespan` and calls `add_langgraph_fastapi_endpoint` there. The routes exist before the first request.
- One model turn with a tool call takes 3 graph steps, not 2, because `HumanInTheLoopMiddleware.after_model` is a graph node. So an 8-turn `steps` run needs more than 25 steps.
- `GET /health` answers `{"status":"ok","agent":{"name":...}}`.

## `note` in the input schema

`graph.get_input_jsonschema()["properties"]` gives `messages`, `note`. The output schema gives `messages`, `structured_response`, `note`. The adapter filters client `state` with the input schema (`get_schema_keys` in `agent.py`). No run sent `state.note`.

## Recursion limit

A control run in one process used the adapter with `clone()`, as the endpoint does, and recorded the limit that `astream_events` got.

- No `config`: limit 25. The `steps` run ended with `RUN_ERROR` (`GraphRecursionError`) after 8 tool results.
- `config={"recursion_limit": 200}`: limit 200. The run ended with `RUN_FINISHED`.

## Interrupt

- `l1`: the interrupted run ends with `CUSTOM` `on_interrupt` (a JSON string with `action_requests` and `review_configs`) and `RUN_FINISHED` without `outcome`. Resume used `forwardedProps.command.resume`.
- `l2`: the same `CUSTOM` event, and `RUN_FINISHED.outcome` `{"type":"interrupt","interrupts":[{"id","reason":"langgraph:interrupt","metadata":...}]}`. Resume used `RunAgentInput.resume` with `interruptId`, `status` `resolved` and `payload`.
- Both: `approve` made 1 effect. `reject` made 0 effects.

## OpenTelemetry (`--otel`)

- LangSmith in OTEL mode gives spans with no more packages. `opentelemetry-exporter-otlp` is not installed. It is not necessary: LangSmith uses a global `TracerProvider` that exists, and does not make its OTLP exporter.
- Scopes of one `text-tool` run: `langsmith` (`LangGraph`, `model`, `ChatAnthropic`, `tools`, `lookup`, `HumanInTheLoopMiddleware.*`), `com.anthropic.sdk.python` (`anthropic.messages.create`), `fastapi` (`POST /`, `GET /`).
- `com.anthropic.sdk.python` and `fastapi` are not LangGraph sources. They write spans because a global provider exists.
- A Python audit hook saw 1 `socket.connect` in one run, to `127.0.0.1:18100`. The deny listener got no call from the `--otel` runs.
- Not checked: the OpenAI format with `--otel`.

## Environment

The script removes `ANTHROPIC_*`, `OPENAI_*`, `LANGSMITH_*`, `LANGCHAIN_*` and `OTEL_*` variables of the caller before it imports LangChain.

## Warning in the log

`ag_ui_langgraph/agent.py:210` gives `LangChainDeprecationWarning` for `internal_call_metadata()`.
