# SMA-1044: an audit record for each call to an external agent

- **Date:** 2027-01-01
- **Issue:** SMA-1044 (part of SMA-1037)
- **Decided by:** ADR-0034, and `2026-12-28-sma-1038-external-agents-design.md` ("part 1"), sections
  11.3 and 17. Part 2 is `2026-12-28-sma-1038-entry-paths-inbox-subagents-approvals-design.md`.
- **Pattern:** the decision log of the gateway (SMA-755, SMA-821), and the usage record (SMA-988)
- **State of the code:** read at `94e01e4de`. PR 841 (usage records) was open at that time.

Marks: **[ADR]** is decided in ADR-0034, part 1 or the issue. **[Read]** is a fact read in the
source; nobody ran the code for this document. **[Call]** is a decision of this document, open for
correction. **[Owner]** is a decision of the owner of 2027-01-01. Section 15 records each one.

Short names: `GW` is `rs/crates/services/paigasus-gateway`. `CORE` is
`rs/crates/libs/paigasus-gateway-core/src`.

## 1. Problem and intent

The owner asked for an audit of the calls to external agents. The gateway has no durable record of
such a call. A run that started leaves the log line `agent run ended`. A refused call leaves the log
line `agent call refused`, or no line **[Read]** (section 4.2). A log line is not a record that a
tenant or an auditor can read by organization.

The intent: a person can answer "who called which agent, when, and how did the call end" from one
stream, for each organization, with no content of the call in the answer.

## 2. Goals, non-goals, anti-goals

**Goals**

- G1. One record for each call of `POST /agents/{label}/ag-ui` that passed the authentication,
  allowed or refused.
- G2. The record holds the fields of part 1, section 11.3, and nothing that is content.
- G3. The record goes to the stream `GATEWAY_AGENT_CALLS`, on the subject
  `gateway.agent_call.<org>`, through Redis first and JetStream after it **[ADR]**.
- G4. A failure of the record path never changes the answer of a call and never slows it.
- G5. Each lost record that the gateway can see is counted in a metric.
- G8. A caller cannot write into the records of an org that it has no relation to.
- G6. The record type has room for A2A and for the entry paths `agent_call` and `inbox`.
- G7. The runbook gives the schema, the limits and one example query.

**Non-goals:** a console view, an export route or an export command for these records, a reader
identity on NATS, spend or token counts, a record for the health probe and the detection probe, a
record for `GET /agents/{label}`, the A2A route, the resume of an interrupt, the approval row, an end of open streams at a shutdown.

**Anti-goals**

- A record that holds message text, a tool argument, a credential, the URL of an agent or the
  detected framework.
- A call that fails or waits because Redis or NATS is not available.
- A failure of the new record path that stops or slows the decision log.
- A statement in a document that the record is a guarantee.
- A record that is present and wrong, for example a record that says "the client closed" when the
  gateway failed.

## 3. Constraints

- The gateway is a hexagonal service crate. The record path needs a port in the domain, a recorder
  in the application layer and an adapter.
- The decision log is always fail-open **[Read]**. It has no setting for a closed failure. The
  issue says "the gateway follows the existing setting for this failure" (acceptance criterion 5).
  No such setting exists. So the rule is fixed: the call goes on.
- `[decision_log] enabled = true` needs `[tool_policy] enabled = true` **[Read]** (`GW/src/config.rs`,
  `DecisionLogConfig::validate`). A call record does not depend on the tool policy.
- The relay of the decision log decodes `ToolDecisionEvent`, and the stream and the subject are
  constants **[Read]** (`GW/src/adapters/decision_log/relay.rs:340-384`, `jetstream.rs:28-40`).
  The byte queue, the writer logic, the connect loop and the supervisor do not depend on the record
  type **[Read]**.
- `GATEWAY_DECISIONS` takes 90 % of the disk of the NATS account `PAIGASUS_GATEWAY`, and the account
  permits 2 streams **[Read]** (`ops/nats/subjects.env:119-132`, `ops/nats/provision-decisions.sh:54`).
- This repository is public. The Helm chart does not deploy the gateway **[Read]**
  (`charts/paigasus/templates/_helpers.tpl:101`). Each deployment makes its streams with its own
  tools.

## 4. The state of the code

### 4.1 Facts that differ from the issue and from part 1

1. **The gateway refuses each `resume` key [Read]** (`CORE/agui/input.rs:199`). SMA-1043 built the
   limits, the keep-alive comment and the final error event. It did not build the resume. The
   runbook says that the resume stays refused until SMA-1083. So no accepted call has a resume now.
2. **No approval row exists [Read].** The table `agent_interrupt_approval` is part of SMA-1083.
3. **No log line exists at the start of a call [Read].**
4. **No byte counter exists for the answer, and no time to the first byte [Read].**
5. **The gateway does not read the `runId` of the client [Read].** `RunInput::run_id()` exists
   (`CORE/agui/input.rs:157`) and has no caller. A test forbids the client `runId` and the client
   `threadId` in each log line (`GW/tests/agent_ag_ui.rs:475`).
6. **The limit of the dropped key names differs [Read].** Part 1 says 16 names of 64 bytes. The code
   keeps 128 bytes for each name (`CORE/report.rs:16-27`) and 1024 bytes in total
   (`CORE/agui/input.rs:26`). The names are ASCII after `sanitize_name` **[Read]**.
7. **The order of the checks differs from part 1, section 8.2 [Read].** The code asks IAM before it
   checks the entry path, and reports the first reason that failed (`GW/src/application/agent_run.rs:205-218`).
   The client sees no difference.
8. **A person selects the org with the header `paigasus-org`, and the gateway accepts each UUID
   there [Read]** (`GW/src/adapters/http/auth.rs:393-396`). It sets `org_known = false` and asks IAM
   later (`agent_run.rs:197-204`). So the org of a call is a claim of the caller until IAM confirms it.
9. **The publisher identity has no create grant on the generation bucket, by decision D20 [Read]**
   (`ops/nats/subjects.env:145-149`, `ops/nats/permissions.md:360-365`). It was measured that a
   publisher with a create grant can make an absent stream as a mirror of `GATEWAY_DECISIONS`.
10. **The end of a run has no enum [Read].** `OUTCOMES` is a list of 17 strings
   (`agent_run.rs:50`). The refusal reasons are free strings.

### 4.2 The exits of a call

The handler is `run_ag_ui` (`GW/src/adapters/http/agents.rs:74`). The service is `AgentProxy`
(`GW/src/application/agent_run.rs`). `RunRecord` (`agent_run.rs:316-385`) writes the line
`agent run ended` and two metrics in its `Drop`. It exists only from the point where the gateway is
ready to call the agent.

| Group | Exits | A line today |
|---|---|---|
| A. Authentication layer | 401, 400 `org-required`, 400 `invalid-org-header`, 503, 429, 500 | no |
| B. Admission | no org in the scope, the request rate, the address list not ready, the registry not available, IAM not available, and the five reasons `org`, `no_route`, `protocol`, `entry_path`, `right` | only for the five reasons |
| C. Body | the body is too large, the read fails, one of 16 input rules fails | no |
| D. Before the agent | the credential does not open, the limit of open streams, a principal PRN that does not parse | for the first two |
| E. The agent, before the stream | `address`, `connect`, `timeout`, `credential`, `redirect`, `status`, `not_sse` | yes |
| F. The stream | `completed`, `agent_error`, `stream_limit`, `idle_limit`, `event_refused`, `broken`, `route_changed`, `registry_unavailable`, `client_closed` | yes |
| G. The client closes the connection before group E | no answer | no |

