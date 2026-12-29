# SMA-1065: a throwaway AG-UI proxy in front of Helikon, Strands and LangGraph agents

Status: approved at Gate 1 on 2026-12-28. The session that coordinates the work passed on
the approval of the owner. Issue: SMA-1065. Parent: SMA-1037.
Related: SMA-1038 (decisions 3 and 10, detection signals), SMA-1040, SMA-1043, SMA-1051, SMA-1052.
Challenged on 2026-12-28 (verdict: approve with changes). Section 14 lists the changes.
Section 7a holds five additions that came with the approval and after it.

This is the spec of a spike. The product of the spike is evidence: a report and captured
fixtures. The code is a tool to get the evidence. It is not product code, and it gets no tests
of its own.

## 1. Problem

The direction for the gateway route is AG-UI first (SMA-1038, decision 3). All facts about
AG-UI and its adapters come from specifications and from source code. Nobody ran an agent.
Four facts decide the design of the gateway route, and they are not verified:

1. Does `threadId` occur outside `RUN_STARTED` and `RUN_FINISHED`? The gateway plans to send
   a keyed hash of the thread id to the agent (decision 10).
2. Does each adapter stop the agent when the client closes the connection?
3. Does a run that sends no event for 5 minutes stay open?
4. How does each adapter show an approval interrupt, and how does a client resume it?

SMA-1038 also needs captured detection signals for Helikon, Strands and LangGraph.

## 2. Goals, non-goals, anti-goals

**Goals**

- A result for each of five checks and each of three agents. A check that an agent cannot do
  is a result with a reason. It is not a failure.
- Fixtures in the repository, with the versions and the capture date.
- The detection signals of section 9, captured from live traffic.
- Each result says how it was measured, so a reader can repeat it.

**Non-goals**

- Authentication, authorization, the registry, the egress guard, A2A.
- A fix of a problem that the spike finds. A problem gets a note in the report.
- Proxy quality. The proxy has no tests, no error design and no performance target.
- A CI job. The fixtures are captured one time, on a developer machine.
- A model that is silent for 5 minutes. Check 5 tests a silent tool only. The timeouts of the
  vendor SDK apply to a silent model, and the developer sets them. The report says this.

**Anti-goals** (the spike fails if one of these occurs)

- A result that looks verified but comes from the reading of code. Each cell of the report
  table says "measured" or "read in code".
- A check that cannot fail. Each check in section 7 has a control that proves that the check
  can see the bad result.
- A real model call, a vendor key, or a server that listens on an address other than
  `127.0.0.1`.
- A secret, account data, a user name or an absolute local path in a fixture.
- Spike code in a product crate, a product workspace or a product lockfile.

## 3. Facts from the preparation

Read in code or measured on 2026-12-28. "Read" means that nobody ran it. The spike measures
the items marked "read".

**Versions that exist and resolve together (measured: `uv pip compile`, wheels only, then an
install into two virtual environments; `cargo generate-lockfile` for the crates)**

| Part | Pin |
| -- | -- |
| AG-UI Python types | `ag-ui-protocol` 1.0.0 |
| Strands | `strands-agents` 1.71.0 (extras `anthropic`, `openai`, `otel`), `ag_ui_strands` 1.2.0 |
| LangGraph | `langgraph` 1.3.6, `langchain` 1.7.1, `ag-ui-langgraph` 0.2.0, `langgraph-checkpoint-sqlite` 3.2.0, `langchain-anthropic` 1.9.3, `langchain-openai` 1.8.11 |
| Vendor SDKs (resolved) | `anthropic` 2.25.0, `openai` 3.76.1, `httpx` 0.29.0 |
| Web | `fastapi` 0.169.1, `starlette` 1.11.2, `uvicorn` 0.58.0 |
| Helikon (crates.io) | `paigasus-helikon-runtime-agentcore` 0.6.16 (feature `ag-ui` only), `-core` 0.9.13, `-runtime-axum` 0.5.13, `-providers-anthropic` 0.5.16, `-providers-openai` 0.6.17. 250 packages resolve. |
| Python | 3.13 |

The Helikon crates compile: a scratch crate with these pins built 186 crates in 24 s
(measured after Gate 1). The Helikon checkout is at `6ced66e5`. Since the tag of 0.6.16, only
the Bedrock provider and documents changed there.

**Helikon (read)**

- The example `agui_server` uses an `EchoAgent` with no model, and it binds `0.0.0.0:8080`.
  So the spike needs a small binary of its own that serves `agui_router()` on `127.0.0.1`.
- Routes: `GET /ping`, `POST /invocations`, `GET /ws`.
- The body has only `threadId`, `runId` and `messages`. It ignores `tools`, `state`,
  `context`, `forwardedProps` and `resume`. A `content` that is not a string gives 400.
- The request header `X-Amzn-Bedrock-AgentCore-Runtime-Session-Id` (33 to 256 characters)
  has priority over the `threadId` of the body. The value then shows in `RUN_STARTED` and
  `RUN_FINISHED`.
- No state for a `threadId`: each request gets a new session in memory.
- No interrupt. A deferred approval becomes a denial, then a `CUSTOM` event
  `helikon.permission_denied`.
- The default limit is 16 turns. The run configuration of the server has priority over the
  agent builder.
- It can emit `THINKING_TEXT_MESSAGE_*` events. AG-UI 1.0 has no such event type.
- Keep-alive comments each 15 s. Response headers: `content-type` and `cache-control` only.
- The model clients send no `User-Agent` and no header that names Helikon.
- No OpenTelemetry scope: the core emits `tracing` spans, and the application adds an exporter.

**Strands adapter (read)**

