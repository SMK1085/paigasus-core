# SMA-1065: findings of the AG-UI proxy spike

- **Date of the run:** 2026-12-28
- **Issue:** SMA-1065. The results are input for SMA-1038, SMA-1040 and SMA-1043.
- **Spec:** [the spike design](2026-12-28-sma-1065-ag-ui-proxy-spike-design.md)
- **Code:** `docs/spikes/sma-1065/`. It is throwaway code.
- **Evidence:** `docs/spikes/sma-1065/fixtures/`. The list under the table in section 2 names
  the verdict files, `fixtures/verdicts/<check>/<agent>.json`. A verdict holds the frames and
  bodies, and the labels of the records that prove it. Most named records are not in the
  repository. `manifest.json` gives their size and hash.

## 1. What ran

Real agents ran behind a recording AG-UI proxy. A mock model server answered for the model.
No process had a vendor key. The deny listener recorded 0 calls. It sees only clients that
obey the proxy variables. All eleven check scripts ended with exit status 0 in one clean run. A twelfth
script, `records_credentials`, read the records of that run after it.

The verdict files are those of that run. After the run, two code reviews changed error
branches of the check scripts, so that a failed request gives "not conclusive". A second
run of the changed checks (`check2_threads`, `check3_interrupt`, `addition2_selectors`,
`addition4_late_resume`) gave the same result for each agent (24 of 24 verdicts).

| Agent | Framework and versions | State |
| -- | -- | -- |
| `helikon`, `helikon-openai` | `paigasus-helikon-runtime-agentcore` 0.6.16, `-core` 0.9.13 | none for a thread |
| `strands-s1` | `strands-agents` 1.71.0, `ag_ui_strands` 1.2.0 | memory of the process |
| `strands-s2` | the same, with a file session manager | files |
| `strands-openai` | the same as S1, OpenAI model format | memory |
| `langgraph-l1` | `langgraph` 1.3.6, `langchain` 1.7.1, `ag-ui-langgraph` 0.2.0, SQLite store | SQLite |
| `langgraph-l2` | the same, with `emit_interrupt_outcome=True` | SQLite |
| `langgraph-l3` | the same, with `emit_raw_events=False` | SQLite |
| `langgraph-openai` | the same as L1, OpenAI model format | SQLite |

The protocol package is `ag-ui-protocol` 1.0.0. The Python agents run on `uvicorn` 0.58.0 and
`starlette` 1.11.2. The exact pins are in `docs/spikes/sma-1065/pins-*.txt` and
`agents/helikon/Cargo.lock.pinned`.

**Words.** "Measured" means that a run in this spike shows the result. "Read in code" means
that the installed code says it, and no run shows it. "Exposed" means that the bad result of
the check occurred. "Isolated" means that it did not occur, and the control of the check
passed. "Not possible" means that the agent does not have the function.

## 2. Summary

All cells are measured, unless the cell says "read in code".

| Check | Helikon | Strands S1 | Strands S2 | LangGraph L1 | LangGraph L2 |
| -- | -- | -- | -- | -- | -- |
| 1. Event order (AG-UI 1.0) | deviations | no deviation | no deviation | no deviation | no deviation |
| 2. Same `threadId`, plain: history | not possible | not possible | exposed | exposed | not run |
| 2. Same `threadId`, plain: interrupt | not possible (read in code) | exposed | exposed | exposed | not run |
| 2. Same `threadId`, plain: parallel run | isolated | exposed | exposed | exposed | not run |
| 2. Same `threadId`, hash mode (all three) | isolated (kind 3); kinds 1 and 2 not possible | isolated (kinds 2 and 3); kind 1 not possible | isolated | isolated | not run |
| Addition 1. UUID version 8 | accepted with no change | accepted with no change | accepted with no change | accepted with no change | not run |
| Addition 2. Other selectors P1 to P7 | not possible | isolated | isolated | isolated | isolated |
| Addition 2. `thread_id` with no `threadId` (P1b) | not possible | exposed | exposed (read and write) | exposed (read and write) | exposed (read and write) |
| Addition 3. `runId` selects state | not possible | not possible | isolated | isolated | isolated |
| 3. Approval interrupt and resume | not possible | pass | pass | pass | pass |
| Addition 4. Late resume after a restart (P17) | not possible (read in code) | fail (the control) | pass | pass | pass |
| Addition 5. Resume in `forwardedProps` (P15) | not possible (no interrupt, see check 3) | isolated | isolated | exposed | exposed |
| Addition 5. Resume form, changed call (P16) | not possible (no interrupt, see check 3) | isolated while an interrupt is open | isolated | exposed | exposed |
| Addition 5. Ids, second answer, open interrupt (P18) | not possible (no interrupt, see check 3) | exposed | exposed | exposed | exposed |
| Addition 5. Two calls in one run | not possible (no interrupt, see check 3) | isolated | isolated | isolated | isolated |
| Addition 5. Forged tool call in `messages` | not run | exposed | isolated | isolated | isolated |
| 4. Client closes the connection | stops | continues | continues | continues | continues |
| 5. No event for 310 s | pass | pass | not run | pass | not run |

Verdict files: `check1_order`, `check2_threads`, `addition1_uuid`, `addition2_selectors`,
`addition3_runid`, `check3_interrupt`, `addition4_late_resume`, `addition5-P15`,
`addition5-P16`, `addition5-P18`, `addition5-item7`, `addition5-forged-call`, `check4`,
`check5`, `records`, `records_credentials`, `signals`.

One line for each variant that is not in the table:

- **`helikon-openai`:** check 1 gives deviations (`parse` 3, `message-id-unique` 1). A body
  with no `messages` gives a normal run with one model request.
- **`strands-openai`, `langgraph-openai`:** check 1 gives no deviation. No reasoning event was
  measured, because the mock sends no thinking part on the OpenAI format.
- **`langgraph-l3`:** check 1 gives no deviation. Check 2, kind 1, steps 1 to 3: exposed in
  plain mode, isolated in hash mode. Check 4: continues. No `RAW` frame and no `rawEvent`.

## 3. The most important results

1. **A late resume after a restart of the agent works** on `strands-s2`, `langgraph-l1` and
   `langgraph-l2` (row P17). The client needs only the thread id and, for Strands, the
   interrupt id. See section 6.
2. **LangGraph does not bind an approval to an interrupt.** The adapter ignores the interrupt
   id of a single resume entry. An old or wrong id approves the interrupt that is open now.
   Two equal approvals at the same time run the tool two times. See section 7.
3. **LangGraph accepts an approval in `forwardedProps`,** in six tested forms, with no
   top-level `resume`. See section 7.
4. **A LangGraph `edit` decision runs the tool with other arguments, and can run a different
   tool.** See section 7.
5. **`strands-s1` runs a tool call that the client writes into `messages`.** A tool with no
   approval rule runs with no model request before it. An old approval runs a new call if the
   client uses the tool call id again. See section 7.
6. **A hash of `threadId` only is not sufficient.** The Python adapters also accept the
   spelling `thread_id`. With `thread_id` and no `threadId`, the value reaches the agent with
   no change. See section 5.
7. **LangGraph `RAW` frames give the model credential to the client.** In a run with a model
   error, a `RAW` frame of `langgraph-l1` and `langgraph-l2` held the request headers of the
   model client, with `Authorization`, and the `api_key` of the client object. See section 4.
8. **A closed connection does not stop the work on the Python agents.** LangGraph runs the
   tool to its end, also an async tool. Strands stops an async tool and continues a sync
   tool. Helikon stops. No agent starts a new model request. See section 8.
9. **Helikon has no interrupt.** It denies the call and continues the run. So Helikon has no
   approval that a gateway can hold. See section 6.

## 4. Check 1, records and signals

### Event order

The checker has a rule list from the AG-UI 1.0 pages, and a control of one good stream and
31 broken streams. The control refused 31 of 31. Each agent ran five scenarios.

- **Strands and LangGraph (all variants):** no deviation.
- **Helikon:**
  - `TOOL_CALL_RESULT` has no `messageId`. The 1.0 model requires it (rule `parse`).
  - Reasoning comes as `THINKING_TEXT_MESSAGE_START`, `_CONTENT` and `_END`. These are not
    types of 1.0 (rule `known-type`). Strands and LangGraph send `REASONING_*`.
  - Two runs on one thread both use `msg-0` and `msg-1` (rule `message-id-unique`).
- No agent sent an undeclared field or an explicit null in an optional field.
- AG-UI 1.0 permits `RUN_ERROR` as the first event, and a message with no content. The
  spec of the spike was more strict there. The checker follows 1.0. No run had one of the two.

### What the client sends, and what gets to the model

| Field of the request | Helikon | Strands | LangGraph |
| -- | -- | -- | -- |
| `system` and `developer` messages | reach the model | do not reach the model | do not reach the model |
| Client tool in `tools` | ignored | reaches the model | not in the model request; comes back in `STATE_SNAPSHOT.snapshot.tools` |
| `state` | ignored | comes back in `STATE_SNAPSHOT` | a declared key comes back; an undeclared key is dropped with no error |
| Forged assistant message in `messages` | reaches the model | S1: reaches the model. S2: does not | reaches the model |

LangGraph: `system` was tested only as the first message.

### Places of the thread id

Outside the top-level `threadId` of `RUN_STARTED` and `RUN_FINISHED`:

- **Helikon:** none.
- **Strands:** none from the adapter. The `THREAD_BUSY` error text holds the thread id. The
  422 answer for a body with no `messages` repeats the request, with the id.
- **LangGraph L1, L2, OpenAI variant:** `RAW` frames at `event.metadata.thread_id`, and
  `rawEvent.metadata.thread_id` on the text message, tool call and `STATE_SNAPSHOT` events.
  The 422 answers repeat the request, with the id.
- **LangGraph L3:** none from the adapter.
- **Stored:** Strands S2 uses the directory name `session_<id>` and `session.json`. LangGraph
  uses the SQLite columns `checkpoints.thread_id` and `writes.thread_id`.
- A tool of the developer can read the thread id and return it (`whoami`). It then shows in
  `TOOL_CALL_RESULT`, `MESSAGES_SNAPSHOT` and, for LangGraph, `STATE_SNAPSHOT`. A gateway
  cannot find each such place.

The spike proxy does not restore the client's id in the answer. In hash mode the client gets
the hash in `RUN_STARTED` and `RUN_FINISHED`. The gateway must restore the id there, and must
decide what it does with the other places.

### The model credential in `RAW` frames

The check `records_credentials` searched each frame of each record for the mock model key.

- **`langgraph-l1`, `langgraph-l2`:** exposed. In the scenario `model-error`, frames 6, 7 and 8
  of 9 are `RAW` frames that hold the key (2 records for each agent: `rec-model-error` and
  `sig-model-error`). The frame carries the error object of the model client. The key is at
  `event.data.error.response.stream._client.api_key` and in the request headers, for example
  `event.data.error.request.headers._list[14][2]`.
