# SMA-1065: delegation check for the SMA-1038 subagent design

- **Date:** 2026-12-28
- **Status:** results of a local test. The code is throwaway code.
- **Design under test:** the SMA-1038 delegation design of 2026-12-28 (delegation token, agent
  tool server, held tool call).
- **Code:** `docs/spikes/sma-1065/delegation/`. **Verdict files:**
  `docs/spikes/sma-1065/delegation/verdicts/`.

## 1. Result

| Framework | Result |
|---|---|
| Strands | **Feasible with conditions** (section 5) |
| LangGraph | **Feasible with conditions** (section 5) |
| Helikon | **Not feasible without a Helikon change.** Read in code, not run (section 6) |

## 2. What ran

- Agent A is a real Strands agent and a real LangGraph agent behind the recording proxy of the
  spike. The model is the mock model. No process had a vendor key. Each server was on
  `127.0.0.1`. The deny listener got no call.
- The client of the proxy has the role of the gateway on the AG-UI side. It makes one token
  for each run and sends it in the header `paigasus-delegation`.
- `delegation/stub_mcp.py` has the role of the agent tool server. It speaks JSON-RPC on
  `POST /mcp`, has the tool `agent_b`, and records each header, `_meta` and body.
- Versions: `strands-agents` 1.71.0 with `mcp` 2.3.0, `ag_ui_strands` 1.2.0. `langgraph` 1.3.6,
  `langchain` 1.7.1, `ag-ui-langgraph` 0.2.0, `langchain-mcp-adapters` 0.3.2 with `mcp` 1.30.0.
  The pins of the LangGraph environment are in `delegation/pins-langgraph-d.txt`.
- The stub answers `initialize` with the protocol version of the client. The two clients used
  `2025-11-25`. The Strands client first sent `server/discover` for `2026-07-28`, got
  "method not found", and then used `initialize`.

## 3. Results

"M" = measured. "C" = read in code.

| No. | Test | Strands | LangGraph |
|---|---|---|---|
| 1 | Correct token for each run. 100 runs, 500 calls of B for each agent. Two overlapping runs on two threads for 30 rounds, then 5 times 8 parallel runs. | **Pass** (M). 0 wrong calls of 500, for the tool function and for the tool subclass. The token is in `_meta`. | **Pass** (M). 0 wrong calls of 500. The token is in the HTTP header. |
| 1 | Control: the token in a module variable | 325 of 500 calls had the token of a different run (M) | 314 of 500 (M) |
| 1 | A later run on the same thread | 0 calls with the token of an earlier run on the thread (M) | 0 (M) |
| 2 | Token leak. 195 tokens for each agent, about 6300 files searched. | **No token** in a model request, an AG-UI event, a session file or a log (M) | **No token** in a model request, an AG-UI event, a checkpoint or a log (M) |
| 2 | Control: token in the user message | Found in the model request, the events and the session file (M) | Found in the model request, the events and the checkpoint (M) |
| 2 | Token in `context` | Found in the model request and in the session file (M) | Not found. The graph state has no such key (M) |
| 2 | Token in `state` | Found in the AG-UI events (M) | Not found (M) |
| 3 | Held call of 30, 60, 120 and 180 s, default client settings, three answer forms | **Pass** for each (M) | **Pass** for each (M) |
| 3 | Held call of 330 s | With no byte, the client closes at 300 s, and the MCP session of the process stops. A call with a comment each 10 s that runs at the same time on that session ends too. Alone, the call with comments passes at 330 s. (M) | The client closes at 300 s. With a comment each 10 s the call passes at 330 s. (M) |
| 3 | The client sends the call again by itself | **No**, in no run (M) | **No**, in no run (M) |
| 4 | The user closes the console at 5 s of a hold of 20 s | A keeps the MCP call open until the answer. The model does not get the result. A later run on the thread shows the call of B, but not its result. (M) | The same (M) |
| 5 | After "pending" | The model gets the text. The run ends. A later run on the thread calls B with the new token. (M) | The same (M) |
| 5 | A real model calls the tool again after the decision | Not measured | Not measured |
| 6 | B as a tool of the AG-UI client | **Pass** with no developer code. Run 1 ends at the tool call. Run 2 gives the result of the client to the model. (M) | **Pass** with 19 lines of developer code (M). With no stop rule the graph answers "not a valid tool" and continues (M). |

### 3.1 What ends a held call, and what A shows

| Case | Strands | LangGraph |
|---|---|---|
| Hold above the default limit (300 s) | Tool result with the error text `Tool execution failed: Connection to the MCP server was closed`. The model gets it and the run ends normally. **After that, each call of B from this process fails** with `MCPClientInitializationError - the client session is not running`, for all runs, until a restart. | JSON answer: `RUN_ERROR` "unhandled errors in a TaskGroup (1 sub-exception)". SSE answer with no byte: the MCP client closes, and **the AG-UI run does not end** (no end 90 s later). Later calls work. |
| Client timeout of 10 s (control) | Error result `Request 'tools/call' timed out` at 10 s. The run ends. **The HTTP request stays open**, and the stub answers at 30 s or 60 s into nothing. Later calls work. | The client closes at 10 s. JSON answer: `RUN_ERROR`. SSE answer: the AG-UI run does not end. |
| The setting | `read_timeout_seconds` of `call_tool_async` (or `timeout` of `MCPAgentTool`) for each request. The 300 s limit is the read timeout of the HTTP client of `mcp` (`mcp/shared/_httpx_utils.py`, C). | `timeout` and `sse_read_timeout` of the connection. Defaults: 30 s and 300 s (C). |