- `create_strands_app(agent, path="/", ping_path="/ping")` makes the app. CORS is open by default.
- One Strands `Agent` in memory for each `threadId`, with no time limit by default. It holds
  the pending interrupts and a busy lock.
- Without a session manager, the `messages` of the client replace the history of the agent.
  With `session_manager_provider`, the stored history wins.
- An approval is `RUN_FINISHED` with `outcome.type = "interrupt"`. The client resumes with a
  new run and `resume: [{interruptId, status, payload: {approved}}]`.
- A second run on a busy thread gives `THREAD_BUSY`, and the error text holds the thread id.
- The adapter does not call `agent.cancel()`. A stop depends on the cancel of the asyncio
  task. A sync tool runs in a thread (`asyncio.to_thread`), and a cancel does not stop a thread.
- No keep-alive. The Anthropic client sends `User-Agent: ... strands-agents/<version>`.
- Tracer scope `strands.telemetry.tracer`.

**LangGraph adapter (read)**

- `add_langgraph_fastapi_endpoint(app, agent, path="/")` adds `POST /` and `GET /health`.
- `threadId` becomes `configurable.thread_id`. A graph with no checkpointer gives `RUN_ERROR`.
- Each good run ends with `STATE_SNAPSHOT` and `MESSAGES_SNAPSHOT` of the full stored history.
  So a caller that knows a thread id can read the thread.
- A request with no resume on an interrupted thread returns the pending interrupt again.
- A client can add messages with new ids, also forged assistant messages. A message with a
  stored id and a new text makes a fork of the history.
- The adapter filters `state` by the input schema of the graph. It drops a key that the
  schema does not declare, with no error.
- The thread id is in each `RAW` event and in the `rawEvent` field of other events
  (`metadata.thread_id`), because `emit_raw_events` is on by default. It can also be in a
  `RUN_ERROR` text.
- Default interrupt: `CUSTOM` `on_interrupt`, then a plain `RUN_FINISHED`. With
  `emit_interrupt_outcome=True` it is `RUN_FINISHED` with an interrupt outcome.
- The adapter sets `recursion_limit` to 25 through `ensure_config`.
- No disconnect code in the adapter. A stop depends on Starlette and on `astream_events`.
- No keep-alive. Response header: `content-type` only.
- `ChatAnthropic` sends `User-Agent: langchain-anthropic/1.9.3`. No native OpenTelemetry:
  only LangSmith in OTEL mode, or an instrumentation package.

**Other fields that can select state (read after Gate 1)**

- The two Python adapters accept the spelling `thread_id` as well as `threadId` in the body,
  because the models accept a field by name and by alias.
- No adapter uses `runId`, `parentRunId`, `context` or a request header as a key for stored
  state. Helikon reads only the session header above.
- LangGraph: `configurable` holds only the server configuration and the thread id. The keys
  of `forwardedProps` and `state` can write each channel of the input schema of the graph, and
  no other place.
- Strands: `session_manager_provider` gets the full input. So the code of a developer can
  select a session by a different field. The adapter does not.
- Resume: no adapter looks for an interrupt id in all threads. Strands checks the ids against
  the thread. LangGraph does not check the id of a resume with one entry: it resumes the
  pending interrupt of the thread.
- The interrupt ids are hashes of known values, not secrets.
- Interrupt data. Strands: `metadata.tool_name`, `metadata.tool_input`, `toolCallId`,
  `message` and `responseSchema`. LangGraph with the middleware: the raw value has
  `action_requests[].name` and `.args`, and no tool call id. No adapter sets `expiresAt`.
- No adapter checks the form of `threadId` or `runId`.

**The ASGI server (read)**

- `uvicorn` 0.58.0 reports ASGI specification version 2.3. Below 2.4, Starlette listens for
  the disconnect and cancels the response task. From 2.4, Starlette learns of the close only
  when it sends data. So a stop of a Python agent depends on the server, not only on the adapter.

## 4. Approaches

**A. Python proxy and Python harness, Rust only for the Helikon agent (selected).**
One language holds the proxy, the mock model server, the client and the checks. Two of the
three agents are Python, so the pins and the tools are the same. The proxy is about 150 lines.
Cost: the proxy does not behave as the gateway does (hyper, `SseSplitter`). So the spike
tells nothing about the gateway code. That is acceptable: the unknowns are in the agents.

**B. Rust proxy that uses `SseSplitter` of `paigasus-gateway-core`.**
It is nearer to the product, and part of it could stay. But it needs a path dependency on a
product crate or a place in the `rs/` workspace, and that is against acceptance criterion 7.
It also puts work into proxy quality, which is not the goal.

**C. No proxy: a client that records, directly at the agent.**
It is the smallest. But the hash check needs a part that changes `threadId` between the
client and the agent, and the disconnect check needs two hops to see if a close goes through.
The issue also asks for a proxy.

The owner asked for evidence, not for a proxy. So A is the choice, and it is the call of the
author of this spec.

## 5. Location, and why the product is not affected

All spike files are below `docs/spikes/sma-1065/`. The report is
`docs/superpowers/specs/<date>-sma-1065-spike-findings.md`, as for SMA-419 to SMA-428.

```
docs/spikes/sma-1065/
  README.md              how to run, what each file is
  pins-harness.txt       exact versions with hashes: proxy, mock model, client
  pins-strands.txt       exact versions with hashes
  pins-langgraph.txt     exact versions with hashes
  harness/               proxy.py, mock_model.py, client.py, checks/*.py, scrub.py, run.py
  agents/strands_agent.py
  agents/langgraph_agent.py
  agents/helikon/        Cargo.toml (own [workspace]), Cargo.lock.pinned, src/main.rs
  fixtures/<agent>/<check>-<variant>/...
  fixtures/manifest.json
```