The gateway has no path that ends open streams at a shutdown **[Read]**. The HTTP server waits for
them. A kill of the process gives no line.

## 5. Approaches

### 5.1 The transport

**A. A lane of its own, on the parts of the decision log (selected) [Call].** The writer and the
relay get a lane description: the Redis key, the stream, the subject prefix, the function that reads
the org and the message id from the bytes, and the metric names. The gateway runs a second writer
task and a second relay task for the call records, with a Redis key of their own.

- For: a failure of one lane does not stop the other. This is the case of a deployment that has the
  new gateway and does not have the new stream yet: the relay of the call records waits, and the
  decision log goes on.
- For: the backlog limit and the drop counts are separate for each record type.
- Against: two more tasks, a second set of metrics, and a change in tested code of the decision log.

**B. One Redis stream for the two record types.** An entry has a type field. One relay selects the
stream by the type.

- For: fewer tasks and no second set of metrics.
- Against: the relay keeps an entry and waits when JetStream refuses it for a time. An absent
  `GATEWAY_AGENT_CALLS` stream then holds the decision records too, until the backlog limit drops
  them. This is the anti-goal of section 2.
- Against: an older gateway reads an entry of the new type, finds no field `e`, and deletes it as
  `publish_rejected` **[Read]**. A rollback loses records with no useful count.

**C. A direct publish to JetStream, with no Redis.** Rejected. ADR-0034 selects the path of the
decision log. A NATS outage would lose each record or hold the call.

**D. A row in the usage database of the gateway.** Rejected. SMA-988 decided that an agent call
gets no usage row, and ADR-0034 selects a stream.

### 5.2 The point where the gateway makes the record

**A. One draft object from the start of the handler (selected) [Call].** The handler makes a draft
as its first step. Each later step adds the values that it knows. The `Drop` of the draft sends
exactly one record. This is the design of `UsageDraft` (`GW/src/application/request_meter.rs`) and
of `RunRecord`. It covers groups B to G of section 4.2 with one mechanism, and a new exit cannot
forget the record. Section 7.2 has the rules that keep the record correct, and not only present.

**B. A call to the recorder at each exit.** Rejected. Section 4.2 has more than 40 exits. One
forgotten exit is a call with no record, and no test would find a new exit.

**C. A layer around the route that reads the response.** Rejected. A layer does not see the agent
id, the end of the stream or the bound thread id.

## 6. The record

### 6.1 Which calls give a record

- Each request to `POST /agents/{label}/ag-ui` that passed the authentication layer gives exactly
  one record. This includes groups B to G of section 4.2.
- A request that the authentication layer refuses (group A) gives no record **[ADR]**. The gateway
  does not know the caller then.
- `GET /agents/{label}` gives no record **[Call]**. The gateway answers it from its own data and
  does not call the agent. Its refusal line stays as it is.
- A probe gives no record **[ADR]**.
- With `[agents] enabled = false` the route does not exist, and no record exists.

"Exactly one record" is a statement about the gateway process: one call gives one `call_id`. The
path after the process is at-least-once (section 12, point 8).

### 6.2 Fields

The message is `AgentCallEvent` in `contracts/proto/paigasus/gateway/v1/agent_call.proto`, package
`paigasus.gateway.v1`. "Optional" means that the field is absent when the gateway does not know the
value.

| Field | Type | Content |
|---|---|---|
| `call_id` | string | A UUIDv7 that the gateway makes. It is the identity of the record and the `Nats-Msg-Id`. |
| `audit` | `AuditMetadata` | As in `ToolDecisionEvent`. `created_at` is the time when the call ended. |
| `started_at` | timestamp | The time when the handler started. This is after the authentication. |
| `org_id` | string | The org UUID, only when the org is confirmed (6.5). Else empty. |
| `claimed_org_id` | string | The org that the caller named, when it is not confirmed. Else empty. |
| `principal_prn` | string | |
| `credential_type` | enum | `API_KEY`, `OIDC_BEARER`, `OIDC_DPOP` (`CallerCredential` in the code). |
| `api_key_id` | string | Empty for an OIDC caller. |
| `scope_prn` | string | |
| `agent_id` | optional string | Absent when the call ended before the route lookup found a route. |
| `label` | string | The label of the registry. When the gateway has no route, for each reason: the text of the caller, only if it matches `[A-Za-z0-9_-]{1,64}`. Else empty **[Owner]** (O10). This includes the exits before the lookup, for example `RATE_LIMIT`. So the handler reads the label before the rate check. |
| `protocol` | enum | `AG_UI`. `A2A` is defined, because the route type of the gateway has it. |
| `route_generation` | optional int64 | |
| `entry_path` | enum | `INTERACTIVE`. `AGENT_CALL` and `INBOX` are defined and not used. |
| `agent_run_id` | optional string | The run id of the gateway (part 1, 8.2). Absent when the call ended before the gateway made it. |
| `operation` | string | `run` for AG-UI. For A2A later: the method. |
| `resume` | bool | True when the body has a `resume` key, with each value, also `null`. The parser refuses such a body today (4.1, point 1), so the record then has the reason `INPUT_REFUSED`. The record shows that a caller tried to answer an interrupt **[Call]**. Part 1 says "a value that is not empty". The parser tests only the key. A limit: a body with a `resume` key and a second fault (bad JSON, or a duplicate key) can have `resume` = false, because the parser checks the keys first. |
| `approval_id` | optional string | Always absent until SMA-1083. The field number is fixed now **[ADR]**. |
| `dropped_fields` | repeated string | The names of the top-level keys that the gateway dropped. At most 16 names, each cut to 64 bytes **[ADR]**. |
| `dropped_fields_omitted` | uint32 | The number of names that are not in the list: `DroppedFields::omitted()` plus the names that the cut to 16 removes. |
| `status` | uint32 | The HTTP status of the answer. 0 when the client closed the connection before an answer. |
| `reason` | enum | Why a call got no stream. `UNSPECIFIED` when the stream started. Section 6.3. |
| `stream` | bool | True when the answer stream started. For AG-UI this is the same as status 200. |
| `stream_end` | enum | How the stream ended. `UNSPECIFIED` when no stream started. Section 6.3. |
| `first_byte_ms` | optional uint64 | From `started_at` to the answer headers of the agent. Present only when the stream started. It includes the time of the IAM question, the body read and the credential. |
| `duration_ms` | uint64 | From `started_at` to the end of the call (6.4). |
| `request_bytes` | optional uint64 | The bytes of the body that the gateway read. Absent when it read no body, and for `BODY_TOO_LARGE`, because the size is not known then **[Read]** (`agents.rs:79-84`). |
| `response_bytes` | uint64 | The bytes that the gateway put into the answer stream, with its own keep-alive comments and its final frames. 0 for an error answer **[Call]**. |
| `events`, `dropped_events` | uint64 | The event counts that `RunRecord` has today. |
| `client_run_id` | string | The `runId` of the run input, with each control character removed. Empty when the body did not pass the input rules. |
| `bound_thread_id` | string | The value that the agent sees. Empty when the call ended before the binding. |
| `request_id`, `correlation_id` | string | |
| `instance_id`, `sequence` | string, uint64 | `instance_id` is a UUIDv7 that the call recorder makes at its start. It is not the value of the decision log. `sequence` counts from 1 for each `instance_id` and each confirmed org. Each record with no confirmed org uses one more counter. A hole in the numbers of one instance shows a lost record. No hole does not show that nothing is lost: the recorder gives the number when the call ends, so a call that is open at a process end has no number, and lost records at the end of an instance leave no hole. |