No client sent a progress token. So the stub sent comment lines, not progress notifications.

## 4. Developer code for A

The full files are `delegation/strands_a.py` and `delegation/langgraph_a.py`. The line counts
do not include blank lines.

**Strands, tool function: 20 lines, public API only.**

```python
gateway = MCPClient(url=GATEWAY_URL, headers={"authorization": "Bearer <agent key>"})
gateway.start()

@tool(context=True)
async def agent_b(task: str, tool_context: ToolContext) -> dict:
    """Ask agent B to do a task."""
    return await gateway.call_tool_async(
        tool_use_id=tool_context.tool_use["toolUseId"], name="agent_b",
        arguments={"task": task},
        meta={"io.paigasus/delegation": tool_context.invocation_state["delegation"]},
    )

def delegation_state(request, input_data) -> dict:
    return {"delegation": request.headers.get("paigasus-delegation")}

app = create_strands_app(agent, invocation_state_provider=delegation_state)
```

**Strands, tool subclass: 9 lines more, and the tools come from `tools/list`.** It overrides
`MCPAgentTool.stream`, which is public. It yields the result with no event class, because the
event class is in a private module.

```python
class DelegatingTool(MCPAgentTool):
    async def stream(self, tool_use, invocation_state, **kwargs):
        yield await self.mcp_client.call_tool_async(
            tool_use_id=tool_use["toolUseId"], name=self.mcp_tool.name,
            arguments=tool_use["input"], read_timeout_seconds=self.timeout,
            meta={"io.paigasus/delegation": invocation_state["delegation"]},
        )

tools = [DelegatingTool(t.mcp_tool, t.mcp_client) for t in gateway.list_tools_sync()]
```

**LangGraph: 13 lines, public API only.** ASGI middleware, a `ContextVar` and a tool call
interceptor.

```python
delegation: ContextVar[str | None] = ContextVar("delegation", default=None)

class DelegationHeader:
    def __init__(self, app):
        self.app = app

    async def __call__(self, scope, receive, send):
        if scope["type"] == "http":
            value = dict(scope["headers"]).get(b"paigasus-delegation")
            delegation.set(value.decode() if value else None)
        await self.app(scope, receive, send)

async def add_delegation(request, handler):
    return await handler(request.override(headers={"paigasus-delegation": delegation.get()}))

client = MultiServerMCPClient({"gateway": connection}, tool_interceptors=[add_delegation])
app.add_middleware(DelegationHeader)
```

**LangGraph, client tool (test 6): 19 lines.** A state key `tools`, a model call wrapper that
gives the tools of the client to the model, and an `after_model` hook that jumps to the end
when the model calls one of them. See `ClientTools` in `delegation/langgraph_a.py`.

## 5. Conditions, and results that contradict the design

1. **The design depends on correct developer code, and wrong code is easy to write.** A module
   variable sent the token of a different run in 63 to 65 percent of the calls. The gateway
   cannot see this error: the token is valid and belongs to the same agent (design 2.3).
2. **A silent wait must stay well below 300 s, and the answer form matters.** 120 s passes
   with the defaults. On Strands one silent call above 300 s stops the MCP session of the
   process. The calls of other users that are open at that time fail, and each later call
   fails until a restart. `auto_reconnect` was not tested. On LangGraph an SSE answer that the
   client leaves gives an AG-UI run that does not end.
3. **Progress notifications as a keep-alive (design 3.1, step 5) are not possible by default.**
   No client sent a progress token. Comment lines in an SSE answer are a keep-alive that
   works: a call of 330 s passed on the two frameworks.
4. **A closed console does not close the call of B (design 3.5 and 4.5).** A keeps the HTTP
   request of the MCP call open. If the gateway only waits for a close, it returns the result
   of B to A, and A drops it. Strands sends `notifications/cancelled` ("caller cancelled") for
   the call. LangGraph sends nothing. So the gateway must handle that notification, and it
   must learn of the closed console from the AG-UI side, where it is the proxy.
5. **A client timeout does not close the request on Strands.** The request stays open, and
   Strands sends `notifications/cancelled` ("timed out after 10.0s"). The stub ignored it, so
   it answered into nothing. A gateway that ignores the notification runs B to its end and
   delivers a result that nobody reads.
6. **`langchain-mcp-adapters` 0.3.2 needs `mcp` below 2.0.** The design names `mcp` 2.3.0 for
   the two frameworks. LangGraph ran with `mcp` 1.30.0.