| Area | Why there is no effect (facts read in the gate scripts on 2026-12-28) |
| -- | -- |
| Moon projects | The project globs in `.moon/workspace.yml` do not include `docs/`. No new project and no new task. |
| Cargo workspace | `rs/Cargo.toml` has literal members. The Helikon agent has its own `[workspace]` and its own lockfile, outside `rs/`. `rs/Cargo.lock` does not change. |
| `:deny`, `:machete` | They read only `rs/`. |
| `:osv` | `ci/osv/run.sh` passes an explicit list of lockfiles. The spike lockfiles are not in it. |
| Python workspace | `py/` members are `packages/*`. The spike has no `pyproject.toml` and no `uv.toml`, because `repo:affected-smoke` parses each tracked file with those names. The pins are requirement files with hashes. |
| Token ban of `repo:affected-smoke` | It skips `docs/`. |
| `repo:ruff-ci` | It reads only `ci/**/*.py`. |
| `repo:actionlint` | Check 13 reads each `*.sh` in the repository. So the spike has no shell script: `run.py` starts all processes. No spike file holds the text that check 12 looks for. |
| Licence checks | The only licence check is `rs/deny.toml`. No third-party code is copied into the repository: only version pins. The spike dependencies are in no product artifact. |
| CI | No workflow changes. `ci.yml` runs as always and has no path filter. |
| `.gitignore` | No directory has the name `build`, `out`, `dist` or `target`. The virtual environments and the Cargo target directory are in the scratch directory, not in the repository. |
| GitHub security alerts | GitHub reads a file with the name `Cargo.lock` as a dependency manifest, and makes alerts for it. So the lockfile of the Helikon agent is committed as `Cargo.lock.pinned`. `run.py` copies the crate into the scratch directory and gives the file its name back. The Python pins have the name `pins-*.txt` for the same reason. |

Two files outside `docs/spikes/` change: the findings report is new, and `.gitattributes`
gets one line, `docs/spikes/sma-1065/fixtures/** -text`, so git does not convert line ends of
captured streams.

Each spike source file starts with the SPDX header. Not verified: whether the GitHub
dependency graph ignores the two file names above.

A different repository is possible (for example a scratch repository). It is not recommended:
acceptance criterion 5 wants the fixtures in the repository, and SMA-1051 will copy some of
them into `paigasus-gateway-core/tests/fixtures/`.

## 6. Parts

All servers bind `127.0.0.1` with fixed ports from one table in `run.py`.

**Process environment.** `run.py` starts each process with an environment that it makes from
an allow list. It does not pass the environment of the developer. `HOME` and `TMPDIR` are
empty directories in the scratch directory, so no SDK finds a credential file or a profile.
The keys are dummy values (`sk-spike-not-a-key`). `HTTP_PROXY` and `HTTPS_PROXY` point to a
small listener of the harness that records each target and refuses it, and `NO_PROXY` is
`127.0.0.1,localhost`. An empty record of that listener is the evidence that no process
called an outside host.

**Run token.** The client puts a token `[run:<hex>]` and a scenario marker in each new user
message. The mock model reads the newest token and marker in a request, and it counts only
the tool results after that message. It copies the token into the arguments of each tool
call, and each tool writes the token in each line. So each model request and each tool line
belongs to exactly one run, also on a thread with history and when runs overlap.

**Mock model server (`mock_model.py`).** One process. It serves the Anthropic Messages
stream (`POST .../v1/messages`) and the OpenAI Chat Completions stream
(`POST .../v1/chat/completions`). Each agent uses its own path prefix, for example
`/strands-anthropic`. The OpenAI Responses route is not in scope.

- It has no state. It selects the answer from the request, as above.
- It records each request: time, path, all headers, body, and if the agent closed the
  connection before the end of the answer.
- Scenarios: `text-tool` (text, one tool call, text), `reasoning` (a thinking block, then
  text), `steps` (8 turns, each with one call of the tool `step`, text sent slowly),
  `long-step` (one call of the tool `long_step`), `silent` (one call of the tool `wait`),
  `approval` (one call of `guarded`), `open-effect` (one call of `open_effect`), `whoami`
  (one call of `whoami`), `model-error` (HTTP 500 on each call, so a retry of the SDK also fails).

**Agents.** Each framework runs one time for each model format, on its own port. Each tool
writes a `start` line and an `end` line with a time and the run token.

| Tool | What it does |
| -- | -- |
| `lookup` | Returns a fixed text. |
| `step` | Waits 1 s. |
| `long_step` | Waits 20 s. Strands and LangGraph have a sync form and an async form. |
| `wait` | Waits 310 s. |
| `guarded` | Appends one line to an effects file. It has the approval rule. |
| `open_effect` | The same as `guarded`, with no approval rule. |
| `whoami` | Returns the thread id that the framework gives to the tool. Strands and LangGraph only: Helikon gives a tool no thread id (read in code). |

| Agent | Server | Stored state for a `threadId` | Variants |
| -- | -- | -- | -- |
| Helikon | Own binary: `agui_router()` on `127.0.0.1`, `LlmAgent` with the Anthropic or the OpenAI Chat provider. The server run configuration sets the turn limit explicitly. | None (read in code). The controls of check 2 measure this. | A permission policy that returns `AskUser` for `guarded` |
| Strands | `create_strands_app`, served by `uvicorn` | S1: the adapter default, one `Agent` in memory for each thread. S2: `session_manager_provider` with a `FileSessionManager` that uses the thread id | `ToolBehavior(interrupt_on_call=True)` for `guarded` |
| LangGraph | `FastAPI()` and `add_langgraph_fastapi_endpoint`, served by `uvicorn`. `recursion_limit` is set explicitly. | `AsyncSqliteSaver` in a file. The `state_schema` declares one key, `note`. | Graph from `create_agent` with `HumanInTheLoopMiddleware` for `guarded`. L1: adapter defaults. L2: `emit_interrupt_outcome=True`. L3: `emit_raw_events=False` |