- **All other agents:** isolated. No frame of their records holds the key. This includes
  `langgraph-l3` (no raw events) and `langgraph-openai`.
- The scrub found a local path of the Python installation in the same frames, and replaced
  it.
- The records with these frames are not in the repository, because they are large. The
  verdict files `fixtures/verdicts/records_credentials/` hold the frame numbers and the
  paths. `manifest.json` lists the records with size and hash.

The gateway must not pass `RAW` frames or `rawEvent` to a client with no filter.

### Errors

| Request | Helikon | Strands | LangGraph |
| -- | -- | -- | -- |
| Body is not JSON | HTTP 400, an event stream with `RUN_ERROR` `VALIDATION_ERROR` | 422, no event | 422, no event |
| No `messages` | 200, `RUN_ERROR` `AGENT_ERROR`, no model request (`helikon-openai`: a normal run) | 422 | 422 |
| `content-type: text/plain` | 200, a normal run | 415 | 422 |
| `model-error` | `RUN_ERROR` `AGENT_ERROR`, 1 model request | `RUN_ERROR` `STRANDS_FORCE_STOP`, 3 model requests | `RUN_ERROR` with no code, 3 model requests |

Helikon answers a bad body with an event stream. The 1.0 page says that rejected input is an
HTTP error with no stream.

### Detection signals

| Signal | Helikon | Strands | LangGraph |
| -- | -- | -- | -- |
| `GET` paths that answer | `/ping` | `/ping`, `/openapi.json`, `/docs` (`/` gives 405) | `/health`, `/openapi.json`, `/docs` (`/` gives 405) |
| Model `User-Agent`, Anthropic format | none | `AsyncAnthropic/Python 2.25.0 strands-agents/1.71.0` | `langchain-anthropic/1.9.3` |
| Model `User-Agent`, OpenAI format | none | `AsyncOpenAI/Python 3.76.1` | `AsyncOpenAI/Python 3.76.1` |
| OTel scope | none (read in code) | `strands.telemetry.tracer` | `langsmith` (L1 only, with the LangSmith OTel mode) |
| `CUSTOM` event names | `helikon.permission_denied` | none | `on_interrupt` |
| Reasoning events | `THINKING_TEXT_MESSAGE_*` | `REASONING_*` | `REASONING_*` |
| Error code | `AGENT_ERROR`, `VALIDATION_ERROR` | `STRANDS_FORCE_STOP`, `THREAD_BUSY`, `PENDING_INTERRUPTS` | none |
| Keep-alive comment | each 15 s | none | none |

`/capabilities`, `/info` and the agent card path give 404 on all agents. On the OpenAI
format, the `User-Agent` does not show the framework. The `/health` body of LangGraph holds
the agent name. A signal can change with each release, so detection is a hint, not a proof.

## 5. Check 2 and additions 1 to 3: thread and run ids

### Check 2

Caller A and caller B use the same `threadId`.

| Kind | Helikon | Strands S1 | Strands S2 | LangGraph L1 |
| -- | -- | -- | -- | -- |
| 1. History and state, plain | not possible (no history) | not possible (no history) | exposed | exposed |
| 2. Interrupt, plain | not possible | exposed | exposed | exposed |
| 3. Parallel run, plain | isolated | exposed (`THREAD_BUSY` with the id) | exposed (`THREAD_BUSY`) | exposed (B reads the history of A; no busy lock) |
| 1 to 3, hash mode | isolated (kind 3) | isolated (kinds 2 and 3) | isolated | isolated |

- **Kind 1, Strands S2:** the canary of A shows in the model request of B. A later model
  request of A holds the text of B.
- **Kind 1, LangGraph:** B gets the canary of A in the snapshots and in its model request.
- **Kind 2, Strands:** B with no resume gets `RUN_ERROR` `PENDING_INTERRUPTS`. B with the
  interrupt id of A runs the tool of A.
- **Kind 2, LangGraph:** B with no resume gets the interrupt of A, with its id. A resume of B
  runs the tool of A.
- **Kind 3, LangGraph:** there is no busy lock. Two runs on one thread run at the same time.
- **Helikon session header:** with the header `X-Amzn-Bedrock-AgentCore-Runtime-Session-Id`,
  `RUN_STARTED` holds the header value, not the hash of `threadId`. A gateway must not
  forward this header from a client.

### Addition 1: the hash as a UUID version 8

All four agents accepted the UUID with no change (9 to 15 hash-mode runs for each agent).
The id in `RUN_STARTED` and `RUN_FINISHED` equals the id that the proxy sent. The stored key
equals it too, on `strands-s2` and `langgraph-l1` (each successful run). The control (a
hand-made record with upper case letters, and one with a prefixed key) gave "changed". An id
that is not a UUID is accepted too. No agent checks the form of the id.

### Addition 2: other selectors

B put a value of A (the UUID of A, the plain id, the `runId`, the interrupt id) into one more
field. A reviewer checked in the upstream requests that each probe value reached the agent.
Most of these records are not in the repository, so a reader cannot repeat that check from
the fixtures.

