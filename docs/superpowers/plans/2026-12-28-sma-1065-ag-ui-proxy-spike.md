# SMA-1065 AG-UI proxy spike: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Capture measured evidence on how Helikon, Strands and LangGraph agents behave behind an AG-UI proxy, as a findings report and fixtures.

**Architecture:** A Python harness (mock model, recording proxy, client, checks) starts three real agents on `127.0.0.1`. Each check sends runs through the proxy and reads the records of the proxy, the mock model and the tools. A scrub step copies the records into the repository as fixtures.

**Tech Stack:** Python 3.13 (`starlette`, `uvicorn`, `httpx`, `ag-ui-protocol` 1.0.0), `strands-agents` 1.71.0 with `ag_ui_strands` 1.2.0, `langgraph` 1.3.6 with `ag-ui-langgraph` 0.2.0, Rust with the published Helikon crates.

**Spec:** `docs/superpowers/specs/2026-12-28-sma-1065-ag-ui-proxy-spike-design.md`

## Global Constraints

- All spike files are below `docs/spikes/sma-1065/`. Nothing in `rs/`, `py/`, `ts/`, `ci/` or `.github/` changes.
- No `pyproject.toml`, no `uv.toml`, no `*.sh` file, and no directory with the name `build`, `out`, `dist` or `target`.
- Each source file starts with `# SPDX-License-Identifier: Apache-2.0` (`//` for Rust).
- Each server binds `127.0.0.1` only. No vendor key and no real model call.
- Virtual environments, the Cargo target directory and all run records are below the scratch directory `SPIKE_HOME` (default: a directory `sma-1065-spike` in the temporary directory of the system), never in the repository.
- A spike has no unit tests. The proof of each part is the control run that the spec names for it.
- Each check script finishes in about 1 minute. Check 5 needs 310 s and runs one time.
- Commits: `feat(repo): ...` or `docs(repo): ...`, signed, with the hooks on.
- The text of the report, the README and the comments is Simplified Technical English.

## Review Focus

1. A cancelled run that continues into the next check. Each record carries the run token, and each check filters by it.
2. A check that reports "isolated" or "stops" because a process did not start. Each check first asserts that its control passed, and reports "not conclusive" if not.
3. A port that is still in use from an earlier run. `run.py up` fails with a clear message if a port answers before it starts a process.
4. A fixture that holds a local path from a traceback in a `RUN_ERROR` text. The scrub control plants one.
5. An adapter API that differs from the code reading. The implementer of an agent reads the installed package, and records each difference in `NOTES.md` of the spike directory.

---

## Shared interfaces (all tasks)

**Agent names, ports and AG-UI paths** (`harness/common.py`, `AGENTS: dict[str, AgentSpec]`):

| Name | Port | POST path | Model format | Process |
| -- | -- | -- | -- | -- |
| `helikon` | 18110 | `/invocations` | anthropic | `agents/helikon` binary |
| `helikon-openai` | 18111 | `/invocations` | openai | same binary |
| `strands-s1` | 18120 | `/` | anthropic | `agents/strands_agent.py` |
| `strands-s2` | 18121 | `/` | anthropic | same script, `--variant s2` |
| `strands-openai` | 18122 | `/` | openai | same script, `--variant s1` |
| `langgraph-l1` | 18130 | `/` | anthropic | `agents/langgraph_agent.py` |
| `langgraph-l2` | 18131 | `/` | anthropic | `--variant l2` |
| `langgraph-l3` | 18132 | `/` | anthropic | `--variant l3` |
| `langgraph-openai` | 18133 | `/` | openai | `--variant l1` |
| `stub-close`, `stub-comment` | 18103, 18104 | `/` | none | `harness/stubs.py` |

Mock model: 18100. Proxy: 18101. Deny listener: 18102.

**Agent command line:** `--name <agent name> --port <n> --variant <v> --model-format anthropic|openai --model-base http://127.0.0.1:18100/<agent name>`. The environment has `SPIKE_HOME`.

**Files below `SPIKE_HOME`:**

- `records/<agent>/<label>/` from the proxy: `request.json`, `upstream-request.json`, `response-head.json`, `stream.sse`, `frames.ndjson` (`{"t_ms", "kind": "event"|"comment", "text"}`), `close.json` (`{"start_epoch_ms", "client_closed_ms", "upstream_closed_ms", "ended_by": "agent"|"client"|"error"}`).
- `records/model-requests.ndjson` from the mock: `{"t_epoch_ms", "agent", "format", "path", "headers", "body", "run", "scenario", "tool_results", "aborted"}`.
- `progress/<agent>.ndjson` from the tools: `{"t_epoch_ms", "agent", "tool", "phase": "start"|"end", "run"}`.
- `effects/<agent>.ndjson` from `guarded` and `open_effect`: `{"t_epoch_ms", "agent", "tool", "run"}`.
- `state/<agent>/` for the stores of the agent. `otel/<agent>.ndjson` for scope names. `deny.ndjson` for the deny listener.
- `verdicts/<check>/<agent>.json`: `{"check", "agent", "result", "source": "measured"|"read in code", "reason", "evidence": [...], "details": {...}}`.

