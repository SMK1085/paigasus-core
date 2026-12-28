# SMA-1038: External agents: the registry in the agent host, the gateway route and framework detection

- **Issue:** SMA-1038, "External agents: spec and ADR for the registry in the agent host, the gateway
  route and framework detection". Part 0 of SMA-1037.
- **Date:** 2026-12-28
- **Status:** draft for Gate 1, second round. Sven did not approve it. After the first round the
  owner asked for human approval of background jobs (8.10).
- **ADR:** ADR-0034 (the number was free on 2026-12-28). The draft text is in
  `2026-12-28-sma-1038-adr-0034-draft.md`. The page in Notion does not exist yet.
- **Follows:** SMA-852 (agent registry), SMA-799 and SMA-1001 (agents console), SMA-756 (MCP route),
  SMA-986 (sealed model credentials), SMA-972 and SMA-1036 (TLS to IAM)
- **Code base:** paigasus-core at `9b61d7e2`, paigasus-helikon at `6ced66e5`

Labels in this document:

- **[Sven]** is a decision by Sven, in his words or by a clear statement.
- **[Call]** is a decision by the author. It is open to correction at Gate 1.
- **[Confirm]** is a [Call] that Sven must confirm in words.
- **[Accepted]** is a [Call] that the coordinator of this work reads as accepted by Sven on
  2026-12-28. Sven saw the decision and its recommendation, and answered with one other point only.
  Sven did not accept each of these items in words. The coordinator states this reading to Sven.
- **[Read]** is a fact read in the source on 2026-12-28. Nobody ran the code.
- **[Assumed]** is not checked. The plan must check it before it builds on it.
- **[Pending SMA-1065]** depends on the spike SMA-1065. Its results did not exist when this text was
  written. Section 15 lists each such statement and the result that changes it.

This issue makes documents. It makes no product code. The sibling issues of SMA-1037 make the code,
and section 17 lists the changes that this document makes necessary in them.

## 1. Problem and intent

A developer runs an agent as a service of their own. The agent uses Helikon, Strands, LangGraph or a
different framework. Paigasus cannot register such an agent, cannot call it and cannot show it.

The intent has three parts:

1. An admin registers an external agent in `agents-console`, with a label and a URL.
2. A client calls the agent through the gateway. The gateway authenticates the caller, authorizes
   the call, writes an audit record with the limits of 11.3, and streams the answer.
3. Paigasus shows the framework of the agent. It detects the framework. The developer does not
   declare it.

Some choices are hard to change later: the shape of the registry record, the protocol between the
client and the gateway, and the way the agent trusts the gateway. This document and ADR-0034 make
these choices before code exists.

## 2. Goals, non-goals, anti-goals

**Goals**

- G1. Each open decision of SMA-1038 has an answer and a reason (section 3).
- G2. The registry record has a shape, and each code path that must know the kind has a name
  (section 5).
- G3. The contract between the gateway and the agent host is complete: RPCs, authentication,
  authorization, TLS, the cache and the start order (sections 6 and 7).
- G4. The agent route is complete for AG-UI: the order of the checks, the id binding, the limits and
  the errors (section 8).
- G5. The document says what the client and the agent see of each other, and what the audit record
  holds (section 11).
- G6. The document has a threat list (section 13).

**Non-goals**

- Product code, and captured fixtures. SMA-1065 owns each live run and each fixture.
- Hosting of the code of the developer.
- Discovery of agents from traffic (SMA-1062).
- More protocol research from documents. The research is complete (section 4).
- A caller identity that the gateway sends to the agent (section 9.4).
- A call from a hosted agent to an external agent as a tool.

**Anti-goals**

- A developer must adopt the Helikon runs protocol **[Sven]**.
- Paigasus supports each agent protocol **[Sven]**.
- A detected framework changes an authorization decision, a route, a limit or a grant.
- A hosted agent changes its behaviour, or an old client of `AgentService` sees a row that it cannot
  show.
- A missed kind check fails with no signal.
- The agent host makes a call to a tenant URL.

## 3. Decisions

The numbers are the numbers of SMA-1038. Other issues refer to them.

| No. | Decision | Answer | Label | Section |
|---|---|---|---|---|
| 1 | Home of the registry | Not IAM. The pages are in `agents-console`. | [Sven] | 5 |
| 1a | Service that stores the data | The agent host, in `agents/v1`. | [Accepted] | 5 |
| 2 | Delivery to the gateway | The gateway reads the routes from the agent host with one RPC, and keeps a cache for each org. | [Call] | 6, 7 |
| 3 | Protocol | AG-UI 1.0 first, A2A directly after it, pass-through with no translation. | [Accepted] | 4 |
| 4 | Trust between the agent and the gateway | A bearer credential for each agent. The agent host seals it to the gateway key. | [Call] | 9 |
| 5 | Service that probes | The gateway. It reports to the agent host. | [Call] | 10 |
| 6 | Authorization | Six new IAM actions and four new roles. See the table in 6.3. The narrow role for registration is [Accepted]. | [Call] | 6.3 |
| 7 | Private addresses | The rule of the MCP route, with a list of its own: `[[agents.private_target]]`. | [Call] | 8.6 |
| 8 | Console | `agents-console`. `gateway-console` gets no Agents page. | [Sven] | 12 |
| 9 | Identity of the agent | A registration can name one service account for model calls. `CheckPrincipalBind` guards it. | [Call] | 5.4 |
| 10 | Ids that are bound to the caller | A keyed hash for the AG-UI thread id. An owner record in Redis for the A2A ids. | [Call] | 8.4, 8.9 |
| 11 | Shape of the record | A kind on `agent`, a side table for the external fields, and a service of its own in the API. | [Accepted] | 5 |
| 12 | Audit of a registry change | A change record in the database of the agent host, in the same transaction, for external agents. | [Call] | 5.6 |
| 13 | Probe work | The agent host gives it. One RPC returns the due agents and claims them. | [Call] | 10.2 |
| 14 | Speed of a change | No event in the first version. A new call sees a change in at most 30 s, or 300 s while the agent host is down. | [Accepted] | 7.3 |
| 15 | Grants that name an agent | A grant holds the agent id. IAM computes the effective set. The gateway applies it. | [Call] | 6.4 |
| 16 | Scope of the gateway key | An API key cannot have the Root scope. The gateway services of the agent host do not use the key scope rule. The gateway uses a credential of its own for the agent host. | [Accepted] | 6.2 |
| S1 | Who can approve an interrupt of a run that a person started in the console (SMA-1072) | That person, on the call page. The agent host checks the person and stores the decision. | [Call] | 8.5, 8.10.11 |
| S3 | Who can approve an interrupt of a run that a job started | A person with the new role `agent_approver`, in `agents-console`. The job keeps the thread and sends the resume. The gateway refuses a resume that approves with no stored decision. An approval permits one resume. This is the default for each agent, and only a person can switch it off. | [Confirm] | 8.10 |
| S2 | Resume in the audit record (SMA-1072) | The record marks a run as a resume. It names the caller as each record does. | [Call] | 11.3 |
| A12 | `system` and `developer` messages | The gateway refuses them by default. Each agent has a switch. | [Call] | 8.3 |

## 4. Decision 3: the protocol

### 4.1 Input of the owner

**[Sven]** The solution must not force each developer to adopt the Helikon protocol. Paigasus cannot
support each protocol. The clients have this rank: the console, background jobs, other agents, then
people.

The owner did not confirm the protocol order in words **[Confirm]**.

### 4.2 Direction

- First: AG-UI 1.0, an HTTP POST with an SSE answer. It serves the console.
- Directly after it: A2A. It serves background jobs and agents. A2A is not a late extra, because
  AG-UI has no cancel request, no reconnect and no background run.
- MCP stays at `/mcp/{label}`.
- OpenAI Responses comes only on demand.
- Not planned: Chat Completions for agents, the LangGraph Agent Server API, AgentCore
  `/invocations` as a protocol of its own, IBM ACP, and the Helikon runs protocol on the agent route.
- The gateway passes the protocol through. It does not translate between protocols.
- The developer selects the protocol at registration. The detected framework never selects a route.
- One registration has one protocol and one URL **[Call]**. An agent that serves two protocols has
  two registrations with two labels. A record with a list of protocols is more complex in the route
  answer, in the credential and in the probe, and no client needs it now.

### 4.3 The strongest argument against the direction

Most comparable gateways selected A2A as their agent protocol, and AG-UI is a user-interface
protocol. The alternative is A2A only, or A2A first: one protocol for all clients, because the
console can use A2A too. SMA-1038 has no list of the gateways that the research compared, so this
document cannot name them.

The reasons for AG-UI first:

- The owner ranked the console first.
- AG-UI gives the console the text and the tool calls as events.
- An AG-UI adapter is about 10 lines for most frameworks. For LangChain and LangGraph, an A2A server
  is about 100 to 200 lines of code of the developer.
- A2A is split between version 0.3 and version 1.0. The official Rust SDK `a2a-lf` supports only 1.0.
  Helikon serves 0.3 **[Read]** (`runtime-agentcore/src/a2a/card.rs:38`).

If the ADR selects A2A first, SMA-1056, SMA-1070 and SMA-1071 come before SMA-1040, and SMA-1069
changes. Sections 5, 6, 7, 9 and 10 of this document do not change. Only section 8 changes.

### 4.4 Facts of the research: AG-UI

The research used specifications and source code. Nobody ran an agent.

- AG-UI is stream only.
- The client selects `threadId` and `runId`. The LangGraph adapter uses `threadId` as the checkpoint
  key. So two callers with the same value can share state.
- The client sends the message history, the tools and the state. The gateway cannot verify them.
- A client stops a run by closing the connection. AG-UI has no cancel request.
- Official adapters exist for Strands (Python), LangChain and LangGraph (Python,
  `ag-ui-langgraph`), CrewAI, Google ADK, LlamaIndex, the OpenAI Agents SDK (Python), Microsoft Agent
  Framework and Mastra. Pydantic AI has AG-UI built in. The Vercel AI SDK and LangGraph for
  TypeScript need server code of the developer.
- The community Rust crate `ag-ui-core` 0.2.0 does not have the outcome fields of 1.0. So the gateway
  uses types of its own **[Call]**.

Helikon **[Read]**, at `6ced66e5`, paths below `crates/paigasus-helikon-runtime-agentcore/src/agui/`:

- The AG-UI server is only in `paigasus-helikon-runtime-agentcore`. Its routes are
  `POST /invocations` (SSE), `GET /ws` (WebSocket) and `GET /ping` (`mod.rs:39-41`). The issue did not
  name the WebSocket route.
- The routes have no authentication.
- It emits `THINKING_TEXT_MESSAGE_*` events, which 1.0 retired. It has no `protocolVersion`.
- It has no interrupt and no resume. A deferred approval becomes a denial (`invoke.rs:185-194`).
- It accepts `system` and `developer` messages (`types.rs:85`).
- It makes a new session for each request, and it trusts the history of the client
  (`sse.rs:130-131`). It does not use `threadId` as a key.
- It cancels the run when the SSE connection closes (`sse.rs:144-146`, `:198`).
- Only `RUN_STARTED` and `RUN_FINISHED` hold `threadId` (`types.rs:105`, `:111`). The fields of the
  `CUSTOM` events were not all read.
- No answer header names Helikon or a version.

### 4.5 Facts of the research: A2A

- A2A 1.0 (2026-03-12) changed the method names. `message/send` is now `SendMessage`. An empty
  `A2A-Version` header means 0.3. The 1.0 names of the other methods are not verified.
- The frameworks are split between 0.3 and 1.0. So the version is pinned for each agent, and the
  gateway does not convert.
- The agent makes `taskId` and `contextId`. The client sends them back.
- A push notification configuration holds a callback address. The gateway refuses it (section 13).
- Helikon **[Read]**: the A2A server is only in the AgentCore runtime, in version 0.3. Its stream
  frames are bare events, not JSON-RPC responses (`a2a/rpc.rs:288-289`, SMA-1068). The card path is
  only `/.well-known/agent-card.json`.

### 4.6 Sources

- https://docs.ag-ui.com/spec/1.0/basic/transports/http-sse
- https://docs.ag-ui.com/concepts/interrupts
- https://github.com/ag-ui-protocol/ag-ui/tree/main/integrations
- https://a2a-protocol.org/latest/specification/
- https://github.com/a2aproject/A2A/blob/main/docs/whats-new-v1.md
- https://github.com/a2aproject/a2a-rs

## 5. The registry record (decisions 1, 9, 11, 12)

### 5.1 Approaches

**[Sven]** The owner thinks that the existing agent record should probably be extended. The owner
leaves the choice to the architecture decision.

Three shapes were compared against the code at `9b61d7e2`.

**A. Extend `agent` only.** A kind column, and the external fields as columns of `agent`. Each
hosted field stays, with an empty value for an external row. `AgentService` returns the two kinds.

**B. A separate record.** A table of its own, RPCs of its own, an id type of its own. No code path
of a hosted agent changes.

**C. A kind on `agent` and a side table, with a service of its own (chosen) [Call].** The row in
`agent` gives the id, the org, the name, the version, the times and the archive time. The table
`agent_external` holds the fields that only an external agent has. `AgentService` handles only hosted
rows. A new service `ExternalAgentService` handles only external rows.

| Point | A | B | C |
|---|---|---|---|
| Id and PRN type | one | two | one |
| Name space in an org | one | two | one |
| Archive logic and version logic | one | two | one |
| Change of the `agent` table and of the `inbox` table | yes | no | yes |
| SQL statements that must name the kind | each statement that reads `agent`, and the validation | 0 | 7 statements, and the database refuses an inbox of an external agent (5.5) |
| Old clients of `AgentService` | see new rows, need a default filter | no change | one change: a name can be taken by a row that `ListAgents` does not show |
| Validation of create and update | a branch for each kind in one function | no change | no branch: two services |
| A hosted agent that later gets a gateway route | a new design | a new design | a new design |

Reasons for C:

- It keeps what extension gives: one id type, one PRN type
  (`prn:pgs:agents::<org>:agent/<uuid>` **[Read]**, `paigasus-agent-host-core/src/ids.rs:11-29`), one
  name space, one archive flow and one version rule.
- It removes the largest cost of A. In A, `UpdateAgent` and `CreateAgent` need a branch for each kind
  in the validation, and an old console shows an external row with an empty Model cell and offers
  "Bind inbox" for it. In C, `AgentService` treats an external row as absent.
- A foreign key can enforce the kind (5.5). So the most dangerous missed check, an inbox for an
  external agent, fails in the database and not in silence.

Costs of C that the table shows:

- The one name space has a cost. `CreateAgent` answers `ALREADY_EXISTS` for a name that an external
  agent holds, and `ListAgents` does not show that agent. The error text must say that an external
  agent has the name.
- B has no migration risk for `agent` and `inbox`, and no statement that can miss a kind.
- None of the three shapes gives a hosted agent a gateway route. In C, the table check, the label
  rule and `ListAgentRoutes` cover external rows only.

If the owner gives more weight to "no change of a hosted code path" than to "one id type",
B is the alternative. The implementation issues do not depend on the choice, except SMA-1039.

### 5.2 Schema

Migration `m0016` **[Read: `m0015_add_timer_paused` is the last migration]**. SMA-1039 owns it.

`agent` gets one column:

- `kind text NOT NULL DEFAULT 'hosted'`, with `CHECK (kind IN ('hosted', 'external'))`.
- A table check: an external row has `model = ''`, `instructions = ''`, `tools = '{}'` and
  `egress_domains = '{}'`. The six context policy columns keep their defaults.
- `model` and `instructions` stay `NOT NULL`. The row mappers decode a `String` **[Read]**
  (`adapters/persistence/agent_registry.rs:210-211`), and they do not change.
- A second unique index for external rows: `(org_id, lower(name))` for rows with
  `kind = 'external'` and no archive time. The existing index `agent_org_name_active` stays. So a
  label is unique among all active agents of the org, and among external agents it is unique with no
  regard to case. A hosted agent "Support" and an external agent "support" can exist together. The
  code maps a conflict on each of the two indexes to `ALREADY_EXISTS`. Today it knows one index
  **[Read]** (`agent_registry.rs:288`, `:353`).
- A unique constraint on `(org_id, id, kind)`. It is the target of the foreign keys of 5.5.

`agent_external`, one row for each external agent, with the key `(org_id, agent_id)`. It has a
column `agent_kind` with the constant value `external`, and a foreign key on
`(org_id, agent_id, agent_kind)` to `agent`. So a side row for a hosted agent cannot exist.

| Column | Rule |
|---|---|
| `description` | Text, 0 to 512 characters, no control character. |
| `url` | The endpoint of the protocol. See 5.3. |
| `protocol` | `ag_ui` in the first version. `a2a` comes with SMA-1056. |
| `protocol_version` | Empty for AG-UI. `0.3` or `1.0` for A2A. |
| `enabled` | Boolean. The default at registration is true. |
| `allow_system_messages` | Boolean, default false (8.3). |
| `interrupt_approval` | `human` (the default) or `caller` (8.10.6). The issue N1 adds it. |
| `health_path` | Optional. It starts with `/`, and it has at most 256 bytes (10.1). |
| `route_generation` | A counter. See below. |
| `credential_blob`, `credential_generation` | The sealed credential and its counter (9). SMA-1045 adds them. |
| `model_principal_id` | Optional. The service account for model calls (5.4). SMA-1053 adds it. |
| `declared_framework` | Optional. A value that an admin sets (10.4). SMA-1050 adds it. |