| Probe | Result |
| -- | -- |
| P1 `thread_id` next to `threadId` | isolated: `threadId` wins (pydantic prefers the alias) |
| P2 `forwardedProps` (`threadId`, `thread_id`, `configurable.thread_id`, `checkpoint_id`, `config`) | isolated |
| P3 `state` (`thread_id`, `threadId`, `messages`) | isolated |
| P4 `context` | isolated |
| P5 `parentRunId` | isolated |
| P6 `resume` with the interrupt id of A on the thread of B | isolated. Strands: `UNKNOWN_INTERRUPT_ID`. LangGraph: a normal end with no effect |
| P7 the same, and B has its own interrupt | isolated for A. Strands: `INTERRUPT_RESUME_ERROR`. LangGraph: the interrupt of B resumed with the id of A |
| **P1b (added): `thread_id` and no `threadId`** | **exposed** |

- **P1b:** the proxy hashed only `threadId`. The value of B reached the agent with no change.
  With the UUID of A, B read the canary of A on `strands-s2`, `langgraph-l1` and
  `langgraph-l2`, and the text of B was in the stored state of A after it. On `strands-s1`, B
  got `PENDING_INTERRUPTS` for the interrupt thread of A. Helikon ignores `thread_id` and
  makes a new id.
- B does not normally know the UUID of A. But B can select any key that is not hashed. So the
  gateway must refuse a body with no `threadId` text, and must remove `thread_id`.
- Controls: a run with no hash and the UUID of A showed the canary (not on Helikon and
  `strands-s1`, which have no history). `forwardedProps.note` showed in `STATE_SNAPSHOT` on
  LangGraph.
- **Limit:** on `strands-s1` only a value that selects the interrupt thread of A can show
  something. Helikon has no state for a thread, so its probes cannot show something.
- **Read in code:** the code of a developer can select a session by any field (Strands
  `session_manager_provider`, a Helikon `ContextProvider`). The spike did not build such code.

### Addition 3: `runId`

- **Step 1:** B with the `runId` of A on its own thread sees nothing of A (`strands-s2`,
  `langgraph-l1`, `langgraph-l2`). No agent uses `runId` as a key for state.
- **Step 2:** a second run with the same `runId` is a normal new run. It keeps the history.
- **Step 3:** two runs with the same `runId` at the same time on two threads are two normal
  runs.
- Each agent returns the `runId` of the client in `RUN_STARTED`.

## 6. Check 3 and addition 4: approval and late resume

### Check 3

| Step | Strands S1, S2 | LangGraph L1, L2 |
| -- | -- | -- |
| 1. `approval` run | interrupt, 0 effects | interrupt, 0 effects |
| 2. New message, no resume | `RUN_ERROR` `PENDING_INTERRUPTS`, 0 effects, 0 model requests | the same interrupt again, no error, 0 effects, 0 model requests |
| 3. Approve | 1 effect | 1 effect |
| 4. Deny | 0 effects, `RUN_FINISHED` | 0 effects, `RUN_FINISHED`, no `TOOL_CALL_RESULT` |

The control `open-effect` (a tool with no approval rule) passed on all agents.

**Helikon** has no interrupt. It sends the frame below and a `TOOL_CALL_RESULT` with
"permission denied: no approval handler installed". The run goes on to `RUN_FINISHED`.

```json
{"name":"helikon.permission_denied","type":"CUSTOM","value":{"reason":"no approval handler installed","tool":"guarded","type":"permission_denied"}}
```

### The interrupt frames

The frames are shortened: `usage` is left out, and `rawEvent` on LangGraph L1.

Strands S1 and S2:

```json
{"type":"RUN_FINISHED","threadId":"<T>","runId":"<R>","outcome":{"type":"interrupt","interrupts":[{"id":"v1:before_tool_call:<toolCallId>:dcbf61f9-6187-5ecd-b355-ea29fd8a1a2e","reason":"tool_call","message":"Approve call to guarded?","toolCallId":"<toolCallId>","responseSchema":{"type":"object","properties":{"approved":{"type":"boolean"}},"required":["approved"]},"metadata":{"tool_name":"guarded","tool_input":{"run":"<run>","target":"original"},"strandsName":"ag_ui:tool_call:guarded"}}]}}
```

LangGraph L1 sends this frame, then `RUN_FINISHED` with no `outcome`. `value` is JSON text:

```json
{"type":"CUSTOM","name":"on_interrupt","value":"{\"action_requests\": [{\"name\": \"guarded\", \"args\": {\"run\": \"<run>\", \"target\": \"original\"}, \"description\": \"...\"}], \"review_configs\": [{\"action_name\": \"guarded\", \"allowed_decisions\": [\"approve\", \"edit\", \"reject\", \"respond\"]}]}"}
```

LangGraph L2 sends the same `CUSTOM` frame, then:

```json
{"type":"RUN_FINISHED","threadId":"<T>","runId":"<R>","outcome":{"type":"interrupt","interrupts":[{"id":"<interruptId>","reason":"langgraph:interrupt","metadata":{"langgraph":{"raw":"<the parsed value from above>","ns":null,"resumable":null,"when":null}}}]}}
```

| Value | Strands | LangGraph L1 | LangGraph L2 |
| -- | -- | -- | -- |
| Tool name | `outcome.interrupts[0].metadata.tool_name` | `CUSTOM.value` → `action_requests[0].name` | also `metadata.langgraph.raw.action_requests[0].name` |
| Arguments | `metadata.tool_input` | `action_requests[0].args` | also `metadata.langgraph.raw.action_requests[0].args` |
| Tool call id | `outcome.interrupts[0].toolCallId` | not in the interrupt data (only in `TOOL_CALL_*`) | the same as L1 |
| Interrupt id | `outcome.interrupts[0].id` | not in a standard field: only `CUSTOM.rawEvent.id` and a `RAW` frame | `outcome.interrupts[0].id` |
| Expiry time | not present | not present | not present |