**User message marker:** `[run:<16 hex>][scenario:<name>] <free text>`.

**Tools** (each has the string argument `run`): `lookup`, `step`, `long_step_sync`, `long_step_async`, `wait`, `guarded`, `open_effect`, `whoami`. Helikon has no `long_step_sync` and no `whoami`. Waits: `step` 1 s, `long_step_*` 20 s, `wait` 310 s.

**Mock scenarios** (k = number of tool results after the newest marker):

| Scenario | k = 0 | k ≥ 1 |
| -- | -- | -- |
| `text-tool` | text `Checking.` and `lookup` | text `Done.` |
| `reasoning` | a thinking block, then text `Done.` | |
| `steps` | for k < 8: text of 5 pieces, 200 ms apart, and `step`; for k = 8: `Done.` | |
| `long-step-sync`, `long-step-async`, `silent`, `approval`, `open-effect`, `whoami` | the tool `long_step_sync`, `long_step_async`, `wait`, `guarded`, `open_effect`, `whoami` | text `Done.` |
| `model-error` | HTTP 500 on each call | |
| no marker | text `ok` | |

**Proxy API:** `POST /run/<agent>?mode=plain|hash|raw&label=<label>` with the header `x-spike-caller`. `raw` does not change the body. The header `x-spike-session` asks the proxy to forward its value as `X-Amzn-Bedrock-AgentCore-Runtime-Session-Id`. `GET /probe/<agent>/<path>` forwards a `GET` and records it below `records/<agent>/probe-<path slug>/`.

**Hash:** `common.hash_thread_id(key: bytes, caller: str, agent: str, thread_id: str) -> str`. HMAC-SHA256 over the three values, each with a 4-byte length prefix. The first 16 bytes become a UUID with version 8 and the RFC variant, as lower-case text.

---

### Task 1: pins and the core harness

**Files:**
- Create: `docs/spikes/sma-1065/pins-harness.txt`, `pins-strands.txt`, `pins-langgraph.txt`
- Create: `docs/spikes/sma-1065/harness/common.py`, `mock_model.py`, `proxy.py`, `deny_listener.py`, `stubs.py`, `client.py`

**Interfaces:**
- Produces: all of "Shared interfaces", and in `client.py`:
  - `new_token(prefix: str) -> str`
  - `user_message(text: str, run: str, scenario: str) -> dict`
  - `run_agent(agent: str, body: dict, *, mode: str = "plain", caller: str = "A", label: str, close_when: Callable[[dict], bool] | None = None, close_after_s: float | None = None, session_header: str | None = None, timeout_s: float = 60) -> RunResult` with fields `status`, `headers`, `frames` (parsed events), `record_dir`, `closed_by_client`
  - `model_requests(run: str) -> list[dict]`, `progress(agent: str, run: str) -> list[dict]`, `effects(agent: str, run: str) -> list[dict]`
  - `write_verdict(check: str, agent: str, result: str, reason: str, evidence: list, details: dict, source: str = "measured") -> None`

- [ ] **Step 1:** Make the three pin files with `uv pip compile --python-version 3.13 --only-binary :all: --generate-hashes`. Inputs: the pins of spec section 3. The harness set is `ag-ui-protocol==1.0.0`, `httpx`, `starlette`, `uvicorn` at the versions that the other sets resolved.
- [ ] **Step 2:** Write `common.py` (the table above, the paths, the hash) and `mock_model.py` (the two stream formats, the scenario table, the record line, `aborted` when the agent closes early).
- [ ] **Step 3:** Write `proxy.py`, `deny_listener.py` and `stubs.py`. The proxy forwards only `content-type`, `accept` and the session header. It has no read timeout. `stub-close` sends `RUN_STARTED`, waits 3 s and closes with no final event. `stub-comment` sends `RUN_STARTED`, then one comment each second for 5 s, then `RUN_FINISHED`.
- [ ] **Step 4:** Write `client.py`.
- [ ] **Step 5: Verify.** Start the mock, the proxy and the two stubs by hand. `run_agent("stub-comment", ...)` gives 5 comment frames and `ended_by` `agent`. `run_agent("stub-close", ...)` gives no final event. A `curl` to the mock with a `text-tool` marker returns a stream with a `lookup` tool call in each of the two formats. Expected: all four as written.
- [ ] **Step 6:** Commit.