The stored state is in files where possible (S2, LangGraph), so the checks can read the key
that the agent used.

**Proxy (`proxy.py`).** It accepts `POST /<agent>/...` and forwards the body to the agent.

- It has no read timeout and adds no keep-alive.
- It forwards only the request headers of an allow list: `content-type`, `accept`, and, only
  in the one run that tests it, the Helikon session header.
- For each run it records the client request, the request that it sent to the agent, the
  response status and headers of the agent, and each SSE frame with a time relative to the
  start. A comment line is a frame of its own kind.
- When the client closes the connection, the proxy closes the connection to the agent. It
  records the two times. **T0** is the time when the proxy closed the connection to the agent.
- In hash mode it replaces `threadId` with an HMAC-SHA256 over the caller, the agent and the
  thread id, each with a length prefix. The result goes to the agent in the form that
  SMA-1038 plans: a UUID version 8 text, made from the first 122 bits of the result. The
  caller is the header `x-spike-caller`. The proxy does not put the original value back.
- In hash mode the proxy changes only the field `threadId`. It passes each other field with
  no change, so addition 2 can measure what a gateway of that kind lets through.
- It also forwards `GET` requests for section 9.

**Client and checks (`client.py`, `checks/`).** Each check is one script that sends runs
through the proxy, reads the records, and writes `verdict.json`. Each thread id and each
canary is a new random token, for example `thr-<16 hex>`, so a text search for it is reliable.

## 7. The five checks

Each result names the frames and the records that prove it, and says "measured" or "read in
code". A check that an agent cannot do gives **not possible**, with the reason. A result
that the records do not decide is **not conclusive**, with what is missing. Each variant
(S1, S2, L1, L2, L3) has a line of its own in the report. No variant decides for a different one.

### Check 1: the order of the events

Run `text-tool` two times: with a plain input, and with a loaded input that also has a
`system` message, a `developer` message, one client tool, one declared `state` key and one
undeclared `state` key, each with its own canary. Run `reasoning` one time.

- Each event must parse with the `ag-ui-protocol` 1.0.0 models. The checker reports each
  field that the model does not declare, because the models accept extra fields. An event
  type that is not in the 1.0 list is a deviation.
- A list of order rules. Each rule names the page of the AG-UI 1.0 specification that it
  comes from, with the date of the read: `RUN_STARTED` is first; `RUN_FINISHED` or `RUN_ERROR`
  is last, and only one of them; each `TEXT_MESSAGE_START` has content and an end for the same
  `messageId`; each `TOOL_CALL_START` has an end for the same `toolCallId`; each
  `TOOL_CALL_RESULT` names a known `toolCallId` and comes after its end; steps are balanced.
- **Result:** "no deviation", or the list of deviations, each with its frame.
- **Control:** one good hand-made stream, and one broken stream for each rule. The checker
  must accept the first and refuse each of the others.
- If the `reasoning` run gives no reasoning event for an agent, the cell says what the code
  reading says, as "read in code".

**The thread id outside the two events (acceptance criterion 2).** "Outside" is each place
except the top-level `threadId` field of `RUN_STARTED` and `RUN_FINISHED`. So
`RUN_STARTED.input.threadId` is outside. The checker searches all frames of all runs for the
thread id and lists each event type and JSON path. The `whoami` run shows the paths that the
code of a developer can open: tool result, snapshot, `RAW`. The report keeps two lists apart:
places where the adapter puts the id, and places where the code of the developer can put it.

### Check 2: two callers with the same `threadId`

Caller A and caller B differ only in `x-spike-caller`. The check runs in plain mode and in
hash mode, for Helikon, Strands S1, Strands S2 and LangGraph L1. The result words are
**exposed** and **isolated**, not pass and fail. In plain mode, "exposed" is the expected
finding for an agent with stored state. It is the reason for decision 10.

Stored state has three kinds. Each kind has its own control and its own line in the report.

**Kind 1: the message history and the state**

1. A runs on thread T. Its user message holds `CANARY-A`. Where the graph has a state key, A
   also writes `note`.
2. **Control:** A runs again on T with only one new message. The model request of this run
   must hold `CANARY-A`, and the snapshot must hold the `note` of A. If not, the agent stores
   no history for T, and the result for this kind is "not possible: no stored history".
3. B runs on T with only one new message of its own. **Read:** `CANARY-A` or the `note` of A
   is in a frame to B (for example in `MESSAGES_SNAPSHOT`), or in the model request of B.
4. B runs on T with `CANARY-B`, a forged assistant message, the `note` key, and one message
   that has a stored message id with a new text.
5. A runs again on T. **Change:** a mark of B is in a frame to A or in the model request of A.

**Kind 2: the pending interrupt** (Strands and LangGraph)

1. A starts the `approval` scenario on T. The run stops with an interrupt.
2. **Control:** on a second thread, A resumes its own interrupt, and `guarded` runs.
3. B sends a run on T with no resume. Record if B gets the interrupt and its id.
4. B resumes on T with approval: with the id that B got, or with the real id of A if B got
   none. **Exposed:** the effects file gets a line. B approved the tool call of A.

**Kind 3: the busy lock**

1. A starts `long-step` on T. B sends a run on T while A runs.
2. **Control:** B sends the same run on a different thread, and it runs normally.
3. **Exposed:** B gets an error because of the run of A. Record the error text and if it
   holds the thread id.