Rules:

- The record holds no message text, no tool argument, no state, no credential, no URL of the agent,
  no address of the agent, no framework, no error text of the agent and no text of an input rule.
- The record does not hold the `threadId` of the client **[ADR]**.
- `client_run_id` is text of the caller. The input rules limit its length to 256 bytes **[Read]**
  (`CORE/agui/input.rs:24`), and the record removes each control character. "Control character"
  means: each character for which `char::is_control` is true, and U+2028, U+2029, U+200E, U+200F,
  U+202A to U+202E and U+2066 to U+2069. The last groups can change how a person sees a line. It has no pattern: it
  can hold a quote, a backslash, a space and `=`.
- The digests of the A2A task id and the A2A context id get no field now. Two field numbers are
  reserved for them. SMA-1056 and SMA-1070 add them, and a new proto field is compatible.
- The draft takes the caller context and the credential type. It never takes `AgentCaller`, which
  holds the raw credential **[Read]** (`auth.rs:397-405`).
- `request_id` and `correlation_id` are UUIDs that the gateway types, and `bound_thread_id` is a
  keyed hash **[Read]**. They hold no text of the caller.
- `dropped_fields` holds key names of the caller. Part 1 accepts this.
- Each text field has a limit, so the encoded record has a maximum size. A unit test builds a
  record with each field at its limit and proves that it is smaller than 8 KiB. The gateway has no
  size check at run time and no drop reason for it.
- The mapping from the domain type to the proto enum has no default arm. A new value must not
  compile until the mapping knows it. An earlier record type lost data through a default arm. Each
  enum has a list `ALL` of its values for the tests.

### 6.3 `reason` and `stream_end`

The code gets one enum for each of the two, in place of the strings of today **[Call]**. The strings
of the log lines and of the metric `gateway_agent_runs_total` do not change.

`reason` (the call got no stream):

| Value | Case | HTTP |
|---|---|---|
| `NO_ORG` | The scope names no org. | 404 |
| `RATE_LIMIT` | The request rate of `[limits]`. | 429 |
| `STREAM_CAP` | Too many open streams of the org or of the principal. | 429 |
| `REGISTRY_UNAVAILABLE` | The routes cannot load, or the address list is not ready. | 503 |
| `IAM_UNAVAILABLE` | IAM is not available for the question. | 503 |
| `IAM_RATE_LIMIT` | IAM refuses the question for its rate. | 429 |
| `CALLER_REFUSED` | IAM refuses the credential of the caller at the question. | 401 |
| `ORG_REFUSED` | IAM refuses a caller with no known relation to the org. | 404 |
| `NO_ROUTE` | The label is unknown, disabled or archived. | 404 |
| `PROTOCOL` | The agent does not use AG-UI. | 404 |
| `ENTRY_PATH` | The agent has no path `interactive`. | 404 |
| `NO_RIGHT` | The caller has no `InvokeAgent` on the agent. | 404 |
| `BODY_TOO_LARGE` | | 400 |
| `INPUT_REFUSED` | The body cannot be read, or an input rule fails. This includes a `resume` key. | 400 |
| `CREDENTIAL_UNAVAILABLE` | The sealed credential does not open. | 502 |
| `ADDRESS_REFUSED` | The egress guard refuses the address. | 502 |
| `CONNECT`, `TIMEOUT`, `REDIRECT`, `UPSTREAM_STATUS`, `NOT_SSE` | The agent, before the stream. | 502 |
| `CREDENTIAL_REFUSED` | The agent answers 401 or 403. | 502 |
| `CLIENT_CLOSED` | The client closed the connection before an answer. | 0 |
| `INTERNAL` | Each other 500, and a panic of the handler. | 500, or 0 for a panic |
| `UNCLASSIFIED` | The handler returned an error answer and set no reason. This is a defect of the gateway. The gateway writes an error log line. | the status of the answer |

The four refusals of acceptance criterion 2 are `NO_RIGHT`, `NO_ROUTE`, `ADDRESS_REFUSED` and
`RATE_LIMIT`.

`stream_end` (the stream started): `COMPLETED`, `AGENT_ERROR`, `STREAM_LIMIT`, `IDLE_LIMIT`,
`EVENT_REFUSED`, `BROKEN`, `ROUTE_CHANGED`, `REGISTRY_UNAVAILABLE`, `CLIENT_CLOSED`.

Known limits of these values:

- A run that ends with an interrupt has `COMPLETED`. The gateway does not record that an interrupt
  occurred **[Read]**. This record does not change that.
- A panic of the relay task has `client_closed` today **[Read]** (`agent_run.rs:458-461`). The
  record has `BROKEN` for this case **[Call]**, because the client did not close the stream. The
  log line and the metric keep `client_closed`. The runbook states the difference. The error frame
  that the gateway sends after the panic is not in `response_bytes`.
- An archived agent and an unknown label are the same value. The gateway cannot see the difference.

### 6.4 When the gateway writes the record

The gateway writes the record when the call ends, one time **[ADR]**.

- For a stream, the call ends when the relay task ends. This can be before the client has read the
  last frames **[Read]**. So `response_bytes` is the number of bytes that the gateway gave to the
  answer stream. It is not proof that the client got them.
- The relay drops `RunRecord` before it sends the last frames today **[Read]**
  (`agent_run.rs:499-501`). The relay must count the bytes of these frames before that drop.
- `duration_ms` starts in the handler. The time of the authentication is not in it. After the final
  event of the agent, the relay can wait as long as 5 s for the agent to close (`AFTER_END`,
  `agent_run.rs:93`). This time is in `duration_ms`.
- **An end of the process loses the record of each call that is open then.** This is not only a
  kill. The HTTP server waits for open streams with no time limit **[Read]**
  (`GW/src/main.rs:360-367`), and a stream can be open for 3600 s. An orchestrator stops the
  process after its grace time. So each deploy with open streams loses their records, and no metric
  counts them **[Owner]** (O11).

### 6.5 The org of a record

The org of a call is confirmed when one of these is true **[Call]**:

- the caller uses an API key (the org comes from the scope of the key);
- `org_known` is true for a person;
- IAM answered "yes" to the org question or to the `InvokeAgent` question for this org.

A record with a confirmed org has `org_id`, goes to `gateway.agent_call.<org>`, and uses the
sequence counter of that org.

Each other record has an empty `org_id`, holds the named org in `claimed_org_id`, goes to
`gateway.agent_call._none`, and uses the one counter for "no org". Examples: `ORG_REFUSED`, and a
`RATE_LIMIT` or a `REGISTRY_UNAVAILABLE` that comes before the IAM question for a person whose org
is not known.

Reasons:

- A person with no relation to an org must not be able to put records, with a principal PRN, into
  the subject of that org.
- The recorder keeps one counter for each org and never removes one **[Read]**
  (`GW/src/application/decision_log.rs:29`). Org ids that a caller selects would grow the memory.
- A later reader for a tenant reads `gateway.agent_call.<org>` and does not see these attempts. An
  operator sees them on `_none`.

## 7. The design in the gateway

### 7.1 Parts

| Layer | Part | Content |
|---|---|---|
| Domain | `AgentCallRecord`, `CallReason`, `StreamEnd`, the port `AgentCallLog` | `record(&self, AgentCallRecord)`. It does not block and does not fail, as `DecisionLog` and `UsageSink`. |
| Application | `AgentCallRecorder` | Holds the port, the clock, the entropy and the counters for `sequence`. Makes `call_id`. |
| Application | `AgentCallDraft` | Holds the values of one call. Its `Drop` builds the record and gives it to the recorder. A panic of the port does not leave the `Drop`. |
| Adapter | `adapters/agent_call_log/` | The proto mapping, and the log on the Redis lane. |
| Adapter | `TracingAgentCallLog` | The port when the record path is off. It writes the log line `agent call record` (7.3). |
| Test support | `MemoryAgentCallLog` | Keeps the records for a test, as `MemorySink`. |