### Task 2: the Strands agent

**Files:** Create `docs/spikes/sma-1065/agents/strands_agent.py`

**Interfaces:** Consumes the agent command line, the tool list and the file formats. Produces a server on `--port` with `POST /`.

- [ ] **Step 1:** Write the script: `create_strands_app`, the eight tools, `ToolBehavior(interrupt_on_call=True)` for `guarded`, the two model providers with `client_args={"base_url": ..., "api_key": "sk-spike-not-a-key"}`. Variant `s2` adds `session_manager_provider` with `FileSessionManager(session_id=<thread id>, storage_dir=SPIKE_HOME/state/<name>)`. `whoami` reads the thread id through `invocation_state_provider`. A span exporter writes each scope name to `otel/<name>.ndjson`.
- [ ] **Step 2: Verify** with the harness of task 1: a `text-tool` run on `strands-s1` and `strands-openai` ends with `RUN_FINISHED`, and `progress` has a `start` and an `end` line of `lookup`. An `approval` run ends with an interrupt outcome. Record each difference from the code reading in `NOTES.md`.
- [ ] **Step 3:** Commit.

### Task 3: the LangGraph agent

**Files:** Create `docs/spikes/sma-1065/agents/langgraph_agent.py`

**Interfaces:** As task 2, with `POST /` and `GET /health`.

- [ ] **Step 1:** Write the script: `create_agent` with `HumanInTheLoopMiddleware(interrupt_on={"guarded": True})`, a `state_schema` with the key `note`, `AsyncSqliteSaver` on `SPIKE_HOME/state/<name>/checkpoints.sqlite` held open for the life of the app, `recursion_limit` 200, `ChatAnthropic` or `ChatOpenAI(use_responses_api=False)` on the mock. Variant `l2` sets `emit_interrupt_outcome=True`. Variant `l3` sets `emit_raw_events=False`. `whoami` reads `configurable.thread_id`. LangSmith OTEL mode with the same span exporter, only if it calls no outside host.
- [ ] **Step 2: Verify:** as task 2 for `langgraph-l1` and `langgraph-openai`. A second run on the same thread shows the first user message in the model request. Record differences in `NOTES.md`.
- [ ] **Step 3:** Commit.

### Task 4: the Helikon agent

**Files:** Create `docs/spikes/sma-1065/agents/helikon/Cargo.toml`, `Cargo.lock.pinned`, `src/main.rs`

**Interfaces:** As task 2, with `POST /invocations` and `GET /ping`.

- [ ] **Step 1:** Write the crate with its own `[workspace]` and the exact pins of spec section 3. `main.rs` serves `agui_router()` on `127.0.0.1:<port>`, with an `LlmAgent` on `AnthropicModel::messages` or `OpenAiModel::chat`, the six tools, a turn limit of 32 in the server run configuration, and a permission policy that returns `AskUser` for `guarded`.
- [ ] **Step 2: Verify:** build in a copy below `SPIKE_HOME` with `CARGO_TARGET_DIR` there. A `text-tool` run on `helikon` and `helikon-openai` ends with `RUN_FINISHED`. An `approval` run shows the denial. Record differences in `NOTES.md`.
- [ ] **Step 3:** Copy the lockfile back as `Cargo.lock.pinned`. Commit.

### Task 5: `run.py`

**Files:** Create `docs/spikes/sma-1065/harness/run.py`, `docs/spikes/sma-1065/README.md`

**Interfaces:** Produces the commands `setup`, `up`, `restart <agent>`, `down`, `check <name>...`, `collect`, `all`. `restart_agent(name: str) -> None` is importable for addition 4.

- [ ] **Step 1:** `setup` makes the three virtual environments from the pin files (wheels only, hashes required) and builds the Helikon binary. `up` starts each process with an environment from an allow list (`PATH`, `SPIKE_HOME`, dummy keys, `HOME` and `TMPDIR` below `SPIKE_HOME`, the proxy variables that point to 18102, `NO_PROXY`), writes a PID file, and waits for each port. It fails if a port answers before the start. `down` stops only the PIDs of the file.
- [ ] **Step 2: Verify:** `setup`, `up`, one `text-tool` run for each of the nine agents, `down`. No process of the spike stays. `deny.ndjson` is empty.
- [ ] **Step 3:** Commit.

### Task 6: check 1, the records and the signals

**Files:** Create `harness/checks/check1_order.py`, `records.py`, `signals.py`