`agent_observation`, exactly one row for each external agent: the health state, the detection result
and the probe times (10). The registration makes the row. A report of the gateway writes only this
table. So a report cannot change
`version`, `updated_at` or `route_generation`, and it cannot make a change record.

`agent_change`: the change record (5.6).

`route_generation` increases by one when the URL, the protocol, the protocol version, the enabled
flag, the switch `allow_system_messages`, the setting `interrupt_approval`, the credential or the
bound service account changes. The
gateway uses it to see a change of a route, and the audit record of a call holds it.

`version` stays the optimistic lock. Each write of an admin that changes a value increases it. An
archive does not increase it, as today **[Read]** (`agent_registry.rs:53`). A second archive of the
same agent changes nothing and writes no change record.

An archive of an external agent clears `credential_blob` and `model_principal_id` in its
transaction. So an archived agent keeps no secret, and a unique index on `model_principal_id` (where
it is not null) enforces the rule of 5.4.

Each new migration must change `REQUIRED_MIGRATION` in two places **[Read]**:
`rs/crates/libs/paigasus-egress-core/src/control.rs:25` and the literal at `control.rs:354-358`. The
test `the_sidecar_waits_for_the_last_migration` enforces the first one.

### 5.3 Label, name and URL

- The label is the value in the path `/agents/{label}`. Its rule is the rule of an MCP label
  **[Read]**: `[A-Za-z0-9_-]{1,64}` (`paigasus-kernel/src/tool_policy/name.rs:51-57`).
- The label is stored in `agent.name`. An external agent has no second name **[Call]**. The
  description gives the text for a person.
- The label cannot change after registration **[Call]**. A URL of the gateway holds it, and a rename
  needs a rule for the old label. To change a label, an admin archives the agent and registers a new
  one. The new agent has a new id. So an old grant does not apply to it (6.4), and each thread of
  the old agent is unreachable (8.4).
- An archived agent frees its label, as a hosted agent frees its name. `AgentService` has no restore
  **[Read]**, so an archived agent stays archived.
- The URL rule at registration is the rule of an MCP server URL **[Read]**: the scheme is `https` or
  `http`, a host is necessary, user info, a query and a fragment are refused, and the maximum is 2048
  bytes (`paigasus-iam/src/application/tool_policies/mcp_servers.rs`). The agent host checks the
  syntax only. The gateway checks the address (8.6).
- The URL is the full endpoint. For the Helikon AgentCore server it ends with `/invocations`. The
  gateway sends the POST to exactly this URL.
- The `health_path` is not a URL. The agent host refuses a value that starts with `//`, or that
  holds `\`, `?`, `#`, a control character or a dot segment. The gateway sets it as the path of the
  parsed origin, so it cannot change the host.
- An org has at most 50 active external agents by default, as it has at most 50 MCP servers. The
  setting is `[external_agents] max_per_org` in the agent host.

### 5.4 The service account of the agent (decision 9)

A registration can name one service account: the principal that the agent uses for its model calls
through the gateway.

- The agent host checks the write with `CheckPrincipalBind` and the credential of the caller, as
  `CreateInbox` does **[Read]** (`application/agents/mod.rs:242`).
- One service account belongs to at most one active external agent **[Call]**. Without this rule,
  a model call could belong to two agents. A unique index enforces it (5.2).
- `CheckPrincipalBind` permits the caller itself. For a different service account, the caller needs
  the rights of a key issue for that account **[Read]**
  (`paigasus-iam/src/application/key_issue_guard.rs:17-25`). So a CI job with the narrow role of 6.3
  can bind only its own service account.
- The value is used only for the header signal of the detection (10.3), and later for a view of the
  model calls of an agent. It is never an input of an authorization decision.
- Without this value, the header signal does not work for that agent. All other functions work.

### 5.5 The places that need a kind check (acceptance criterion 3)

**[Read]** Paths are below `rs/crates/services/paigasus-agent-host/src/adapters/persistence/` if not
given in full. The spec challenger read each SQL statement on `agent` on 2026-12-28.

**The database enforces the most important check [Call].** `inbox` gets a column `agent_kind` with
the constant value `hosted`, and a foreign key on `(org_id, agent_id, agent_kind)` to the unique
constraint of 5.2. So an inbox for an external agent cannot exist, also when a query misses its
filter. A run, a lease, an inbox event, an approval, a timer and a delivery all hang on an inbox. So
each statement that reaches `agent` through an inbox is safe by structure.

Statements that must name the kind. Each gets one test that fails when the filter is removed:

| No. | Statement | Change |
|---|---|---|
| 1 | `GET_AGENT_SQL` and the list statement of `AgentService` (`agent_registry.rs:37`, `:41-45`) | Add `kind = 'hosted'`. An external row is `NOT_FOUND` for `AgentService`. |
| 2 | `LOCK_AGENT_ROW_SQL`, the update statement and the archive statement (`agent_registry.rs:39`, `:47-53`) | Add `kind = 'hosted'`. |
| 3 | `LOCK_AGENT_SQL` of `CreateInbox` (`agent_registry.rs:398-425`) | Add `kind = 'hosted'`, so the answer is `NOT_FOUND` and not a foreign key error. |
| 4 | The macro `active_agent_join!` (`lease_store/mod.rs:55-72`) | Add `a.kind = 'hosted'`. The lease query, the lag metric and the pending metric use it (`lease_store/sampler.rs:31-42`). It is explicit only: the foreign key and the model filter already keep external rows out. |
| 5 | `ACTIVE_MODELS_SQL` (`agent_registry.rs:104`). `warn_unknown_models` (`:138`) and `log_agents_outside_host_org` (`main.rs:864`) use it. | Hosted rows only. Without it, each external agent gives one warning and, in an org that is not the host org, one error line at each start. |
| 6 | `GATEWAY_ORG_TAKEN_SQL` and the rule "one org has active agents on gateway models" (`agent_registry.rs:99-102`, `:155-161`, `:364`) | Hosted rows only. An external agent can be in each org. |
| 7 | Each statement of `ExternalAgentService` and of `AgentRouteService` | Add `kind = 'external'`. A hosted id is `NOT_FOUND`. |

One statement stays with no filter on purpose: the name conflict check of `CreateAgent`. It covers
the two kinds (5.1).

Statements that read `agent` and need no change, because they reach it through an inbox:
`agents.rs:16-19` (the definition for a run), `lease_store/mod.rs:80`,
`approval_store.rs:49,58,70,78,112`, `delivery_queue.rs:186`, `operator_store.rs:26,47,72,194,333`,
`operator_timer_store.rs:35`, `run_commit/approvals.rs:45`, `run_commit/commit.rs:97`,
`inbox_repository.rs:20-26`, and the egress proxy
(`rs/crates/services/paigasus-egress-proxy/src/store.rs:99-105`). One test proves the foreign key: a
direct insert of an inbox for an external agent fails.

The gateway org rule in the gateway selects by model. It needs no change.

A rule for later work goes into `rs/CLAUDE.md`: a new statement that reads `agent` and does not go
through an inbox names the kind.

### 5.6 The change record (decision 12)

Today the agent host writes one log line for a registry change **[Read]**
(`application/agents/mod.rs:407-416`). The `agent` table has no `created_by` column and no
`updated_by` column. A change of the URL of an external agent changes where calls go, and where the
credential goes. A log line is not durable, and an admin cannot read it.

**[Call]** The agent host writes a row to `agent_change` in the transaction of each change of an
external agent:

- time, org, agent id
- action: register, update, enable, disable, archive, set credential, clear credential, set declared
  framework, clear declared framework
- the PRN of the caller, the type of the credential (API key or OIDC), and the key id for an API key
- `version` after the change
- detail: the names of the changed fields. For a URL change, the old origin and the new origin, and
  a SHA-256 digest of the old URL and of the new URL. So a change of only the path shows as a
  change. The record holds no path, no credential and no blob.

Rules:

- **External agents only in the first version [Call].** Hosted agents keep their log line. A record
  for hosted agents needs a read RPC on `AgentService`, and this document does not change that
  service.
- `ExternalAgentService.ListAgentChanges` returns the rows of one external agent. The caller needs
  `ReadAgents` or `ManageExternalAgents`.
- The cost is more than one insert. The log line of today runs after the commit, in the application
  layer, and the registry port does not get the caller. The caller type holds no key id **[Read]**
  (`application/auth.rs:49-51`), but `IntrospectApiKeyResponse` has it. SMA-1039 must pass the
  caller and the key id into the transaction.
- The record is not an IAM audit event, and it does not go to NATS. The alternative was the two
  columns and the log line. They do not keep the old value, and they keep only the last writer.
- The rows have no retention rule in the first version.

## 6. The API of the agent host (decisions 2, 6, 15, 16)

### 6.1 Services

`ExternalAgentService` in `contracts/proto/paigasus/agents/v1/`, for admins and for the console:

- `RegisterExternalAgent`, `GetExternalAgent`, `ListExternalAgents`, `UpdateExternalAgent`,
  `SetExternalAgentEnabled`, `ArchiveExternalAgent`, `ListAgentChanges`.
- Later: `SetExternalAgentCredential` and `ClearExternalAgentCredential` (SMA-1045),
  `SetDeclaredFramework` (SMA-1050). Each needs `ManageExternalAgents`.
- The REST router of these routes calls `refuses_marked_write`, as the existing routers do
  **[Read]** (`adapters/http/auth.rs:81-88`).
- The REST routes are below `/v1/external-agents`, next to `/v1/agents`.
- `ExternalAgent` holds: agent PRN, org PRN, label, description, URL, protocol, protocol version,
  enabled, the switch, the health path, version, the times, `route_generation`, a flag "credential is
  set", the bound service account, and the observation (health and framework) as a read-only part.
- A caller with a read action but no manage action gets the URL without its path **[Call]**. The
  path can hold a name that says something about the deployment.

`AgentRouteService`, for the gateway only:

- `ListAgentRoutes(org)`. It returns the active, enabled external agents of the org: agent PRN,
  label, description, URL, protocol, protocol version, `route_generation`, the switch
  `allow_system_messages` and the setting `interrupt_approval`. The description is there for the descriptor of 8.1. Later the answer also
  holds the sealed credential and the bound service account. It holds no instructions, no model, no
  health state and no detection value. The answer has no pages: the limit of 5.3 keeps it small.
- `ClaimAgentProbes` (10.2).
- `ReportAgentObservations` (10.2).
- Later: `ListAgentModelPrincipals` (10.3, SMA-1053).
- Later: the five approval RPCs of 8.10.12.

`ExternalApprovalService`, for the approvers in the console (8.10.12).

`AgentService` does not change. `ListAgents` gets no kind field. An old client is correct with no
change.

A new capability `agents.external`: `CAPABILITY_AGENTS_EXTERNAL = 19` **[Read: the last value today
is `CAPABILITY_GATEWAY_CREDENTIAL_TEST = 18`, not 17 as the issue says]**. The agent host reports it
when `[iam]` is set. The external registry works with `worker.enabled = false` and with no model.

The `buf` breaking check has the mode `FILE` **[Read]** (`contracts/buf.yaml`). New services and new
messages pass it.

### 6.2 Authentication and authorization of the gateway (decision 16)

The gateway sends an IAM API key as `authorization: Bearer` gRPC metadata. The agent host
authenticates it with `IntrospectApiKey`, as it authenticates each caller **[Read]**
(`adapters/grpc/slot.rs:88-101`).

**A credential of its own for this link [Call].** The setting is
`[agents] host.service_credential_file`. It names a key of a service account that holds only the new
role `agent_gateway` at Root (6.3). It is not the credential of `iam.service_credential_file`.

- Reason: the IAM credential of the gateway also holds `ReadCompiledToolPolicies`, `ReadMcpServers`
  and `ReadModelRoutes` for each org **[Read]** (`paigasus-iam-core/src/authz/roles.rs:293`). The
  gateway would send it to the agent host each 15 s. The agent host runs hosted agents. A compromise
  of the agent host would then give the read rights of the gateway on the whole platform.
- The cost: one more service account, key and role grant in each deployment.
- The alternative is one credential for the two links. If the owner selects it, the two actions go
  to `tool_policy_reader`, and threat T7 names the agent host as a holder of that credential.
- A client certificate for the gateway was also considered. It needs a second identity system
  between two services of the platform, and IAM is the place for identities.

The issue asked if a deployment with more than one org needs a Root key. The code gives a different
answer **[Read]**:

- An API key cannot have the Root scope. Its scope is an organization, a team or a project
  (`paigasus-iam-core/src/tenancy.rs:141-145`, the check `ck_api_key_scope`).
- The agent host accepts an API key only when its scope is exactly the org of the request
  (`application/auth.rs:176-191`). The "Root" part of that rule can never match for an API key.
- So with the rule of today, one gateway can read the routes of one org only: the org of its key.

**[Call]** The RPCs of `AgentRouteService` do not use the key scope rule. They use only the IAM
decision:

- `ListAgentRoutes`: `IsAuthorized` for `ReadAgentRoutes` on the PRN of the org.
- `ClaimAgentProbes` and `ReportAgentObservations`: `IsAuthorized` for `ReportAgentObservations` on
  the Root node. A claim changes rows, so it needs the write action.
- `ListAgentModelPrincipals`: `IsAuthorized` for `ReadAgentRoutes` on the Root node.
- The five approval RPCs of 8.10.12: `IsAuthorized` for `RecordAgentInterrupts` on the Root node.

The role holds these actions at Root. So one gateway serves each org, as it does for models and for
MCP servers. The key scope rule stays for each other RPC of the agent host.

**[Read]** `IsAuthorized` never reads the key scope. The actor comes from the principal
(`paigasus-iam/src/adapters/grpc/authz.rs:255-285`), and Cedar gets the principal, the action and the
resource (`adapters/authz/cedar_authorizer.rs:185-274`). The role template is
`resource in ?resource`, with Root in the schema (`paigasus-iam-core/src/authz/roles.rs:506`). So a
grant at Root permits the action on each org and on the Root node. The spec challenger read this.
Nobody ran it, so SMA-1063 starts with a test of it.

Two results of this:

- The key scope rule is the only place where the agent host uses the scope of a key. For the RPCs
  of `AgentRouteService`, a key of each principal with the Root grant reads the routes of each org,
  whatever the scope of the key is. The Root grant is the control.
- The self-query of the agent host builds only an org PRN today **[Read]**
  (`application/auth.rs:171-174`). The query on the Root node is new code.

Cost: each call of the gateway costs two IAM RPCs in the agent host, and the agent host has no cache
for them **[Read]** (`adapters/http/auth.rs:21`). The gateway makes one `ListAgentRoutes` call for
each active org and refresh period, and one claim call and one report call for each probe period.
Claims and reports are batches for this reason.

### 6.3 IAM actions and roles (decision 6)

All actions and roles stay in IAM. `STARTER_POLICY_REVISION` goes from 16 to 17 **[Read: it is 16]**.

IAM sorts each action in two exhaustive matches **[Read]**: `is_write` and
`refused_for_agent_egress` (`paigasus-iam-core/src/authz/action.rs:346`, `:425`). A write action is
refused in an archived org. The table gives the class of each new action.

| Action | RPCs | Write | Refused for agent egress | Role that holds it |
|---|---|---|---|---|
| `ReadAgents` (exists) | Get and list of the two services, `ListAgentChanges` | as today | as today | `agent_admin`, `org_admin` (as today) |
| `ManageAgents` (exists) | The writes of `AgentService`. No change. | as today | as today | `agent_admin` |
| `ManageExternalAgents` (new) | Each write of `ExternalAgentService`, the credential RPCs, the declared framework. It also permits get, list and `ListAgentChanges` of external agents. | yes | yes, as `ManageMcpServers`: it selects where a call goes | `agent_admin`, and the new role `external_agent_registrar` (scope: org) |
| `InvokeExternalAgent` (new) | The routes below `/agents` of the gateway | yes, as `InvokeModel` and `InvokeMcpTool` | as `InvokeMcpTool` | The new role `agent_user` (scope: org, team or project) |
| `ReadAgentRoutes` (new) | `ListAgentRoutes`, `ListAgentModelPrincipals` | no | yes | The new role `agent_gateway` (scope: Root) |
| `ReportAgentObservations` (new) | `ClaimAgentProbes`, `ReportAgentObservations` | yes | yes | `agent_gateway` |
| `RecordAgentInterrupts` (new) | The five approval RPCs of `AgentRouteService` (8.10.12) | yes | yes | `agent_gateway` |
| `DecideAgentApprovals` (new) | `ListAgentApprovals`, `GetAgentApproval`, `DecideAgentApproval`, and the selection of `caller` (8.10.6) | yes | yes | The new role `agent_approver` (scope: org) |

- **A narrow role for registration: yes [Call].** `agent_admin` also holds `ManageAgents`,
  `ManageCredentials` and `ReadCredentials` **[Read]** (`roles.rs:302`). A CI job or an agent that
  registers itself (SMA-1049) must not be able to change the instructions of a hosted agent or the
  credential vault. `external_agent_registrar` holds only `ManageExternalAgents`.