`AgentProxy` gets the recorder through its constructor. `main.rs` builds the decision log and the
usage capture before the agent proxy **[Read]**, so the recorder can be built at the same place.

### 7.2 The flow of one call

1. The handler makes the draft first, with the caller context, the scope, the request id, the
   correlation id and the start time.
2. Admission sets the label, then the agent id, the protocol and `route_generation` when the lookup
   found a route. A refusal sets `reason`. `AgentProxy::admit` returns only `AgentNotFound` today
   **[Read]**. It must give the reason to the draft and must not give it to the client.
3. The body step sets `request_bytes`, then `client_run_id` and `dropped_fields`.
4. The run step sets `bound_thread_id` and `agent_run_id`. The draft moves into `RunRecord`.
5. The answer headers of the agent set `first_byte_ms`.
6. The relay counts the bytes of each frame that it gives to the answer stream.
7. The end of the relay sets `stream_end`. `RunRecord` drops, and the draft with it.

The request id exists only in the request task **[Read]**. The draft copies the two ids in step 1.

**The end of a draft that nobody completed [Call].** A record must not say "the client closed" when
the gateway failed. So:

The draft moves in step 4, and `RunRecord` can drop before the handler returns: inside the run
step for each failure before the stream **[Read]** (`agent_run.rs:285-295`), and in the relay task
for a stream (`agent_run.rs:298-309`). So the rules have two parts.

While the handler holds the draft (groups B, C and D of 4.2):

- One wrapper around the handler takes the final answer. It sets `status` from the answer and marks
  the draft as "the handler returned".
- If the handler returned an error answer and no step set a reason, the record has `UNCLASSIFIED`,
  and the gateway writes an error log line. A test fails on this line in each route test.
- If the draft drops during a panic (`std::thread::panicking()`), the record has `INTERNAL`. The
  gateway has no layer that catches a panic **[Read]**.
- A draft that drops with no mark, no panic and no reason has `CLIENT_CLOSED` with status 0. This
  is the case of a request future that the server dropped.

After the draft moved into `RunRecord` (groups E, F and G):

- The run step sets `status` and `reason` before `RunRecord` drops. The wrapper has no part in it.
- Before the spawn of the relay task, the run step sets status 200 and "the stream started".
- `CLIENT_CLOSED` at the drop applies only when no step set a reason and no stream started. This is
  a client that closed while the gateway waited for the agent.
- After the stream started, the record has a `stream_end` value and never a `reason`. A panic of
  the relay task gives `stream_end = BROKEN`, not `INTERNAL`.

### 7.3 Log lines

- **New: `agent call started` [ADR].** The gateway writes it immediately before it calls the agent.
  It has exactly these fields: `agent_run_id`, `call_id`, `request_id`, `correlation_id`, `org`,
  `principal`, `agent` (the label of the registry), `agent_id`. It has no text of the caller: no
  client `runId` and no thread id. It is written before the call, so it stays when the process ends
  during the call. A call that the gateway refuses before this point has no such line.
- The lines `agent run ended` and `agent call refused` keep their names, their fields and their
  exits. The runbook names them. They get the new field `call_id`. No exit gets a new line of these
  two types. The line `agent call refused` still leaves out a label that the registry does not know
  **[Read]** (`agent_run.rs:215`).
- **New: `agent call record`, only with the record path off [Owner]** (O7). `TracingAgentCallLog`
  writes one line for each record, with each field of 6.2. This includes `client_run_id` and a
  `label` that the registry did not confirm.
- With the record path on, the gateway does not write the line `agent call record`.

Results of O7:

- The log test of 4.1, point 5 changes. It permits the client `runId` in the line
  `agent call record` and forbids it in each other line. It still forbids the client `threadId`,
  the message content and the dropped values in each line.
- The two values of the caller must not break the log format. An unconfirmed `label` matches
  `[A-Za-z0-9_-]{1,64}` or is empty. `client_run_id` has at most 256 bytes and no control
  character, so it has no line break. The gateway has one log format in production: JSON **[Read]**
  (`rs/crates/libs/paigasus-logging/src/lib.rs:33-45`, `GW/src/main.rs:142`). A test writes the
  line with a `runId` that holds a quote, a backslash, a space and `=`. The test uses
  `capture_json` (`paigasus_logging::test_support`), not the text helper `capture_logs`, which is not
  the production format. Its harness uses `TracingAgentCallLog`, and it asserts first that the line
  exists. Then it parses the line with `serde_json` and compares `fields.client_run_id` with the
  exact value. The names of the dropped keys hold only `[A-Za-z0-9_.:-]` **[Read]**
  (`CORE/report.rs:20-27`), and the ids are typed, so no other field can break the line.
- The line has the level `info`. A list is one JSON array in a string, an absent optional field is
  left out, an enum is its lower-case name, and a time is RFC 3339 **[Call]**.
- **Not verified:** if one `tracing` event can hold each field of 6.2. An older `tracing` had a
  limit of 32 fields for each event. The builder runs a compile test first. If the limit exists,
  the line has the ids as fields and the other values as one JSON object in one field.
- **The volume.** With the default (off), each call gives this line, also each refused request and
  each request over the rate limit. Such a request writes no agent line today **[Read]**
  (`agents.rs:125-131`). One caller over the limit can write as many lines as it sends requests
  (section 12, point 12).
- With the record path off, the log holds text that a caller selects, for each reader of the log.
  The runbook says this.

## 8. The transport

### 8.1 The lane

The Redis writer and the relay of the decision log become usable for two lanes. A lane has:

| Value | Decision log | Call records |
|---|---|---|
| Redis key | `<key_prefix>:decisions` | `<key_prefix>:agent_calls` |
| Stream | `GATEWAY_DECISIONS` | `GATEWAY_AGENT_CALLS` |
| Subject | `gateway.decision.<org>` | `gateway.agent_call.<org>`, and `gateway.agent_call._none` for no org |
| Message id | `decision_id` | `call_id` |
| Metric names | `gateway_decision_log_*` | `gateway_agent_call_log_*` |
| Redis breaker role | `decision_log` | `agent_call_log` |
| Settings block | `[decision_log]` | `[agents.call_log]` (8.2) |
| NATS user | `gateway-decision-publisher` | `gateway-agent-call-publisher` (8.3) |
| Inbox prefix | `_INBOX_GW_DEC` | `_INBOX_GW_CALL` |
| Account info (`$JS.API.INFO`, `query_account`) | read, for `max_bytes` | not read |
| Setting names in errors | `decision_log.*` | `agents.call_log.*` |
| Maximum message size | 64 KiB | 16 KiB |
| `Nats-Expected-Stream` | `GATEWAY_DECISIONS` | `GATEWAY_AGENT_CALLS` |
| Absent stream | The relay makes it (`get_or_create_stream`) | The relay waits (`get_stream`, 8.3) |
| Generation step and its KV bucket | on | off |
| NATS client name, log texts | as today | names of the call lane |

Rules:

- The behaviour of the decision lane does not change. Its tests pass with no change of an assertion.
- Each lane has its own queue, its own writer task, its own relay task and its own backlog limit.
- The generation record (SMA-821) stays a part of the decision lane only **[Owner]** (O6). The
  sampler of the relay reads the backlog gauge together with the generation step today **[Read]**
  (`relay.rs:579-637`). The call lane needs the gauge with no generation step.