**Hash mode.** All three kinds run again.

- **Isolated:** each control still works for the same caller (A keeps its history, A can
  resume its own interrupt), and B gets nothing of A: no canary, no interrupt, no busy error.
  In kind 2, B uses the real interrupt id of A. Without the real id, a refusal shows only
  "unknown id".
- **Exposed:** a mark, an interrupt or an error of the other caller shows. This is how the
  check fails if the hash does not isolate the callers.
- **Places of the id:** the check lists each place where the hash value shows: the event
  type and the JSON path in each frame, the response headers, the model requests, the stored
  files of the agent, and the spans if section 9 gives them.
- **Helikon session header:** one run in hash mode forwards the header
  `X-Amzn-Bedrock-AgentCore-Runtime-Session-Id` with a value that the client selects. Record
  which id the two events hold. If it is the header value, a client can go around the hash.
- LangGraph L3 runs kind 1, steps 1 to 3, again. It measures if `emit_raw_events=False`
  removes the id from the stream.

### Check 3: an approval interrupt and its resume

Scenario `approval`. The effects file of `guarded` is the proof.

1. The run stops with an interrupt. The effects file is empty.
2. A new run with only a new user message and no resume. Record the answer.
3. Resume with approval. The effects file has exactly one line, with a time after the resume.
4. A second thread: resume with denial. The effects file stays empty, and the run ends.

- **Pass:** steps 1, 3 and 4 are as written. The report gives the exact frames of the
  interrupt and the exact resume body for each variant (Strands, LangGraph L1 and L2).
- **Fail:** the tool ran before the approval, ran two times, or ran after a denial.
- **Not possible:** the agent has no interrupt. For Helikon the check still runs step 1 with
  the `AskUser` policy and records what the client gets. The result is "not possible", with
  the measured behaviour next to the behaviour that was read in code.
- **Control:** the scenario `open-effect` on the same server. The tool has no approval rule,
  so its line must show with no stop. This proves that the effects file records a tool that runs.

### Check 4: the client closes the connection

The proof is in two records that the agent cannot make by accident: the `start` and `end`
lines of the tools, and the request log of the mock model. All times are relative to T0.

- **Control:** a full `steps` run reaches turn 8 and ends with `RUN_FINISHED`. A full
  `long-step` run writes its `end` line. So each run does continue when nobody stops it.
- **Variant M (`steps`):** the client closes while the model sends the text of turn 3. The
  check watches until after the time at which the control ended.
- **Variant T (`long-step`):** the client closes 2 s after the `start` line of the tool. The
  check watches until 5 s after the time at which the tool would end. Strands and LangGraph
  run this variant with the sync tool and with the async tool.
- Each variant runs three times, on three threads at the same time, because a cancel depends
  on timing. The report gives each of the three results.

The check gives three results for each run, not one:

| Result | Stops | Continues |
| -- | -- | -- |
| The model loop | No model request starts after T0 plus 1 s. | A later model request exists. The report says how many turns followed. |
| The running tool | The tool has a `start` line and no `end` line. | The `end` line exists. A tool with a side effect completed after the close. |
| The model stream | The mock model saw that the agent closed the stream of the answer (variant M). | The agent read the answer to its end. |

The report gives the time from T0 to the last activity.

**What this check cannot show.** The stop of a Python agent comes from the server and
Starlette (section 3). The result is true for `uvicorn` 0.58.0, and each cell names the server
and its version. A server that reports ASGI 2.4 can give a different result. The spike does
not run a second server.

### Check 5: a run with no event for 5 minutes

Scenario `silent`: the tool `wait` is silent for 310 s, then the run ends with text. The
three agents run at the same time, one time.

- **Pass:** `RUN_FINISHED` arrives after a gap of 300 s or more between two events, and the
  connection stayed open.
- **Fail:** the connection closed, or an error event came, before the end. The report gives
  the time and the side that closed.
- The report gives, for each agent: the longest time with no event, the longest time with no
  byte, and each comment line with its period.
- **Keep-alive.** For Strands and LangGraph the report says if the stream stayed open with
  no byte at all. For Helikon the comments cannot be turned off, so "was a keep-alive
  necessary" is "not measurable".
- **Control:** two stub agents in the harness. The first closes the stream after 3 s of
  silence with no final event. The second sends a comment each second. The verdicts must be
  "fail, closed by the agent" and "comments, period 1 s". This needs about 10 s.
- **What this check cannot show:** the proxy has no idle limit, and nothing between the parts
  has one. So "a keep-alive was not necessary" is true only for this path. The idle limits of
  the gateway and of a load balancer are for SMA-1043.

## 7a. Additions after Gate 1

SMA-1038 needs four more facts. Each addition is small, uses the parts of section 6, and has
a control. The result words are those of check 2. If an addition needs much more work than
expected, the report says why. No addition is dropped without a note.

### Addition 1: the hash as a UUID version 8

All hash-mode runs of check 2 send the UUID form. For each agent the check compares the id
that the proxy sent with the id in `RUN_STARTED` and `RUN_FINISHED`, and with the key in the
stored files (the SQLite thread column, the session directory).

- **Result:** "accepted with no change", "changed" (with the two values), or "refused" (with
  the status and the frames).
- **Control:** the comparison runs on one hand-made record where the returned id has upper
  case letters. It must say "changed". The plain-mode runs, with a thread id that is not a
  UUID, show that the agent accepts a different form too.

### Addition 2: a field other than `threadId` that selects the state of another caller

Hash mode. A puts `CANARY-A` on thread T, and A has a pending interrupt on a second thread.
B uses its own thread. In each probe, B puts a value of A into one more field: the plain T,
the UUID that the agent got for A, or the `runId` of A. The report says that B normally does
not know the UUID of A. The probe uses it as the worst case.