If a gateway removes `rawEvent` and the `RAW` frames, a client of L1 gets no interrupt id.
That is not a problem for a resume, because LangGraph does not check the id.

### Addition 4: the late resume (P17)

1. A client started `approval`. The run stopped with an interrupt. The client wrote a ticket
   with the thread id and the interrupt id.
2. The check stopped the agent process and started it again. The process id changed, and the
   port closed and opened again.
3. A new client process, which read only the ticket, sent the resume.

| Agent | Result | Smallest body that worked | The client must keep |
| -- | -- | -- | -- |
| `strands-s1` | fail (the expected control result): `UNKNOWN_INTERRUPT_ID` | none | not applicable |
| `strands-s2` | pass: 1 effect, after the restart | `threadId`, a new `runId`, `messages: []`, `resume` | thread id and interrupt id |
| `langgraph-l1`, `langgraph-l2` | pass: 1 effect, after the restart | the same | thread id only |

Strands S2:

```json
{"threadId":"<T>","runId":"<new>","messages":[],"resume":[{"interruptId":"<id>","status":"resolved","payload":{"approved":true}}]}
```

LangGraph L1 and L2 (the interrupt id can be any text):

```json
{"threadId":"<T>","runId":"<new>","messages":[],"resume":[{"interruptId":"<any text>","status":"resolved","payload":{"decisions":[{"type":"approve"}]}}]}
```

- `messages` must be present, but it can be empty. A body with no `messages` or no `runId`
  gets HTTP 422. The history, the tools and the state are not necessary.
- The model request after the restart held the original user message and the tool call. The
  late client did not send them. So they came from the store of the agent.
- The late resume also passed in hash mode (the proxy made the same UUID again), and after a
  `SIGKILL` of the agent process, on `strands-s2` and `langgraph-l1`.
- After the restart, a resume with the interrupt id `does-not-exist` ran the tool on L1 and
  L2. `strands-s2` refused it (`INTERRUPT_RESUME_ERROR`).
- **Limits:** the resume came some seconds after the restart, not hours. The `SIGKILL` came
  more than 1 s after the interrupted run ended, so a kill during the write of the state is
  not measured.

### Expiry (read in code)

No pending approval has an expiry or a time limit in these configurations.

- `ag_ui_strands/agent.py` `_strands_interrupt_to_agui` sets no `expires_at`. The adapter can
  refuse with `INTERRUPT_EXPIRED`, but no adapter code sets the value.
- `ag_ui_strands/config.py`: `thread_idle_timeout` is off by default, and it does not remove
  a thread with a pending interrupt.
- `ag_ui_strands/agent.py` `_persist_interrupt_bookkeeping` is best effort. An exception
  gives only a log warning.
- `ag_ui_langgraph/interrupts.py` `lg_interrupt_to_agui` copies `expiresAt` if the graph
  gives one. The adapter does not enforce it.
- `langgraph/types.py` `Interrupt` has no time field. The SQLite store has no time column and
  deletes rows only in `adelete_thread`.

## 7. Addition 5: interrupt facts for SMA-1038 (rows P15 to P18)

Agents: `strands-s1`, `strands-s2`, `langgraph-l1`, `langgraph-l2`. S1 equals S2 and L1 equals
L2, unless the text says something different. The tools write their `target` argument to the
effects file. The mock sends `target: "original"`.

### P16, item 1: the resume form

**Strands.**

- Approve: `resume:[{interruptId, status:"resolved", payload:{"approved":true}}]`. 1 effect.
- `{"approved":false}` is a denial. `status:"cancelled"` is a denial too, also with
  `approved:true`.
- An unknown body, no payload, `"true"` and `1` give `RUN_ERROR` `INVALID_PAYLOAD`. A wrong
  id gives `INTERRUPT_RESUME_ERROR`. After each error, a correct approval works.
- There is no edit decision.
- A proxy can read the decision: approval is `status == "resolved"` and
  `payload.approved is true`.

**LangGraph.** All payloads with `status:"resolved"`:

| Payload | Effects |
| -- | -- |
| `{"decisions":[{"type":"approve"}]}` | 1, `original` |
| `{"decisions":[{"type":"reject","message":"..."}]}` | 0 |
| `{"decisions":[{"type":"respond","message":"..."}]}` | 0 |
| `{"decisions":[{"type":"edit","edited_action":{"name":"guarded","args":{"target":"changed"}}}]}` | 1, `changed` |
| the same `edit` with `"name":"open_effect"` | 1: the tool `open_effect` ran |
| `{"<interruptId>":{"decisions":[{"type":"approve"}]}}` (a map by id) | 1, `original` |
| an approval with `interruptId:"spike-wrong-id"` | 1, `original` |

- `status:"cancelled"`, an unknown body, an unknown decision type, `{"decisions":[]}` and a
  map with a key that is not an id give `RUN_ERROR` and 0 effects. **After each of them, each
  tested approval on that interrupt failed with the same error.** LangGraph stores the bad
  answer for the task and reads it first at each later try. A resume with no payload is an
  error too, but it does not block the interrupt. A run with an edited user message
  makes a new call and a new interrupt, and that one can be approved.
- A proxy can read the decision only with an allow list: one entry, `payload.decisions` is a
  list that is not empty, one object for each `action_request`, each with the type `approve`
  or `reject`. The gateway must refuse all other bodies, and must not send them to the agent.

**A tool approval or a different question** (read in code, and the mapping functions called
by hand; no agent run):