- **A full loss of the Redis data is counted, with limits.** The relay sees `NOGROUP` after such a
  loss and handles it **[Read]** (`relay.rs:233-243`). When it then makes the group again, the call
  lane adds 1 to `gateway_agent_call_log_redis_resets_total`. Limits: a loss during a restart of
  the gateway is not counted, because the relay makes the group at its start with no `NOGROUP`
  **[Read]** (`relay.rs:440-449`). Two replicas can count one loss two times. A return of Redis to
  an older state is not found. No alert reads this counter.
- The group script also writes the key `<key>:gen` **[Read]** (`gen_redis.rs:47-56`). The call lane
  accepts this key and does not read it **[Call]**. The runbook names it.
- **Each lane has its own NATS connection, with its own `Violations` counters.** The two lanes
  have different users and different settings (O2, O3), so this is the only possible form. The relay
  decides if a refused publish is permanent from the subject prefix of the refusal **[Read]**
  (`jetstream.rs:84`, `route_violation`), and the counters are one set for each connection
  (`jetstream.rs:53-94`). On one shared connection, a refusal on one lane can make the relay delete
  an event of the other lane (`jetstream.rs:317-321`). Two tests prove the two directions: a refused publish on
  `gateway.agent_call.` becomes permanent on its lane, and it does not change the class of a
  decision publish.
- The relay of the call lane does not make the stream (8.3). It reads the stream info, warns when
  the stream differs from the config, and does not change it. It compares: the subjects, the
  retention, the storage, the maximum age, the discard rule, the duplicate window, the maximum
  message size and the limit for each subject. The new user has no grant on `$JS.API.INFO`, so the
  relay cannot read the account disk and does not compare `max_bytes` with a value **[Call]**. It
  warns when `max_bytes` is 0 or less, because a stream with no size limit can take the disk of
  `GATEWAY_DECISIONS`.
- A bad credential file of the new lane gives a start error that names
  `agents.call_log.nats.creds_file`. A test proves it.
- The two lanes can use one Redis or two. On one Redis, each lane has its own connection handle and
  its own breaker.
- The supervisor drains the two lanes at the same time, so the shutdown does not get longer.

### 8.2 Settings

A new block `[agents.call_log]`, with its own connection values **[Owner]** (O2). It reads no value
of `[decision_log]`.

| Setting | Default | Note |
|---|---|---|
| `enabled` | false | Needs `[agents] enabled = true`. |
| `redis_url` | none | Necessary when `enabled` is true. A secret value, as `decision_log.redis_url`. |
| `key_prefix` | `paigasus:gateway` | The Redis key is `<key_prefix>:agent_calls`. |
| `stream_max_len` | 100000 | The backlog limit in Redis. At least 1. |
| `queue_capacity` | 4096 | The queue in the process. At least 1. |
| `[agents.call_log.nats]` `url` | none | The block is necessary when `enabled` is true. A secret value: a URL can hold a password. |
| `[agents.call_log.nats]` `creds_file`, `ca_file` | none | Optional. `ca_file` replaces the system roots. |

The block has no digest key. The call records do not need one. It does not need the tool policy.

Start checks. Each error names its setting and never a value, because a URL can hold a credential:

- `agents.call_log.enabled` with `agents.enabled = false` is an error.
- `enabled` with no `redis_url`, or with no block `[agents.call_log.nats]`, is an error.
- A blank `redis_url`, an empty `nats.url`, and an empty or blank `key_prefix` are errors.
  A `key_prefix` that starts or ends with a space is also an error, as for `[decision_log]`.
- `stream_max_len = 0` or `queue_capacity = 0` is an error.
- An empty `creds_file` or `ca_file` is an error.
- A `ca_file` with a URL that is not `tls://` is an error. The shared check for a NATS block does
  this for `[tool_policy.nats]` **[Read]** (`GW/src/config.rs:2739-2751`). `[decision_log.nats]` has
  no such check today **[Read]**. This issue does not change `[decision_log]`.
- An unknown key in the block is an error, as for the other blocks.

The value checks apply also with `enabled = false`, as for the other values of `[agents]`.

**The address deny list.** The gateway refuses each model, MCP and agent address that is the
address of one of its own dependencies. The new Redis and the new NATS must be in that list. Else
an admin can register the Redis of the call records as an agent.

They must **not** go into `dependency_hosts_except` (`GW/src/config.rs:1480-1516`), where
`decision_log.redis_url` is today. The MCP clients and the model clients resolve each name of that
list at the start, and a name that does not resolve stops the start **[Read]**
(`GW/src/runtime.rs:1010-1077`). The agent client waits for these names, and each agent call gets a
503 until they resolve (`agent_run.rs:192`). So a DNS failure of the call record Redis would stop
the model routes, the MCP routes and the agent routes. That breaks goal G4.

The two URLs go into the background deny lists, as the usage store does (SMA-1148): entries with
`wait: false` in the two lists of `agent_deny_lists` (`runtime.rs:283-329`). Until such a name
resolves, the gateway refuses a target with the same port or the same host name (`holds_back()` in
`GW/src/adapters/deny_list.rs`). Three tests:

1. A call record name that does not resolve does not stop the start.
2. An agent call still gets its answer in that state.
3. After the name resolves, the agent, model and MCP clients refuse that address.

**One Redis for the two lanes stays permitted.** An operator can give the two blocks the same
`redis_url` and the same `key_prefix`. The keys differ (`:decisions`, `:agent_calls`). The lanes
then share the memory of that Redis, and the runbook requires `noeviction` for it **[Read]**
(`docs/ops/RUNBOOK-nats.md:371`). The runbook states the memory of a full backlog of call records,
and that each Redis rule of `RUNBOOK-nats.md:365-375` (version, `appendonly`, `noeviction`, an
instance apart from the limits store) also applies to a Redis that only the call lane uses. Two
deployments must not use the same `key_prefix` on one Redis. Their relays would read the same key.

### 8.3 NATS

| Value | `GATEWAY_AGENT_CALLS` |
|---|---|
| Subjects | `gateway.agent_call.>` |
| Retention, storage | limits, file, 1 replica, discard old |
| Maximum age | 30 days, as `GATEWAY_DECISIONS` **[Owner]** |
| Maximum bytes | 5 % of the account disk **[Owner]**. With the default disk of 20 GiB: 1 GiB. |
| Maximum messages for each subject | 500000 **[Owner]**. It decreases the harm that one org can do to the others. It is not an isolation (12, point 10). |
| Duplicate window | 120 s |
| Maximum message size | 16 KiB |

- `GATEWAY_DECISIONS` keeps its 90 %. The generation bucket has 1 MiB. So the three fit on the disk.
  With a record of about 0.8 KiB (M3: 785 encoded bytes), 1 GiB holds about 1.4 million calls. That
  is 30 days only below about 0.5 calls for each second for all orgs, refused calls included. Above
  that rate the oldest records go before 30 days. The stored size also has the subject and the
  headers, which M3 does not measure.
- The account must permit 3 streams in place of 2.
- **The identity [Owner]** (O3): a new user `gateway-agent-call-publisher` in the account
  `PAIGASUS_GATEWAY`. Its publish grants are `gateway.agent_call.>` and
  `$JS.API.STREAM.INFO.GATEWAY_AGENT_CALLS`, and nothing else. Its only subscribe grant is its own
  inbox, `_INBOX_GW_CALL.>`, which receives the publish ack. It has no grant on
  `gateway.decision.>`, on the generation bucket or on `$JS.API.INFO`.