- The limits of this role: its holder can change the URL and the credential of each external agent
  of the org. A right for one agent is not in the first version.
- `agent_user` follows `gateway_user` and `mcp_user`. `org_admin` holds none of the three **[Read]**.
  A person who wants to use the call page needs `agent_user`.
- `agent_gateway` is for the link of 6.2 only.
- `agent_approver` is for the human approval of 8.10. `agent_admin` does not hold
  `DecideAgentApprovals` **[Call]**: a person who can change the URL of an agent is not
  automatically a person who approves its tool calls.
- `ReadAgents` is not correct for the gateway, because it also gives the instructions of each hosted
  agent.

### 6.4 Grants that name an agent (decision 15)

SMA-1048 builds this part. It is not in the first slice. This document decides two points.

- **The id.** A grant holds the agent id (the UUID of the agent PRN). It does not hold the label.
  A label can be free again after an archive. The id is never used again.
- **The service that computes.** IAM stores the grants and computes the effective set for a subject,
  with the rule of the tool grants **[Read]**: the intersection along the chain org, team, project,
  key (`paigasus-iam-core/src/tool_grant/effective.rs:20`). The gateway reads the set with its service
  credential and applies it after the role check.

Consequences:

- IAM does not check that an id exists. The screen that writes a grant reads the agents from the
  agent host and sends ids.
- A grant can hold the id of an archived agent. That has no effect, because the route answer does not
  hold an archived agent, and an archived agent cannot come back. No clean-up is necessary.
- An agent that a grant removes gives the same 404 as an unknown label.
- As for the tool grants, a grant applies to API key traffic. A person with an OIDC token has the
  scope of the org **[Read]** (SMA-917, non-goals).
- With no grant row, the behaviour is the behaviour of the first slice: the role decides.

## 7. The gateway reads the registry (decisions 2, 14)

### 7.1 Settings

A new group `[agents]` in the gateway config **[Read: no such group exists today]**:

| Key | Meaning |
|---|---|
| `enabled` | Default false. When false, no route below `/agents` exists. |
| `host.grpc_addr`, `host.tls`, `host.call_timeout_ms` | The agent host. The shape and the rules are those of `[iam]` (7.2). |
| `host.service_credential_file` | The credential for the agent host (6.2). |
| `denied_targets` | Hosts and CIDR ranges that no agent URL can use (8.6). |
| `extra_ca_bundle_path` | More CA certificates for `https` agents, as `[mcp]` has. |
| `thread_key_file` | The key of the thread id binding (8.4). Necessary when `enabled` is true. |
| `private_target` | A list, as `[[mcp.private_target]]` (8.6). |
| Limits | See 8.7. |
| `probe.enabled` | Default true (10). |

`[agents] enabled = true` does not need `[tool_policy]`. It uses `[limits]` for the request rate, as
the MCP route does.

### 7.2 TLS

- The gateway uses the rule that it has for IAM **[Read]** (`config.rs:944-957`): the mode `tls`
  needs an `https://` address (SMA-1036), and the mode `loopback_insecure` needs a loopback host.
- The gRPC listener of the agent host has no TLS today **[Read]** (`main.rs:315-323`). The target is
  SMA-1064. The TLS listener code of IAM is inside the IAM service crate **[Read]**
  (`paigasus-iam/src/adapters/grpc/tls/`), so SMA-1064 must move it to a library first.
- Until SMA-1064 is done: a forwarder container in the gateway pod listens on loopback, and the
  service mesh encrypts the link between the pods. The homelab does this for IAM. Do not add a third
  TLS proxy.
- The chart does not deploy the gateway backend **[Read]** (`charts/paigasus/templates/_helpers.tpl:100-101`).
  So the chart gets no values for this link in SMA-1037.

### 7.3 The cache

- One entry for each org. The gateway loads it on the first call for that org.
- The values follow the model route cache **[Read]** (`application/model_routes/cache.rs:58-70`):
  refresh 30 s, maximum stale time 300 s, idle eviction 3600 s. They are constants in the first
  version, as they are for models.
- The load timeout is 3000 ms, not the 1000 ms of the model routes **[Call]**. A load makes the
  agent host call IAM two times and read its database. A model route load is one call to IAM.
- The cache fails closed. It has no open mode.
- The label lookup ignores case, as the MCP lookup does.
- An answer `UNIMPLEMENTED` of an old agent host is "registry not available".

**No event in the first version [Call] (decision 14).** The agent host publishes no event for a
change of an agent **[Read]**, and the NATS grant of the gateway covers only `iam.policy.>`
**[Read]** (`ops/nats/subjects.env`). The limits are these three numbers together:

| Case | Time until a change applies |
|---|---|
| A new call, agent host up | at most 30 s |
| A new call, agent host down | at most 300 s |
| A stream that is open | The gateway ends it at the next refresh that shows the change: at most 30 s, or 300 s. Without this rule, the limit would be the stream time of 3600 s. |

- The changes are: disable, archive, a new URL, a new credential, a removed credential, and each
  other change of `route_generation`.
- **The gateway ends open streams of a changed route [Call].** When a refresh shows that a route is
  gone or has a new `route_generation`, the gateway ends each open stream of that route with a
  `RUN_ERROR` event and the reason `agent-route-changed`. SMA-1043 builds it. The first slice does
  not have it, so there the limit of an open stream is the total stream time.
- The removal of the role `agent_user` from a caller does not end an open stream. That is equal to
  the model routes.

An event needs a publisher in the agent host, a new subject, a new grant and a NATS connection of the
gateway. The homelab gateway has no NATS connection for IAM events. If the owner does not accept
30 s for a disable, a new issue adds the event. The contract of 6.1 does not change then.

### 7.4 When the agent host is down

- An entry that is younger than the maximum stale time serves calls.
- An older entry, or no entry, gives 503 `agent-registry-unavailable`. It does not give 404.
- An admin cannot change the registry. `agents-console` shows its "unavailable" state, which exists.
- The gateway drops observation reports. It does not keep them in a queue.
- For an agent with `human`: each run of a job, each run that reaches an interrupt, and each
  `resume` fail (8.10.3, 8.10.4). The old cache entry does not help for them.
- **An agent host with the worker on does not come back while its permission probe fails
  [Read].** The probe runs before the gRPC services start (`main.rs:1032`, then `:1082-1096`), and it
  fails when the gateway, NATS or the gateway key of the agent host fails. So in that state the
  registry is down too, and after 300 s each agent call gives 503. An agent host with
  `worker.enabled = false` does not have this dependency. This document does not change the boot of
  the agent host. Section 14 names the risk.

### 7.5 The start order, and the tests that prove it (acceptance criterion 9)

The order has one direction:

- **The gateway starts first. It needs nothing from the agent host, not even a DNS answer.**
- **The agent host with the worker on needs the gateway [Read].** Its permission probe calls
  `GET /v1/agent-tool-calls/screen`, and a failure stops the boot
  (`adapters/permissions/probe.rs:143-149`). An agent host with the worker off needs only IAM and its
  database.

Rules for the gateway:

1. The gateway connects to the agent host lazily, as it connects to IAM **[Read]**
   (`adapters/iam/client.rs:393-408`).
2. `/readyz` does not check the agent host. Today it checks only IAM **[Read]**
   (`adapters/http/mod.rs:408-420`).
3. The gateway checks the `[agents]` settings at the start. A bad TLS file, a bad key file or a
   missing credential file stops the start.
4. **A host name of the agent host that does not resolve does not stop the start [Call].** Today
   each dependency name that does not resolve stops the gateway after three attempts **[Read]**
   (`runtime.rs:786-803`), and the MCP clients and the model clients use one list builder
   (`config.rs:1045-1099`). If the agent host were in that list with that rule, an optional feature
   could stop all model traffic at a restart. So the agent host address has a rule of its own:
   - The gateway tries the lookup again in the background.
   - Until the name resolves, the agent client makes no call, and each route below `/agents` gives
     503 `agent-registry-unavailable`. The deny list of 8.6 is not complete before that time.
   - Model routes and MCP routes do not depend on it.

Tests:

- **T1, in the gateway crate.** Start the gateway with `[agents] enabled = true` and an address that
  resolves and refuses connections. Assert: the process starts, `/readyz` is 200 with a fake IAM, and
  `POST /agents/x/ag-ui` gives 503 `agent-registry-unavailable`. Then start a fake agent host on that
  address. Assert: the same call gets to the fake agent with no restart of the gateway.
- **T2, in the gateway crate.** Start the gateway with a host name that does not resolve. Assert:
  the process starts, `/readyz` is 200, a model call works, and an agent call gives 503.
- **T3, in the agent host crate.** The existing boot test with the worker on and a gateway that
  answers the screen route passes with the external registry on. This shows that the new code adds no
  new boot dependency.

The chart cannot prove the cold start of the two services together, because it does not deploy the
gateway. The homelab part (SMA-1042) is the first place where the two start together. Its acceptance
gets one line: delete the two pods at the same time, and the two become ready.

### 7.6 Rollout, version skew and rollback

Four parts change: IAM, the agent host, the gateway and the console.

- **Order:** IAM (the new actions and roles, policy revision 17), then the agent host (`m0016`),
  then the gateway with `[agents] enabled = false`, then the console, then `[agents] enabled = true`.
- A new agent host with an old IAM asks for actions that IAM does not know. Each new RPC then
  answers "not permitted". Hosted agents are not affected.
- A new gateway with an old agent host gets `UNIMPLEMENTED`. The agent routes give 503
  `agent-registry-unavailable`.
- A new console with an old agent host sees no capability `agents.external` and shows no section.
- `[agents] enabled = false` is the stop switch of the feature.
- **A rollback of the agent host after `m0016` is not possible without a database restore.** An
  older agent host does not start after a newer migration. That is the behaviour of each earlier
  migration.

## 8. The agent route of the gateway (decisions 7, 10)

SMA-1040 builds the first part. SMA-1043 adds the limits for long streams, the final error event and
the interrupts.

### 8.1 Routes

- `GET /agents/{label}`: a descriptor that the gateway makes. It holds the label, the description,
  the protocol, and the paths of the gateway. It holds no address of the agent and no framework. The
  gateway takes the description from the route answer of 6.1. The caller needs
  `InvokeExternalAgent`, as for a run.
- `POST /agents/{label}/ag-ui`: an AG-UI run. The answer is an SSE stream.
- Later: `POST /agents/{label}/a2a` (SMA-1056), and a card that the gateway makes (SMA-1071).
- The gateway serves no WebSocket for an agent.

The gateway has no CORS support **[Read]**, so a browser cannot call these routes. The console calls
them from its server (12).

### 8.2 The order of the checks

1. Authentication, as on each route **[Read]** (`adapters/http/auth.rs`): an API key or an OIDC
   access token as the bearer value. A person gives the org with the header `paigasus-org`.
2. The org of the scope. No org gives 404.
3. Authorization: `IsAuthorized` for `InvokeExternalAgent`, with the credential of the caller, on the
   scope of the key or on the org of the person. This is the pattern of the MCP route **[Read]**: the
   label is not a part of the resource. Grants limit the agents later (6.4).
4. The request rate limit of `[limits]`.
5. The route lookup in the cache. Then, with SMA-1048, the grant check.
6. The body: the size limit, the JSON parse and the input rules (8.3).
7. The thread id binding (8.4).
8. The call to the agent, through the egress guard (8.6).

### 8.3 The run input

**The gateway parses the body and sends the serialized form of the parsed value [Call].** It does
not edit the raw text.

- A duplicate key gives 400, at the top level and in each message. With a raw edit, the gateway and
  the agent could read different values of `threadId` or of `role`, and that would go around the
  binding and the role rule.
- Numbers keep their text form.
- The gateway changes only `threadId`. Each other field passes with its value: `runId`,
  `parentRunId`, `state`, `tools`, `context`, `forwardedProps`, `resume` and fields that the gateway
  does not know **[Pending SMA-1065]** (P15).
- `threadId` and `runId` must be text with 1 to 256 bytes. Else the answer is 400.
- **`system` and `developer` messages (acceptance criterion 12) [Call].** The role of each message
  must be in a list: `user`, `assistant`, `tool`, and the other roles of AG-UI 1.0 that are not
  `system` or `developer`. SMA-1040 reads the list in the specification. A different role gives 400
  `agent-input-refused`. The switch `allow_system_messages` of the agent adds `system` and
  `developer` to the list. The default is off.
  - Reason: the caller controls the history. A `system` message is the strongest way to change the
    instructions of an agent that trusts the history. Helikon accepts it **[Read]**.
  - The rule does not make the history safe. A caller can forge `assistant` and `tool` messages, and
    an adapter can put `context` or `state` into its prompt. The guide (SMA-1061) must say: an agent
    must not use the message history, the context or the state for an authorization decision.
- The gateway does not check the order of events, and it passes event types that it does not know.

### 8.4 The thread id (decision 10, acceptance criterion 11)

The agent sees one credential, the credential of the gateway. So the agent cannot tell two callers
apart, and `threadId` selects stored state at the agent.

**[Call]** The gateway replaces `threadId` in the run input by a bound value:

```
bound = HMAC-SHA256(key, "paigasus-agui-thread-v1" | org | principal | agent id | threadId)
```

- Each part has a length prefix of 4 bytes, big-endian, as the seal context has **[Read]**
  (`paigasus-model-seal/src/aad.rs:34-66`). So two different inputs cannot give the same byte string.
- `org`, `agent id` and `principal` are UUIDs, each as 16 raw bytes. `threadId` is the UTF-8 text
  of the client. The tag is ASCII text.
- **The principal of an API key is its service account, not the key [Call].** The gateway has the two
  values **[Read]** (`domain/mod.rs:19-38`). With the service account, a new key keeps the threads,
  and two keys of one service account share them. For a person, the principal is the user.
- The gateway sends the first 128 bits of the result, with the version bits and the variant bits of
  a UUID version 8, written as a UUID in lower case **[Call]**. A UUID is the form that a framework
  expects most often for a thread id **[Pending SMA-1065]** (P2).
- SMA-1040 adds one test vector to this section before it merges. A later change of the encoding
  loses each thread.
- An application that serves many end users with one service account gets no separation between its
  end users from the gateway. Its thread ids must be values that nobody can guess. The guide must
  say it.
- The same caller with the same `threadId` gets the same value. So stored state, and the resume of
  an interrupt, work for that caller.
- A different caller gets a different value. So two callers cannot share state.
- The gateway stores nothing. So this works with more than one replica.

**The key.** `[agents] thread_key_file` names a file with exactly 32 raw bytes, the format of a model key file. All replicas need the same
key. The gateway reads it at the start, and a missing file stops the start.

- A change of the key makes each old thread unreachable. A second key for a rotation period does not
  help, because the agent stored the state below the old value. The runbook must say this. The first
  version has no rotation procedure.
- An attacker with the key and the ids of a victim can compute the bound value. That alone gives no
  access: the attacker also needs a way to send it to the agent, and the gateway always computes the
  value itself.

**The way back.** In each event of the answer, the gateway replaces a top-level field `threadId`
whose value is the bound value by the original value **[Call]**. For Helikon these events are
`RUN_STARTED` and `RUN_FINISHED` **[Read]**. The gateway does not change `state`, text, tool
arguments or nested fields, for example a copy of the input in `RUN_STARTED` **[Pending SMA-1065]**
(P1).

`runId` and `parentRunId` pass with no change **[Call]**. It is not known if an adapter uses one of
them to select stored state **[Pending SMA-1065]** (P4).

The agent logs a value that the client does not know. The audit record of a call holds the bound
value (11.3). So an operator can connect a log line of the agent to a caller.

### 8.5 Interrupts and resume (SMA-1072, point S1)

- The interrupt outcome of a run and the `resume` input pass with no change of their content
  (SMA-1043).
- **Only the caller who started the run can send its resume.** This is a result of 8.4: a different
  caller gets a different thread at the agent, so the agent finds no open interrupt.
- **The caller who sends the resume is not always the one who decides.** The first draft of this
  document let each caller answer its own interrupt. The owner did not accept that for background
  jobs: a job that answers its own interrupt is an automatic approval. Section 8.10 has the design.
- For a run that a person started in the console, that person decides and resumes on the call
  page, as SMA-1072 says. A second person cannot answer that interrupt.
- The first slice refuses each `resume` (8.10.6).
- These rules are correct only if the agent finds an interrupt through the thread **[Pending
  SMA-1065]** (P5, P15). If an adapter resumes with an interrupt id alone, a caller who learns the id
  of a different caller can answer that interrupt. Section 15 says what changes then.
- The exact fields of an AG-UI 1.0 interrupt and of `resume` are not verified. SMA-1043 must read
  them in the specification before work starts.

### 8.6 The call to the agent and the address rule (decision 7)

- The gateway has a client of its own for agents, built as the MCP client is **[Read]**
  (`adapters/egress_guard.rs:70-132`): no proxy, no redirect, and a resolver that filters each
  address before the connection (`paigasus-net-guard/src/resolver.rs:61-72`). A 3xx answer is an
  error.
- **Private addresses [Call].** By default, the gateway calls only `https` URLs at global addresses.
  A new list `[[agents.private_target]]` names an org and CIDR ranges. For that org, `https` and
  `http` to these ranges are permitted. The struct and the validation are those of
  `[[mcp.private_target]]` **[Read]** (`config.rs:1243-1260`).
  - The list is separate from the MCP list and the model list. A range that is right for an MCP
    server is not automatically right for an agent.
  - An agent in the same cluster needs an entry. The homelab needs one.
