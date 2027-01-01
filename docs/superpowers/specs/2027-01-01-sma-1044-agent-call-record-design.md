# SMA-1044: an audit record for each call to an external agent

- **Date:** 2027-01-01
- **Issue:** SMA-1044 (part of SMA-1037)
- **Decided by:** ADR-0034, and `2026-12-28-sma-1038-external-agents-design.md` ("part 1"), sections
  11.3 and 17. Part 2 is `2026-12-28-sma-1038-entry-paths-inbox-subagents-approvals-design.md`.
- **Pattern:** the decision log of the gateway (SMA-755, SMA-821), and the usage record (SMA-988)
- **State of the code:** read at `94e01e4de`. PR 841 (usage records) was open at that time.

Marks: **[ADR]** is decided in ADR-0034, part 1 or the issue. **[Read]** is a fact read in the
source; nobody ran the code for this document. **[Call]** is a decision of this document, open for
correction. **[Owner]** is a choice of the owner that this document assumes. Section 15 lists each
one.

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
| `label` | string | The label of the registry. When the lookup found no route: the text of the caller, only if it matches `[A-Za-z0-9_-]{1,64}`. Else empty **[Owner]** (O10). |
| `protocol` | enum | `AG_UI`. `A2A` is defined, because the route type of the gateway has it. |
| `route_generation` | optional int64 | |
| `entry_path` | enum | `INTERACTIVE`. `AGENT_CALL` and `INBOX` are defined and not used. |
| `agent_run_id` | optional string | The run id of the gateway (part 1, 8.2). Absent when the call ended before the gateway made it. |
| `operation` | string | `run` for AG-UI. For A2A later: the method. |
| `resume` | bool | True when the body has a `resume` key, with each value, also `null`. The parser refuses such a body today (4.1, point 1), so the record then has the reason `INPUT_REFUSED`. The record shows that a caller tried to answer an interrupt **[Call]**. Part 1 says "a value that is not empty". The parser tests only the key. |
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
| `instance_id`, `sequence` | string, uint64 | `instance_id` is a UUIDv7 that the call recorder makes at its start. It is not the value of the decision log. `sequence` counts from 1 for each `instance_id` and each confirmed org. Each record with no confirmed org uses one more counter. A hole in the numbers of one instance shows a lost record. |

Rules:

- The record holds no message text, no tool argument, no state, no credential, no URL of the agent,
  no address of the agent, no framework, no error text of the agent and no text of an input rule.
- The record does not hold the `threadId` of the client **[ADR]**.
- `client_run_id` is text of the caller. The input rules limit its length to 256 bytes **[Read]**
  (`CORE/agui/input.rs:24`).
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

- One wrapper around the handler takes the final answer. It sets `status` from the answer and marks
  the draft as "the handler returned".
- If the handler returned an error answer and no step set a reason, the record has `UNCLASSIFIED`,
  and the gateway writes an error log line. A test fails on this line in each route test.
- If the draft drops during a panic (`std::thread::panicking()`), the record has `INTERNAL`. The
  gateway has no layer that catches a panic **[Read]**.
- Only a draft that drops with no mark and no panic has `CLIENT_CLOSED` with status 0. This is the
  case of a request future that the server dropped.

### 7.3 Log lines

- **New: `agent call started` [ADR].** The gateway writes it immediately before it calls the agent.
  Fields: `agent_run_id`, `call_id`, `request_id`, `correlation_id`, `org`, `principal`, `agent`,
  `agent_id`. It is written before the call, so it stays when the process ends during the call.
- The lines `agent run ended` and `agent call refused` keep their names, their fields and their
  exits. The runbook names them. They get the new field `call_id`. No exit gets a new line of these
  two types.
- **New: `agent call record`, only with the record path off [ADR].** `TracingAgentCallLog` writes one
  line for each record, with each field of 6.2 except two **[Owner]** (O7):
  - `client_run_id`. A test forbids this value in a log (4.1, point 5), and a log has more readers
    than the stream.
  - a `label` that the registry did not confirm. The code refuses to log this text today **[Read]**
    (`agent_run.rs:215`).
- With the record path on, the gateway does not write the line `agent call record`.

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
| Share of the account disk | 9/10, with the cap of `jetstream.rs:154-160` | 1/20 |
| Maximum message size | 64 KiB | 16 KiB |
| `Nats-Expected-Stream` | `GATEWAY_DECISIONS` | `GATEWAY_AGENT_CALLS` |
| Absent stream | The relay makes it | The relay waits (8.3) |
| Generation step and its KV bucket | on | off |
| NATS client name, log texts | as today | names of the call lane |