- `gateway-decision-publisher` gets no new grant. It cannot publish a call record.
- **No create grant [Owner]** (O3). The gateway does not make this stream. `provision-decisions.sh`, or
  the stream tool of a deployment, makes it. This is the rule of D20 (4.1, point 9): a publisher
  with a create grant on an absent stream can make it as a mirror of `GATEWAY_DECISIONS`. The new
  stream is absent in each deployment that exists, and a grant is hard to remove later
  (`ops/nats/permissions.md:384`).
- The user `agent-host-decision-publisher` gets no grant. It must not be able to write a call
  record **[ADR]**.
- No user gets a read grant on the new stream **[Owner]**. Nothing in this repository reads it yet.
  The example query of the runbook uses the operator identity.

Files that change:

- `ops/nats/subjects.env`: the values of the stream, the inbox prefix, and the two lists of the new
  user.
- `ops/nats/test/accounts.conf.tmpl`: a stanza for the new user with a new nkey placeholder, and
  `max_streams: 3`.
- `ops/nats/check-subjects.sh`: a new `check_identity` line for the new user. The script bounds the
  stanza of a user with the placeholder of the next user **[Read]** (lines 31-58, 115-123). So the
  line of the user that is last today gets the new placeholder as its end, and the new line is last.
  A new user is not the "no change" case.
- `ops/nats/provision-decisions.sh`: `--js-streams 3`, the new stream with its shape check, and the
  new user with its credential file. The script must give the same result on a new account and on
  an account that an earlier version made, and a second run must change nothing. The shape check
  of the new stream includes `max_bytes` and the limit for each subject. Its check of the
  free space covers only the bucket (lines 57-62) and must cover the new stream too.
- `rs/crates/services/paigasus-iam/tests/nats_permissions.rs`: the fixture makes a key for the new
  user and replaces its placeholder. The tests are in section 11.
- `GW/src/adapters/decision_log/jetstream.rs` (or its new place): a test pins the Rust constants to
  `subjects.env`, as for the decision stream.

The gate `repo:nats-permissions` must pass. On the development Mac it needs bash 4.3 or later.

## 9. Failures

| Case | What the gateway does | What happens to calls |
|---|---|---|
| `call_log` is off | No Redis and no NATS for this lane. The log lines of 7.3. | Nothing |
| Redis is not available | The writer drops each batch and counts `redis_unavailable`, `write_error` or `breaker_open`. | Nothing |
| The queue in the process is full | Drop, `queue_full`. | Nothing |
| The Redis backlog is at its limit | Drop, `backlog_full`. | Nothing |
| NATS is not available | The records wait in Redis, to the backlog limit. | Nothing |
| The stream is absent | The relay waits and tries again. The records wait in Redis, to the backlog limit. The decision lane goes on. The alert for a stalled relay fires (10). | Nothing |
| The stream info grant is absent | The same. The relay waits, although a publish can work. | Nothing |
| The publish grant is absent | The broker refuses each publish for good. The relay deletes each record and counts `publish_rejected`, as the decision lane does **[Read]** (`relay.rs:371-375`). The drop alert fires, not the stall alert. | Nothing |
| The inbox grant is absent, or the inbox prefix is wrong | No ack arrives. Each publish ends at its time limit. The relay tries again, and the stream can get a record two times. | Nothing |
| The credential file of the lane does not exist | The gateway does not start (14). | No call |
| JetStream refuses a record for good | Drop, `publish_rejected`. | Nothing |
| The gateway gets the stop signal | The lane drains for its time limit. The rest is counted as `shutdown`. | Open streams end as today |
| The process ends with open calls (a kill, or the grace time of a deploy) | The record of each open call is lost. No count. The line `agent call started` stays. | |
| Redis loses all its data | The records in Redis are lost. `redis_resets_total` counts the event, not the records. | Nothing |
| Redis returns to an older state | Not found (12, point 2). | Nothing |

A bad NATS credential file is an error at the start, as for the decision log **[Read]**.

## 10. Metrics and alerts

Names in `rs/crates/libs/paigasus-observability/src/names.rs`, and in its list `ALL`:

- `gateway_agent_call_log_recorded_total`, `_written_total`, `_published_total`
- `gateway_agent_call_log_dropped_total{reason}`, with the values of the decision log that apply.
  `DropReason` of the decision lane keeps its nine values, and its tests keep their counts
  **[Read]** (`GW/src/adapters/decision_log/mod.rs:49-60`).
- `gateway_agent_call_log_redis_resets_total`
- `gateway_agent_call_log_task_restarts_total{task}`
- `gateway_agent_call_log_backlog`, `gateway_agent_call_log_publish_seconds`

Each counter starts at zero for each label value, as the decision log does. A test counts the
series.

Four alerts in `ops/observability/prometheus/rules/gateway.rules.yml`, each with a promtool test
**[Call]**. They follow the alerts of the decision log (`gateway.rules.yml:45-80`):

- the gateway drops call records;
- the relay of the call lane is stalled: the backlog is not empty and nothing is published. This is
  the only alert that finds an absent stream or an absent stream info grant early. With low
  traffic, the drop alert fires for these only after 100000 records wait, and that can take months.
  An absent publish grant fires the drop alert at once (9);
- the Redis breaker with the role `agent_call_log` is open;
- a task of the call lane starts again and again.

The gate `repo:observability-drift` and the gate `repo:promtool` must pass.

## 11. Tests

Each acceptance criterion of the issue has a test.

| Criterion | Test |
|---|---|
| 1. One allowed call gives exactly one record with all fields | A route test with `MemoryAgentCallLog`: one run to `COMPLETED`, one record, and an assertion on each field of 6.2 that applies. |
| 2. Each refusal reason gives one record | A route test for each value of `reason` that a test can make. The four of the issue are necessary: `NO_RIGHT`, `NO_ROUTE`, `ADDRESS_REFUSED`, `RATE_LIMIT`. |
| 3. No canary in a record | Four different canary strings: in the request body (message text, a tool argument, a dropped value, the client `threadId`), in the answer of the agent (event text, an error body), in the credential of the agent, and in the credential of the caller. The test searches the encoded bytes of each record and the log. It also runs for a refused call and for a failed call. **A positive control:** the same search finds a known permitted value (the label) in the same bytes. Without it, a search that cannot find anything passes. |
| 4. A stream gives one record at its end | A run with a paused clock: no record while the stream is open, one record after the end, `duration_ms` and `stream_end` correct. One case for each value of `stream_end`. |
| 5. The store is not available | A test with a port that drops each record, and a test with a port that panics: the answer of the call is the same. On the lane: Redis down gives the drop count and no delay. |
| 6. No framework | A test pins the exact list of the field names of the message descriptor. A new field fails it. A canary in the registry cannot prove this criterion, because the route type of the gateway has no framework field **[Read]**. |

More tests:

- **Exactly one record:** a client that closes the connection at each of four points (before
  admission ends, during the body read, while the gateway waits for the agent, during the stream)
  gives one record each time.
- **Completeness of the exits:** unit tests for the three ends of 7.2: a dropped draft gives
  `CLIENT_CLOSED`, a panic gives `INTERNAL`, and an error answer with no reason gives `UNCLASSIFIED`
  and the error line. Each route test fails when it sees `UNCLASSIFIED`.
- **The org (6.5):** a person who names an org with no relation to it gives a record on
  `gateway.agent_call._none` with `claimed_org_id`, for `ORG_REFUSED` and for `RATE_LIMIT`. No
  record goes to the subject of the named org.