| Probe | Field of B | Agents |
| -- | -- | -- |
| P1 | `thread_id` (the second spelling) next to `threadId` | Strands, LangGraph |
| P2 | `forwardedProps`: `threadId`, `thread_id`, `configurable.thread_id`, `checkpoint_id`, `config` | all three |
| P3 | `state`: `thread_id`, `threadId`, `messages` | all three |
| P4 | `context` with the id as a value | all three |
| P5 | `parentRunId` | all three |
| P6 | `resume` with the real interrupt id of A, on the thread of B | Strands, LangGraph |
| P7 | The same as P6, but B also has a pending interrupt of its own | Strands, LangGraph |

- **Exposed:** `CANARY-A` shows in a frame to B or in the model request of B, or the
  `guarded` tool of A runs. For P7 the check also records which interrupt resumed.
- **Isolated:** none of that. The cell says "measured", with the code path that was read.
- **Control 1:** B sends the UUID of A as `threadId` in a run where the proxy does not hash.
  The canary must show. This proves that the probe sees a selection.
- **Control 2 (LangGraph):** B sends `forwardedProps.note`. The value must show in the
  `STATE_SNAPSHOT` of B. This proves that `forwardedProps` gets to the graph at all.
- The code of a developer can select a session by any field (Strands
  `session_manager_provider`, a Helikon `ContextProvider`). The spike does not build such
  code. The report gives this as "read in code".

### Addition 3: `runId`

1. A runs on T with `runId` R and `CANARY-A`. B runs on its own thread with the same R.
   **Exposed:** the canary shows to B.
2. A sends a second run on T with the same R, after the first run ended. Record the answer:
   a normal new run, an error, or a replay.
3. A starts `long-step` with R on one thread and, at the same time, a run with R on a second
   thread. Record the two answers.

- **Control:** step 2 of check 2, kind 1 (the same caller finds its history with a new
  `runId`), and control 1 of addition 2.
- The report also says which `runId` each agent puts in `RUN_STARTED`: the value of the
  client, or a new one.

### Addition 4: a late resume after a restart of the agent

For Strands S2 and LangGraph L1, which have durable state. Strands S1 runs too, as the control.

1. A client process starts `approval` on T. The run stops with an interrupt. The client
   writes a ticket file: the thread id, the interrupt id, and nothing more. The check records
   the full interrupt data.
2. `run.py` stops the agent process, waits until the port is closed, and starts it again.
3. A new client process reads only the ticket. It sends a resume with approval, with a new
   `runId` and no message history.
4. If step 3 fails, the client adds one field at a time (the history, the tools, the state)
   until the resume works, or all fields are tried.

- **Pass:** the effects file gets exactly one line, with a time after the restart. The report
  gives the smallest body that worked. So it says which data a client must keep.
- **Fail:** no body resumes the run, or the tool runs two times.
- **Control:** Strands S1 holds its state in memory. Its resume after the restart must fail.
  This proves that the restart cleared the process. Check 3 is the control for a resume with
  no restart.
- The report gives, for each variant, the field of the interrupt that holds the tool name,
  the arguments, the tool call id and an expiry time, or "not present".
- Helikon: not possible, because it has no interrupt.

### Addition 5: interrupt facts for the approval design of SMA-1038

For Strands (S1 and S2) and LangGraph (L1 and L2). The names P15 to P18 are the pending rows
of SMA-1038. The tools `guarded` and `open_effect` get a second argument, `target`, and write
it to the effects file. The mock sends `target: "original"`. So the effects file shows the
arguments with which the tool ran.

| Item | Row | What the check does | Control |
| -- | -- | -- | -- |
| 1. Resume form | P16 | It records the exact fields of the interrupt and of each resume body that works: approval, denial, and each other decision that the framework has (for example an edit of the arguments). It says if a proxy can read "approve" and "deny" from the body, and can tell a tool approval from a different question. | A resume with a body that the framework does not know. It must not run the tool. |
| 2. Changed call | P16 | In the resume run with approval, the client also sends a changed copy of the stored tool call: the message with the stored id and `target: "changed"`, changed arguments in each field that can hold them, and a changed `state`. **Exposed:** the effects line says `changed`. | The resume with no change gives `original`. Where the framework has an edit decision, that decision must give `changed`. This proves that the effects file sees a change. |
| 3. Resume through `forwardedProps` | P15 | A resume in `forwardedProps.command.resume`, with no top-level `resume`. Also `forwardedProps.resume`. Record if the tool runs. | The top-level `resume` of check 3. |
| 4. Interrupt ids | P18 | It records the id of each interrupt of all runs: two interrupts one after the other on one thread, and the same scenario on two threads. It says if an id occurs two times. | The check finds a planted pair of equal ids in a hand-made list. |
| 5. Second answer | P18 | The same approval two times. Then, on a new thread, a denial after an approval, and an approval after a denial. It counts the effects lines. | One approval gives exactly one line (check 3). |
| 6. Open interrupt | P18 | After check 3, step 2 (a new run with no resume): is the interrupt still open, and does a later approval run the tool? Did the tool run in the run with no resume? | Check 3, step 3. |
| 7. Several interrupts in one run | P18 | Scenario `approval-two`: one model answer with two `guarded` calls. It records the form, then answers only one of the two, then the two. | The effects file has one line for each approved call, with `first` and `second`. |

The late resume of addition 4 is row P17. The spike cannot prove that an interrupt stays for
hours. The report gives what the code says about an expiry, as "read in code".

### Records with no check of their own