- The dependencies of the gateway are always refused, also inside a private target **[Read]**. The
  address of the agent host joins this list.
- **That list holds only the addresses that the configured names resolve to [Read]**
  (`runtime.rs:737-740`, `config.rs:1064-1086`). With a forwarder on loopback (7.2), it holds
  loopback, and not the real address of IAM or of the agent host. With a Service name, it holds the
  ClusterIP and not the pod addresses. So inside a private target, a tenant admin could register the
  real agent host or IAM as an agent, and the health probe would show which addresses answer.
- **So a new setting `[agents] denied_targets` names hosts and CIDR ranges that no agent URL can use
  [Call].** The operator puts the real addresses of the platform services there. The gateway writes
  a warning at the start when a dependency is on loopback, a private target exists, and this list is
  empty. The runbook must say: give an org the smallest range, and never the pod range or the Service
  range of the cluster.
- **A credential over plain `http` [Call].** `http` is possible only inside a private target. The
  gateway sends the credential of an agent there too. The operator named the range, and a service
  mesh usually encrypts such a link. Threat T3 names the rest risk.
- The request to the agent holds: the method POST, the body with the bound thread id,
  `content-type`, `accept: text/event-stream`, a `user-agent` of the gateway, and the credential of
  the agent when one is set (9). It holds no `Authorization` of the caller, no cookie, no
  `paigasus-org`, and no forwarded address.
- The answer must have the status 200 and the type `text/event-stream`.

### 8.7 Limits

The first slice (SMA-1040) has a request size limit, one total stream time and one event size limit.
SMA-1043 adds the others. The defaults follow the MCP route **[Read]** (`config.rs:1142-1177`) where
no reason for a different value exists.

| Setting in `[agents]` | Default | Note |
|---|---|---|
| `max_request_bytes` | 4 MiB | An AG-UI input holds the full history. The MCP value is 1 MiB. |
| `connect_timeout_ms` | 5000 | |
| `first_byte_timeout_ms` | 30000 | The value of the model routes. **[Pending SMA-1065]**: an agent can work for a long time before its first byte, and a keep-alive cannot start before the answer headers. |
| `sse_idle_timeout_ms` | 600000 | **[Pending SMA-1065]**. It must permit a silent run of 5 minutes. |
| `keepalive_secs` | 15 | The gateway sends an SSE comment to the client when the agent is silent. |
| `sse_max_stream_secs` | 3600 | |
| `max_event_bytes` | 4 MiB | |
| `max_streams_per_org`, `max_streams_per_principal` | 100, 10 | A refusal is 429. |

When the client closes the connection, the gateway closes the connection to the agent in less than
1 s. AG-UI has no other way to stop a run. It is not verified that each adapter then stops the agent
**[Pending SMA-1065]**.

### 8.8 Errors

The error model is ADR-0019.

| Case | Answer |
|---|---|
| `[agents]` is off | The route does not exist: a plain 404. |
| No credential, or a bad credential | 401 |
| The caller does not hold `InvokeExternalAgent` | 403 |
| The label is unknown, disabled, of a different org, of a different protocol, or removed by a grant | 404 `agent-not-found`, the same answer for each case |
| The registry is not available | 503 `agent-registry-unavailable` |
| A bad run input | 400 `agent-input-refused` |
| A `resume` that the approval record does not permit (8.10.9) | 409 `agent-approval-pending`, 409 `agent-approval-expired`, 409 `agent-approval-missing`, 409 `agent-approval-used`, 403 `agent-approval-denied` |
| A body with `resume`, before the approval record exists (8.10.6) | 400 `agent-input-refused` |
| The approval record is not available, has too many open rows, or the arguments are too large | 503 `agent-approval-unavailable`, or a `RUN_ERROR` event with `agent-approval-unavailable`, `agent-approval-limit` or `agent-approval-too-large` at an interrupt |
| A limit of open streams, or the request rate | 429 |
| The agent refuses the credential of the gateway (401 or 403) | 502 `agent-credential-refused` |
| The agent is not reachable, the address is refused, a redirect, a status that is not 200, or an answer that is not SSE | 502 `agent-unavailable` |
| The stream breaks, a limit ends it, the route changes (7.3), or an event is too large, after the first byte | A `RUN_ERROR` event that the gateway makes, with a reason code, then the end of the stream |

Each new code gets an entry in `contracts/proto/paigasus/common/v1/error.proto`.

The gateway never sends an error body of the agent to the client. How an adapter shows an error
before the first event is not verified **[Pending SMA-1065]**.

### 8.9 A2A ids (decision 10, acceptance criterion 11)

SMA-1056 and SMA-1070 build this part.

The agent makes `taskId` and `contextId`. So a hash of a client value is not possible.

**[Call]** The gateway keeps an owner record for each id:

- When an answer or a stream frame holds a `taskId` or a `contextId` that the gateway does not know,
  the gateway writes the record before it sends the frame to the client. The record holds the org,
  the principal (as in 8.4) and the agent id.
- For each request that holds a `taskId`, a `contextId` or an entry of `referenceTaskIds`, the
  gateway checks the record. An id of a different owner gives the error that an unknown task gives.
- The store is Redis, with a setting of its own: `[agents.a2a] redis_url`. The gateway already uses
  Redis for limits, for the tool history and for the decision log **[Read]**, each with a URL of its
  own. The issue says that the gateway has no shared Redis setting: that is correct only for one
  common setting.
- A record lives 30 days after its last use. The setting is `[agents.a2a] owner_ttl_secs`.
- When the store is down, an A2A call gives 503. The check never fails open.
- The first version permits send, stream, get, cancel and subscribe. It refuses a push notification
  configuration.
- A task that needs input uses the approval record of 8.10.9.

The alternative was a sealed id: the gateway gives the client an id that holds the owner, and stores
nothing. It was not chosen. The gateway would have to replace ids in each request and in each frame,
in the two directions, which is a translation of the protocol. An id of the agent in text or in an
artifact would stay unsealed.

### 8.10 Human approval of an interrupt (point S3)

The owner asked for this part on 2026-12-28 **[Sven]**: "one thing that needs to be addressed is how
we will have human approval for background jobs". Background jobs are the second client in the rank
of the owner.

#### 8.10.1 What exists for hosted agents

**[Read]** The agent host has approvals for hosted agents (SMA-795, SMA-954):

- The table `pending_tool_call` (`m0013`). Each row needs an inbox, a thread and a run of the agent
  host. It has no principal column: the approver is the principal of the inbox.
- Only the inbox principal can decide, as an OIDC user with a token of an approver client
  (`approvals.approver_clients`), with no agent egress marker, and as a member of the org
  (`application/approvals.rs:675-738`). No IAM action is checked. An API key is refused.
- **A hosted agent whose inbox principal is a service account gets a denial with no question**
  (`adapters/approvals/gate.rs:206-209`: "only a user can approve"; a unit test covers it). So the
  platform has no human approval for a background job today, also not for hosted agents.
- The gate also denies when the approver has no delivery channel (`gate.rs:214-216`), and when the
  arguments cannot be hashed safely (`gate.rs:211`).
- The decision binds to `args_hash`: SHA-256 over the RFC 8785 text of the arguments
  (`adapters/approvals/hash.rs:15-22`). The host compares the hash again before the call
  (`gate.rs:157-168`). The host can do that because it runs the tool.
- The approver sees a text that the host writes, the tool name, and the arguments after a redaction
  and a cut (`m0013:5-6`, `application/worker/deferred.rs:46`).
- An approval permits one call: the row goes to "executing" and then to "resolved", or to an
  unknown outcome.
- The row keeps `decision`, `decided_by` and `decided_at`. It is durable. A second decision of the
  same person with the same value gets the same answer, and each other second decision is refused
  (`application/approvals.rs:652-667`).
- The outbox sends an `approval_request` to the channels of the inbox principal. An outbox message
  needs an inbox, a run and a principal (`m0009`).
- No RPC lets a caller with an API key read the state of an approval.
- The gateway has no database (`config.rs:28-30`). Its decision log can drop a record, and no store
  of the gateway fails a request when the store is down.
- **An OIDC token is not proof of a person.** The gateway type is named `Oidc` and not `User`,
  because "an OIDC bearer can belong to a machine client" (`domain/mod.rs:17-18`). IAM stores each
  OIDC principal as a user.

What this design uses again: the hash function and its guard, the redaction, the names of the
states, the rule of one use, the rules for an approver (OIDC, an approver client, no agent egress
marker, a member of the org), the rule for a second decision, the conditional update with the clock
of the database, the time-to-live setting, the display components of the console, and the
approvals page.

What it cannot use again: the table (its three foreign keys), the rule "the inbox principal
decides", the second hash compare before the call, and the outbox as it is.

#### 8.10.2 Approaches

**A. The decision is separate from the resume (chosen for AG-UI) [Confirm].** The platform stores a
pending approval when a run stops with an interrupt. A person decides in the console. The job keeps
the thread, learns the decision, and sends the resume. The gateway forwards a resume only when a
stored decision permits it.

**B. The platform sends the resume for the job.** After the decision, the gateway starts the run
with `resume` itself, with the bound thread id of the job.

**C. The approver gets the thread.** The gateway computes the bound thread id of the job for the
approver, and the approver resumes on the call page.

**D. Each caller answers its own interrupt.** The first draft. The owner did not accept it.

| Point | A | B with AG-UI | B with A2A | C |
|---|---|---|---|---|
| Who gets the answer of the resumed run | the job, on its connection | nobody. AG-UI has no background run, so the platform must store the stream for the job. | the agent keeps the task, and the job reads it later | the approver, not the job |
| Content that the platform stores | the tool name and the arguments, cut | also each answer of a resumed run | the tool name and the arguments, cut | the tool name and the arguments, cut |
| The approver sees the thread | no | no | no | yes |
| Who the call record names as the caller of the resume | the job, and it is true | the job, but the platform sent it | the job, but the platform sent it | the approver |
| The job must poll, have a schedule, and keep the thread id and its messages until the decision | yes, for up to 72 h | no | no | no |
| The agent gets the resume directly after the decision | no | yes | yes | yes |
| The platform holds a way to call an agent with the identity of a job | no | yes | yes | no |
| The gateway must build a resume value | no. It must read one (P16). | yes (P16) | yes | no |

Each of A and B can check the rights of the job at the time of the resume. That is not a
difference.

A wins for AG-UI, for these reasons:

- The job gets its result on the connection that it opened. B needs a store for run answers, with
  content, sizes and a keep time. The platform has no such store, and "the platform does not store
  message content" is a rule of 11.3.
- The platform never acts with the identity of the job. Each call to the agent has a real caller.
- The approver decides on one tool call and gets no access to the thread.
- The cost of A is real: the job must poll and come back. A job that never comes back leaves an
  approved call that never runs. That is safe, but it is work for each developer of a job.

**For A2A, the choice between A and B is open.** The two large costs of B do not apply there. The
design step of N5 decides it (8.10.9). If SMA-1065 shows that the AG-UI adapters keep an interrupt
only for a short time (P17), the ADR must weigh B for AG-UI again.

#### 8.10.3 The flow

Two words first. **A direct caller** is a caller with an OIDC token of an approver client and with
no agent egress marker. That is a person in the console. **A job** is each other caller: each API
key, and each OIDC token of a different client, for example a machine client.

1. A job starts a run. The run ends with an interrupt outcome.
2. Before the gateway sends the event with the interrupt outcome, it writes the pending approvals
   of that run to the agent host, with one call of the RPC `OpenAgentApprovals`. Only after the
   answer of the agent host, the gateway sends the event. Then it ends the stream.
3. The agent host stores the rows and tells the approvers (8.10.8).
4. A person with the right of 8.10.5 opens the approvals page of `agents-console` and approves or
   denies.
5. The job asks the gateway for the state: `GET /agents/{label}/approvals?threadId=…`. The gateway
   computes the bound thread id and asks the agent host (`GetAgentApprovalState`). The answer holds
   each row of that thread that is not final: the interrupt id, the `runId`, the state, the
   decision, the time of the decision and the two expiry times. It holds no name of the approver.
   The route needs only the `threadId`, so a job that lost the interrupt event can find its rows.
6. The job starts a new run with `resume`, on the same thread. The gateway sends the full list of
   the `resume` entries to the agent host in one call of `CheckAgentResume`. The agent host checks
   them in one transaction, all or nothing:
   - the list is equal to the set of rows of the run that stopped
   - for each row: the principal of the caller, the agent, the digest of the URL that the gateway
     uses, the bound thread, the interrupt id, and a decision that permits the value
   - each row is in the state "decided", and its resume time is not over
   Then it sets each row to "resumed" and answers "permitted". Only then the gateway sends the run
   to the agent.
7. The agent runs the tool, or does not run it after a denial, and the job gets the answer stream.

More rules of the flow:

- The compare uses the principal, and not the key id. So a job can change its key between the
  interrupt and the resume. The page of an approval says: "each key of this service account can
  send the resume".
- **An approval permits one resume.** A second resume for a row in "resumed" gets 409
  `agent-approval-used`. There is one exception: when the gateway could not open a connection to
  the agent and sent no byte, it calls `ReleaseAgentResume`, and the row goes back to "decided". If
  the gateway stops between the check and the call, the row stays "resumed", and the outcome is not
  known. The hosted approvals have the same rule of one use.
- **A resume that denies is always permitted for the caller of the thread,** with or without a row,
  in each state, if the gateway can read it as a denial (P16). A job that denies its own call is not
  an approval. This is the way out of a blocked thread after an expiry, a failed store or a used
  approval.
- **The thread rule [Call].** For an agent with `human`, the gateway asks the agent host before
  each run of a job. A run on a thread that has a row in "open" or "decided" is refused with 409
  `agent-approval-pending`, unless it carries the resume for these rows. This closes "a new run with
  no `resume`" as a way around the record. The cost: each run of a job on an agent with `human`
  needs one RPC to the agent host, and the route cache does not cover a job on such an agent.
- For an agent with `human`, the gateway refuses in a run of a job: a `resume` entry with a key
  that it does not know, a `resume` that is present and empty, a non-empty `state` together with a
  `resume`, and the key `command` in `forwardedProps`. The last two stay until SMA-1065 clears the
  adapters (P15, P16).
- The job polls. A webhook to the job is not in this design: the outbox has no channel for a caller
  that has no inbox. The poll route uses the request rate limit of `[limits]`.
- The gateway changes no event and no input for this. The pass-through rule holds.

#### 8.10.4 The record, and the service that stores it

**The agent host stores the record [Call].** The gateway sees the interrupt, but it has no database.
The agent host has the registry, PostgreSQL, the approval rules and the console link.

A new table `agent_interrupt_approval`, one row for each interrupt of each run:

- org, agent id, and a digest of the full URL of the agent at the time of the interrupt
- protocol and kind: a tool approval, or "other"
- the caller: principal PRN, credential type, key id (the key id is for the record only)
- the bound thread id, the `runId` of the run that stopped, and the interrupt id of the agent
- the tool name, `display_args`, a flag for the cut, and `args_hash`
- state: open, decided, expired, superseded, resumed, abandoned
- `decision`, `decided_by` (the PRN of the person), `decided_at`, the approver client, and the flag
  "the approver could bind the service account of the caller" (8.10.5)
- `resumed_by`, `resumed_at`
- `expires_at` for the decision, `resume_expires_at` for the resume, `created_at`

Rules for the content of a row:

- The gateway sends the arguments, at most 64 KiB. Larger arguments give a `RUN_ERROR` with
  `agent-approval-too-large` and no interrupt event.
- The agent host makes the hash with the function and the number guard of the hosted approvals. It
  stores `display_args` after the redaction of the hosted approvals and after the cut to
  `approvals.display_args_max_bytes`. Arguments that are not JSON, or that the guard refuses, make a
  row of the kind "other".
- The hash has no key, as for hosted approvals. A person who has the row can test a guess of short
  arguments against it.

**The unique key is (org, agent id, bound thread id, `runId`, interrupt id).**

- A second `OpenAgentApprovals` with an equal key, an equal tool and an equal `args_hash` is a
  repeat. It changes nothing.
- An equal key with a different tool or hash is refused. The gateway sends `RUN_ERROR`.
- A new run that stops on the same thread makes new rows. Each older row of that thread that is not
  final goes to "superseded". So an old decision never permits a new interrupt, also when an adapter
  uses an interrupt id two times. `CheckAgentResume` reads only the rows of the last run that
  stopped.

**Each failure fails closed:**

- The agent host does not answer `OpenAgentApprovals`. The gateway tries again for at most 5 s. Then
  it does not send the interrupt outcome. It sends a `RUN_ERROR` event with the reason
  `agent-approval-unavailable`. The agent probably holds an interrupt that has no record. The job
  can send a resume that denies, or it can use a new thread.
- The agent host does not answer `CheckAgentResume`, or the check before a run. The gateway answers
  503 `agent-approval-unavailable` and sends nothing to the agent.
- A `resume` that approves, for an interrupt that has no row, is refused with 409
  `agent-approval-missing`.
- The gateway stops after the row is stored and before the event is sent. The row exists, and the
  job finds it with the poll route.
