# Notes: the Helikon agent (SMA-1065, task 4)

Differences from the code reading, and other facts for the report.

## Differences

- `agui_router` is a method of `AgentCoreServer`, not a free function. The server must have an
  agent and a context provider before the call.
- `#[tool]` and `tools!` need a direct dependency on `paigasus-helikon-macros` (0.2.8).
- `RunConfig` is `#[non_exhaustive]` and has no setter for `max_turns`. The agent sets the public
  field on `RunConfig::default()`.
- `#[tool]` makes a unit struct with the name of the function. The tool `wait` therefore forbids a
  local binding with the name `wait`.
- `ToolError` has no variant for an I/O error. The crate uses `anyhow` to write the records.

## Turn limit

The agent gives `run_config.max_turns = 32` to `AgentCoreServerBuilder::run_config`.
`TokioRunner` puts it into the run context, and the core loop uses it before the agent
configuration (`core/src/agent.rs`). Source: read in code. No run measured the limit.

## Approval

The code reading is correct. The order is `TOOL_CALL_END`, `CUSTOM helikon.permission_denied`,
`TOOL_CALL_RESULT`. The reason is `no approval handler installed`. The model gets the denial as the
tool result, and the run ends with `RUN_FINISHED`. The tool does not start.

## Other measured facts

- A model error gives `RUN_ERROR` with code `AGENT_ERROR`. In the capture run the message was
  `model provider unavailable`, with no URL.
- `messageId` is `msg-<n>`. The count starts at 0 in each stream.