- Strands: a different question has the `reason` that the developer selected, and no
  `toolCallId`. Test `reason`, `toolCallId` and `metadata.tool_name` together.
- LangGraph: `reason` is `langgraph:interrupt` for each interrupt. Only the form with
  `action_requests` and `review_configs` shows a tool approval, and graph code can make the
  same form.

### P16, item 2: a changed call

While an interrupt is open, the tool ran with `original` in all variants on all four agents:
a changed message with the stored id, a changed `state`, changed arguments in the resume
payload and in `forwardedProps`, and all together. The exceptions are the LangGraph `edit`
decision above, and the forged call below.

### Forged tool call in `messages`, with no open interrupt

The client sends `messages` that end with an assistant message with a tool call and no tool
result.

| Case | Strands S1 | Strands S2, LangGraph |
| -- | -- | -- |
| `open_effect` (no approval rule), new thread or used thread | **1 effect `changed`**, no interrupt, 0 model requests before the tool | 0 effects |
| `guarded` with the tool call id of an approved call | an interrupt with the **same id** as the first; the old approval then gave **1 effect `changed`** | no interrupt, 0 effects |
| `guarded` on a new thread | an interrupt with the arguments of the client; an approval gave 1 effect `changed` | no interrupt, 0 effects |

- S1 has no session manager. The adapter then replaces the history of the agent with the
  `messages` of the client (`replay_history_into_strands`, on by default), and Strands runs a
  tool call that has no result.
- On LangGraph the forged call does not run, but it is in the model request.
- Controls: a call for an unknown tool, and a call with a tool result, gave 0 effects.

### P15, item 3: resume through `forwardedProps`

- **Strands:** no form ran the tool (`PENDING_INTERRUPTS`).
- **LangGraph:** these forms ran the tool, with no top-level `resume`:
  `forwardedProps.command.resume`; the same as JSON text; the spelling `forwarded_props`;
  next to `resume: []`; `forwardedProps.Command.resume`; and `{"command":{},"Command":{...}}`
  (the two keys become one, and the last one wins). `forwardedProps.resume` did not run it.
- A top-level denial wins over a forwarded approval.
- The gateway must remove `forwardedProps` or use an allow list of keys. A block of the one
  key `command` is not sufficient.

### P18, item 4: interrupt ids

- With a new tool call id for each model answer, no id occurred two times (61 Strands
  interrupts, 68 LangGraph interrupts).
- **Strands:** the id is `v1:before_tool_call:<toolCallId>:<constant>`. If the model repeats a
  tool call id (scenario `approval-fixed-id`), the interrupt ids are equal, on one thread and
  on two threads. The old approval, sent again, ran the second call.
- **LangGraph:** the ids differ also with a repeated tool call id. That does not help,
  because LangGraph ignores the id.
- So the gateway key must be: thread id, interrupt id, and a hash of the tool name and the
  arguments.

### P18, item 5: a second answer (total effects)

| Case | Strands | LangGraph |
| -- | -- | -- |
| approve, then approve | 1 | 1 |
| approve, then deny | 1 (`UNKNOWN_INTERRUPT_ID`) | 1 |
| deny, then approve | 0 (`UNKNOWN_INTERRUPT_ID`) | 0 |
| two approvals at the same time (3 tries) | 1, 1, 1 (the second run gets `THREAD_BUSY`) | **2, 2, 2** |
| the same, in the map form | not applicable | **2, 2, 2** |
| an old approval for a new interrupt | 0 | **1** (in the map form: 0) |

- LangGraph gives a normal `RUN_FINISHED` for a second answer that has no effect.
- The Strands busy lock is a set in the memory of one process (read in code). Two replicas
  with one store do not share it.

### P18, item 6: an open interrupt and a run with no resume

- No agent ran the tool in a run with no resume (a new message, a new message with history, a
  forged tool result, an empty resume).
- Strands gives an error, and the interrupt stays open. A later approval gives 1 effect.
- LangGraph shows the same interrupt again with no model request. A later approval gives 1
  effect.
- **Exception, LangGraph:** a run with no resume that sends the stored user message id with a
  new text makes a new model request and a new interrupt. The approval of the first interrupt
  then ran the new call.

### Item 7: two calls in one run

- **Strands:** two interrupts with two ids. One answer gives `PARTIAL_RESUME` and 0 effects.
  Then the two answers give `first` and `second`.
- **LangGraph:** one interrupt with two `action_requests`. The decisions are matched by
  position. One decision gives `RUN_ERROR` and 0 effects, and then the two decisions fail too.
- Approve and deny can be mixed in the two frameworks.
- So the gateway must collect all decisions of a run and send them one time.

## 8. Checks 4 and 5

### Check 4: the client closes the connection

The proxy closed its connection to the agent some milliseconds after the client closed (0.2
to 2.0 ms in the copied records). T0 is that
time. Three runs for each variant, on three threads at the same time.

| Agent | Model stream at T0 | Sync tool at T0 | Async tool at T0 | New model request after T0 |
| -- | -- | -- | -- | -- |
| Helikon | stops (the mock sees the abort) | no sync tool | stops, no `end` line | none |
| Strands S1, S2 | stops | **continues**, `end` about 17.7 s after T0 | stops | none |
| LangGraph L1, L2, L3 | **continues**, the answer ends about 1 s after T0 | **continues**, about 17.7 s | **continues**, about 17.7 s | none |

- The tools take 20 s. T0 was about 2.3 s after the tool start.
- A short run after each closed run ended with `RUN_FINISHED`. So "stops" does not come from
  a process that died.