- The connection to the agent breaks before the interrupt outcome arrives. No row exists. The job
  gets a stream error. If the agent holds an interrupt, only a resume that denies can pass.
- **The limit of fail closed.** The gateway stores a row only for an interrupt outcome that it can
  read. Earlier events of the run, for example a tool call event, can show the same call to the job.
  An interrupt in a form that the gateway does not know gets no row. Then its resume is refused, and
  the thread rule does not cover that thread.

#### 8.10.5 Who can approve

- A new IAM action `DecideAgentApprovals`, on the org. A new role `agent_approver` holds it, with
  the scope of an org. It is a write action, and it is refused for agent egress. The action also
  permits the list and the read of the approvals of the org. The role does not hold `ReadAgents`,
  because that action gives the instructions of each hosted agent.
- The approver is a person: an OIDC user with a token of an approver client, with no agent egress
  marker, and a member of the org. These are the rules of the hosted approvals (SMA-954). An API key
  cannot decide. `platform_admin` holds each action **[Read]** (`roles.rs:488-489`), so the
  membership rule is the limit for that role.
- `agent_approver` is separate from `agent_user` (calls), from `external_agent_registrar` (the
  registry) and from the rights to issue a key. An org can give them to different people.
- **A grant for one agent is not in the first version [Call].** The grants of SMA-1048 apply to API
  key traffic, and an approver is a person. An approver of an org can decide for each external agent
  of the org.
- **A person who controls the service account can approve its run, if that person holds
  `agent_approver` [Confirm].** The first version has no rule against it.
  - In a small org, one person has each role. A hard rule would leave such an org with no approver.
  - At each decision, the agent host asks IAM with `CheckPrincipalBind` if the approver can bind
    the service account of the caller. It stores the answer in the row, and the page shows a warning
    before the decision. So a later review can find each such case, also after the rights changed.
  - The alternative is a rule of two people (N6): the agent host refuses the decision when the
    answer is "yes". With that rule, an `org_admin` can often not approve, because that role holds
    `IssueApiKey` **[Read]** (`roles.rs:177`).

#### 8.10.6 When human approval is necessary

Each external agent has a setting `interrupt_approval` in `agent_external`:

| Value | A run of a job | A run of a direct caller |
|---|---|---|
| `human` (the default) **[Confirm]** | A person with `agent_approver` decides. The job cannot answer its own interrupt. | The person decides and resumes directly. The agent host checks the person and stores the decision. |
| `caller` | The job answers its own interrupt. This is an automatic approval. The platform stores no record. | The person decides and resumes directly. The platform stores no record. |

- The words "job" and "direct caller" are defined in 8.10.3. The type of the credential is not the
  rule, because an OIDC token can belong to a machine client (8.10.1).
- The default is `human`: an admin must act before a job can approve itself.
- **Only a person can select `caller`.** A registration with `caller`, and a change to `caller`,
  need `ManageExternalAgents` and `DecideAgentApprovals`, with an OIDC token of an approver client.
  An API key is refused. So a CI job with the registrar role cannot remove the approval of its own
  agent. The change record holds the change, and `route_generation` increases. The route answer
  holds the value.
- A change to `human` needs only `ManageExternalAgents`.
- **An interrupt that has a row always needs its decision,** also after a change to `caller`.
- **No release sends a resume before the record exists [Call].** SMA-1040 refuses each body that
  has the key `resume`, for each caller. SMA-1043 passes the interrupt outcome to the client, and
  still refuses `resume`. N2 permits a resume, with the rules of this section. So no release has a
  job that approves itself by default.

#### 8.10.7 What the approver can rely on, and the limits

The tool name and the arguments come from the agent. The platform cannot verify them.

The approver can rely on these facts, because the platform makes them:

- which agent sent the request (id and label), and its URL origin
- which caller started the run, and when
- that the decision applies to one interrupt of one run on one thread of one agent at one URL
- that only the principal who started the run can send the resume, only one time, and only with
  this decision

**The decision does not bind the arguments [Call].** The row keeps `args_hash` as a record of what
the person saw. Nothing compares it later, because the gateway does not run the tool. This is the
largest difference to a hosted approval.

The approver cannot rely on these points, and the page says so:

- **That the arguments on the page are the arguments that the agent runs.** The agent keeps the
  call. An agent with a defect, or a hostile agent, can run different arguments. A hostile job with
  an honest agent is also possible: the resume run carries `messages`, and an adapter can replace
  the stored call with a message of the job **[Pending SMA-1065]** (P16).
- **That the agent asks at all.** An agent that runs a tool with no interrupt cannot be stopped by
  the gateway. The gateway does not see the tools of an external agent. Human approval for an
  external agent is a service for an agent that cooperates. It is not a tool policy of the platform.
  A control that the agent cannot go around needs the tool behind the MCP route.
- **That the agent uses an interrupt for its approval.** In a second AG-UI pattern, the approval is
  a tool of the client: the client sends `tools`, and later a `tool` message with the answer. The
  gateway sees no interrupt then, and no rule of this section applies. The guide must say: use an
  interrupt outcome, and run the tool only after the resume for it.

Rules for the content:

- The page shows a text that the platform writes: "The external agent `<label>` asks to run the
  tool `<tool>`. The agent sent this request. Paigasus cannot check it, and cannot check what the
  agent runs after your decision." Then the tool name and the arguments as plain text, with the note
  for a cut.
- The gateway reads a `resume` entry as "approve" or "deny" in the standard form of AG-UI 1.0 for a
  tool approval **[Pending SMA-1065]** (P16).
- An interrupt of the kind "other" shows the text of the agent, cut. A person can approve or deny
  it. After an approval, the gateway forwards the resume value of the job and cannot check it: the
  person permits that the job answers. After a denial, the gateway permits no resume, because it
  cannot read a denial in a form that it does not know. The thread is then lost for the job. The
  page says this. The owner must say if this is acceptable for a question of an agent.
- The agent host removes `display_args` 30 days after a row leaves the state "open". `args_hash` and
  the other fields stay.
- **A rest risk:** the redaction is made for hosted tools. An argument of an external agent can
  hold a secret that the redaction does not find. Each approver of the org can then read it for 30
  days.

#### 8.10.8 How the approver learns of a pending approval

- **First: the approvals page.** The page of hosted approvals in `agents-console` gets a second
  list for external agents. A person with `DecideAgentApprovals` sees each open row of the org. The
  console shows the count of open rows. The agent host has a metric for the age of the oldest open
  row. This comes with N1 and N3.
- **Second: the outbox (N4).** The outbox fits in its transport (webhook and email, signing,
  retries, dead deliveries). It does not fit in its address: a message needs an inbox and a run, and
  a channel belongs to a principal that has an inbox.
  - The receivers are the people who hold `agent_approver` at the org. IAM has `ListRoleGrants`
    with a filter for the scope and the role (`iam.proto:423-436`, read by the spec challenger). If
    it does not fit, each agent gets an explicit list of receivers.
  - `outbox_message` permits a message with no inbox and no run for the new kind
    `external_approval_request`. A receiver can set up a channel.
  - The message holds the label of the agent, the tool name, the time and a link to the approvals
    page. It holds no arguments and no token. The link decides nothing with no login.
- **With no N4, a person must look at the page.** An approval that nobody sees ends at its expiry
  time, and the job gets no decision. The hosted approvals refuse to ask when the approver has no
  channel. For this reason, N4 is in the smallest set that the owner can call "human approval for
  background jobs" **[Confirm]** (section 17).

#### 8.10.9 Times, repeats and changes

Each change of a state is one conditional `UPDATE` with the clock of the database, as for hosted
approvals. So a decision and an expiry at the same time have one winner. The expiry job only
cleans up. It runs in the API process, and not in the worker.

Two times: `expires_at` is the limit for the decision (`approvals.ttl_secs`, default 72 h
**[Read]**; an earlier expiry time of the agent wins). `resume_expires_at` is the limit for the
resume. It starts at the decision (a new setting `approvals.resume_ttl_secs`, default 72 h).

| Case | Result |
|---|---|
| A decision after `expires_at` | Refused. The row goes to "expired". |
| A decision that is sent two times | The same person with the same decision gets the same answer. Each other second decision is refused. |
| A job that never comes back | The row stays "decided" until `resume_expires_at`. Then it goes to "abandoned". Nothing runs. |
| A resume that approves, before a decision | 409 `agent-approval-pending`. |
| A resume that approves, after a denial | 403 `agent-approval-denied`. |
| A resume that approves, after an expiry or for a row in "abandoned" or "superseded" | 409 `agent-approval-expired`. |
| A resume that approves, with no row | 409 `agent-approval-missing`. |
| A second resume for one approval | 409 `agent-approval-used` (8.10.3). |
| Two resumes at the same time | One wins the update. The other gets 409 `agent-approval-used`. |
| A resume that denies | Always permitted for the caller of the thread (8.10.3). |
| A resume for only a part of the interrupts of a run | Refused. Nothing changes. |
| A resume from a different principal | No row matches, because the bound thread id is different. It is refused. |
| The URL of the agent changes | Each row of that agent that is not final goes to "superseded". A row in "resumed" is final. A gateway with an old route can open a row after that: the row holds the digest of the old URL, and each check against the current URL refuses it. |
| The agent is disabled | A decision is possible. A resume gives 404, as each call does. After the agent is enabled again, the resume works inside its time. |
| The agent is archived | Each row that is not final goes to "abandoned". |
| `interrupt_approval` changes from `human` to `caller` | A row that exists still needs its decision. An interrupt after the change gets no row. |
| `interrupt_approval` changes from `caller` to `human` | An interrupt that was open before the change has no row. Only a resume that denies can pass. |
| The thread key of the gateway changes | The bound thread id changes, so no row matches. Each open approval is lost with its thread (8.4). |
| The agent drops the interrupt before the decision, for example at a restart | The resume gets an error of the agent. The platform cannot know it before. **[Pending SMA-1065]** (P17) |
| More than 20 open rows for one principal and one agent | The gateway sends `RUN_ERROR` with `agent-approval-limit` and no interrupt outcome. The limit is a setting of the agent host. |

AG-UI has no background run. So the job ends at the interrupt, and the resume is a new run. This
design needs no more from the protocol.

**A2A uses the same record, the same setting, the same role and the same page [Call].** A task in
the state `INPUT_REQUIRED` gets a row in `agent_interrupt_approval`. The owner record of 8.9 binds
the task to its caller. The rest is a design step of its own in N5, because these points are open:

- `INPUT_REQUIRED` is also the normal way of an agent to ask a question. With `human`, each
  question to a job needs an approver, and the job still writes the answer. This is the kind "other"
  of 8.10.7.
- A task can reach the state with no open connection. Then the gateway learns it only when the job
  asks for the task, and no approver learns it before.
- One task can ask many times. The key needs an occurrence, for example a digest of the status
  message.
- A new message with the `contextId` and no `taskId` must not go around the row. The thread rule of
  8.10.3 must apply to the `contextId`.
- The choice between approach A and approach B (8.10.2).

#### 8.10.10 The audit of a decision

A record that can be lost is not acceptable for a decision. So the approval row is the audit
record, and it is in PostgreSQL:

- The gateway sends an interrupt outcome to the job only after the agent host stored the row.
- The gateway sends a resume that approves only after the agent host stored the state "resumed".
  This is the rule that the agent host has for a hosted tool call: no record, no call **[Read]**
  (`adapters/permissions/recorder.rs:3-9`).
- The row says: who started the run, which tool and which `args_hash`, who approved or denied, with
  which client and when, if that person could bind the service account, and which caller resumed
  and when.
- `ListAgentApprovals` returns the rows of an org or of an agent, the final ones too. The caller
  needs `DecideAgentApprovals`. A person with `ReadAgents` and no `DecideAgentApprovals` gets the
  rows with no tool and no arguments.
- The rows have no delete rule in the first version, except `display_args`.
- The call record of 11.3 gets the id of the approval row when a run has a `resume`. That record
  can be lost. The row cannot.
- A resume that denies with no row leaves only the call record.
- For an agent with `caller`, no row exists. The only trace is the call record with
  `resume = true`.

#### 8.10.11 Runs that a person starts in the console

- The person who started the run approves or denies on the call page, directly, as SMA-1072 says.
  That person has the conversation on the page.
- For an agent with `human`, the gateway writes the row at the interrupt, as for a job. At the
  resume, the gateway sends the bearer token of the person and the agent egress marker of the
  request to the agent host, with `DecideAndResumeAgentApproval`. The agent host authenticates the
  token itself and applies the rules of 8.10.5, except the action: the person needs no
  `DecideAgentApprovals` for a run of their own **[Call]**. It then writes the decision and the
  state "resumed" in one step.
- **`decided_by` never comes from a field that the gateway fills.** So a stolen credential of the
  gateway cannot write a decision of a person.
- When the agent host does not accept the token as a direct caller, the caller is a job, and the
  rules for a job apply. So a script with an OIDC token of a different client needs an approver.
- These rows are not on the approvals page. A second person cannot decide them, because only the
  first person can send the resume.
- SMA-1072 changes in three points: the page shows the new error texts, a resume fails closed when
  the agent host is down, and the acceptance gets one test for the stored record.

#### 8.10.12 New RPCs and settings

- `AgentRouteService`, for the gateway: `OpenAgentApprovals`, `CheckAgentResume`,
  `ReleaseAgentResume`, `GetAgentApprovalState`, `DecideAndResumeAgentApproval`. Each needs the new
  action `RecordAgentInterrupts` on the Root node. The role `agent_gateway` holds it.
- `ExternalApprovalService`, for the console: `ListAgentApprovals`, `GetAgentApproval`,
  `DecideAgentApproval`.
- Gateway route: `GET /agents/{label}/approvals`. The caller needs `InvokeExternalAgent`. The route
  shows only rows of the caller, because the gateway computes the bound thread id.
- Agent host settings: this part needs `[approvals]`, with all keys that the section needs today.
  That includes `token_key_file` and `link_base_url`, which only the hosted links use. With no
  `[approvals]`, the agent host refuses `OpenAgentApprovals`, and an agent with `human` cannot use
  interrupts. New key: `resume_ttl_secs`.
- N1 needs a migration of its own after `m0016`, and a second increase of
  `STARTER_POLICY_REVISION` (to 18) for the two actions and the role.
- A new capability `agents.external_approvals` (number 20).

## 9. The credential of an agent (decision 4)

SMA-1045 builds this part. It is not in the first slice. In the first slice, the gateway sends no
credential, and only the network protects the agent.

### 9.1 Approaches

- **A bearer credential for each agent, sealed to the gateway key (chosen) [Call].** Each framework
  can check a bearer value. The pattern exists for model credentials.
- **A request that the gateway signs.** The agent verifies it with a public key. No shared secret
  exists. But each agent needs code for the check, in each framework, and that is against the limit
  "an adapter of about 10 lines".
- **Mutual TLS.** It needs a client certificate that each agent trusts, and many agents are behind a
  proxy that ends TLS.
- **A credential that the client sends,** as on the MCP route. It does not fit: a client must need
  only a Paigasus credential.

### 9.2 Design

- An admin sets the credential with a write-only RPC. No RPC returns it. The console shows "set" or
  "not set".
- The agent host seals the credential to the public key of the gateway with `paigasus-model-seal`,
  when the admin writes it. The agent host stores only the blob. It cannot open the blob.
- The agent host gets a setting for the public key, as IAM has **[Read]**
  (`model_credentials.recipient_public_key_file`): `[external_agents] recipient_public_key_file`.
  With no setting, the agent host refuses a credential write with a clear error.
- The route answer holds the blob. The gateway opens it with the key ring that it has for model
  credentials **[Read]** (`[model_credentials] private_key_files`). The ring can hold more than one
  key.
- The gateway sends the value as `Authorization: Bearer` to the registered URL only.
- **A second blob type.** The seal context of today has no type tag **[Read]**
  (`paigasus-model-seal/src/aad.rs:34-66`): it holds the org, the scope, the credential id, the
  generation, the provider and the base URL. The library gets a second context type with a different
  HPKE `INFO` constant and a type tag as its first field. A test proves that a blob of one type does
  not open as the other type, in the two directions.
- **The context of an agent credential** holds: the type tag, the org, the agent id,
  `credential_generation`, and the full URL. The model seal binds the base URL in the same way.
- **Each URL change removes the credential [Call].** The blob would not open with the new URL. A
  path on the same origin can belong to a different application, so the origin alone is not
  sufficient.
- **A URL change of an agent with a credential must say what happens to the credential [Call].** The
  update request holds the new credential, or a field that says "no credential". Else the agent host
  refuses the update. So no time exists in which the gateway calls the new URL with no credential by
  accident, and a person who can change the URL cannot send the old credential to a new place.
- An archive removes the blob (5.2).
- A key id that the gateway does not have gives 502 and an alert. The gateway never sends the call
  with no credential when a blob is set.

### 9.3 Rotation of the gateway key

A rotation of the gateway key needs a reseal of these blobs. The agent host cannot open them. So a
reseal needs the gateway: a command of the gateway reads each blob, opens it with the old key, seals
it to the new key, and writes it back with a new RPC of the agent host. No reseal command exists
today, also not for IAM **[Read]** (`docs/ops/RUNBOOK-model-credentials.md:408-409`, SMA-994 is in
progress). SMA-1045 must add the agent part after SMA-994, with the same command shape.