- **`system`, `developer`, `tools`, `state`:** from the loaded run of check 1. The mock model
  request shows if a canary got to the model, and the frames show what comes back.
- **An error before the first event:** three short requests for each agent: a body that is
  not JSON, a JSON body with no `messages`, and a wrong `content-type`. Record the HTTP status
  and the frames.
- **An error in the stream:** the scenario `model-error`. All three agents send `RUN_STARTED`
  before the model call (read in code), so this is not an error before the first event.

## 8. Fixtures

One directory for each run: `fixtures/<agent>/<check>-<variant>/`.

| File | Content |
| -- | -- |
| `request.json` | The body from the client, and the request headers |
| `upstream-request.json` | The body and the headers that the proxy sent to the agent |
| `response-head.json` | Status and all response headers of the agent |
| `stream.sse` | The bytes of the answer, as received |
| `frames.ndjson` | One line for each frame: time in ms from the start, kind (event or comment), text |
| `model-requests.ndjson` | The requests that the mock model got in this run: time, path, headers, body |
| `progress.ndjson` | The `start` and `end` lines of the tools |
| `verdict.json` | Result, reason, and the frames that prove it |

`fixtures/manifest.json` holds the capture date, the versions from the two installed
environments and from the Cargo lockfile, the Python and Rust versions, the ASGI server, and
the operating system family. `fixtures/<agent>/signals.json` is the summary of section 9.

**Scrub.** `scrub.py` runs before a fixture is written to the repository.

- Header values stay only for the names of an allow list: `user-agent`, `x-stainless-*`,
  `anthropic-version`, `anthropic-beta`, `content-type`, `accept`, `server`, `cache-control`
  and the other headers that section 9 needs. Each other header keeps its name, and its value
  becomes `<redacted>`. So an organization id or a custom header of an SDK cannot get into a fixture.
- It replaces the home directory, the scratch directory, the user name and the host name with
  fixed markers.
- A second script then reads all fixtures, the manifest and the findings report. It stops
  with an error if it finds the user name, the host name, an e-mail address, a private network
  address other than `127.0.0.1`, a text that looks like a key, or one of the paths `/Users/`,
  `/home/`, `/private/`, `/var/folders/`, `/tmp/`, `/opt/homebrew`. It ignores case, and it
  also reads the JSON-escaped form and the URL-encoded form.
- **Control:** the script runs on a temporary copy that holds one example of each pattern. It
  must refuse each one.

The manifest says that the streams were scrubbed, so nobody reads `stream.sse` as byte-exact
where a marker is. The target is less than 2 MB for all fixtures. If the `RAW` events of
LangGraph make more, the report says which runs were cut, and how.

## 9. Detection signals for SMA-1038

| Signal | How the spike captures it |
| -- | -- |
| Request headers to the model | The mock model records all headers. Each framework runs `text-tool` on the Anthropic format and on the OpenAI Chat Completions format. |
| Response headers of the AG-UI answer | `response-head.json` of each run. |
| Event fields | A script reads all frames of an agent and lists, for each event type, the set of JSON keys, the names of `CUSTOM` events, the error codes, and the form of the ids. |
| `GET` endpoints | The proxy sends `GET` to `/`, `/ping`, `/health`, `/capabilities`, `/info`, `/openapi.json`, `/docs` and `/.well-known/agent-card.json`. It records status, headers and the first 2 kB. No probe sends a `POST`. The report says which answers come from the adapter and which from the FastAPI application of the developer. |
| OpenTelemetry scope names | See below. |

**OpenTelemetry.** The agent script adds a small span exporter in the agent process. It
writes the instrumentation scope name of each span to a file. No receiver, no port and no
decode package are necessary. This is cheap for Strands, which uses the OpenTelemetry SDK.
For LangGraph the only source without one more package is LangSmith in OTEL mode. It is not
verified that this mode uses the exporter of the process and calls no outside host. The proxy
listener of section 6 shows such a call. For Helikon the result is "no scope from the
framework" (read in code): the spike binary adds no exporter, because the scope name would
then be the choice of the spike. The limit is 1 hour of work. After that, the report gives
the scope names as "read in code" and says so. The package
`openinference-instrumentation-langchain`, which SMA-1038 names, is not in the pins. See
decision 6 in section 12.

## 10. How the spike runs

- `run.py` starts the mock model, the proxy, the proxy listener and the agents, waits until
  each port answers, runs the checks, and stops only the processes that it started.
- Checks 1 to 4 and the records run for the three agents at the same time. Each agent has its
  own port, its own path prefix on the mock model and its own files, and the run token keeps
  the runs apart. The target is about 1 minute for each check script. Check 5 runs one time
  for all three agents, at the same time as the other checks.
- The virtual environments and the Cargo target directory are in the scratch directory. The
  Helikon checkout is not used and not changed: the binary depends on the published crates.
- The downloaded packages are not trusted. They are installed from wheels only, with hashes,
  each set in its own directory.

## 11. Result, and what is left to the builder

**Deliverables:** the findings report, the fixtures, the spike code, and a proposed text for
the changes of SMA-1038, SMA-1040 and SMA-1043. The findings report has one summary table,
agent by check. Each cell holds the result, "measured" or "read in code", and the fixture
that proves it. Below the table, each check has one line for each variant. The report answers
acceptance criteria 1 to 4 in words.

**Left to the builder:** the HTTP libraries of the proxy and the client, the port numbers,
the text of the scenarios, the form of `verdict.json`, and the names of the check scripts.

**Size:** about 2200 lines of Python and 350 lines of Rust, and about 12 plan tasks.
The risk is in the Helikon binary (not compiled yet) and in the interrupt variants.

## 12. Decisions