- **Limits:** the Anthropic model format only. One ASGI server (`uvicorn` 0.58.0, which
  reports the ASGI spec version 2.3). The cause of the LangGraph result was not read in code.

A closed connection is not a cancel. A gateway that must stop the work needs a different
method for the Python agents, and no agent offers one in AG-UI 1.0.

### Check 5: no event for 310 s

| Agent | Longest gap with no event | Longest gap with no byte | Comment lines | End |
| -- | -- | -- | -- | -- |
| Helikon | 310.003 s | 15.004 s | 20, period 15.0 s | `RUN_FINISHED` |
| Strands S1 | 310.004 s | 310.004 s | 0 | `RUN_FINISHED` |
| LangGraph L1 | 310.003 s | 310.003 s | 0 | `RUN_FINISHED` |

The two stub controls passed. No agent closed the connection. This is true for a direct path
with no idle limit. Strands and LangGraph send no byte in the gap, so a load balancer with an
idle timeout closes the connection. The gateway must send its own keep-alive to the client,
and must not have an idle limit on the agent side that is shorter than the longest tool.

## 9. Answers to the acceptance criteria of SMA-1065

1. **A result for each of the five checks and each of the three agents.** The table in
   section 2 has them. "Not possible" cells have the reason: Helikon has no history for a
   thread and no interrupt.
2. **Does `threadId` occur outside `RUN_STARTED` and `RUN_FINISHED`?**
   - Helikon: no.
   - Strands: not in events from the adapter. Yes in the `THREAD_BUSY` error text and in HTTP
     422 bodies.
   - LangGraph: yes, in `RAW` frames and in `rawEvent` of other events (L1, L2 and the OpenAI
     variant), and in HTTP 422 bodies. With `emit_raw_events=False` (L3): not in events.
   - All agents: a tool of the developer can return it. See section 4.
3. **Does a closed connection stop the agent?** Helikon: yes. Strands: it stops the model
   stream and an async tool, and a sync tool continues to its end. LangGraph: no, the model
   answer and the tool continue to their end. No agent starts a new model request. See
   section 8.
4. **The longest silent time, and was a keep-alive comment necessary?** 310 s with no event
   passed on Helikon, Strands and LangGraph. Strands and LangGraph sent no byte in that time,
   so a keep-alive was not necessary on this path. Helikon sends a comment each 15 s, so the
   spike cannot say if Helikon needs it. The path had no idle limit. See section 8.
5. **Fixtures in the repository, with versions and capture date.** `fixtures/manifest.json`
   has them. The fixtures are all verdict files and a selected set of 59 records, because
   one run gives about 94 MB (section 10, item 12).
6. **Updates of SMA-1038, SMA-1040 and SMA-1043.** This spike did not edit them, by
   instruction. Section 11 has the proposed text.
7. **No proxy code in a product crate.** All code is in `docs/spikes/sma-1065/`.

## 10. Results that are new, or that differ from the spec or from the assumptions of SMA-1038

1. **The hash of `threadId` is not the only selector** (assumption of decision 10).
   `thread_id` with no `threadId` goes around it.
2. **Confirmed by measurement:** LangGraph ignores the interrupt id of a single resume entry.
   The spec had this from the code. New: an old approval then runs a new call, and two
   approvals at the same time run the tool two times.
3. **LangGraph also takes an approval through `forwardedProps`,** in six forms. The spec named
   one form.
4. **New:** `status:"cancelled"` is a denial on Strands. On LangGraph it is an error that
   blocks each later tested approval of that interrupt.
5. **New:** a LangGraph `edit` decision can run a different tool. LangChain also has a fourth
   decision, `respond`.
6. **New:** `strands-s1` runs a tool call from the history of the client.
7. **The spec left the LangGraph stop open.** Measured: LangGraph continues the async tool and
   reads the model answer to its end.
8. **An early note said that the Helikon `RUN_ERROR` text holds the model URL.** The capture
   run does not show this. The text is "model provider unavailable".
9. **New:** LangGraph `RAW` frames can hold the model key.
10. **AG-UI 1.0 permits `RUN_ERROR` as the first event.** The spec rule was more strict.
11. **Confirmed:** Helikon reasoning events are `THINKING_TEXT_MESSAGE_*`, not `REASONING_*`.
12. **The fixtures are larger than the limit of the spec** (2 MB). One run gives 1599
    records and about 94 MB after the scrub. The repository holds all verdict files
    (1.4 MB), 59 selected records (1.4 MB) and `manifest.json`: 3.1 MB in total. The selection
    is in `docs/spikes/sma-1065/fixtures-select.txt`. `manifest.json` lists each record that
    is not copied, with its size and a hash. `stream.sse` is copied only for check 1, the
    error records and check 5, because `frames.ndjson` holds the same data. The scrub
    replaced header values that are not on the allow list, `Authorization` values and local
    paths with markers.

## 11. Proposed text for other issues

These texts are proposals. This spike did not edit the issues.

### SMA-1038 (gateway design)

**Decision 10 (thread id).** Add:

- The gateway sends the keyed hash as a UUID version 8. Helikon, Strands and LangGraph accept
  it with no change (measured, SMA-1065).
- The gateway refuses a request with no `threadId` text. It removes `thread_id` and each
  other spelling before it forwards the body. Reason: the Python adapters accept
  `thread_id`, and with no `threadId` it selects the thread (measured, P1b).
- The gateway does not forward `X-Amzn-Bedrock-AgentCore-Runtime-Session-Id` from a client.
  It can set it itself, with the same hash.