### 9.4 No caller identity for the agent

**[Call]** The gateway sends the agent no principal, no org and no key id. Reasons: a header with a
name is only as strong as the bearer credential, it gives personal data to a service of a tenant, and
the thread binding makes it unnecessary for stored state. An agent that needs the caller for an
authorization decision of its own is a later topic, with a signed statement. SMA-1046 asked this
question.

## 10. Health and framework detection (decisions 5, 13)

### 10.1 The health probe

SMA-1047 builds this part.

**The gateway probes [Call] (decision 5).** Only the gateway has the egress path that the calls use,
with the address rules of 8.6, and only the gateway can open the credential. The agent host makes no
call to a tenant URL.

- A probe is a GET. It is never a POST, because a POST starts a run.
- With a `health_path`: GET on the origin and that path, with no credential. A 2xx status is
  "reachable". Each other result is "not reachable", with a reason code.
- With no `health_path`: GET on the origin with the path `/`, with no credential. Each HTTP answer is
  "reachable". A failed connection is "not reachable".
- The egress guard applies. A URL that the guard refuses is "not reachable" with the reason
  `address-refused`.
- **The record has two fields, and a probe writes only the first [Call].**
  - Reachability: not checked, reachable, not reachable. It also holds the last check, the last
    success and a reason code. Only a probe writes it.
  - The credential result of the last call: not known, accepted, refused. Only a real call writes
    it. When the agent answers 401 or 403 to a call, the gateway reports "refused". When a call
    gets a 200 answer after a "refused" report, the gateway reports "accepted". The gateway sends at
    most one such report for an agent in 60 s.
  - A GET to a POST endpoint does not show reliably if a credential is correct. So a probe cannot
    write the second field, and with one field a probe would overwrite "refused" each 60 s.
  - The console shows "not authorized" when the second field is "refused".
- A change of the URL sets the two fields and the detection result back to their first values, in
  the transaction of the change.
- The gateway probes disabled agents too **[Call]**. An admin wants to see "reachable" before the
  admin enables an agent. The gateway does not probe archived agents.
- A probe writes no audit record of a call.

### 10.2 The probe work (decision 13)

The route cache has an entry only for an org that had a call. So it cannot give the list of the
agents to probe.

**[Call]** The agent host gives the work:

- `agent_observation` has a due time and a claim time for the health probe, and a second pair for
  the detection probe. The row exists from the registration (5.2), so a new agent is due at once.
- `ClaimAgentProbes(max)` returns external agents with a due probe, of each org. For each: agent
  PRN, org, URL, `health_path`, protocol, the kind of probe (health or detection),
  `route_generation`, and a claim id that the agent host makes. It sets the claim time, so a second
  replica does not get the same row. The query uses `SKIP LOCKED` and a claim time, as the delivery
  queue does **[Read]** (`adapters/persistence/delivery_queue.rs:112-138`, `:253-254`).
- `ReportAgentObservations(list)` holds, for each result, the claim id and the `route_generation`
  of the claim. The agent host ignores a result whose claim id is not the open claim, or whose
  `route_generation` is not the value of the row. So a late result for an old URL cannot set the
  state of a new URL. A good result sets the next due time.
- A report from a real call (10.1) has no claim id. It holds the `route_generation` of the route
  that the gateway used, and the agent host checks it in the same way. It does not move a due time.
- A claim that gets no report is due again when the claim time ends.
- The agent host owns the periods: `[external_agents] health_period_secs = 60` with a jitter of 10 %,
  `detection_period_secs = 86400`, `claim_secs = 60`. An agent with a changed URL is due at once for
  the two kinds.
- The gateway asks for work each 15 s, with at most 50 rows for each call.
- When the agent host is down, the gateway drops its results.

### 10.3 Detection signals

The classifier is a pure module in `paigasus-gateway-core` (SMA-1051). Today the gateway has no such
code, and it reads no `User-Agent` of a caller **[Read]**.

Rules for all signals:

- The result has a framework, a version when one is known, a confidence (high, medium, low), the
  evidence and a time. `unknown` is a normal result.
- Two frameworks with equal confidence give `unknown`. A token of a vendor SDK alone gives `unknown`.
- A value that an admin sets has priority over a detected value.
- **A detected value and a declared value never go into a Cedar entity, a policy input, a grant, a
  limit, a routing decision or the route answer.** `AgentRouteService` does not return them, so the
  call path of the gateway cannot use them.
- Each signal is a statement of the agent about itself. An agent can forge it. The console shows the
  result as a hint (12).
- Card text and endpoint text are untrusted input. The agent host refuses long text and control
  characters. The console shows the values as text only.

The rule table. All values come from source code **[Read]** or from the research of the issue. No
fixture exists yet.

| Signal | Rule | Result | Fixture |
|---|---|---|---|
| `GET /.well-known/paigasus-helikon.json` | The document has `framework: "helikon"` | helikon, high. Does not exist yet (SMA-1055). | [Pending SMA-1065] cannot give it. SMA-1055 gives it. |
| `GET /openapi.json` | `info.title` is "Paigasus Helikon Agent Server" (`runtime-axum/src/handlers/openapi.rs:96`) | helikon, high. Only the runs server has this document, and only with the feature `openapi`. | [Pending SMA-1065] |
| `GET /openapi.json` | `info.title` is "LangSmith Agent Server" | langgraph, high | [Pending SMA-1065] |
| `GET /info`, `GET /ok` | The shape of the LangGraph Agent Server | langgraph, medium | [Pending SMA-1065] |
| A2A card, 0.3 or 1.0 | A LangGraph extension URI or skill tags | langgraph, medium | Not in the spike: A2A is out of its scope. |
| A2A card | Default values of Strands only | strands, low | Not in the spike. |
| An AG-UI answer: headers and event fields | Not known. Helikon sets no header **[Read]**. | [Pending SMA-1065] | [Pending SMA-1065] for Helikon, Strands and LangGraph |
| `User-Agent` of a model call | A token `strands-agents` on the Anthropic format | strands, medium | [Pending SMA-1065] |
| `User-Agent` of a model call | A LangChain token on the Anthropic format | langchain, medium. LangChain and LangGraph look the same. | [Pending SMA-1065] |
| `User-Agent` of a model call | `paigasus-helikon/<version>` | helikon, medium. Does not exist yet: Helikon sets no `User-Agent` on a model call **[Read]**. | SMA-1055 |
| `User-Agent` of a model call | Only a vendor SDK token | unknown | [Pending SMA-1065] |
| OpenTelemetry scope name | For example `strands.telemetry.tracer` | Not used in the first version: no OTLP receiver exists **[Read]**. Helikon sets no scope **[Read]**. | [Pending SMA-1065], if the capture is cheap |

Acceptance criterion 6 asks for one captured fixture each for Helikon, Strands and LangGraph. The
column "Fixture" is not complete until SMA-1065 gives its results.

Probe rules for detection (SMA-1052):

- The probe sends GET requests only, to the registered origin only: `/.well-known/agent-card.json`,
  `/.well-known/agent.json`, `/openapi.json`, `/info`, `/ok`, `/version`, and the Helikon marker.
- **A detection probe carries no credential [Call].** The paths are fixed by the gateway, not by the
  developer, and a path on the same origin can belong to a different application. The result: an
  agent whose documents are behind its authentication gives `unknown` from the probe. The Helikon
  `AuthLayer` covers each route, also `/openapi.json` **[Read]** (`runtime-axum/src/server.rs:436-440`).
  So the Helikon marker of SMA-1055 must be outside the authentication, as the health route is.
- A card can hold a JWS `jku` URL, an icon URL and a documentation URL. The gateway fetches none of
  them.
- Each answer has a size limit of 256 KiB and a time limit of 5 s.

The header signal (SMA-1053):

- It needs the service account of 5.4. The gateway keeps a map from a principal to an agent id.
- The map comes from a read RPC with no claim: `AgentRouteService.ListAgentModelPrincipals`. It
  returns each pair of a bound service account and an agent, of each org. Each replica reads it each
  300 s and replaces its map. So the map is equal on each replica, it covers an org that has model
  calls and no agent calls, and an old entry lives at most 300 s. A claim answer is not a source,
  because each row goes to one replica only.
- The gateway never loads a route entry on the path of a model call.
- A model call leaves no durable record today, only a log line **[Read]**
  (`adapters/http/pipeline.rs:475-509`). The header signal reads the headers in memory and reports
  tokens only: `User-Agent`, `x-stainless-lang`, `x-stainless-package-version`. It reports on the
  first call and on a change.

### 10.4 Names for the Helikon markers (SMA-1055)

SMA-1055 asks this document for the names **[Call]**:

- `User-Agent` of model calls: the token `paigasus-helikon/<version>`, added to the value of the
  client library.
- The marker document: `GET /.well-known/paigasus-helikon.json`, with the fields `framework`
  (`helikon`) and `version`. It is outside the authentication. It names no agent and no model.
- OpenAPI: `info.x-paigasus-helikon-version`.
- A2A card: an entry in `capabilities.extensions` with the URI
  `https://paigasus.io/extensions/helikon/v1`.
- OpenTelemetry scope: `paigasus-helikon`, with the version of the crate.
- No answer header in the first version.
- One setting turns all markers off.

### 10.5 Where the results are stored

The agent host stores the health state and the detection result in `agent_observation`. An admin sets
the declared framework through `ExternalAgentService`, with the manage action, and the change record
holds it. The effective framework is the declared value, else the detected value.

## 11. What each side can see, and the audit record

### 11.1 What the agent sees of the client

| The agent sees | The agent does not see |
|---|---|
| The run input as the client sent it: messages, tools, state, context, `forwardedProps`, `resume`, `runId` | The credential of the caller |
| The bound thread id | The original `threadId` |
| The address of the gateway as the peer | The address of the client, a forwarded address |
| The `user-agent` of the gateway | The `user-agent` and each other header of the client |
| The credential of the gateway for this agent, when one is set | The principal, the org, the key id and the name of the caller |
| The time and the size of each call | If two calls come from one client or from two, except through the bound thread id |

Content is not private from the agent. Each text that a client sends in a message gets to the agent.

### 11.2 What the client sees of the agent

| The client sees | The client does not see |
|---|---|
| The label, the description and the protocol (the descriptor) | The URL of the agent |
| Each event of the answer, with its content | The answer headers of the agent, except the content type |
| The original `threadId` in the events | The bound thread id |
| An error code of the gateway | An error body and a status text of the agent |
| The time of each event | The health state, the detected framework and the credential |

A person with `ReadAgents` or `ManageExternalAgents` sees more in the console (12). That is a right
on the registry, not a right of a caller.

### 11.3 The audit record of a call

SMA-1044 builds this part. The gateway writes one record for each call that passed the
authentication, allowed or refused. It writes the record when the call ends.

Limits of the record **[Call]**:

- **The record is not a guarantee.** It uses the path of the decision log, and that path can drop a
  record, for example when Redis is not available or a queue is full **[Read]** (`DropReason` in
  `adapters/decision_log/mod.rs`). A call does not fail when the write fails. A metric counts each
  drop. A crash of the gateway loses the record of each stream that is open then, and a stream can
  be open for 3600 s.
- So an absent record does not prove that no call occurred. The gateway also writes a log line when
  a call starts, with the request id.
- A record that never drops needs a durable write before the call, and a call that fails when the
  write fails. That is a different design, and the model routes and the MCP route do not have it.
- **The first slice has no record.** Until SMA-1044 is done, a call leaves only a log line.

Fields. A call that is refused before the route lookup has no agent id and no `route_generation`,
and its label is text of the caller. These fields are optional:

- time, org, principal PRN, credential type, key id for an API key, scope PRN
- agent id, label, protocol, `route_generation`
- operation: `run` for AG-UI. For A2A, the method.
- **`resume`: true when the run input holds a `resume` value that is not empty (SMA-1072, point S2)
  [Call].** The record already names the caller. So a record with `resume = true` says who answered
  an interrupt, and when. The decision itself (approve or deny) is content, and the record does not
  hold it. For an agent with `human`, the durable record of the decision is the approval row of
  8.10.10, and this record holds its id.
- status, reason code, latency to the first byte, total time
- request size, answer size, stream flag, the reason for the end of the stream
- `runId`
- the bound thread id (the value that the agent sees). For A2A: a digest of the task id and of the
  context id.
- request id and correlation id

The record holds no message content, no tool argument, no credential, no URL of the agent and no
framework. A probe writes no record.

**Transport [Call].** A record type of its own (`AgentCallEvent`), on a subject of its own
(`gateway.agent_call.<org>`) and a stream of its own (`GATEWAY_AGENT_CALLS`). It uses the path of the
decision log: Redis first, then JetStream. A consumer of `GATEWAY_DECISIONS` decodes one message type
today **[Read]** (`ToolDecisionEvent`), and the agent host has a publish grant on
`gateway.decision.*.agent`. A second message type on that stream would break the first rule, and the
agent host must not be able to write call records. The cost: a new stream in `ops/nats/subjects.env`,
a grant, the gate `repo:nats-permissions`, and the stream job of each deployment.

As for the decision log, the record exists only when the log is turned on. With the log off, the
gateway writes a log line with the same fields.

## 12. The console

**[Sven]** The pages are in `agents-console`. `gateway-console` gets no Agents page. The agents
console spec refused pages in `gateway-console` because "it mixes agent operation with model access"
**[Read]** (`2026-12-18-sma-799-agents-console-design.md:117-118`).

- **A section of its own on the org page [Call]** (SMA-1041 asked): "External agents", below the
  hosted agents, with a page token of its own. One table with a kind filter needs one list RPC for
  the two kinds, and 6.1 has two.
- The section shows only when the agent host reports `agents.external`. With no capability, the page
  has no section and no error.
- The table shows: label, URL without path, protocol, enabled, the effective framework and the
  health state. The detail page shows the gateway route `/agents/{label}/ag-ui`. It offers no "Bind
  inbox".
- The buttons need `ManageExternalAgents`. A person with only `ReadAgents` sees the list with no
  buttons and no URL path.
- The framework shows with its source ("detected", "set by an admin", or `unknown`), and with the
  note that it is a hint and not verified. Each text of an agent shows as plain text.
- **The call page (SMA-1069).** `agents-console` has no route that sends a stream to the browser
  **[Read]**. `gateway-console` has the pattern (`ts/apps/gateway-console/lib/chat-route.ts`). The
  call page uses a server route that calls `POST /agents/{label}/ag-ui` with the access token of the
  person and the header `paigasus-org`. The page keeps the conversation and the thread id in the
  memory of the browser. It sends no `tools`, no `state`, and no `system` or `developer` message.
- **Approvals of a run that the person started (SMA-1072).** The person who started the run answers
  on the call page (8.10.11). The page needs no second action.
- **Approvals of a run that a job started.** The approvals page gets a list for external agents
  (8.10.8). A person with `agent_approver` decides there. The page uses `ApprovalDetails` again, with
  the text of 8.10.7 and with texts that do not name an inbox owner.
- The registry API of the agent host is not reachable from outside the cluster through the chart
  **[Read]**: the chart makes a ClusterIP Service, and its HTTPRoute and Ingress cover only the
  consoles. So the Helikon register command (SMA-1049) cannot reach it in a chart deployment. Section
  17 has the change.

## 13. Threats