Rules:

- The behaviour of the decision lane does not change. Its tests pass with no change of an assertion.
- Each lane has its own queue, its own writer task, its own relay task and its own backlog limit.
- The generation record (SMA-821) stays a part of the decision lane only **[Owner]** (O6). The
  sampler of the relay reads the backlog gauge together with the generation step today **[Read]**
  (`relay.rs:579-637`). The call lane needs the gauge with no generation step.
- **A full loss of the Redis data is counted.** The relay sees `NOGROUP` after such a loss and
  handles it **[Read]** (`relay.rs:233-243`). At that point the call lane adds 1 to
  `gateway_agent_call_log_redis_resets_total`. This finds a full loss. It does not find a return of
  Redis to an older state.
- **Each lane has its own NATS connection, with its own `Violations` counters [Call].** The relay
  decides if a refused publish is permanent from the subject prefix of the refusal **[Read]**
  (`jetstream.rs:84`, `route_violation`), and the counters are one set for each connection
  (`jetstream.rs:53-94`). On one shared connection, a refusal on one lane can make the relay delete
  an event of the other lane (`jetstream.rs:317-321`). The two connections can use the same inbox
  prefix, because they use the same user. Two tests prove the two directions: a refused publish on
  `gateway.agent_call.` becomes permanent on its lane, and it does not change the class of a
  decision publish.
- The relay of the call lane does not make the stream (8.3). It reads the stream info, warns when
  the stream differs from the config, and does not change it.
- The supervisor drains the two lanes at the same time, so the shutdown does not get longer.

### 8.2 Settings

A new block `[agents.call_log]` **[Owner]**:

| Setting | Default | Note |
|---|---|---|
| `enabled` | false | Needs `[agents] enabled = true`. |
| `stream_max_len` | 100000 | The backlog limit in Redis. At least 1. |
| `queue_capacity` | 4096 | The queue in the process. At least 1. |

The connection values come from `[decision_log]`: `redis_url`, `key_prefix`, and `[decision_log.nats]`
(`url`, `creds_file`, `ca_file`). They must be set when `agents.call_log.enabled` is true. They do
not need `decision_log.enabled = true`, and so they do not need the tool policy. `digest_key` is not
necessary for the call records.

Reason: the gateway uses one NATS identity and one Redis for its two audit lanes. A second set of
six connection values would hold the same values.

- The start fails with an error that names the absent value, for example "`agents.call_log.enabled`
  needs `decision_log.redis_url`".
- The address deny list already reads `decision_log.redis_url` and `decision_log.nats.url` when
  `decision_log.enabled` is false **[Read]** (`GW/src/config.rs:1501-1502`). No change is necessary.
- The two lanes share the memory of one Redis, and the runbook requires `noeviction` for it
  **[Read]** (`docs/ops/RUNBOOK-nats.md:371`). The runbook states the memory of a full backlog of
  call records.

### 8.3 NATS

| Value | `GATEWAY_AGENT_CALLS` |
|---|---|
| Subjects | `gateway.agent_call.>` |
| Retention, storage | limits, file, 1 replica, discard old |
| Maximum age | 30 days, as `GATEWAY_DECISIONS` **[Owner]** |
| Maximum bytes | 5 % of the account disk **[Owner]**. With the default disk of 20 GiB: 1 GiB. |
| Maximum messages for each subject | 500000 **[Owner]**. One org cannot remove the records of a different org. |
| Duplicate window | 120 s |
| Maximum message size | 16 KiB |

- `GATEWAY_DECISIONS` keeps its 90 %. The generation bucket has 1 MiB. So the three fit on the disk.
  With a record of about 0.5 KiB, 1 GiB holds about 2 million calls. That is 30 days only below
  about 0.77 calls for each second for all orgs, refused calls included. Above that rate the oldest
  records go before 30 days.
- The account must permit 3 streams in place of 2.
- **The identity [Owner]:** the existing user `gateway-decision-publisher` gets two grants:
  `gateway.agent_call.>` and `$JS.API.STREAM.INFO.GATEWAY_AGENT_CALLS`. A user of its own would not
  separate anything, because one process holds the two credential files.
- **No create grant [Call].** The gateway does not make this stream. `provision-decisions.sh`, or
  the stream tool of a deployment, makes it. This is the rule of D20 (4.1, point 9): a publisher
  with a create grant on an absent stream can make it as a mirror of `GATEWAY_DECISIONS`. The new
  stream is absent in each deployment that exists, and a grant is hard to remove later
  (`ops/nats/permissions.md:384`).