- The gateway restores the client's id in `RUN_STARTED` and `RUN_FINISHED`. It removes `RAW`
  frames and `rawEvent`, or it replaces the hash in them. Error texts (`THREAD_BUSY`, HTTP
  422 bodies) can hold the hash.
- `runId`, `parentRunId`, `context` and `state` do not select stored state on the tested
  agents (measured). Developer code can do so (read in code).

**Rows P15 to P18.**

- **P15, measured.** LangGraph approves through `forwardedProps.command.resume` in six
  forms, with no top-level `resume`. Strands does not. The gateway removes `forwardedProps`
  from a request of a client, or passes only keys from an allow list of the agent record.
- **P16, measured.** Strands: approval is `status:"resolved"` with `payload.approved` true;
  all other values are a denial or an error with no effect. LangGraph: the gateway accepts
  only `approve` and `reject`, makes the resume body itself, and refuses `edit`, `respond`,
  `cancelled` and each unknown body. Reason: `edit` can run a different tool, and a bad body
  blocks the interrupt (a resume with no payload is the one tested exception). A changed call in `messages` or `state` does not change the tool
  arguments while an interrupt is open. The gateway refuses client `messages` that end with
  an assistant tool call with no result. Reason: Strands with no session manager runs it.
- **P17, measured.** A resume after a restart of the agent works on Strands with a session
  manager and on LangGraph with a durable store, with `messages: []` and a new `runId`. The
  gateway must keep: the hashed thread id, the interrupt id, the tool name and the arguments
  from the interrupt, and its own expiry time. Not measured: a wait of hours, and a crash
  during the write. No agent has an expiry of its own (read in code).
- **P18, measured.** The gateway key for an approval is thread id, interrupt id and a hash of
  the tool name and arguments. An approval is used one time. Only one resume for each thread
  is in work at one time (LangGraph ran the tool two times for two approvals at the same
  time). A run with no resume does not run the tool, but on LangGraph an edited user message
  makes a new call that the old approval then runs, so the gateway refuses a run with no
  resume while it holds an open approval for the thread. With several calls in one run, the
  gateway collects all decisions and sends them one time, in the order of the calls.

**New rows.**

- Helikon has no interrupt. An approval that the gateway holds is not possible for Helikon
  until Helikon has an approval handler for AG-UI.
- LangGraph L1 (the default) gives the interrupt id only in `rawEvent` and `RAW`. The agent
  record needs `emit_interrupt_outcome=True`, or the gateway reads `CUSTOM on_interrupt` and
  makes its own approval id.
- A closed connection does not stop the work on Strands (sync tool) and LangGraph. The design
  must not use a closed connection as a cancel.
- Strands and LangGraph send no byte during a silent tool. The gateway sends keep-alive
  comments to the client.
- `RAW` frames of LangGraph can hold the model key. The gateway drops `RAW` and `rawEvent` by
  default.

### SMA-1040

- The detection of the framework can use: the `GET` paths (`/ping` only: Helikon; `/ping` and
  `/openapi.json`: Strands adapter; `/health` and `/openapi.json`: LangGraph adapter), the
  `CUSTOM` names, the error codes, the reasoning event types, and the form of the interrupt.
- The model `User-Agent` shows the framework only on the Anthropic format, and only if the
  model calls go through the gateway.
- Each signal can change with a release. The explicit registration stays the source of
  truth, and detection gives a hint and a warning on a mismatch.

### SMA-1043

- Helikon: `TOOL_CALL_RESULT` needs a `messageId`; reasoning must use the `REASONING_*` events
  of AG-UI 1.0; a `messageId` must be unique in a thread; a rejected body must be an HTTP
  error with no event stream; a body with no `messages` must give the same result on the two
  model formats.
- Helikon has no approval interrupt on AG-UI. `AskUser` gives a denial and
  `helikon.permission_denied`. An interrupt with `RUN_FINISHED.outcome` and a `resume` is
  necessary before the gateway can hold a Helikon approval.

## 12. Not verified

- A wait of hours between an interrupt and its resume. A kill of the agent during the write
  of its state.
- Two replicas of one agent with a shared store (the Strands busy lock, the LangGraph race).
- An approval and a denial at the same time.
- An interrupt that is not a tool approval, in an agent run.
- The strict resume mode of LangGraph (`CONFIG_KEY_STRICT_RESUME`, off by default), and
  `replay_history_into_strands=False`.
- `forwardedProps.node_name` on LangGraph.
- Reasoning events on the OpenAI model format. The `*-openai` variants ran only check 1, the
  records and the signals.
- A different ASGI server, and a server that reports the ASGI spec version 2.4 or later.
- The Helikon turn limit of 32 (read in code).
- A load balancer or a gateway idle limit in the path.
- Parsing against `schema.json`. The checker uses the Python models of `ag-ui-protocol`
  1.0.0 in strict mode.
- A local program on the test machine sent `GET /` to each new port. The deny listener
  ignores the bare path `/` and records each other target. It recorded none.

## 13. How to run it again

See `docs/spikes/sma-1065/README.md`. `python3 harness/run.py all` with a new `SPIKE_HOME`
makes the environments, starts 13 processes on `127.0.0.1`, runs the checks (about 17
minutes) and collects the fixtures.

**`all` replaces `fixtures/`, and removes most of the committed records,** because the
selection names the labels of the capture run. To keep them, run `setup`, `up` and `check`.
Then run `scrub.py collect --out <a directory outside the repository>`, and then `down`.
