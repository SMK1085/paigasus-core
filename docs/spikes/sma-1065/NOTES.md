
## Strands

Versions: `strands-agents` 1.71.0, `ag_ui_strands` 1.2.0, `ag-ui-protocol` 1.0.0.

The API facts of the code reading were correct: the names, the `create_strands_app` and
`invocation_state_provider` parameters, the model constructors and the tracer scope. The script
did not need `StrandsTelemetry()`. It only needed a global `TracerProvider` before the agent was made.

Measured differences and more facts:

- `create_strands_app` adds a wildcard CORS rule by default and prints a `FutureWarning`. The spike keeps the default.
- `FileSessionManager` is deprecated (`DeprecationWarning`, `SnapshotSessionManager` replaces it).
  It also warns if the storage directory has mode 755.
- The adapter warns that it cannot copy `sort_tools` from the template agent to the thread agents.
- The stream has `RAW` frames (source `strands`) that carry the model usage and metrics.
- In the `approval` run the adapter drops the `tool_interrupt_event` from the `RAW` frames, because
  it is not JSON serializable. The `RUN_FINISHED` frame still carries the interrupt outcome.
- A resume with `{"approved": true}` ran `guarded` one time, on `strands-s1`, `strands-s2` and `strands-openai`.
- The result of `whoami` in `TOOL_CALL_RESULT` is the thread id with JSON quotes (`"thread-..."`).
- The `reasoning` scenario gave `REASONING_*` frames with the Anthropic model. It gave none with the OpenAI model.
- `model-error` ended with `RUN_ERROR`, code `STRANDS_FORCE_STOP`, after 3 model requests (retries of the SDK).
- The exporter also gets spans of the scopes `fastapi` and `com.anthropic.sdk.python`, because the
  provider is global. A check of the Strands scope must filter by the scope name.