- **The maximum size:** the unit test of 6.2.
- **`resume`:** a body with `"resume": null` and a body with a resume value give `resume = true`
  and `INPUT_REFUSED`.
- **The proof must be able to fail:** for the canary test and the exactly-one test, the builder
  removes the protection one time and sees the test fail. A test that passes with the feature
  deleted proves nothing.
- **The lane:** the unit tests of the writer and the relay run for the two lanes. A test with real
  Redis and NATS (Docker) sends a call from the router to `gateway.agent_call.<org>` and reads the
  record. A second one proves the isolation: with no `GATEWAY_AGENT_CALLS` stream, the decision
  records still arrive, and the call records arrive after an operator identity makes the stream.
  This test has a broker config of its own, with `max_streams: 3` and the exact grants of the new
  user. The broker configs of the decision log tests do not change.
- **Isolation on Redis:** with the Redis of the call lane down, the decision records still arrive.
  One case with one Redis for each lane, and one case where the two lanes share one Redis and only
  the key of the call lane fails.
- **NATS grants** (`nats_permissions.rs`): the user `gateway-agent-call-publisher` publishes to
  `gateway.agent_call.<org>` and gets the ack. It cannot make the stream, cannot publish to
  `gateway.decision.<org>`, and cannot read the generation bucket. The user
  `gateway-decision-publisher` and the agent host publisher cannot publish to
  `gateway.agent_call.<org>`. The reader and the exporter of the decision log cannot read the new
  stream.
- **Settings:** a test for each start check of 8.2, and the three deny list tests of 8.2.
- **The log format:** the test of 7.3 for the line `agent call record`.
- **The mapping:** each value in `ALL` of `CallReason` and `StreamEnd` maps to a proto value that is
  not `UNSPECIFIED`.
- **A closed client during the body read:** the server can drop the handler (`CLIENT_CLOSED`), or
  the body read can fail first (`INPUT_REFUSED`). Which one occurs is not verified. The builder
  measures it, and the test names the value.
- **The log:** the line `agent call started` has the request id and exactly the fields of 7.3. The
  test compares the JSON object `fields` only, because the format adds span data. With
  the record path off, the line `agent call record` has each field of 6.2. The client `runId` is in
  no other line. With the record path on, it is in no line.

A new test binary that needs Docker goes into the gateway filter of `rs/.config/nextest.toml`. A
test reads Redis only through `redis-cli` (the gate `repo:redis-connect-single-site`).

## 12. Limits that the documents must state

1. **The record is not a guarantee [ADR].** The rows of section 9 that say "drop" or "lost" are
   real. An absent record does not prove that no call occurred. The line `agent call started` is a
   second trace. It is written before the call. A start line with no record can show a lost record.
   It also occurs for a call that is still open (as long as 3600 s) and for a record that waits in
   Redis. The runbook procedure excludes these two cases first.
2. **A loss of Redis data is counted only in part.** A full loss adds 1 to `redis_resets_total`,
   with the limits of 8.1. A value of 0 does not prove that nothing is lost. The number of lost
   records is not known, and a return of Redis to an older state is not found.
   The decision log finds the two with the generation record. A reader can find a hole with
   `instance_id` and `sequence`, but no part of this repository does that check.
3. `response_bytes` and `duration_ms` have the meaning of section 6.4.
4. `approval_id` is empty until SMA-1083. `resume` is true only on a refused call until then.
5. A tool of an agent can run to its end after the record says `CLIENT_CLOSED` (part 1, 8.7).
6. `GET /agents/{label}` leaves no record.
7. The stream has no reader in the product. A tenant cannot read its records yet.
8. **The stream can hold a record two times.** The path from Redis to JetStream is at-least-once.
   JetStream removes a duplicate only inside its window of 120 s. A reader must remove duplicates
   by `call_id`.
9. **Each deploy with open streams loses their records** (6.4).
10. **A caller can push out old records.** Each refused request gives a record, also a request over
    the rate limit **[Owner]** (O9). The limit of 500000 messages for each subject decreases the
    harm to other orgs. **It does not isolate the orgs with the decided numbers.** 1 GiB divided by
    500000 is 2147 bytes for each message. With records of 0.8 KiB, three full subjects are larger
    than 1 GiB. `_none` is one subject, and each signed-in person can fill it. A record at its
    field limits is about 3.5 KiB (M3: 3626 bytes in the first measurement, 3623 bytes in the size test of the adapter), and then one org can fill the stream. With a smaller
    account disk the limit has less effect. `discard old` then removes the oldest records of all
    orgs. The owner accepted this limit (section 19, N1).
11. A caller with no confirmed org leaves its record on `_none`, and a tenant does not see it (6.5).
12. **With the record path off, the log grows with each request** (7.3), and it holds text that a
    caller selects.

## 13. Documents

- `docs/ops/RUNBOOK-external-agents.md`: a new section "The call record". It has the schema, the
  values of `reason` and `stream_end`, the limits of section 12, the table of section 9, the
  settings, the steps for a deployment that exists (section 14), and one example query. The query
  reads the records of one org from the stream with the `nats` CLI and decodes one with `buf`. The
  builder must run the query against a real stream before it goes into the runbook.
- `docs/ops/RUNBOOK-nats.md` and `docs/ops/RUNBOOK-observability.md`: the stream, the metrics and the
  four alerts. The rollback step of section 14 is in the runbook too.
- `GW/gateway.toml.example`: the block `[agents.call_log]` with each setting of 8.2.
- `ops/nats/permissions.md`, `ops/nats/README.md`: the new user, its grants, and the stream count.
  `permissions.md:373-379` says that the account limit of 2 streams refuses each further create.
  With 3, that protection is absent until the three streams exist. The text must say this. The
  counts of users and streams are also in `ops/nats/provision.sh:93-98`, in `subjects.env:117` and
  in the header and the last lines of `provision-decisions.sh`.
- `rs/CLAUDE.md` counts the CA bundle settings. The new `ca_file` is one more, in the group that
  replaces the system roots.
- `describe_gateway_metrics` (`GW/src/main.rs:474-701`) is a list that a person maintains. It gets
  the new metrics.
- Part 1, section 11.3: a note that points to this document for the points of section 4.1.

## 14. Rollout

The default is off. **An update still changes the log of a gateway with `[agents] enabled = true`:**
the gateway writes the line `agent call started` for each call to an agent, and the line
`agent call record` for each request on the route, refused requests included. That line holds the
client `runId` and a label that the registry does not know (7.3). The release note and the runbook
say this. Nothing else changes.

To turn the record on in a deployment that exists:

1. Permit 3 streams in the NATS account of the gateway.
2. Make the user `gateway-agent-call-publisher` with its two publish grants and its inbox grant.
   Give its new credential file to the gateway. The credential file of the decision log does not
   change.
3. Make the stream `GATEWAY_AGENT_CALLS` with the values of `ops/nats/subjects.env`. The gateway
   cannot make it.
4. Set the block `[agents.call_log]`: `enabled = true`, `redis_url`, and `[agents.call_log.nats]`
   with `url` and the new `creds_file`.

With the scripts of this repository, one run of `provision-decisions.sh` does steps 1 to 3, and the
operator deploys the new credential file.

**Step 2 must come before step 4.** A `creds_file` that does not exist is an error at the start
**[Read]** (`jetstream.rs:347-351`), so the gateway does not start and no route works.