7. **`context` on LangGraph (design 1.4):** the token in `context` and in `state` was not
   stored and not shown, because the state schema of the graph has no such key. A graph with
   such a key can store it. The rule "never in `context`" stays correct, because of Strands.
8. **The pending result reaches the model as text only.** The `structuredContent` of the
   result was not in the model request of either framework.
9. **Test M11 of the design passes for Strands and LangGraph.** So D2 (the client runs the
   call) works on these two. Helikon drops `tools` (section 6). On Strands, `RUN_FINISHED` has
   the outcome `success` and no interrupt, so the client must find the open tool call itself.
10. LangGraph: the middleware and `ContextVar` path (M2 of the design) works. It is not a
    documented path of the adapter. It depends on how the server and LangGraph copy the context.

## 6. Helikon (read in code, not run)

Checkout at `a94055ae7`: `paigasus-helikon-mcp` 0.4.13, `paigasus-helikon-runtime-agentcore`
0.6.16, `paigasus-helikon-core` 0.9.13, `rmcp` 3.17.0.

- The MCP headers are fixed when the client is built: `connect()` makes the transport one time
  from the configuration (`paigasus-helikon-mcp/src/client/handle.rs:82` and `:154-171`).
- `call_tool_raw(wire_name, arguments)` gets no run context and sets no `_meta`
  (`handle.rs:246-256`). `McpTool::invoke` gets the `ToolContext` and uses it only for the
  cancel signal (`client/tool.rs:148-168`).
- A request header can reach a tool: `ContextProvider::build(&parts, ...)` gets the request
  parts (`paigasus-helikon-runtime-axum/src/context.rs:99-104`), and a tool reads
  `ToolContext::user_ctx()` (`paigasus-helikon-core/src/tool.rs:199`).
- The AG-UI server reads only `threadId`, `runId` and `messages`. It ignores `tools`,
  `context`, `state` and `forwardedProps` (`runtime-agentcore/src/agui/types.rs:15-34`). A
  message with the role `tool` is dropped (`types.rs:87`). So test 6 is not possible.
- **Smallest change (a judgment, not compiled):** `call_tool_raw` gets one more argument
  `meta: Option<RequestMetaObject>` and sets `params.meta`. `McpTool` stores an optional
  function `Fn(&ToolContext<Ctx>) -> Option<RequestMetaObject>` and calls it in `invoke`. The
  handle gets one new method that makes tools with this function. This changes three places in
  `paigasus-helikon-mcp` and nothing in the core. The token then goes in `_meta`, as on Strands.
  A real HTTP header for each call needs a transport of its own.

## 7. Second check of tests 1 and 3

A second agent computed tests 1 and 3 again from the raw records, with its own scripts. It
confirmed each number of test 1 and of test 3. It found that each of the 300 runs of test 1
overlapped a run with a different token, and that no `tools/call` was without a run. It
found one error in my first reading of test 3: the three calls of 330 s on Strands shared
one MCP session, so the call with comments ended only because a silent call closed the
session. `d3b_keepalive` then measured that call alone (section 3). Weak points that it
named are in section 8.

## 8. Not verified

- If a real model calls the tool again after "pending" and a user message. The mock model
  follows a script.
- A gateway that speaks MCP `2026-07-28`. The stub spoke `2025-11-25`.
- IAM, the inbox path, a resume after 30 minutes, and the homelab TLS proxy.
- `auto_reconnect` on Strands, and a progress callback on either client.
- A resume run (after an interrupt) on LangGraph with the `ContextVar` path.
- More than one process of A, and a different ASGI server than `uvicorn`.
- A stale token that developer code keeps for each thread. The controls prove that the check
  finds a wrong token. They do not have this specific error.
- Two runs at the same time on one thread.
- What the gateway does with a token. The stub only records it: no validation, no expiry.
- LangGraph also sends the token with `initialize`, because it makes a new MCP session for
  each call. Test 1 reads only `tools/call`.
- The verdict of `d3_hold` for `strands-d` is "pass" for the holds up to 180 s. It does not
  include the stopped MCP session, which is in `call_after_the_test`.
- The token in a crash dump or in a debug log level. The agents ran with the log level
  `warning`.
- Helikon: nothing ran.

## 9. How to run it again

Run from `docs/spikes/sma-1065`. Make the environments `harness` and `strands` from the pins
of the spike, and `langgraph` from `delegation/pins-langgraph-d.txt`, in `$SPIKE_HOME/venvs`.

```bash
python3 delegation/run_d.py up
python3 delegation/run_d.py check d1_token d456
python3 delegation/run_d.py check d3_hold     # about 7 minutes. It stops the MCP session of strands-d.
python3 delegation/run_d.py down && python3 delegation/run_d.py up
python3 delegation/run_d.py check d3b_keepalive   # about 6 minutes, on a fresh MCP session
python3 delegation/run_d.py check d2_leak     # last: it searches the records of the other checks
python3 delegation/run_d.py down
```