| No. | Threat | Control | Rest risk |
|---|---|---|---|
| T1 | SSRF through the registered URL: an admin of a tenant registers an internal address, and the gateway calls it. The health probe then shows which addresses answer. | The egress guard of 8.6: global addresses only, a filtered resolver, no redirect, no proxy. Private ranges only for orgs that the operator names. The configured dependency addresses are always refused, and `[agents] denied_targets` refuses the real addresses of the platform services. The probe uses the same client, and `health_path` cannot change the host. | With the default, no rest risk is known. With a private target, the control is the operator: a wide range, or an empty `denied_targets` behind a loopback forwarder, gives that org each service in the range, IAM and the agent host included. The gateway warns at the start. |
| T2 | A forged detection signal: an agent says that it is a different framework. | The result is a hint. It never goes into a decision, a grant, a limit, a route or the route answer (10.3). The console says "not verified". | A person can trust the hint too much. |
| T3 | A stolen credential of an agent: a person calls the agent directly, with no gateway. | Only the gateway can open the blob. The agent host cannot. No RPC returns the value. The context binds the blob to the org, the agent and the full URL (9.2). Each URL change removes it, and an archive removes it. | The agent sees the value in each call. A leak at the agent is outside Paigasus. Inside a private target, the value can go over plain `http`. The network of the developer should also limit who can reach the agent. |
| T4 | One caller reads the thread or the task of a different caller. | AG-UI: the keyed hash of 8.4. A2A: the owner record of 8.9, also for `referenceTaskIds`. | A thread id in `state` or in text is not changed. An adapter that resumes with an interrupt id alone, or that selects state from a different input field [Pending SMA-1065] (P5, P15). Two keys of one service account share threads by design, and so do the end users of an application that uses one service account. |
| T5 | A caller forges the message history. | `system` and `developer` messages are refused by default (8.3). The guide says that an agent must not decide authorization from the history. | Forged `assistant` and `tool` messages pass, and so do `context`, `state` and `tools`. An adapter can put them into its prompt. The gateway cannot verify a history. |
| T6 | A callback address in an A2A push notification configuration: the agent calls an address that the caller selected. | The gateway refuses each request that holds a push notification configuration, and each method that sets one. The card that the gateway makes says that push is off. | None in the gateway. An agent that a person calls directly is outside Paigasus. |
| T7 | A stolen service credential of the gateway for the agent host. | The role `agent_gateway` holds one read action, one report action and the action for the approval record, and nothing more (6.2). With it, a person can: read the URL of each agent of each org, read sealed blobs that the person cannot open, claim probe work, write false health and detection values, open false approval rows for the approvers, read the state of approvals, and mark a decided row as resumed. The person cannot write a decision: the agent host authenticates each person itself (8.10.11). The person cannot call an agent, cannot change the registry, cannot open a credential, and cannot read policies or model routes. The value goes only to the configured agent host, over TLS or loopback. The scope of the key gives no limit here: the Root grant is the control. | False observations, and probes that do not run because of false claims. If the owner selects one credential for IAM and the agent host, the agent host also holds the read rights of the gateway on policies, MCP servers and model routes. |
| T8 | A person with the manage action sends the calls of an agent to a different host or path. | The change record keeps the caller, the old and the new origin, and a digest of each URL (5.6). The credential does not follow a URL change (9.2). The narrow role keeps this right away from other rights (6.3). | The person gets the content of each later call. This is a right that the role gives. |
| T9 | A kind check is missing, and an external row is used as a hosted agent. | A foreign key refuses an inbox for an external agent, so no run, lease or event can exist for it. `AgentService` treats an external row as absent. The table check keeps the hosted fields of an external row empty. One test for each statement of 5.5. | A new statement in later work that reads `agent` directly with no kind filter. It can show an external row, but it cannot run one. A rule in `rs/CLAUDE.md` says it. |
| T10 | Text of an agent attacks the console: a card, a label, a description, tool arguments. | The agent host limits length and control characters. The console shows plain text, never HTML and never a link. | None known. |
| T11 | Each pod of the cluster can reach the gRPC port of the agent host. The chart has no NetworkPolicy **[Read]**. | Each RPC needs a credential and an IAM decision. | A pod can send many requests. A NetworkPolicy is an operator task until the chart has one. |
| T13 | A job approves its own tool call. | The default `human` (8.10.6). The gateway forwards a resume that approves only with a stored decision of a person, one time. An API key and an OIDC token of a machine client cannot decide. Only a person can select `caller`. The thread rule refuses a new run on a thread with an open approval. The approver role is separate. No release sends a resume before the record exists. | A person who controls the service account and also holds `agent_approver` can approve its run; the row and the page show it. An agent that uses a client tool for its approval, or that reads a resume from a field that the gateway does not know, has no record [Pending SMA-1065] (P15, P16, P18). After a failed store, an interrupt has no row, and the thread rule does not cover it. |
| T14 | An agent shows the approver one call and runs a different one, or runs a tool with no interrupt. | None in the gateway. The page says that the request comes from the agent and is not checked (8.10.7). The record keeps the `args_hash` that the agent sent. | The whole risk. Human approval for an external agent depends on the agent. An org that needs a control which the agent cannot go around must put the tool behind the MCP route, where the tool policy of the platform applies. |
| T15 | A person approves through a stolen session, or an agent approves with a credential of a person. | The rules of SMA-954 for the approvals page and for the direct decision on the call page: only an OIDC token of an approver client, no agent egress marker, a member of the org. The agent host checks them, not the gateway. | The rest risk of SMA-954: a relay that removes the marker. |
| T12 | A caller keeps many streams open and uses the capacity of the gateway and of the agent. | The limits of 8.7 for each principal and each org, and the total stream time. | An agent with small capacity can be full below the limits. |

## 14. Risks of the design

1. A call to an external agent needs the agent host and its database for each refresh of the cache.
   The agent host is a new hard dependency of the gateway for agent calls. The maximum stale time
   limits the effect to calls after 300 s.
2. An agent host with the worker on does not start while the gateway, NATS or its gateway key fails
   (7.4). Then the registry is down too. A deployment that needs the registry more than the worker
   can run a second agent host with the worker off. This document does not change the boot.
3. One gateway reads from one agent host. A deployment with no agent host cannot use the feature.
4. The first slice has no credential for the agent, no audit record and no end of open streams at a
   change. The Helikon AG-UI server has no authentication **[Read]**. Until SMA-1045 and SMA-1046
   are done, only the network protects a registered agent. The homelab part must have a
   NetworkPolicy that permits only the gateway. The first slice is for the homelab, not for a
   deployment with tenants that do not trust each other.
5. The audit record of a call can be lost (11.3). The record of an approval cannot (8.10.10).
11. Human approval makes the agent host necessary for each interrupt and each resume of an agent
    with `human`. The cache does not cover them (8.10.4).
12. An interrupt that the agent host could not store probably blocks the thread of the job at the
    agent (8.10.4). Each run of a job on an agent with `human` needs the agent host (8.10.3).
14. A decision does not bind the arguments (8.10.7). An approval record of an external agent is
    weaker than one of a hosted agent.
15. The redaction can miss a secret in the arguments of an external agent (8.10.7).
13. Human approval for a job works only as long as the agent keeps the interrupt (P17), and only
    for an agent that needs a real resume (P18).
6. A change of the thread key loses each thread (8.4).
7. The address controls of 8.6 depend on the operator when a private target exists.
8. The IAM action set grows by six actions and four roles for one feature.
9. A rollback of the agent host after `m0016` needs a database restore (7.6).
10. A later statement that reads `agent` with no kind filter can show an external row in a hosted
    view. The foreign key prevents a run, not a wrong list.

## 15. Statements that wait for SMA-1065

SMA-1065 runs Helikon, Strands and LangGraph agents behind a throwaway proxy. Its results did not
exist on 2026-12-28. Each line below is a statement of this document that the results can change.

| No. | Statement here | Check of the spike | A result that changes the statement |
|---|---|---|---|
| P1 | `threadId` is only a top-level field of events (8.4). | Check 2 | An adapter puts the thread id in `state`, in text or in a nested field, for example a copy of the input in `RUN_STARTED`. Then the client sees the bound value there, and the gateway needs one more replace rule, or the guide must say it. |
| P2 | An adapter accepts a thread id that is a UUID version 8 which the client did not make (8.4). | Check 2, with the hash | An adapter refuses it, checks the version bits, or needs a different form. Then the form of the bound value changes. |
| P3 | Two callers with different bound values share no state (8.4). | Check 2 | An adapter keeps state below a key that is not the thread id, for example the run id. Then that key needs a binding too. |
| P4 | `runId` and `parentRunId` pass with no change (8.4). | Checks 1 and 2 | An adapter uses one of them to select stored state or a branch. Then it gets the binding of `threadId`. |
| P5 | An interrupt is found through the thread, so only the first caller can resume (8.5). | Check 3 | An adapter resumes with an interrupt id alone. Then the gateway must keep an owner for each interrupt id, as it does for A2A ids, or refuse `resume` for that adapter. Point S1 of section 3 changes. |
| P6 | The fields of an interrupt and of `resume` let the gateway set `resume` in the audit record with a top-level check (11.3). | Check 3 | The resume value is in a different place. Then the rule of the field changes. |
| P7 | A closed connection stops the agent (8.7). True for Helikon by code reading. | Check 4 | An adapter continues the run. Then a closed call page does not stop cost at the agent. The guide must say it, and it is one more reason for A2A cancel. The design of the route does not change. |
| P8 | An idle limit of 600 s, a first byte limit of 30 s and a keep-alive comment each 15 s are right (8.7). | Check 5 | A run that is silent for 5 minutes breaks at a lower value, an agent sends its answer headers only after a long time, or a client or an adapter fails on a comment line. Then the defaults change. |
| P9 | An error before the first event is an HTTP status that is not 200 (8.8). | The extra records | An adapter answers 200 and then a `RUN_ERROR` event. Then the mapping to 502 applies to fewer cases, and the gateway passes the event. No design change. |
| P10 | The refusal of `system` and `developer` messages has a use (8.3). | The extra records | Each adapter ignores these messages. The default stays, because Helikon accepts them, but the reason is weaker. |
| P11 | The gateway does not check the order of events (8.3). | Check 1 | An adapter sends an order that the console parser cannot read. Then SMA-1069 must handle it. The gateway rule does not change. |
| P12 | The detection table of 10.3, each line with "[Pending SMA-1065]". | The extra records: headers and event fields, and the model call headers at the mock model server | Each captured value replaces a value from source code. A signal that does not show in live traffic leaves the table. A header or event field that names the framework adds a passive rule. |
| P13 | The OpenTelemetry scope is not used (10.3). | Spans, if the capture is cheap | No change in the first version. The values go into the table for a later OTLP receiver. |
| P15 | No input field other than `threadId` selects a thread, a checkpoint, a branch or a resume (8.3). From memory and not checked: the LangGraph adapter can read a resume command from `forwardedProps`, and an adapter can put `context` into its prompt. | Checks 2 and 3, with a look at `forwardedProps`, `state`, `context`, `parentRunId` and `resume` | An adapter reads such a key from a field that the caller controls. Then the gateway refuses that key or binds it as it binds `threadId`, and T4 and point S1 depend on that. |
| P16 | The adapters use one standard form for a tool approval interrupt and for its resume. The gateway can read "approve" and "deny" from it. An interrupt has an id. A resume run with a changed assistant message or a changed `state` does not change the call that runs (8.10.7). | Check 3, and a new check | The forms differ for each adapter. Then the gateway needs a reader for each adapter, or each interrupt is of the kind "other". If a job can change the call, the refusal of `state` stays, and the guide must say that the approval of an agent with that adapter does not bind the call. |
| P17 | An agent keeps an open interrupt for hours and through a restart (8.10.9). | The new check of the spike: a late resume after a restart of the agent | An adapter loses the interrupt at a restart or after minutes. Then a human approval for a job works only inside that time. The default of 72 h is then wrong for that adapter, and approach B of 8.10.2 gets more weight. |
| P18 | An agent with an open interrupt does not run the tool when a new run with no `resume` arrives on the thread. An agent refuses a second answer for one interrupt. Interrupt ids are unique on a thread (8.10.3, 8.10.4). | A new check of the spike | The design does not depend on these three points: the thread rule, the rule of one resume and the `runId` in the key cover them. A bad result only shows that the rules are necessary. A good result permits the owner to drop the thread rule and its RPC for each run. |
| P14 | AG-UI first is workable for the three frameworks (4). | All checks | One of the three official adapters cannot do a basic run through a proxy. Then the argument of 4.3 is stronger, and the ADR must weigh it again. |

## 16. Tests that the sibling issues must have

This document adds these tests to the issues. Each issue keeps its own acceptance list.

- One test for each statement of the table in 5.5. Each test fails when the filter is removed. One
  test for the foreign key: a direct insert of an inbox for an external agent fails (SMA-1039).
- A migration test: a hosted row keeps each value, and an external row with a model is refused by
  the table check (SMA-1039).
- A name conflict on each of the two indexes gives `ALREADY_EXISTS` (SMA-1039).
- A key with an org scope and the Root grant reads the routes of a second org, and claims on the
  Root node (SMA-1063, before other work).
- T1, T2 and T3 of 7.5 (SMA-1063).
- A body with a duplicate `threadId`, a duplicate `messages` and a duplicate `role` gives 400
  (SMA-1040).
- Two callers with one `threadId` get two bound values, and one caller with two keys of one service
  account gets one. The test vector of 8.4 (SMA-1040).
- A registered URL that points to a configured dependency, to an entry of `denied_targets` or to a
  private address is refused. One test has a loopback forwarder and a private target that holds the
  real address of the agent host (SMA-1040).
- A `health_path` of `//other.host/x` is refused (SMA-1047).
- A blob of a model credential does not open as an agent credential, and the reverse (SMA-1045).
- A URL change of an agent with a credential is refused when it does not say what happens to the
  credential. A change of only the path removes the credential (SMA-1045).
- A report of the gateway does not change `version`, `updated_at` or `route_generation` (SMA-1047).
- Two replicas that claim at the same time get no common row. A report with an old claim id or an
  old `route_generation` changes nothing (SMA-1047).
- A probe result "reachable" does not remove the credential result "refused" (SMA-1047).
- An open stream ends when the route is disabled (SMA-1043).
- A body with `resume` is refused, for each caller (SMA-1040, SMA-1043).
- The approval tests of the new issues N1 to N5 (section 17):
  - no interrupt outcome with no stored row, and no resume that approves with no stored state
  - the agent host down gives a refusal at the interrupt, at the resume and at a run of a job
  - a resume against the decision, a second resume, two resumes at the same time, and a resume for
    a part of the interrupts are refused; a resume that denies passes
  - an API key cannot decide; a client-credentials OIDC token is a job and cannot decide directly
  - a job with the registrar role cannot select `caller`
  - a stolen gateway credential cannot write a decision
  - a person with no `agent_approver` cannot decide and does not see the arguments
  - a new run with no `resume` on a thread with an open row is refused
  - a new interrupt with the id of an old one needs a new decision
  - a second decision, a decision at the expiry time, and a URL change with a gateway that has the
    old route
  - the gateway stops between the row and the event, and the job finds the row
  - one test with a real adapter that is not Helikon: a job, a person who approves, the resume

## 17. Changes to the sibling issues

Acceptance criterion 10 asks for these updates. This run did not edit an issue. The list is the work
for after Gate 1.

The order of SMA-1037, for reference. The first slice is one Helikon agent that serves AG-UI,
registered, listed, and called from the console: SMA-1039, then SMA-1063, then SMA-1040, with
SMA-1041 and SMA-1066 in parallel, then SMA-1069, then SMA-1042. A2A is step 2 (SMA-1056, SMA-1070,
SMA-1071, SMA-1068). Step 3 makes calls complete (SMA-1043, SMA-1044, SMA-1045, SMA-1046, SMA-1047,
SMA-1048, SMA-1049, SMA-1064, SMA-1067, SMA-1072). Step 4 is detection (SMA-1050 to SMA-1055).

**Human approval (8.10) is at the start of step 3 [Call].** It is not in the first slice. The first
slice refuses each `resume`. The order: SMA-1043 (the interrupt outcome passes, `resume` stays
refused). N1 and N2 start after the results of SMA-1065 for P15 to P18, because these results can
change the design. Then N3, N4 and SMA-1072 in parallel. After N1 to N4, a background job has human
approval with AG-UI. N5 comes after N2 and SMA-1070. The other issues of step 3 do not wait.

| New issue | Content | Size | After |
|---|---|---|---|
| N1 | Agent host: the table `agent_interrupt_approval`, the setting `interrupt_approval` and its field in the route answer, the five gateway RPCs, `ExternalApprovalService`, the rules for an approver and for a direct caller, the `CheckPrincipalBind` flag, the redaction and the hash, the expiry job, the metric, the rules of 8.10.9, the actions `RecordAgentInterrupts` and `DecideAgentApprovals`, the role `agent_approver`, the policy revision, the capability. | L | SMA-1039, the SMA-1065 results |
| N2 | Gateway: the rows before the interrupt outcome, the check before a resume and before a run of a job, the rule of one resume, the poll route, the fail closed rules, the error names, and the direct decision with the token of the person. One test with a real adapter that is not Helikon. | L | N1, SMA-1043 |
| N3 | Console: the list of external approvals on the approvals page with a count, the page of one approval with the text and the warning of 8.10.5 and 8.10.7, approve and deny. | M | N1 |
| N4 | Tell the approvers: the receivers from `ListRoleGrants` or from a list of the agent, and an outbox message with no inbox and no run. | M | N1 |
| N5 | A2A: a design step for the open points of 8.10.9, then a task in `INPUT_REQUIRED` with the approval record. | L | N2, SMA-1070 |
| N6, optional | A switch for each agent: the agent host refuses an approver who can bind the service account of the caller. Only if the owner wants the rule of two people. | S | N1 |