- The user `agent-host-decision-publisher` gets no grant. It must not be able to write a call
  record **[ADR]**.
- No user gets a read grant on the new stream **[Owner]**. Nothing in this repository reads it yet.
  The example query of the runbook uses the operator identity.

Files that change:

- `ops/nats/subjects.env`: the values of the stream, and the two grants.
- `ops/nats/test/accounts.conf.tmpl`: the grants, and `max_streams: 3`.
- `ops/nats/provision-decisions.sh`: `--js-streams 3`, and the new stream with its shape check. The
  script already updates the grants of a publisher that exists **[Read]** (lines 94-103). Its check
  of the free space covers only the bucket (lines 57-62) and must cover the new stream too. The
  script must be safe to run on an account that an earlier version made.
- `ops/nats/permissions.md`, `ops/nats/README.md`: the grant table and the stream count.
- `rs/crates/services/paigasus-iam/tests/nats_permissions.rs`: section 10.
- `GW/src/adapters/decision_log/jetstream.rs` (or its new place): a test pins the Rust constants to
  `subjects.env`, as for the decision stream.

`ops/nats/check-subjects.sh` compares the grant lists of each user with the fixture **[Read]**. It
needs no change for new grants on a user that exists. The gate `repo:nats-permissions` must pass.

## 9. Failures

| Case | What the gateway does | What happens to calls |
|---|---|---|
| `call_log` is off | No Redis and no NATS for this lane. The log lines of 7.3. | Nothing |
| Redis is not available | The writer drops each batch and counts `redis_unavailable`, `write_error` or `breaker_open`. | Nothing |
| The queue in the process is full | Drop, `queue_full`. | Nothing |
| The Redis backlog is at its limit | Drop, `backlog_full`. | Nothing |
| NATS is not available | The records wait in Redis, to the backlog limit. | Nothing |
| The stream is absent, or the grant is absent | The relay waits and tries again. The records wait in Redis, to the backlog limit. The decision lane goes on. The alert for a stalled relay fires (10). | Nothing |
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
  the only alert that finds an absent stream or an absent grant early. With low traffic, the drop
  alert fires only after 100000 records wait, and that can take months;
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
  The gateway tests use a broker config of their own with `max_streams: 2` **[Read]**
  (`GW/tests/decision_log_redis.rs:1565-1581`). That config must change too.
- **NATS grants** (`nats_permissions.rs`): the gateway publisher publishes to
  `gateway.agent_call.<org>` and gets the ack. It cannot make the stream. The agent host publisher
  cannot publish there. The
  reader and the exporter of the decision log cannot read the new stream.
- **The mapping:** each value in `ALL` of `CallReason` and `StreamEnd` maps to a proto value that is
  not `UNSPECIFIED`.
- **The log:** the line `agent call started` has the request id. No line has the client `runId`.
  With the record path off, the line `agent call record` has each field of 6.2 except the two of
  7.3.

A new test binary that needs Docker goes into the gateway filter of `rs/.config/nextest.toml`. A
test reads Redis only through `redis-cli` (the gate `repo:redis-connect-single-site`).

## 12. Limits that the documents must state

1. **The record is not a guarantee [ADR].** The rows of section 9 that say "drop" or "lost" are
   real. An absent record does not prove that no call occurred. The line `agent call started` is a
   second trace. It is written before the call, so a start line with no record shows a lost record.
   The runbook gives this procedure.
2. **A loss of Redis data is counted only in part.** A full loss adds 1 to `redis_resets_total`.
   The number of lost records is not known, and a return of Redis to an older state is not found.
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
10. **A caller can push out old records of its own org.** Each refused request gives a record, also
    a request over the rate limit. The limit of 500000 messages for each subject keeps the harm
    inside one org. Inside that org, enough requests remove the oldest records **[Owner]** (O9).
11. A caller with no confirmed org leaves its record on `_none`, and a tenant does not see it (6.5).

## 13. Documents

- `docs/ops/RUNBOOK-external-agents.md`: a new section "The call record". It has the schema, the
  values of `reason` and `stream_end`, the limits of section 12, the table of section 9, the
  settings, the steps for a deployment that exists (section 14), and one example query. The query
  reads the records of one org from the stream with the `nats` CLI and decodes one with `buf`. The
  builder must run the query against a real stream before it goes into the runbook.