- [ ] **Step 1:** `check1_order.py`: the rule list with the source page of each rule, the parse with the 1.0.0 models, the list of undeclared fields, the search for the thread id with event type and JSON path, the `whoami` run, the loaded run, the `reasoning` run. The control streams are in the script.
- [ ] **Step 2:** `records.py`: the three malformed requests and `model-error`. `signals.py`: the `GET` probes, and the inventory of event fields, response headers and model request headers for each agent, written to `verdicts/signals/<agent>.json`.
- [ ] **Step 3: Verify:** the control accepts the good stream and refuses each broken one. Each agent has a verdict.
- [ ] **Step 4:** Commit.

### Task 7: check 2 and additions 1 to 3

**Files:** Create `harness/checks/check2_threads.py`, `addition2_selectors.py`, `addition3_runid.py`

- [ ] **Step 1:** `check2_threads.py`: the three kinds, in plain mode and in hash mode, for `helikon`, `strands-s1`, `strands-s2`, `langgraph-l1`; kind 1 steps 1 to 3 for `langgraph-l3`; the Helikon session header run; the places of the id; addition 1 (the comparison of the UUID with the events and the stored key, and its control).
- [ ] **Step 2:** `addition2_selectors.py`: probes P1 to P7 and the two controls. `addition3_runid.py`: the three steps.
- [ ] **Step 3: Verify:** each control passes, or the verdict is "not possible" with the reason.
- [ ] **Step 4:** Commit.

### Task 8: check 3 and addition 4

**Files:** Create `harness/checks/check3_interrupt.py`, `addition4_late_resume.py`, `resume_client.py`, `addition5_interrupt_facts.py`

- [ ] **Step 1:** `check3_interrupt.py`: the four steps and the `open-effect` control for `strands-s1`, `strands-s2`, `langgraph-l1`, `langgraph-l2`, and step 1 for `helikon`. The verdict holds the interrupt frames and the resume body.
- [ ] **Step 2:** `addition4_late_resume.py` writes the ticket, calls `restart_agent`, and starts `resume_client.py` as a new process that reads only the ticket. It tries the smallest body first, then adds one field at a time.
- [ ] **Step 2a:** `addition5_interrupt_facts.py`: the seven items of spec section 7a, addition 5, with the scenario `approval-two` and the `target` argument of `guarded`.
- [ ] **Step 3: Verify:** `strands-s1` fails after the restart (the control). The verdicts of `strands-s2` and `langgraph-l1` name the smallest body.
- [ ] **Step 4:** Commit.

### Task 9: checks 4 and 5

**Files:** Create `harness/checks/check4_disconnect.py`, `check5_silent.py`

- [ ] **Step 1:** `check4_disconnect.py`: the two controls, variant M and variant T (sync and async for the Python agents), three runs each on three threads at the same time, and the three results for each run relative to T0.
- [ ] **Step 2:** `check5_silent.py`: the two stub controls first, then the `silent` run on `helikon`, `strands-s1` and `langgraph-l1` at the same time. It gives the longest gap with no event, the longest gap with no byte, and the comment period.
- [ ] **Step 3: Verify:** the controls pass. Check 5 can run while the other checks run.
- [ ] **Step 4:** Commit.

### Task 10: scrub, fixtures and manifest

**Files:** Create `harness/scrub.py`; create `docs/spikes/sma-1065/fixtures/**`; modify `.gitattributes` (one line)

- [ ] **Step 1:** `scrub.py collect` copies each record directory to `fixtures/<agent>/<label>/` with the run's lines of `model-requests.ndjson` and `progress.ndjson` and its verdict, applies the header allow list and the markers, and writes `manifest.json`. `scrub.py scan <paths>` is the second script of spec section 8. `scrub.py control` plants one example of each pattern in a temporary copy and expects a refusal for each.
- [ ] **Step 2: Verify:** `control` passes, `scan` passes on the fixtures, and the fixtures are less than 2 MB.
- [ ] **Step 3:** Commit the fixtures and `.gitattributes`.

### Task 11: the full run and the findings report

**Files:** Create `docs/superpowers/specs/2026-12-28-sma-1065-spike-findings.md`; modify `README.md`, `NOTES.md`

- [ ] **Step 1:** Run `run.py all` from a clean `SPIKE_HOME`. Read each verdict and the evidence behind it. Run a check again if its control did not pass.
- [ ] **Step 2:** Write the report: the summary table, one line for each variant below it, the answers to acceptance criteria 1 to 4, the additions, each result that contradicts the spec or SMA-1038, the proposed text for SMA-1038, SMA-1040 and SMA-1043, and what was not verified.
- [ ] **Step 3: Verify:** `scrub.py scan` on the report. Each cell of the table names a fixture that exists.
- [ ] **Step 4:** Commit. This commit is the one that the SMA-1038 work waits for.