If step 4 comes before steps 1 and 3 (the stream is absent), the calls go on and the records wait
in Redis. The alert for a stalled relay fires. The records are dropped only at the backlog limit,
and then the drop alert fires.

**A rollback to an older gateway: remove the block `[agents.call_log]` first.** `[agents]` refuses
an unknown key **[Read]** (`GW/src/config.rs:1749-1750`). An older gateway that reads a file with
this block does not start, and then no route works. The runbook has this step.

The rollback leaves the records that are still in the Redis key
`<key_prefix>:agent_calls`. The older gateway does not read that key. They are sent after the next
update, if Redis still has them.

**A deployment that makes its streams from files, and not with the scripts of this repository,
needs the same four steps in its own tools.** The stream job of such a deployment needs a
definition for the new stream, with the limit for each subject. The account limit must change, the
new user must exist, and the gateway must have the new credential file and the new settings block,
before the switch goes on. This repository cannot make that change.

## 15. Decisions of the owner

The owner decided each point on 2027-01-01. The first draft of this document assumed a value for
each one. The column "Changed" says where the decision differs from that draft. This section records
the decisions. It gives no reason for a decision, because the owner gave none.

| # | Question | Decided by the owner, 2027-01-01 | Changed |
|---|---|---|---|
| O1 | The transport | A lane of its own (5.1 A). | no |
| O2 | The connection values | A full settings block `[agents.call_log]` with its own Redis and NATS values. It reads nothing from `[decision_log]` (8.2). | yes |
| O3 | The NATS identity, and who makes the stream | A new user `gateway-agent-call-publisher`, with publish on `gateway.agent_call.>` and stream info for `GATEWAY_AGENT_CALLS` only. No create grant. An operator tool makes the stream. `gateway-decision-publisher` gets no new grant (8.3). | yes |
| O4 | Retention and size | 30 days, 5 % of the account disk, 500000 messages for each subject (8.3). | no |
| O5 | A reader | No read grant and no export now (8.3). | no |
| O6 | Loss of Redis data | A counter for a full loss only (8.1). | no |
| O7 | The line with the record path off | Each field of the record, as part 1 says. This includes the client `runId` and a label that the registry did not confirm. The log test changes (7.3). | yes |
| O8 | Acceptance criterion 5 | The call always goes on. No setting (3). | no |
| O9 | Many refused requests | Each refused request gives a record (12, point 10). | no |
| O10 | A label that the registry does not know | In the record, if it matches the label pattern (6.2). | no |
| O11 | Open streams at a deploy | Their records are lost. A later issue ends open streams at the stop signal (6.4). | no |
| O12 | `GET /agents/{label}` | No record (6.1). | no |
| O13 | An org that is not confirmed | The record goes to `_none` with `claimed_org_id` (6.5). | no |

## 16. Left to the builder

- The place of `AgentCallRecord` (the gateway domain, or `paigasus-gateway-core`).
- The form of the lane description (a struct with function pointers, or a trait).
- How `RunRecord` and `AgentCallDraft` share values. One object is permitted, if the two log lines
  and the metric keep their names and values.
- The field numbers of the message, and a `message_attribute` line in `contracts/buf.gen.yaml` if
  the `audit` field needs one (`rs/crates/libs/paigasus-proto/tests/auditable_derive_drift.rs`).
- The exact text of the alerts, and the metric expression for a stalled relay.

The generated code for Rust, Python and TypeScript is part of the change (`contracts/CLAUDE.md`).

## 17. Not verified

- Nobody ran the code for this document. Each **[Read]** fact comes from a source read at `94e01e4de`.
- That a NATS account refuses a stream when the sum of `max_bytes` is larger than its disk. The
  sizes of 8.3 do not depend on it.
- If one `tracing` event can hold each field of the record (7.3).
- Which reason a client gives that closes during the body read (11).
- That the generation bucket counts as one of the streams of the account limit. The test fixture
  has `max_streams: 2` with one stream and one bucket, which suggests it.
- The size of a real encoded record. The unit test of 6.2 measures the maximum.
- The rate of refused requests that one caller can reach.
- If a `republish` rule on a stream that a publisher made can return messages to the publisher. The
  design gives no create grant, so it does not depend on this.
- The answer of the gateway to a wrong HTTP method on the agent route.

## 18. The spec challenge

A second reviewer attacked the first draft of this document on 2027-01-01. Its verdict was "needs
rework", with 2 blockers and 10 major findings. It agreed with the two selected approaches.

Changed after the challenge:

- A record with no confirmed org goes to `_none` (6.5). The stream has a limit for each subject.
- The gateway gets no create grant on the new stream (8.3).
- A draft that nobody completed no longer says "the client closed" in each case (7.2).
- With the record path off, one line holds the fields of the record (7.3).
- Four alerts in place of one (10). Two NATS connections (8.1). A counter for a full loss of Redis
  data (8.1). No drop reason `too_large` (6.2).
- `resume` is true for a refused body with a `resume` key (6.2).
- The limits 8 to 11 of section 12, and the decisions O8 to O13.
- More exact reasons for an IAM failure, exact definitions of the time and size fields, and the
  corrections of three source references.

Not changed:

- The enum values `A2A`, `AGENT_CALL` and `INBOX` stay. The issue asks for room for A2A, and the
  types of the gateway already have these values. The two digest fields became reserved numbers.
- The open streams at a shutdown stay out of scope (O11).
- Each refused request still gives a record (O9). The other option changes an acceptance criterion.

### After the decisions of the owner (2027-01-01)

The owner decided O1 to O13. Three decisions differ from the first draft: O2 (a full settings
block), O3 (a new NATS user) and O7 (each field in the log line). Sections 7.3, 8.1, 8.2, 8.3, 11,
13, 14 and 15 changed for them.

### The second challenge (2027-01-01)

A fresh reviewer read the document after the decisions of the owner. Its verdict was "approve with
changes", with 1 blocker and 8 major findings. It found no fault in the lanes, the draft object or
the org rule.

Changed after it:

- The two new URLs go into the background deny lists, not into the list that can stop the start
  (8.2). The first text would let a DNS failure of the call record Redis stop each route.
- Section 9 has one row for each absent part: the stream, the two grants, the inbox and the
  credential file. An absent publish grant deletes records. It does not keep them.
- The claim "one org cannot remove the records of a different org" is removed (8.3, 12 point 10).
- The relay compares the limit for each subject and warns on a stream with no size limit (8.1).
- The rollout needs step 2 before step 4, and a rollback needs the removal of the block (14).
- The rules for a draft that nobody completed have one part for the handler and one part for the
  run (7.2).
- An update changes the log with the default setting (14, 7.3).
- The log format is JSON, and the format test names its helper (7.3).
- Smaller points: more start checks, the limits of the loss counter and of `sequence`, the exact
  rule for a control character, more documents, two more tests.

## 19. Decisions of the owner after the second challenge

The owner decided these points on 2027-01-01 and approved this document on the same day. This
section gives no reason for a decision, because the owner gave none.

| # | Question | Decided by the owner, 2027-01-01 |
|---|---|---|
| N1 | The limit for each subject does not isolate the orgs with the numbers of O4 (12, point 10). | Keep the numbers of O4. The document and the runbook state that the limit for each subject decreases the harm and does not isolate the orgs. The runbook names this case, because the drop alert and the alert for a stalled relay do not show it. |
| N2 | With the default (off), each refused request writes one line `agent call record`, also over the rate limit (7.3). | No limit on these lines. The release note and the runbook state the new log volume and the text that a caller selects. |
| N3 | An absent publish grant deletes the records of the call lane (9). | No change. The behaviour is that of the decision lane. |