- `docs/ops/RUNBOOK-nats.md` and `docs/ops/RUNBOOK-observability.md`: the stream, the metrics and the
  alert.
- `GW/gateway.toml.example`: the block `[agents.call_log]`.
- Part 1, section 11.3: a note that points to this document for the points of section 4.1.

## 14. Rollout

The default is off, so an update of the gateway changes nothing.

To turn the record on in a deployment that exists:

1. Permit 3 streams in the NATS account of the gateway.
2. Add the two grants to the publisher identity of the gateway. The grants are in the user JWT,
   which is in the credential file. So make the credential file again, deploy it, and let the
   gateway connect again (`docs/ops/RUNBOOK-nats.md:58-62`).
3. Make the stream `GATEWAY_AGENT_CALLS` with the values of `ops/nats/subjects.env`. The gateway
   cannot make it.
4. Set `agents.call_log.enabled = true`, with the connection values of `[decision_log]`.

With the scripts of this repository, one run of `provision-decisions.sh` does steps 1 to 3, and the
operator deploys the new credential file.

If step 4 comes before steps 1 to 3, the calls go on and the records wait in Redis. The alert for a
stalled relay fires. The records are dropped only at the backlog limit, and then the drop alert
fires.

A rollback to an older gateway leaves the records that are still in the Redis key
`<key_prefix>:agent_calls`. The older gateway does not read that key. They are sent after the next
update, if Redis still has them.

**A deployment that makes its streams from files, and not with the scripts of this repository,
needs the same four steps in its own tools.** The stream job of such a deployment needs a
definition for the new stream, with the limit for each subject. The account limit and the grants
must change, and the gateway needs the new credential file, before the setting goes on. This
repository cannot make that change.

## 15. Decisions for the owner

Each one is an assumption of this document until the owner confirms it.

| # | Question | Assumed | Other option |
|---|---|---|---|
| O1 | The transport | A lane of its own (5.1 A). | One shared Redis stream (5.1 B): less code, and a failure of one record type holds the other. |
| O2 | The switch and the connection values | `[agents.call_log] enabled`, with the connection values of `[decision_log]` (8.2). | A full block with its own Redis and NATS values. |
| O3 | The NATS identity, and who makes the stream | Two new grants on `gateway-decision-publisher`. No create grant: an operator tool makes the stream (8.3). | A new user `gateway-agent-call-publisher`. Or a create grant, so that the gateway makes the stream as it makes `GATEWAY_DECISIONS`, with the risk of D20 as an accepted limit. |
| O4 | Retention and size | 30 days, 5 % of the account disk, 500000 messages for each subject (8.3). This holds 30 days only below about 0.77 calls for each second. | Other values. A stream cannot get a different size later without an operator step. |
| O5 | A reader | No read grant and no export now (8.3). | A read grant for the exporter user now, so that a later export needs no NATS change. |
| O6 | Loss of Redis data | A counter for a full loss (8.1). | Nothing. Or the generation record for this lane too: a second KV bucket and about the work of SMA-821 again. |
| O7 | The line with the record path off | Each field except the client `runId` and a label that the registry did not confirm (7.3). | Each field, as part 1 says. The log test must then change. |
| O8 | Acceptance criterion 5 | The issue names "the existing setting for this failure". No such setting exists. The rule is fixed: the call goes on (3). | A new setting for a closed failure: a call fails when the record cannot be written. That is the different design that part 1, 11.3 names. |
| O9 | Many refused requests | Each refused request gives a record, as criterion 2 says. A caller can push out old records of its own org (12, point 10). | One record for each principal and each second for `RATE_LIMIT`, with a count. This changes criterion 2 and adds state. |
| O10 | A label that the registry does not know | In the record, if it matches the label pattern, as part 1 says (6.2). A caller can paste a secret there that matches the pattern. | Empty in the record, as the log does today. Then a search for labels is less visible. |
| O11 | Open streams at a deploy | Their records are lost (6.4). A later issue ends open streams at the stop signal, with a `stream_end` value `SHUTDOWN`. | This issue ends the open streams. Part 1 lists "no end of open streams" as a known risk (section 14, point 4), so this is more scope. |
| O12 | `GET /agents/{label}` | No record (6.1). A search for labels through this route leaves only the log line `agent call refused`. | A record for the descriptor too, with the operation `describe`. |
| O13 | An org that is not confirmed | The record goes to `_none` with `claimed_org_id` (6.5). A tenant does not see attempts of persons with no relation to it. | The record goes to the subject of the named org. Then each signed-in person can write there. |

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