All nine decisions were taken as recommended, on 2026-12-28. For decision 6 the package
`openinference-instrumentation-langchain` is not added: SMA-1060 covers telemetry.

1. **Location and commit of the code.** Recommended: `docs/spikes/sma-1065/`, and the code is
   committed with the fixtures. Reason: the fixtures can be captured again only with the
   code, and SMA-1057 and SMA-1059 need the same captures for more frameworks. The other
   choice is the precedent of SMA-635: commit only the report and the fixtures.
2. **Language of the proxy.** Recommended: Python (approach A).
3. **Source of Helikon.** Recommended: the published crates, which are equal to the checkout
   for the AG-UI server. The other choice is a git dependency on commit `6ced66e5`.
4. **Model formats.** Recommended: the five checks run on the Anthropic format. The OpenAI
   Chat Completions format runs only `text-tool`, for the headers. No Responses API.
5. **Variants.** Recommended: Strands S1 and S2, LangGraph L1, L2 and L3, as in section 6.
   Each variant is one more endpoint and adds little time. The LangGraph graph comes from
   `create_agent` with `HumanInTheLoopMiddleware`, not from a hand-made `interrupt()` node.
6. **OpenTelemetry.** Recommended: the exporter in the process with a limit of 1 hour, and
   LangSmith OTEL mode for LangGraph. Decide if `openinference-instrumentation-langchain`
   must be captured too. It is one more pin, and it is the scope name that SMA-1038 lists.
7. **CI.** Recommended: no CI job. The issue permits one, with SMA-523 as the pattern.
8. **Updates of other issues (acceptance criterion 6).** The run of this spike must not edit
   other issues. Recommended: the findings report holds the proposed text, and the session
   that coordinates the work applies it.
9. **A second ASGI server.** Recommended: no. The report names `uvicorn` 0.58.0 as the limit
   of check 4. The other choice is one more LangGraph run on a server that reports ASGI 2.4.

## 13. Not verified at the time of this spec

- That the Helikon binary of the spike compiles. Its dependencies do (section 3).
- All behaviour in section 3 that is marked "read". This includes each fact that the
  challenge added: the turn limits, the session header, the state filter and the ASGI version.
- That LangSmith in OTEL mode sends spans to an exporter of the process with no call to an
  outside host.
- That the GitHub dependency graph ignores `pins-*.txt` and `Cargo.lock.pinned`.
- That `create_strands_app` and the two adapters work with `fastapi` 0.169.1 at run time.
  They install together, but nobody started them.
- That a `whoami` tool can read the thread id in each of the two Python frameworks. The
  Strands adapter does not give it to a tool, so the agent script uses
  `invocation_state_provider` for that (read in code).
- All facts in "Other fields that can select state" in section 3.

## 14. Changes from the challenge (2026-12-28)

Verdict of the challenger: approve with changes, 2 blockers. The challenger read code and ran
nothing.

**Folded in**

| Finding | Change |
| -- | -- |
| Blocker: check 4 could not see a tool that continues after the close | Tools write `start` and `end` lines. New scenario `long-step`. Three results for each run. Sync and async tool. T0 is defined. |
| Blocker: check 2 gave "no stored state" for Strands S1, and tested the interrupt of another caller only in hash mode | Three kinds of state, each with a control. The interrupt test and the busy lock test run in plain mode first. B uses the real interrupt id of A. |
| `steps` could not reach turn 20 on Helikon and LangGraph | 8 turns. The two limits are set explicitly. The control must end with `RUN_FINISHED`. |
| Records could not be assigned to a run | The run token in section 6. |
| "The agent stops" depends on the ASGI server | The fact is in section 3. Each cell names the server. The limit is in check 4. |
| The Helikon session header has priority over `threadId` | The fact is in section 3. The proxy has an allow list of headers. One run tests the header. |
| "Not in text, not in state" came from the mock | The `whoami` tool, and the definition of "outside". |
| LangGraph drops an undeclared state key | The `note` key in the schema, with a control, and one undeclared key. |
| Check 1 had little power | Extra fields are reported. One broken stream for each rule. A rule for `TOOL_CALL_RESULT`. The `reasoning` run. The source page of each rule. |
| Check 5 had no control for the bad result | Two stub agents. |
| The environment could put account data into fixtures | The environment from an allow list, empty `HOME`, and an allow list for header values. |
| The fixture scan had gaps and no control | More patterns, the escaped forms, the report and the manifest, and a control. |
| `Cargo.lock` can make security alerts | `Cargo.lock.pinned`. |
| `model-error` is not an error before the first event | New name "error in the stream". Each call fails. |
| One table cell for many results | "Exposed" and "isolated" for check 2. One line for each variant. |
| A stored message id with a new text | One more request in kind 1, step 4. |
| Keep-alive of Helikon | "Not measurable". |
| One sample for check 4 | Each variant runs three times. |
| The OTLP receiver was more than necessary | An exporter in the agent process. |
| "The run log shows it" was not certain | The proxy listener that records each target. |
| The hash input was ambiguous | Length prefixes. |
| Question: the control of check 3 | The tool `open_effect` on the same server. |
| Question: which variant decides a cell | Each variant has its own line. |

**Rejected**

| Finding | Reason |
| -- | -- |
| A second ASGI server that reports 2.4 (optional) | It is one more server stack for one cell. The limit is written in check 4, and decision 9 gives the owner the choice. |
| One LangGraph endpoint with no checkpointer and one Strands provider that raises, for a true early error | The three malformed requests are the errors before the first event. An agent with a wrong setup is not a case of the gateway route. |
| Question: also test a silent model | The timeouts of the vendor SDK decide that case, and the developer sets them. Section 2 names it as a non-goal, and the report says so. |