| Issue | Change |
|---|---|
| SMA-1039 | The shape is C of 5.1: `kind`, the unique constraint, `agent_external`, `agent_observation`, `agent_change`, and the column and foreign key on `inbox`. A service `ExternalAgentService`, not new RPCs on `AgentService`. `ListAgents` gets no kind filter. The label is in `agent.name` and cannot change. The capability number is 19. New in IAM: `ManageExternalAgents` and `external_agent_registrar`; `InvokeExternalAgent` and `agent_user`; `ReadAgentRoutes`, `ReportAgentObservations` and `agent_gateway`, with the classes of 6.3. The two actions do not go to `tool_policy_reader`. The change record replaces "one log line", for external agents, and it needs the caller and the key id in the transaction. The route answer also holds the description and `allow_system_messages`. The gateway services do not use the key scope rule, and they need a self-query on the Root node. The statement list of 5.5 replaces its list of four checks. |
| SMA-1040 | The private address rule is `[[agents.private_target]]`: its acceptance says "private refused" with no exception. New: `[agents] denied_targets` and the start warning. The body is parsed and serialized again, and a duplicate key is refused. A role list, not only a refusal of two roles. The bound thread id has the encoding of 8.4, and a test vector goes into the spec. The principal is the service account. The gateway replaces each top-level `threadId` that holds the bound value. The body limit is 4 MiB. The error names of 8.8, with entries in `error.proto`. Types of its own, not `ag-ui-core`. `extra_ca_bundle_path`. Each body with the key `resume` is refused (8.10.6). |
| SMA-1041 | A section of its own. Buttons need `ManageExternalAgents`. A new client for `ExternalAgentService`. The error text for a name that the other kind holds. |
| SMA-1042 | An entry in `[[agents.private_target]]` with the smallest range, and `denied_targets` with the real addresses of IAM and of the agent host, because the homelab uses loopback forwarders. A NetworkPolicy for the agent, because the first slice has no credential. A second service account with `agent_gateway`, and its key as a SealedSecret. The acceptance line of 7.5. No Root key: 6.2 closes the key scope question. |
| SMA-1043 | The defaults of 8.7. The reason codes of the `RUN_ERROR` event. The end of open streams when a route changes (7.3). Read the interrupt fields in the specification first. |
| SMA-1044 | The field list of 11.3, with `resume`, `route_generation`, the bound thread id and the optional fields. A stream of its own, `GATEWAY_AGENT_CALLS`. The limits of the record, the drop metric and the log line at the start of a call. |
| SMA-1045 | A second HPKE `INFO` constant and a type tag. The context holds `credential_generation` and the full URL, not the route generation and the origin. Each URL change removes the credential, and the update must say what happens to it. An archive removes it. The credential RPCs need `ManageExternalAgents`. The reseal needs a gateway command and a write RPC, after SMA-994. |
| SMA-1046 | The gateway sends no principal (9.4). The Helikon marker must be outside the `AuthLayer`. |
| SMA-1047 | Two fields: reachability from a probe, and the credential result from a real call. The RPC names `ClaimAgentProbes` and `ReportAgentObservations`, both with the action `ReportAgentObservations` on the Root node. The claim id and the `route_generation` fence. Separate due times for health and detection. The periods of 10.2. Disabled agents are probed. The `health_path` rule. |
| SMA-1048 | A grant holds the agent id. IAM computes the set, and the gateway applies it. Grants apply to API key traffic. |
| SMA-1049 | The role is `external_agent_registrar`. A job with this role can bind only its own service account (5.4). The chart does not expose the agent host API outside the cluster. The issue needs a decision on the exposure, or a note that the command works only inside the cluster. |
| SMA-1050 | The data is in `agent_observation`. A URL change clears the detection result. The declared value is in `agent_external`, and the change record holds its changes. |
| SMA-1051 | The fixtures come from SMA-1065, not from "the spike of SMA-1038". |
| SMA-1052 | A detection probe carries no credential. The paths, the size limit and the time limit of 10.3. |
| SMA-1053 | The map comes from `ListAgentModelPrincipals`, each 300 s. One service account belongs to one agent, with a unique index. |
| SMA-1055 | The names of 10.4. No answer header. The marker document is outside the authentication. |
| SMA-1056 | One registration has one protocol. An agent with AG-UI and A2A has two registrations. |
| SMA-1061 | The guide: the history rule, thread ids that nobody can guess for an application with many end users, the thread key, the three time limits of 7.3, the private address list and `denied_targets`, the roles, the rollout order of 7.6, and the limits of the audit record. |
| SMA-1063 | The `[agents]` keys of 7.1, with a credential of its own. The address of the agent host is on the deny list, but a name that does not resolve does not stop the start. T1 and T2. `UNIMPLEMENTED` is 503. The load timeout is 3000 ms. The `IsAuthorized` test comes first. |
| SMA-1064 | The TLS code of IAM is in the IAM service crate. The move to a library is the first step. |
| SMA-1069 | The person needs `agent_user`. |
| SMA-1070 | The store is decided: Redis, `[agents.a2a] redis_url`. The issue does not compare the sealed id again. The owner is the service account for an API key. |
| SMA-1072 | The person who started the run decides directly (8.10.11). New: the error texts of 8.10.9, a resume that fails closed when the agent host is down, and one test for the stored record. It comes after N2. Point S2 is decided (11.3). P5 and P15 must hold. |
| SMA-1039, more | The role name is `agent_gateway`, not `agent_route_reader`, because the role later holds three actions. |
| SMA-1043, more | The interrupt outcome passes to the client. Each `resume` stays refused until N2. A test for it. |
| SMA-1044, more | The call record holds the id of the approval row. |
| SMA-1048, more | A grant does not select the approvers of one agent in the first version. |
| SMA-1061, more | The guide: the limits of 8.10.7, the rule that an agent must need a real resume, the poll route for a job, the setting `interrupt_approval`, and the role `agent_approver`. |
| SMA-1065, more | The spike measures P16, P17 and P18: the form of a tool approval interrupt and of its resume for each adapter, a late resume after a restart of the agent, and a new run with no `resume` on a thread with an open interrupt. |
| SMA-1070, more | The owner record also serves the approval record of a task (8.10.9). |
| New issue | An event from the agent host for a registry change, only if the owner does not accept the limits of 7.3. |
| New issue | A console page for the change record, and a change record for hosted agents. |
| New issue, optional | The agent host serves the registry when its worker probe fails (7.4). |

## 18. Code facts of the issue that changed

The issue read the code at `bd56242e`. These facts are different at `9b61d7e2`, or the issue had them
wrong.

| Fact in the issue | Fact at `9b61d7e2` |
|---|---|
| The last capability is `CAPABILITY_AGENTS_AUTHORING = 17`. | The last is `CAPABILITY_GATEWAY_CREDENTIAL_TEST = 18`. The next free number is 19. |
| A deployment with more than one org can need a Root key. | A key cannot have the Root scope. See 6.2. |
| The gateway has no shared Redis setting. | The gateway has three Redis settings, each for one function. It has no common one. |
| Each of the six context policy columns is `NOT NULL` with a default. | `compact_at_tokens` can be null and has no default (`m0008_add_compaction.rs:24-26`). |
| `CreateInbox` has no kind check, and checks only that the agent exists. | It also needs `ManageAgents` and `CheckPrincipalBind`, and it refuses an archived agent. It has no check of the model or of a kind. |
| The pending metric and the lag metric do not count events of an external row. | Correct, and the cause is now known: they use the join of the lease query. |
| About eight places assume a hosted agent. | About 25 SQL statements read `agent`. Seven need a kind filter in shape C, and the others reach `agent` through an inbox (5.5). One place is new: the rule "one org has active agents on gateway models". |
| The gateway accepts plain text only on loopback. | Also: the mode `tls` needs an `https://` address, in the gateway and in the agent host (SMA-1036). |
| The agent host calls the gateway for models. | The model list comes from IAM (`ListAvailableModels`). The agent host calls the gateway for model calls, for the screen route, and for one `GET /v1/models` at the start that cannot stop the boot. |
| The Helikon AG-UI server has the files `mod.rs`, `types.rs`, `map.rs`, `sse.rs`. | It also has `ws.rs`, and a WebSocket route `GET /ws`. |
| The egress proxy query is at `store.rs:103`. | It is at `store.rs:99-105`. Other line numbers of the issue moved too. This document gives the new ones. |
| The MCP registry writes an audit event for each change. | Correct. The detail has no old value: it has the label, the origin, the enabled flag and a flag for a URL change. |
| `ReadAgents` belongs to `agent_admin`. | `org_admin` holds `ReadAgents` too. |

Facts of the issue that are correct at `9b61d7e2`: `model` and `instructions` are `NOT NULL` with no
check; the row mappers decode a `String`; the lease query filters by model; the two boot checks
exist; `REQUIRED_MIGRATION` is enforced; `version` is an optimistic lock with no history table; the
agent host has no audit record and no event for an agent; the gRPC listener of the agent host has no
TLS; the gateway has no CORS support, no `[agents]` group and no route below `/agents`; the model
route cache values; the seal context has no type tag; `agents-console` has no stream route; the chart
has no NetworkPolicy. Helikon is still at `6ced66e5`, and each Helikon fact of the issue is correct.

## 19. Not verified

- All facts on the adapters of Strands, LangGraph and the other frameworks. They come from the
  research of the issue.
- That `IsAuthorized` permits a Root grant on a second org and on the Root node (6.2). It was read
  in the code and not run.
- The claims of P15 on `forwardedProps` and on `context`. They come from memory of the spec
  challenger.
- The fields of an AG-UI 1.0 interrupt and of `resume`, and the outcome field of `RUN_FINISHED`.
- The 1.0 names of the A2A methods other than `SendMessage`.
- If each field of each Helikon `CUSTOM` event is free of a thread id.
- If the gateway exports OpenTelemetry data. Only the absence of a receiver was checked.
- The list of the gateways that the protocol research compared. The issue does not have it.
- Each [Read] fact was read by a search agent or by the spec challenger and not run. The author did
  not open each file again.
- The TypeScript statements of section 12 had one reader only.
- All of 8.10 that depends on the interrupt format: that AG-UI 1.0 has a standard form for a tool
  approval, that an interrupt has an id and can have an expiry time, and that a run can end with
  more than one interrupt. They come from the research of the issue. P16 covers them.
- If an adapter keeps an interrupt through a restart (P17), and what it does with a new run with no
  `resume` (P18).
- The facts of 8.10.1 on the hosted approvals. One search agent read them. The code was not run.
- The claims on the adapters in 8.10.3 and 8.10.7: a resume command in the key `command` of
  `forwardedProps`, a message of the job that replaces a stored call, and the client tool pattern.
  They come from memory of the spec challenger.
- That `ListRoleGrants` can list the holders of a role at an org, that `CheckPrincipalBind` can be
  asked for the approver by the agent host, and that the redaction of the hosted approvals can be
  used outside the worker. One reader each, not run.
- That a client-credentials token can pass the login of IAM for a machine user that an admin made.
  The spec challenger read it in `zitadel_e2e.rs`.
- The number 20 for the new capability. It is free only if SMA-1039 takes 19 and no other issue
  takes 20 first.

## 20. Left to the builder

The exact names of columns, messages and error texts, the names of helpers, the split into
migrations inside one issue, and the split into commits. The names of actions, roles, services,
RPCs, settings and routes in this document are fixed after Gate 1, because more than one issue uses
them.

## Appendix A. Changelog of the challenge

The spec challenger (Opus) read the first draft on 2026-12-28. Its verdict was "approve with
changes". A builder check ran next to it.

**Folded in**

| Finding | Change |
|---|---|
| B1. "No service waits for the other" was false. A name that does not resolve would stop the gateway. | 7.4, 7.5 and 7.6: the real order, the name rule of its own, test T2, and the worker probe risk. |
| B2. The deny list does not hold the real addresses behind a loopback forwarder. | 8.6: `[agents] denied_targets` and the start warning. T1 and section 16. |
| M1. The list of kind checks was not complete, and its count was wrong. | 5.5: each statement, and a foreign key from `inbox` that enforces the kind. |
| M2. The table of 5.1 favoured C. | 5.1: the "new side row" claim is removed, the name space cost and the credit of B are there. |
| M3. The change record had no reader for hosted agents. | 5.6: external agents only, the read right, the real cost, the second archive. |
| M4. A path change could send the credential to a different application. | 9.2: the context binds the full URL, each URL change removes the credential, and the update must say what happens to it. 8.6: plain `http`. |
| M5. The new actions had no class. | 6.3: write, agent egress, and the RPCs of each action. |
| M6. The IAM credential of the gateway would go to the agent host. | 6.2: a credential and a role of their own. The owner decides (Gate 1). |
| M7. Health reports overwrote each other and had no fence. | 10.1 and 10.2: two fields, the claim id, `route_generation`, the row at registration, the reset at a URL change. |
| M8. Other input fields can select state. | 8.3, P15, P1, P4, T4, T5. |
| M9. The body rewrite was ambiguous. | 8.3: parse, refuse duplicate keys, serialize. |
| M10. An open stream continued after a disable for up to 3600 s. | 7.3: the three limits, and the end of open streams at a route change. |
| M11. No rollout order. | 7.6. |
| M12. The audit record was weaker than section 1 said. Builder check: the record can be lost. | 11.3, section 1, section 14. |
| M13. The rule of one service account had no enforcement. | 5.2: the archive clears the fields, and a unique index. |
| Minor findings | 6.2 is [Read] now. The registrar binds only itself (5.4). The `health_path` rule (5.3). `ListAgentModelPrincipals` (10.3). The hash encoding (8.4). Two indexes (5.2). The first byte limit in P8. `extra_ca_bundle_path` and `error.proto`. The load timeout of 3000 ms. |
| Question: a claim is a write. | 6.2 and 6.3: a claim needs `ReportAgentObservations`. |
| Question: S1 and background jobs. | 8.5 and section 3: S1 is [Confirm]. |
| Question: shared threads of one service account. | 8.4 and the guide row of section 17. |
| Builder check: the first slice had no list. | Section 17. |

**Not folded in**

| Finding | Reason |
|---|---|
| M3, the option "move the read RPC to a service for the two kinds". | The other option of the finding was taken: external agents only. |
| B1, the option "install the registry slot before the worker build". | It changes the boot of the agent host for hosted agents. It is a risk in section 14 and an optional new issue. |
| M12, the option "a start record and an end record". | The record path can drop the two records too. The limit is stated, and a log line marks the start. |
| Question: should a URL change of an agent with a credential also disable the agent? | The update must carry the new credential or "no credential" (9.2). That closes the same gap with no second state. |
| Builder check: the exposure of the agent host API for SMA-1049, and the approval of the [Confirm] items. | They are questions for the owner at Gate 1. This document cannot answer them. |

### Second round: human approval (8.10)

The owner asked for human approval of background jobs. Section 8.10 is new, and 8.5 changed. The
spec challenger (Opus) read only the changed parts on 2026-12-28. Its verdict was "approve with
changes", with 2 blockers, 17 major findings, 13 minor findings and 2 questions. It read code and
ran nothing.

**Folded in**

| Finding | Change |
|---|---|
| B1. An OIDC token is not proof of a person. The direct path had none of the SMA-954 controls. | 8.10.3 defines "direct caller" and "job". 8.10.6, 8.10.11, T13, T15. |
| B2. An old decision could permit a new interrupt with the same id. | 8.10.4: `runId` in the key, and older rows of a thread go to "superseded". |
| M1. The first slice passed `resume`. | 8.10.6: SMA-1040 and SMA-1043 refuse each `resume`. |
| M2. The gate looked at one field and not at the thread. | 8.10.3: the thread rule, and the refusals for `forwardedProps`. 8.10.7: the client tool pattern. |
| M3. The binding to `args_hash` was only apparent. | 8.10.7: the decision does not bind the arguments. P16, risk 14. |
| M4. One approval could run a call many times. | 8.10.3: one resume, and `ReleaseAgentResume`. |
| M5. An approval could go to a new URL. | 8.10.4 and 8.10.9: a digest of the URL in the row and in each check. |
| M6. A job with the registrar role could select `caller`. | 8.10.6: only a person with two actions. A row always needs its decision. The reverse change is in 8.10.9. |
| M7. T7 was stale, and the gateway credential could write a decision of a person. | 8.10.11: the agent host authenticates the person. T7. |
| M8. The approver role could not list approvals. | 8.10.5, 6.3. |
| M9. A blocked thread had no way out. | 8.10.3: a resume that denies is always permitted. 8.10.7 says that the kind "other" has no way out. |
| M10. A stop between the row and the event lost the approval. | 8.10.3: the poll route needs only the `threadId`. 8.10.4. |
| M11. A run with more than one interrupt was not atomic. | 8.10.3: one call, all or nothing. |
| M12. The A2A paragraph was not a design. | 8.10.9: the record and the setting are fixed, the open points go to a design step in N5. |
| M13. The table was not fair to B. | 8.10.2: a column for A2A, the costs of A, and the open choice for A2A. |
| M14. N1 and N2 did not wait for the spike. | Section 17. |
| M15. With no notification, a person must look at the page. | 8.10.8 and section 17: N4 is in the smallest set, a count and a metric. |
| M16. Hosted arguments are redacted, and the draft said only "cut". | 8.10.1, 8.10.4, 8.10.7, risk 15. |
| M17. The record did not show that the approver controlled the service account. | 8.10.5: the `CheckPrincipalBind` flag and the warning. |
| Minor findings | Two expiry times. Conditional updates. "The interrupt outcome", and the limit of fail closed. Error names. The compare uses the principal. Unknown keys in a `resume` entry. The hash guard. Who hashes and cuts. "Probably blocks". `ListRoleGrants`. The `[approvals]` keys. The counts of actions and roles. The migration and the policy revision of N1. |
| Q1. Can `platform_admin` decide in each org? | 8.10.5: the approver must be a member of the org. |

**Not folded in**

| Finding | Reason |
|---|---|
| m8. A keyed digest for `args_hash`. | The hosted approvals use the same hash with no key. 8.10.4 states the limit. One function for the two tables has more value. |
| M3, the option "compare the tool call events of the resumed run with the hash". | An agent that changes the call can also change its events. The limit is stated. |
| M9, a fixed cancel value for the kind "other". | The platform would define a protocol value for each adapter. The thread is lost, and the page says so. |
| Q2. Is "approve or deny" acceptable for a question of an agent? | A question for the owner at Gate 1. |

The role `agent_route_reader` of the first round has the name `agent_gateway` now, because it holds
three actions.
