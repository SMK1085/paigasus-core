# SMA-1038, part 1: External agents: the registry, the live route of the gateway and the first slice

- **Issue:** SMA-1038, "External agents: spec and ADR for the registry in the agent host, the gateway
  route and framework detection". Part 0 of SMA-1037.
- **Date:** 2026-12-28
- **Status:** approved at Gate 1 on 2026-12-28. The words of the owner, as the coordinator of the
  work gave them: "yes approved, go ahead with the PR, ADR and Linear issues". The coordinator states
  that the approval covers each recommendation of this text. Each reason in this text is the reason
  of the author, unless a line quotes the owner.
- **Part 2:** `2026-12-28-sma-1038-entry-paths-inbox-subagents-approvals-design.md` has the entry
  paths, external agents on the inbox, subagent calls and approvals. "Part 2, 6.4" means section 6.4
  of that document.
- **ADR:** ADR-0034, https://app.notion.com/p/444830e8fbaa810e85fffd704bd8b3ed . The text as it was at Gate 1 is in
  `2026-12-28-sma-1038-adr-0034-draft.md`.
- **Follows:** SMA-852 (agent registry), SMA-799 and SMA-1001 (agents console), SMA-756 (MCP route),
  SMA-986 (sealed model credentials), SMA-972 and SMA-1036 (TLS to IAM)
- **Code base:** paigasus-core at `9b61d7e2`. The branch is now on `c311532d` (SMA-994), which
  changed IAM and the gateway: the facts that a decision depends on were checked again there, and
  the file line numbers of `action.rs` and `roles.rs` moved by a few lines. paigasus-helikon at
  `6ced66e5`
- **History:** this text had three challenge rounds, and a fourth after the owner decided the model
  of part 2. The earlier versions are in the history of the branch
  `feature/sma-1038-external-agents-spec`.

Labels in this document:

- **[Sven]** is a decision by Sven, in his words or by a clear statement to the coordinator.
- **[Call]** is a decision by the author. It is open to correction at Gate 1.
- **[Approved]** is a [Call] that Sven approved at Gate 1 on 2026-12-28. The reason in the text is
  the reason of the author, not of the owner.
- **[Read]** is a fact read in the source on 2026-12-28. Nobody ran the code.
- **[Assumed]** is not checked. The plan must check it before it builds on it.
- **[Measured]** is a result of a run in the spike SMA-1065 (section 15). "Read in code" in such a
  line means that no run shows it.

This issue makes documents. It makes no product code. The sibling issues of SMA-1037 make the code,
and section 17 lists the changes that this document makes necessary in them.

## 1. Problem and intent

A developer runs an agent as a service of their own. The agent uses Helikon, Strands, LangGraph or a
different framework. Paigasus cannot register such an agent, cannot call it and cannot show it.

The intent has three parts:

1. An admin registers an external agent in `agents-console`, with a label and a URL.
2. A client calls the agent through the gateway, live. The gateway authenticates the caller, authorizes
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
- Background jobs, schedules and events on the gateway route. They use the inbox **[Sven]** (part 2).
- Subagent calls and approvals. Part 2 has their design. This document has only what the first
  slice must prepare for them.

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
| 1a | Service that stores the data | The agent host, in `agents/v1`. | [Approved] | 5 |
| 2 | Delivery to the gateway | The gateway reads the routes from the agent host with one RPC, and keeps a cache for each org. | [Call] | 6, 7 |
| 3 | Protocol | AG-UI 1.0 first, A2A after it. No translation between protocols. Inside AG-UI, the gateway builds the body that it sends (8.3). | [Approved] | 4 |
| 4 | Trust between the agent and the gateway | A bearer credential for each agent. The agent host seals it to the gateway key. | [Call] | 9 |
| 5 | Service that probes | The gateway. It reports to the agent host. | [Call] | 10 |
| 6 | Authorization | New IAM actions and roles (6.3). The invoke action has the agent as its resource [Sven]. The narrow role for registration is [Approved]. | [Call] | 6.3, 6.4 |
| 7 | Private addresses | The rule of the MCP route, with a list of its own: `[[agents.private_target]]`. | [Call] | 8.6 |
| 8 | Console | `agents-console`. `gateway-console` gets no Agents page. | [Sven] | 12 |
| 9 | Identity of the agent | A registration can name one service account for model calls. `CheckPrincipalBind` guards it. | [Call] | 5.4 |
| 10 | Ids that are bound to the caller | A keyed hash for the AG-UI thread id, with the entry path in it, and a body that the gateway builds from a list of known fields. An owner record in Redis for the A2A ids. | [Call] | 8.3, 8.4, 8.9 |
| 11 | Shape of the record | A kind on `agent`, a side table for the external fields, and a service of its own in the API. | [Approved] | 5 |
| 12 | Audit of a registry change | A change record in the database of the agent host, in the same transaction, for external agents. | [Call] | 5.6 |
| 13 | Probe work | The agent host gives it. One RPC returns the due agents and claims them. | [Call] | 10.2 |
| 14 | Speed of a change | No event in the first version. A new call sees a change in at most 30 s, or 300 s while the agent host is down. **Revised by SMA-1175, see `2027-01-01-sma-1175-agent-route-events-design.md`.** | [Approved] | 7.3 |
| 15 | Permissions for each agent | The invoke action has the agent as its resource, for a person and for a key. A role at one agent permits that agent. In the first slice. | [Sven] | 6.4 |
| 16 | Scope of the gateway key | An API key cannot have the Root scope. The gateway services of the agent host do not use the key scope rule. The gateway uses a credential of its own for the agent host. | [Approved] | 6.2 |
| E1 | Entry paths | An agent has a set of permitted paths: `interactive`, `agent_call`, `inbox`. The default is deny. Each run records its path. The first slice has only `interactive`. | [Sven] | 5.2, 8.2, part 2 |
| E2 | Background jobs | They use the inbox and the outbox, not the gateway route. | [Sven] | part 2 |
| S2 | Resume in the audit record (SMA-1072) | The record marks a run as a resume. It names the caller as each record does. | [Call] | 11.3 |
| S4 | The approval format of an agent | An admin selects it at registration. Detection only suggests a value. | [Approved] | part 2, 6.4 |
| S5 | `forwardedProps` | The gateway drops it at first. A later list of permitted keys for each agent can open single keys. | [Approved] | 8.3 |
| S6 | The text of a `RUN_ERROR` event of the agent | The code passes. The gateway replaces the text. | [Approved] | 8.3 |
| A12 | `system` and `developer` messages | The gateway refuses them by default. Each agent has a switch. | [Call] | 8.3 |

## 4. Decision 3: the protocol

### 4.1 Input of the owner

**[Sven]** The solution must not force each developer to adopt the Helikon protocol. Paigasus cannot
support each protocol. The clients have this rank: the console, background jobs, other agents, then
people.

The owner approved the protocol order at Gate 1 **[Approved]**.

### 4.2 Direction

- First: AG-UI 1.0, an HTTP POST with an SSE answer. It serves the console.
- After it: A2A. It serves other agents. AG-UI has no cancel request, no reconnect and no
  background run.
- Background jobs do not use a protocol of the gateway. They use the inbox **[Sven]** (part 2). The
  worker of the agent host then calls an external agent through the gateway, over AG-UI.
- MCP stays at `/mcp/{label}`.
- OpenAI Responses comes only on demand.
- Not planned: Chat Completions for agents, the LangGraph Agent Server API, AgentCore
  `/invocations` as a protocol of its own, IBM ACP, and the Helikon runs protocol on the agent route.
- The gateway does not translate between protocols. It is not a plain pass-through of AG-UI: it
  builds the request body from known fields, drops some events, and builds the resume of an approval
  (4.7, 8.3, part 2, 6.4).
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

The research used specifications and source code. Nobody ran an agent. The spike ran agents later:
see 4.7 and section 15.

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

### 4.7 What the spike changed for this decision

**[Measured]** SMA-1065 ran Helikon, Strands and LangGraph agents behind a recording proxy. Each of
the three did a basic run through the proxy, so AG-UI first is workable (P14). But the cost of
AG-UI at a gateway is larger than the first draft said:

- **A closed connection is not a cancel.** Helikon stops. Strands stops the model stream and an
  async tool, and a sync tool runs to its end. LangGraph runs the model answer and each tool to its
  end. No agent started a new model request. Limits: the Anthropic model format only, one ASGI
  server (`uvicorn` 0.58.0). AG-UI 1.0 has no other stop. A2A has a cancel request.
- **The gateway cannot pass the body with no change.** The Python adapters read `thread_id`, and
  LangGraph reads an approval from `forwardedProps` (8.3).
- **The gateway cannot pass each event.** LangGraph `RAW` frames held the model credential (8.3).
- **The resume of an approval has a form for each framework,** and after a bad form, each tested
  approval of that LangGraph interrupt failed. The only measured way on was an edited user message,
  which makes a new call (part 2, 6.4).
- **Helikon has no interrupt** on AG-UI. It denies the call and continues.

How this changes the weight **[Call]**:

- For the console, AG-UI stays the better first protocol. The reasons of 4.3 hold.
- The first draft gave background jobs to A2A. The owner decided that they use the inbox. So the
  missing cancel and the missing background run of AG-UI matter less for the order: a job does not
  hold a connection, and the worker handles a broken run (part 2, 5.3).
- The recommendation stays "AG-UI first, A2A after it".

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
| `entry_paths` | A set of `interactive`, `agent_call`, `inbox`. The default is empty, so a new agent accepts no call until an admin selects a path (part 2, section 3). The first slice accepts only `interactive` and refuses the other two values. |
| `interrupt_approval`, `approval_format` | Part 2, 6.4 and 6.5. Later issues add them. |
| `forwarded_props_keys` | A list of key names, default empty (8.3). A later issue adds it. |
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
flag, the entry paths, the switch `allow_system_messages`, an approval setting, the credential or
the bound service account changes. The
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
- In the first slice, the value is used only for the header signal of the detection (10.3). It is
  not an input of an authorization decision there. With subagent calls, it becomes the identity of
  the agent as a caller, and IAM decides for it (part 2, 4.4).
- Without this value, the header signal does not work for that agent. All other functions work.

### 5.5 The places that need a kind check (acceptance criterion 3)

**[Read]** Paths are below `rs/crates/services/paigasus-agent-host/src/adapters/persistence/` if not
given in full. The spec challenger read each SQL statement on `agent` on 2026-12-28.

**The database enforces the most important check, as a temporary rule [Call].** `inbox` gets a
column `agent_kind` with the constant value `hosted`, and a foreign key on
`(org_id, agent_id, agent_kind)` to the unique constraint of 5.2. So an inbox for an external agent
cannot exist, also when a query misses its filter.

**This rule is temporary [Sven].** The owner decided that an external agent can run from the inbox.
The issue that builds that path (part 2, B1) removes the constant column and the key. Until then,
the worker has no run kind for an external agent, and an inbox for one would give a run with an
empty model. The migration and the code comment say "temporary, see part 2, 5.2". The list below of
statements that "need no change" is then the review list of that issue. A run, a lease, an inbox event, an approval, a timer and a delivery all hang on an inbox. So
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
  label, description, URL, protocol, protocol version, `route_generation`, the entry paths, the
  switch `allow_system_messages`, and the stored credential result (10.1). A change of that result
  does not change `route_generation`. Later issues add the approval settings and the list
  `forwarded_props_keys`. The description is there for the descriptor of 8.1. Later the answer also
  holds the sealed credential and the bound service account. It holds no instructions, no model, no
  health state and no detection value. The answer has no pages: the limit of 5.3 keeps it small.
- `ClaimAgentProbes` (10.2).
- `ReportAgentObservations` (10.2).
- Later: `ListAgentModelPrincipals` (10.3, SMA-1053).
- Later: the approval RPCs of part 2, 6.5.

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

All actions and roles stay in IAM. `STARTER_POLICY_REVISION` goes from 17 to 18 **[Read: it is 17 at `c311532d`]**.
The table has the actions of this document. Part 2 adds its own, each with a later revision.

IAM sorts each action in two exhaustive matches **[Read]**: `is_write` and
`refused_for_agent_egress` (`paigasus-iam-core/src/authz/action.rs:351`, `:431`). A write action is
refused in an archived org. The table gives the class of each new action.

| Action | RPCs | Write | Refused for agent egress | Role that holds it |
|---|---|---|---|---|
| `ReadAgents` (exists) | Get and list of the two services, `ListAgentChanges` | as today | as today | `agent_admin`, `org_admin` (as today) |
| `ManageAgents` (exists) | The writes of `AgentService`. No change. | as today | as today | `agent_admin` |
| `ManageExternalAgents` (new) | Each write of `ExternalAgentService`, the credential RPCs, the declared framework. It also permits get, list and `ListAgentChanges` of external agents. | yes | yes, as `ManageMcpServers`: it selects where a call goes | `agent_admin`, and the new role `external_agent_registrar` (scope: org) |
| `InvokeAgent` (new) | The routes below `/agents` of the gateway. The resource is the agent (6.4). The name has no "external" in it, because a later path can invoke a hosted agent. | yes, as `InvokeModel` and `InvokeMcpTool` | as `InvokeMcpTool` | The new role `agent_user` (scope: org, or one agent. A team or a project is not a parent of an agent in 6.4, so a grant there would permit no agent, and IAM refuses it.) |
| `ReadAgentRoutes` (new) | `ListAgentRoutes`, `ListAgentModelPrincipals` | no | yes | The new role `agent_gateway` (scope: Root) |
| `ReportAgentObservations` (new) | `ClaimAgentProbes`, `ReportAgentObservations` | yes | yes | `agent_gateway` |

- **A narrow role for registration: yes [Call].** `agent_admin` also holds `ManageAgents`,
  `ManageCredentials` and `ReadCredentials` **[Read]** (`roles.rs:302`). A CI job or an agent that
  registers itself (SMA-1049) must not be able to change the instructions of a hosted agent or the
  credential vault. `external_agent_registrar` holds only `ManageExternalAgents`.
- The limits of this role: its holder can change the URL and the credential of each external agent
  of the org. A right for one agent is not in the first version.
- `agent_user` follows `gateway_user` and `mcp_user`. `org_admin` holds none of the three **[Read]**.
  A person who wants to use the call page needs `agent_user`.
- `agent_gateway` is for the link of 6.2 only.
- `ReadAgents` is not correct for the gateway, because it also gives the instructions of each hosted
  agent.

### 6.4 Permissions for each agent (decision 15)

**[Sven]** Permissions are for each agent, also for a person. The invoke action has the agent as
its resource. This is in the first slice.

**The code does not permit this today [Read]** (one search agent, at `9b61d7e2`, not run):

- IAM knows four resource types: Root, Organization, Team and Project
  (`paigasus-iam-core/src/authz/schema.rs:14-18`, `tenancy.rs:146-153`).
- An agent PRN exists only in the agent host (`paigasus-agent-host-core/src/ids.rs`). `IsAuthorized`
  on an agent PRN gives an internal error, not a denial
  (`paigasus-iam/src/adapters/persistence/pg_entity_slice.rs:172`).
- IAM reads the parents of a resource from its own database, never from the PRN of the caller
  (`pg_entity_slice.rs:58-134`).
- A role grant has the scope Root, Organization, Team or Project (`authz/model.rs:104-118`). A grant
  cannot have the scope of one resource.
- The MCP route checks `InvokeMcpTool` on the org or on the key scope, never on a server. Model
  grants and tool grants name an id for a team, a project or a key, outside the IAM decision. Neither
  has a person as its subject.
- The agent host checks `ManageAgents` and `ReadAgents` on the org PRN.

**The design [Call]:**

- **A new resource type `Agent` in the Cedar schema of IAM.** Its PRN is the agent PRN of the agent
  host, `prn:pgs:agents::<org>:agent/<uuid>`. `InvokeAgent` applies to it.
- **The parent is the org in the PRN.** IAM stores no agent. The loader makes the entity from the
  PRN, with the org of the PRN as its only parent, after it found that org in its database. So IAM
  does not check that an agent exists. The gateway does: it asks only for an agent that the route
  answer of the agent host holds, and that answer comes from the org of the request.
- **The Cedar entity id of an agent holds the org and the agent id.** Today the id of an entity is
  only the UUID of the resource, and the org of the PRN is dropped **[Read]**
  (`paigasus-kernel/src/cedar.rs:18-22`). With that rule, an admin of org X could write a grant at a
  PRN with org X and the UUID of an agent of org Y, and the grant would match the agent of org Y.
  The team loader reads the parent from the database for the same reason **[Read]**. So for the type
  `Agent`, the entity id is the org id and the agent id together, for the resource and for the scope
  of a grant. A grant in org X then never matches an agent of org Y. The change is in the kernel
  function `to_cedar_uid`, which the loader, the engine and the grant link all use. A change only in
  the loader would make each decision a denial.
- **The entity copies the status of its org.** The rule that forbids writes in an archived org reads
  `effective_status` on the resource **[Read]** (`roles.rs:477`). Without the copy, an agent of an
  archived org stays callable.
- **A role grant can have the scope of one agent.** `GrantScope`, `TenancyNodeRef` and `NodeKind`
  get the kind `Agent`, and the storage of role grants too (the column `scope_kind` has a check
  constraint). Only roles that hold an action on an agent can have this scope: `agent_user` in the
  first slice.
- **Who can write such a grant.** `GrantRole`, `RevokeRole` and `ListRoleGrants` apply to the type
  `Agent` too. Without that, each grant at an agent is denied, also for a platform admin, because
  the request does not pass the schema **[Read]**. A person who holds `GrantRole` at the org can
  grant at each agent of the org, through the parent. `agent_admin` and `external_agent_registrar`
  do not hold `GrantRole` **[Read]**, so a person who registers an agent cannot give access to it.
  The scope check of a grant needs a rule for a node that IAM does not store: the org must exist.
- **A rollback of IAM.** An IAM release that does not know the scope kind `Agent` cannot load the
  role grants when one such grant exists **[Read]** (`pg_role_grants.rs:160-166`). So the reader
  goes out one release before the writer, or a rollback first deletes these grants.
- **The result.** `agent_user` at the org permits each agent of the org, as the role templates work
  today (`resource in ?resource`). `agent_user` at agent A permits only A. "A user has access to A
  and not to B" is then a grant at A and no grant at the org.
- **A key.** The decision is the same for the service account of a key. The gateway also keeps the
  key scope rule of today: the agent must be in the org of the key scope.
- **The context.** The schema declares a context for `InvokeAgent` (part 2, 4.3). Each attribute is
  text and optional, because the wire type is a map of text to text **[Read]**. The first slice
  sends `entry_path = interactive`.
- **The service account of an agent.** `InvokeAgent` is never the right of an agent to call a
  different agent. Part 2, 4.4 uses a second action for that. A grant of `InvokeAgent` to the
  service account of an agent lets that agent call the live route with its own key. So the gateway
  refuses the path `interactive` for a caller that is the registered service account of an agent,
  from the issue that adds that binding on.
- **An archived agent.** A grant at an archived agent has no effect, because the route answer does
  not hold the agent, and an archived agent cannot come back. The screen that writes a grant reads
  the agents from the agent host.
- **The screens.** `iam-console` shows a role grant with the scope of an agent as an id. The grant
  is written from the detail page of the agent in `agents-console`, which knows the label.

This replaces the first design of this section: a separate grant table for API key traffic only,
after the first slice (SMA-1048). SMA-1048 becomes the IAM issue of the first slice.

**The alternative** is that separate table, with persons as subjects too, and `InvokeAgent` on the
org. It needs no change of the Cedar schema. It lost because the owner decided that the agent is the
resource, and because a policy of an org could then not name an agent.

**The cost.** The first slice gets one IAM issue more (section 17). It changes the schema, the
entity loader, the grant model and its storage, and two consoles. A decision for one agent costs one
`IsAuthorized` call for each run, as today.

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

> Revised by SMA-1175, see `2027-01-01-sma-1175-agent-route-events-design.md`.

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
| A stream that is open | The gateway ends it at the next refresh that shows the change: at most 30 s. While the agent host is down, it ends when the cache entry of its route is older than the maximum stale time and one more load fails: at most 303 s. Without these rules, the limit would be the stream time of 3600 s. |

- The changes are: disable, archive, a new URL, a new credential, a removed credential, and each
  other change of `route_generation`.
- **The gateway ends open streams of a changed route [Call].** When a refresh shows that a route is
  gone or has a new `route_generation`, the gateway ends each open stream of that route with a
  `RUN_ERROR` event and the reason `agent-route-changed`. It also ends each open stream of a route
  whose cache entry is older than the maximum stale time, with the reason
  `agent-registry-unavailable`: during an outage of the agent host, no refresh can show a change.
  Before that, it loads the entry one more time, because a refresh of many slow orgs can come too
  late to a healthy org. This adds the load timeout at most. The load can also wait too long for its
  place, so the reason does not always mean an outage.
  SMA-1043 builds it. The first slice does
  not have it, so there the limit of an open stream is the total stream time.
- **The end of a stream is not a stop of the agent [Measured].** After a disable, a Strands agent
  finishes a sync tool that runs, and a LangGraph agent finishes the model answer and the tool that
  runs. No measured agent started a new model request after the close. So "disable" stops new calls
  and the output to the client. It does not stop a tool that runs. The console text for "disable"
  and the guide must say it.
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

- **Order:** IAM (the new actions and roles, policy revision 18), then the agent host (`m0016`),
  then the gateway with `[agents] enabled = false`, then the console, then `[agents] enabled = true`.
- A new agent host with an old IAM asks for actions that IAM does not know. The old IAM
  answers `InvalidAction`, and each new RPC then answers 503, not "not permitted". Hosted agents are
  not affected.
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
  `InvokeAgent` on the agent, as for a run.
- The paths `/agents/mcp` and `/agents/inbox-run` are reserved for part 2. The registration refuses
  the labels `mcp`, `inbox-run` and `approvals` from the first slice on, because a label cannot
  change.
- `POST /agents/{label}/ag-ui`: an AG-UI run. The answer is an SSE stream.
- Later: `POST /agents/{label}/a2a` (SMA-1056), and a card that the gateway makes (SMA-1071).
- The gateway serves no WebSocket for an agent.

The gateway has no CORS support **[Read]**, so a browser cannot call these routes. The console calls
them from its server (12).

### 8.2 The order of the checks

1. Authentication, as on each route **[Read]** (`adapters/http/auth.rs`): an API key or an OIDC
   access token as the bearer value. A person gives the org with the header `paigasus-org`.
2. The org of the scope. No org gives 404.
3. The request rate limit of `[limits]`.
4. The route lookup in the cache. An unknown label gives 404.
5. **The entry path.** The route must hold `interactive`. Else the answer is the same 404.
6. **Authorization:** `IsAuthorized` for `InvokeAgent` on the agent PRN, with the credential of the
   caller and the context `entry_path = interactive` (6.4). A refusal gives the same 404, so a caller
   with no right cannot find out which labels exist. This step is after the lookup, because the
   gateway needs the agent id for the resource. The MCP route decides before its lookup **[Read]**.
7. The body: the size limit, the JSON parse and the input rules (8.3).
8. The thread id binding (8.4).
9. **The run id of the gateway.** The gateway makes an id for each call that it sends to an agent,
   and logs it. From SMA-1044 on, the call record holds it. It is not the `runId` of the client,
   which the client selects and can use two times **[Measured]**. Subagent calls and approvals use
   it as the root run id (part 2).
10. The call to the agent, through the egress guard (8.6).

### 8.3 The run input and the events

**The gateway builds a new body from a list of known fields [Call].** It parses the body into types
of its own for AG-UI 1.0, and sends the serialized form of these types. A field that the types do
not know does not get to the agent. The first draft passed unknown fields. The spike showed that
this is not safe **[Measured]**:

- The Python adapters accept `thread_id` as a second spelling. With `thread_id` and no `threadId`,
  the value of the client selected the thread, and one caller read and changed the state of a
  different caller on Strands (with a session manager) and LangGraph.
- LangGraph ran an approved tool from `forwardedProps.command.resume`, in six forms, also with the
  spelling `forwarded_props` and with JSON text. A block of single keys is not sufficient.

A list of things to remove would need each spelling of each adapter. A list of known fields does
not.

The fields of the body:

| Field | Rule |
|---|---|
| `threadId` | Necessary. Text with 1 to 256 bytes. The gateway sends the bound value (8.4). A body with no `threadId` gives 400. |
| `runId` | Necessary. Text with 1 to 256 bytes. It passes. The adapters answer 422 with no `runId` **[Measured]**. |
| `messages` | Necessary, can be empty. The adapters answer 422 with no `messages` **[Measured]**. The role rule and the tool call rule below apply. |
| `protocolVersion` | The gateway sends its own version, the constant `"1.0"`, when the client declares a 1.x version **[Approved]** (2026-12-29). It never passes the text of the client. No value, or `null`: the gateway sends none. The rules for each other value are below the field table. |
| `parentRunId`, `tools`, `state`, `context` | They pass, as parsed values. They did not select stored state on the measured agents **[Measured]**. |
| `resume` | Refused in the first slice, for each caller. Part 2, 6.5 says when a resume passes. |
| `forwardedProps` | Dropped **[Approved]** (point S5). With a later issue (F2 of section 17), an agent can have a list `forwarded_props_keys`: the gateway then sends an object with only these top-level keys. The names `command` and `resume`, in each case form, can never be in the list. A value that is not an object is dropped. |
| Each other key, also `thread_id` and `forwarded_props` | Dropped. |

- A duplicate key gives 400, at the top level and in each message.
- Numbers keep their text form.
- The gateway does not refuse a body because of a dropped key **[Call]**. A refusal would break each
  client library that sends `forwardedProps` by default. The answer has a header
  `paigasus-agent-dropped-fields` with the names of the dropped top-level keys, and the gateway
  writes a log line. From SMA-1044 on, the call record (11.3) holds the names too.
- **The field list is the table "The field table (SMA-1040)" at the end of the rules for the body.**
  A field that the table does not have is lost with no error, so the table is a part of the contract.
- **The cost for a developer.** A client cannot send `forwardedProps` to the agent until that issue, and
  then only keys that an admin registered. LangGraph commands of the client (`command`) never pass. A
  new field of a later AG-UI version does not pass until a gateway release knows it. A field of a
  message that AG-UI 1.0 does not define does not pass.
- **Headers.** The gateway sends no header of the client to the agent (11.1). That includes
  `X-Amzn-Bedrock-AgentCore-Runtime-Session-Id`: with it, Helikon uses the header value and not the
  thread id **[Measured]**. The gateway does not set this header itself in the first version.
- **`system` and `developer` messages (acceptance criterion 12) [Call].** The role of each message
  must be in a list: `user`, `assistant`, `tool`, and the other roles of AG-UI 1.0 that are not
  `system` or `developer`. An `activity` message is permitted and dropped. A different role gives 400 `agent-input-refused`. The switch
  `allow_system_messages` of the agent adds the two roles. The default is off.
  - Reason: the caller controls the history. These messages reach the model on Helikon
    **[Measured]**. They did not reach the model on Strands and LangGraph (LangGraph: tested only as
    the first message).
  - The rule does not make the history safe. A forged `assistant` message reached the model on
    Helikon, on LangGraph and on Strands with no session manager **[Measured]**. The guide
    (SMA-1061) must say: an agent must not use the message history, the context or the state for an
    authorization decision.
- **A tool call with no result is refused [Call].** The check follows the order of the messages:
  each tool call of an `assistant` message needs a `tool` message with its `toolCallId` after it,
  and a tool call id can occur in only one `assistant` message. Else the answer is 400
  `agent-input-refused`, and the error names the `toolCallId`.
  - Reason **[Measured]**: Strands with no session manager replaces its history with the `messages`
    of the client and runs a tool call that has no result, with no model request and no approval. A
    call that has a result did not run.
  - **A call and its result stay together (SMA-1040).** Adapters remove or merge messages before they
    make the history. A call whose result goes away is then a call with no result.
    - **`subagentRunId`: the gateway gives each result the value of its call**, or removes the field
      when the call has none. LangGraph removes each message with this field, and Strands does so with
      `subagent_visibility="attributed"`. A difference is permitted in AG-UI: the value of a result
      names the run that executed the tool. So the gateway does not refuse it. The cost: the agent
      does not see which run executed the tool. The copies can add at most 1 MiB to a body, and more
      gives 400.

    These forms give 400:
    - A `tool` message whose `id` starts with `<a call id of the history>::`, when its `toolCallId`
      does not start with the same text. Strands reads this form as the mark of a subagent message.
    - A `tool` message whose `id` is also the `id` of a different message. LangGraph keeps one message
      for each id, at the place of the first one. The message of its own call can have the same id,
      because AG-UI clients can make it so: then the result replaces the call.
    - An empty tool call id. Strands drops a result with an empty id.
    - **[Measured]** with `ag_ui_strands` 1.2.0 and `ag_ui_langgraph` 0.2.0 and a mock model, with no
      gateway rule: a different `subagentRunId` and the id with `::` ran the tool on Strands. A
      different `subagentRunId` and the id of a different message ran it on a LangGraph graph that
      goes to its tool node when the last message has a call. With the rules, no forged call ran on
      Strands or on the agent of `create_agent`, which starts with the model.
  - **Limit [Measured]. The rule does not protect a graph that can get to a tool node before a model
    node in the same run.** An answered call can run there too:
    - With a direct edge from the start to the tool node, a forged call that has a normal result ran
      in the first request. The tool node of LangGraph does not check that the call has a result.
    - With an edge that first looks for an open call, a forged call ran in a later request. The
      gateway does not know the messages of the checkpoint. The adapter drops a result whose `id` is
      the id of a stored message, and a result that is equal to a stored result of the same call id.

    The guide must say: each path from the start of a run to a tool node must go through a model
    node.
  - A repeated id is refused because of the measured case "the tool call id of an approved call":
    the history `[call X, result X, changed call X]` must not pass.
    **The cost:** a model vendor or an agent that uses a call id again in each turn, for example
    `call_0`, makes a history with a repeated id. A client that sends these calls as they are gets 400
    from the second tool turn on. The guide must say: the ids of tool calls must be unique in a
    thread, and an agent with such a vendor must make its own ids.
  - This does not break tools of the client, which AG-UI permits. There the agent sends the tool
    call, the run ends, and the next run of the client holds the call and its result.
  - **The rule refuses two normal cases, and each needs a fix on the client side.**
    - A history after a run that stopped at an interrupt holds the pending call with no result. So
      a resume run carries no history: the gateway sends `messages: []` (part 2, 6.4). A turn that
      has an approval and a tool of the client at the same time is not supported.
    - A stream that was cut in a tool call (a limit, a closed page, a changed route) leaves such a
      call in the history of the client. The client must add a `tool` message with an error text
      before its next run. SMA-1069 does this in the console, and the guide says it.
  - Not measured: a tool of the client in `tools` with the name of a tool of the agent that needs
    approval.
  - Limit: one adapter in one configuration was measured. A different adapter can run a call from
    the history in a different way. The guide must say: a Strands agent needs a session manager.

**The field table (SMA-1040).** The source is the frozen schema of AG-UI 1.0,
`https://ag-ui.com/spec/1.0/schema.json`, in the official repository
`ag-ui-protocol/ag-ui`, file `spec/1.0/schema.json` at commit
`4b5a76cc1a03d491a12935431e4f8883a584e5bb`, SHA-256
`4b5c93226838a0e72d88e6c5df20633c686c49fcb75d9be2815c6cbf9e48e71a`. The project does not change a
frozen version: its own test holds the same digest. The column "Source" names the definition below
`$defs`. A field with `*` is necessary, and a body without it gives 400. "Opaque" means any JSON
value: the gateway keeps its text and does not look inside, except for duplicate keys.

| Object | Fields that pass | Source |
|---|---|---|
| The body | `threadId`\* (the bound value), `runId`\*, `parentRunId`: text. `protocolVersion`: text (the constant `1.0`). `messages`\*: list. `tools`, `context`: lists. `state`: opaque. | `RunAgentInput` |
| The body, not passed | `forwardedProps`: dropped. `resume`: refused. | `RunAgentInput` |
| Message `user` | `id`\*, `role`\*, `content`\* (text or a list of content parts), `name`, `encryptedValue`, `metadata`, `subagentRunId` | `UserMessage`, `BaseMessage`, `Attributable` |
| Message `assistant` | `id`\*, `role`\*, `content` (text), `toolCalls` (list), `name`, `encryptedValue`, `metadata`, `subagentRunId` | `AssistantMessage`, `BaseMessage`, `Attributable` |
| Message `system`, `developer` (only with `allow_system_messages`) | `id`\*, `role`\*, `content`\* (text), `name`, `encryptedValue`, `metadata`, `subagentRunId` | `SystemMessage`, `DeveloperMessage`, `BaseMessage`, `Attributable` |
| Message `tool` | `id`\*, `role`\*, `content`\* (text or a list of content parts), `toolCallId`\*, `error`, `encryptedValue`, `metadata`, `subagentRunId` | `ToolMessage`, `Attributable` |
| Message `activity`, not passed | The gateway drops the complete message and does not check its fields. | `ActivityMessage` |
| Message `reasoning` | `id`\*, `role`\*, `content`\* (text), `encryptedValue`, `metadata`, `subagentRunId` | `ReasoningMessage`, `Attributable` |
| Tool call | `id`\*, `type`\* (`function`), `function`\*, `encryptedValue`, `metadata` | `ToolCall` |
| `function` of a tool call | `name`\*, `arguments`\* (text) | `FunctionCall` |
| Content part `text` | `type`\*, `text`\*, `id`, `metadata` (opaque) | `TextPart` |
| Content part `image`, `audio`, `video`, `document` | `type`\*, `source`\*, `id`, `metadata` (opaque) | `ImagePart`, `AudioPart`, `VideoPart`, `DocumentPart` |
| Source `data` | `type`\*, `value`\*, `mimeType`\* | `DataSource` |
| Source `url` | `type`\*, `value`\*, `mimeType` | `UrlSource` |
| Source `file` | `type`\*, `value`\*, `mimeType`, `provider` | `FileSource` |
| Tool | `name`\*, `description`\*, `parameters` (opaque), `metadata` | `Tool` |
| Context entry | `description`\*, `value`\* (text) | `Context` |

The roles of AG-UI 1.0 (`Role`) are `developer`, `system`, `assistant`, `user`, `tool`, `activity`
and `reasoning`. So the default list of the gateway is `user`, `assistant`, `tool`, `activity` and
`reasoning`. AG-UI 1.0 says that a client must remove `activity` messages before it sends a run. Not
each client does it, so the gateway drops them. The tool call rule applies to the messages after the
drop.

Rules for the table:

- `metadata` is an object with free keys (`Metadata`), except in a content part, where it can be any
  value.
- A known field with a wrong type gives 400. A role, a content part type, a source type or a tool
  call type that the table does not have gives 400 too. The retired part type `binary` is one of
  them. **This is a deviation from AG-UI 1.0 for new minor versions.** The standard says that a reader
  removes a part or a source of a type that it does not know. The gateway refuses the body, because a
  removed part changes what the model reads, and the caller would not see it. So a client that uses a
  new type of a later 1.x version gets 400 until a gateway release knows the type.
- **The sources `url` and `file` let the caller select what the agent gets.** The gateway passes the
  value and does not check it. The agent or its model vendor then reads that URL or file, with the
  network access and the rights of the agent. The guide (SMA-1061) must say: an agent that reads such
  a source needs its own list of permitted hosts, and must refuse private addresses.
- An optional field with the value `null` is left out. AG-UI 1.0 does not permit this `null`, and
  older clients send it.
- An unknown field of a nested object is dropped with no name in the header. The header and the log
  line name only the top-level keys.
- A duplicate key at each depth gives 400. The rule above asks for it at the top level and in each
  message. A value that passes with its text must not have two readings either.
- A number over the range of a 64-bit float, for example `1e400`, and a nesting of more than 127
  levels give 400.
- **`protocolVersion`.** AG-UI 1.0 says that a proxy that changes the content declares what it emits
  itself. The gateway makes the body new with its own types for 1.0, so it declares `1.0`.
  - A declared version with a different major number, for example `2.0` or `0.9`, gives 400
    `agent-input-refused`. AG-UI 1.0 permits a refusal only in this case.
  - A text that is not `MAJOR.MINOR`, for example `latest`, does not stop the run, as AG-UI 1.0 says.
    The gateway sends `1.0`.
  - A value that is not a text gives 400, as for each other known field.
  - **[Measured]** on 2026-12-29: Helikon, Strands and LangGraph (`helikon`, `strands-s1` and
    `langgraph-l1` of the spike) accept `"1.0"` and give the same event types as with no version. The
    official TypeScript SDK 1.0.5 accepts it too.
  - The standard says that a producer should warn about a newer version. The gateway gives no warning.

**The events of the answer.**

- The gateway does not check the order of events, and it passes event types that it does not know,
  with these exceptions.
- **One answer holds one run.** After `RUN_FINISHED` or `RUN_ERROR`, the gateway sends no other event of
  the agent, and it adds no error of its own. It does not read these events. It sends no
  keep-alive comment either, and it waits 5 s at most for the agent to close the connection. Then it
  closes the connection itself, and the stream does not count for the limits of 8.7 any more. Late
  events do not make this time longer. AG-UI 1.0 also permits several runs on one stream: the
  gateway does not support this form.
- An event that the gateway cannot read ends the stream: no JSON object, no `type`, a duplicate key
  at a level that the rules read, or a nesting of more than 127 levels, as for the input.
- **The gateway drops each `RAW` event, and removes the field `rawEvent` from each event [Call].** It
  also removes the spelling `raw_event`, which the Python models accept.
  In a run with a model error, 3 of 9 frames of LangGraph held the `Authorization` header and the
  `api_key` of the model client, and a path of the installation **[Measured]**. These fields also
  hold the bound thread id. The first version has no switch for them.
- The gateway changes `RUN_STARTED` and `RUN_FINISHED` as 8.4 says. It removes the field `input` of
  `RUN_STARTED`, because that field repeats the body with the bound thread id.
- **Reserved names [Call].** The gateway drops each `CUSTOM` event of an agent whose name starts
  with `paigasus.`. An interrupt whose reason starts with `paigasus:` ends the stream, also when the
  event has other interrupts: without it, the client would see a different question or a success. The
  gateway never sends the header `paigasus-delegation` of a client to an agent. Part 2 uses these
  names for the platform.
  They are in the first slice, because an agent that uses such a name later would break.
- **`context` is never a place for platform data.** A value in `context` reached the model request
  and the session file on Strands **[Measured]**.
- **A `RUN_ERROR` event of the agent passes with its code, and the gateway replaces its text by a
  fixed text [Approved] (point S6).** The evidence for "the text is safe" is thin: one planned HTTP
  500 of a mock model. LangGraph passed the error text of the model and the path of the endpoint
  **[Measured]**. The text of a real vendor error, for example a 401, was not tested. The cost: a
  developer sees the text only in the log of the agent. A later switch for each agent can pass it.
  The gateway makes the event from a list, so that no other field can hold the text:

  | Event | Fields that the client gets |
  |---|---|
  | `RUN_ERROR` | `type`, `message` (the fixed text), `code`, `timestamp`, `usage` |
  | `SUBAGENT_ERROR` | `type`, `subagentRunId`\*, `message` (the fixed text), `code`, `timestamp` |

  `code` passes only as a text of 1 to 64 characters from `[A-Za-z0-9_.:-]`, and is left out in each
  other case. `timestamp` passes only as an integer. An entry of `usage` keeps the counts of
  `TokenUsage` that are integers, and `provider` and `model` with the same rule as `code`. A
  `usage` that is not a list of objects, or that has a duplicate key, is left out. A
  `SUBAGENT_ERROR` with no `subagentRunId` ends the stream.
- **Comment lines.** In the first slice, the gateway sends one fixed frame `:` for each comment line of
  the agent, so a Helikon run keeps its 15 s comments. The text of a comment does not pass: some
  Python clients end a line at characters such as U+2028 and 0x0B, and then read a new `data:` line in
  the comment. For the same reason, the gateway writes U+0085, U+2028 and U+2029 in an event as `\u`
  escapes. From SMA-1043 on, the gateway sends its own comments and
  drops those of the agent (8.7).
- AG-UI 1.0 permits `RUN_ERROR` as the first event **[Measured]**. The gateway passes it.
- The order of events had no deviation on Strands and LangGraph **[Measured]**. Helikon had three:
  `TOOL_CALL_RESULT` with no `messageId`, `THINKING_TEXT_MESSAGE_*` events, and a `messageId` that
  two runs of one thread use. SMA-1066 corrects them in Helikon, and SMA-1069 must read the old
  forms until then.

### 8.4 The thread id (decision 10, acceptance criterion 11)

The agent sees one credential, the credential of the gateway. So the agent cannot tell two callers
apart, and `threadId` selects stored state at the agent.

**[Call]** The gateway replaces `threadId` in the run input by a bound value:

```
bound = HMAC-SHA256(key, "paigasus-agui-thread-v1" | path | org | principal | agent id | threadId)
```

- Each part has a length prefix of 4 bytes, big-endian, as the seal context has **[Read]**
  (`paigasus-model-seal/src/aad.rs:34-66`). So two different inputs cannot give the same byte string.
- `org`, `agent id` and `principal` are UUIDs, each as 16 raw bytes. `threadId` is the UTF-8 text
  of the client. The tag is ASCII text.
- **`path` is the entry path, as ASCII text [Sven]:** `interactive` in the first slice. So a thread
  of the live route is never a thread of an inbox run or of a subagent call. Part 2 gives the parts
  of the hash for `inbox` and `agent_call`. The path is in the first slice, because the test vector
  below fixes the encoding.
- **The principal of an API key is its service account, not the key [Call].** The gateway has the two
  values **[Read]** (`domain/mod.rs:19-38`). With the service account, a new key keeps the threads,
  and two keys of one service account share them. For a person, the principal is the user.
- The gateway sends the first 128 bits of the result, with the version bits and the variant bits of
  a UUID version 8, written as a UUID in lower case **[Call]**. A UUID is the form that a framework
  expects most often for a thread id. Helikon, Strands and LangGraph accepted it with no change. The stored
  key was equal to it on Strands with a session manager and on LangGraph with SQLite, the two
  variants where it was checked **[Measured]**. No agent checks the
  form of the id.
- **The test vector (SMA-1040).** A later change of the encoding loses each thread. Two
  implementations, Python and Rust, gave the same values.

  | Part | Value |
  |---|---|
  | key | the 32 bytes `00 01 02 ... 1f` |
  | tag, path | `paigasus-agui-thread-v1`, `interactive` |
  | org | `0190a000-0000-7000-8000-000000000001` |
  | principal | `0190a000-0000-7000-8000-000000000002` |
  | agent id | `0190a000-0000-7000-8000-000000000003` |
  | `threadId` | `thread-ä-1` (11 bytes of UTF-8, `ä` is `c3 a4`) |
  | HMAC-SHA256 | `3bf2c2bbbd3fd9d68d6bd7ca6b9b8ea00c9aa63efa39ea83308d08aca0a4319a` |
  | bound value | `3bf2c2bb-bd3f-89d6-8d6b-d7ca6b9b8ea0` |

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
whose value is the bound value by the original value **[Call]**. The Python models also accept the
spelling `thread_id`, so the rule applies to it too. For Helikon these events are
`RUN_STARTED` and `RUN_FINISHED` **[Read]**. Strands and LangGraph have it only there too, after the removal of `RAW` and
`rawEvent` (8.3) **[Measured]**. The gateway does not change `state`, text, tool arguments or nested
fields.

**The bound value is not a secret.** It can get to the client: in the text of a Strands error for a
busy thread **[Measured]**, and in the result of a tool of the developer that returns its thread id.
The gateway cannot find each such place. A client cannot use the value, because the gateway always
computes the thread id itself and drops each other selector (8.3).

`runId` and `parentRunId` pass with no change **[Call]**. No measured agent uses them to select
stored state, and two runs with one `runId` are two normal runs **[Measured]**. Code of a developer
can select a session by each field (read in code): the guide must say that only the thread id is
bound.

With two callers and the same `threadId`, a plain proxy exposed history, interrupts and parallel
runs on Strands and LangGraph. With the bound value, each of these cases was isolated
**[Measured]**.

The agent logs a value that the client does not know. The audit record of a call holds the bound
value (11.3). So an operator can connect a log line of the agent to a caller.

### 8.5 Interrupts and resume

- The first slice refuses each `resume`. An interrupt of an agent passes to the client as an event.
- Part 2, 6.5 has the approval of a live run: a person in the console decides, the agent host stores
  the decision, and the gateway builds the resume.
- Only the caller who started a run can reach its thread. This is a result of 8.4. Strands finds an
  interrupt by the thread and the interrupt id. LangGraph finds it by the thread only **[Measured]**.
- **Helikon has no interrupt on AG-UI [Measured].** It sends `CUSTOM helikon.permission_denied` and
  a denied tool result, and the run continues. SMA-1067 must add an interrupt and a resume.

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
| `first_byte_timeout_ms` | 30000 | The value of the model routes. Not measured: the spike did not record the time to the answer headers. |
| `sse_idle_timeout_ms` | 600000 | A run with no event for 310 s passed on Helikon, Strands and LangGraph, on a path with no idle limit **[Measured]**. Strands and LangGraph sent no byte in that time. A tool that is silent for more than 600 s breaks the stream. |
| `keepalive_secs` | 15 | From SMA-1043 on, the gateway sends an SSE comment to the client when the agent is silent, and drops the comments of the agent. It is necessary: Strands and LangGraph send none **[Measured]**. Helikon sends one each 15 s. |
| `sse_max_stream_secs` | 3600 | |
| `max_event_bytes` | 4 MiB | |
| `max_streams_per_org`, `max_streams_per_principal` | 100, 10 | A refusal is 429. |

When the client closes the connection, the gateway closes the connection to the agent in less than
1 s. AG-UI has no other way to stop a run. **This does not stop each agent [Measured]** (4.7): a
tool that runs can run to its end on Strands and LangGraph. So a closed call page, a limit of the
gateway and a disabled route do not stop the cost or the effect of a tool that runs.

### 8.8 Errors

The error model is ADR-0019.

| Case | Answer |
|---|---|
| `[agents]` is off | The route does not exist: a plain 404. |
| No credential, or a bad credential | 401 |
| The label is unknown, disabled, of a different org, of a different protocol, with no path `interactive`, or the caller has no right on the agent | 404 `agent-not-found`, the same answer for each case |
| The registry is not available | 503 `agent-registry-unavailable` |
| A bad run input: no `threadId`, no `runId`, no `messages`, a refused role, a tool call with no result, a duplicate key | 400 `agent-input-refused` |
| A body with `resume` in the first slice | 400 `agent-input-refused` |
| A limit of open streams, or the request rate | 429 |
| The agent refuses the credential of the gateway (401 or 403) | 502 `agent-credential-refused` |
| The agent is not reachable, the address is refused, a redirect, a status that is not 200, or an answer that is not SSE | 502 `agent-unavailable` |
| The stream breaks, a limit ends it, the route changes (7.3), or an event is too large, after the first byte | A `RUN_ERROR` event that the gateway makes, with a reason code, then the end of the stream |

Each new code gets an entry in `contracts/proto/paigasus/common/v1/error.proto`.

The gateway never sends an error body of the agent to the client. Strands and LangGraph answer a bad
body with 422 or 415 and no event, and the 422 body repeats the request. Helikon answers 400 with an
event stream, or 200 with a `RUN_ERROR` event **[Measured]**. With the rules of 8.3, the gateway
refuses most of these bodies itself.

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
- A task that needs input has no design yet (part 2, section 13).

The alternative was a sealed id: the gateway gives the client an id that holds the owner, and stores
nothing. It was not chosen. The gateway would have to replace ids in each request and in each frame,
in the two directions, which is a translation of the protocol. An id of the agent in text or in an
artifact would stay unsealed.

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
it to the new key, and writes it back with a new RPC of the agent host. A reseal command
exists for the model credentials in IAM since SMA-994 **[Read at `c311532d`]**
(`model-credentials reseal`, `docs/ops/RUNBOOK-model-credentials.md`). SMA-1045 must add the agent
part, with the same command shape.

### 9.4 No caller identity for the agent

**[Call]** The gateway sends the agent no principal, no org and no key id. Reasons: a header with a
name is only as strong as the bearer credential, it gives personal data to a service of a tenant, and
the thread binding makes it unnecessary for stored state. SMA-1046 asked this question. For a subagent call, the agent gets a token that it cannot
read (part 2, 7.2). That keeps this rule.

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
    it. The route answer holds the stored value, so each gateway replica has it in its route
    cache, at most 30 s old. A replica reports when the result of a call differs from that value:
    "refused" for a 401 or 403 answer, "accepted" for a 200 answer. So a second replica corrects a
    report of the first one, and a URL change, which sets the stored value back to "not known",
    gives a new report at the next call. A replica sends at most one report with the same value for
    an agent in 60 s. A report with a different value is not held back. The stored value can be
    wrong for at most 30 s after a report of a different replica, until the next real call.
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
- The gateway asks for work each 15 s, with at most 50 rows for each call. When a call returns 50
  rows, the gateway asks again at once, so that a deployment with more than 200 due probes in a
  minute does not fall behind.
- When the agent host is down, the gateway drops its results.

### 10.3 Detection signals

The classifier is a pure module in `paigasus-gateway-core` (SMA-1051). Today the gateway has no such
code, and it reads no `User-Agent` of a caller **[Read]**.

Rules for all signals:

- The result has a framework, a version when one is known, a confidence (high, medium, low), the
  evidence and a time. `unknown` is a normal result.
- Two frameworks with equal confidence give `unknown`. A token of a vendor SDK alone gives `unknown`.
- One exception **[Approved]**: when the evidence names LangGraph and LangChain, and no other
  framework, the result is langgraph. The confidence and the version come from the LangGraph
  evidence only. The evidence keeps the LangChain entries.
- A value that an admin sets has priority over a detected value.
- **A detected value and a declared value never go into a Cedar entity, a policy input, a grant, a
  limit, a routing decision or the route answer.** `AgentRouteService` does not return them, so the
  call path of the gateway cannot use them.
- Each signal is a statement of the agent about itself. An agent can forge it. The console shows the
  result as a hint (12).
- Card text and endpoint text are untrusted input. The agent host refuses long text and control
  characters. The console shows the values as text only.

The rule table. "Fixture" names the verdict file of SMA-1065 below `docs/spikes/sma-1065/fixtures/`,
or says why no fixture exists. The verdict files come with a later commit of the spike branch. The
measured versions: Helikon `runtime-agentcore` 0.6.16, `strands-agents` 1.71.0 with `ag_ui_strands`
1.2.0, `langgraph` 1.3.6 with `ag-ui-langgraph` 0.2.0. A signal can change with each release.

| Signal | Rule | Result | Source and fixture |
|---|---|---|---|
| `GET` paths that answer | `/ping` answers, and `/openapi.json`, `/docs` and `/health` do not | helikon (AgentCore runtime), low. Many services have only `/ping`. | **[Measured]**, `signals` |
| `GET` paths that answer | `/ping`, `/openapi.json` and `/docs` answer, and `/health` does not | strands adapter, medium | **[Measured]**, `signals` |
| `GET` paths that answer | `/health`, `/openapi.json` and `/docs` answer, and `/ping` does not. The `/health` body holds the agent name. | langgraph adapter, medium | **[Measured]**, `signals` |
| `GET /capabilities`, `/info`, the agent card paths | 404 on each measured AG-UI agent | no signal for an AG-UI agent | **[Measured]**, `signals` |
| `GET /.well-known/paigasus-helikon.json` | The document has `framework: "helikon"` | helikon, high. Does not exist yet. | SMA-1055 gives it. |
| `GET /openapi.json` | `info.title` is "Paigasus Helikon Agent Server" (`runtime-axum/src/handlers/openapi.rs:96`) | helikon, high. Only the runs server has this document, with the feature `openapi`. | **[Read]**. The spike ran the AgentCore runtime, which has no such document. |
| `GET /openapi.json`, `GET /info`, `GET /ok` | The title "LangSmith Agent Server", or the shape of the LangGraph Agent Server | langgraph, high or medium | From the research. The spike ran the AG-UI adapter, not the Agent Server. No fixture. |
| A2A card | A LangGraph extension URI or skill tags; default values of Strands | langgraph, medium; strands, low | From the research. A2A was not in the spike. |
| AG-UI stream: `CUSTOM` event name | `helikon.permission_denied` | helikon, medium | **[Measured]**, `check3_interrupt` |
| AG-UI stream: `CUSTOM` event name | `on_interrupt` | langgraph adapter, medium | **[Measured]**, `check3_interrupt` |
| AG-UI stream: `RUN_ERROR` code | `STRANDS_FORCE_STOP`, `THREAD_BUSY`, `PENDING_INTERRUPTS` | strands adapter, medium | **[Measured]**, `records` |
| AG-UI stream: `RUN_ERROR` code | `AGENT_ERROR`, `VALIDATION_ERROR` | helikon, low | **[Measured]**, `records` |
| AG-UI stream: reasoning events | `THINKING_TEXT_MESSAGE_*` | helikon, low. SMA-1066 removes this signal. | **[Measured]**, `check1_order` |
| AG-UI stream: comment lines | One each 15 s | helikon, low | **[Measured]**, `check5` |
| AG-UI stream: the form of an interrupt | The forms of part 2, 6.4 | strands adapter or langgraph adapter, medium. It also suggests the `approval_format`. | **[Measured]**, `check3_interrupt` |
| AG-UI answer headers | Not known. The spike report states no result for the answer headers. | no rule | Not verified. The headers are in the `signals` records. SMA-1051 must read them. |
| `User-Agent` of a model call, Anthropic format | A token `strands-agents/<version>` (measured: `AsyncAnthropic/Python 2.25.0 strands-agents/1.71.0`) | strands, medium, with the version | **[Measured]**, `signals` |
| `User-Agent` of a model call, Anthropic format | A token `langchain-anthropic/<version>` (measured: `langchain-anthropic/1.9.3`) | langchain, medium. LangChain and LangGraph look the same. | **[Measured]**, `signals` |
| `User-Agent` of a model call, OpenAI format | Only `AsyncOpenAI/Python <version>`, for Strands and for LangGraph | unknown | **[Measured]**, `signals` |
| `User-Agent` of a model call | `paigasus-helikon/<version>` | helikon, medium. Does not exist yet: Helikon sent no `User-Agent` on a model call **[Measured]**. | SMA-1055 |
| OpenTelemetry scope name | `strands.telemetry.tracer`; `langsmith` (only with the LangSmith OTel mode); Helikon none (read in code) | Not used in the first version: no OTLP receiver exists **[Read]**. | **[Measured]** for Strands and LangGraph, `signals` |

Acceptance criterion 6 asks for one captured fixture each for Helikon, Strands and LangGraph. The
spike gives them. Its fixtures are a selected set: one run gives about 80 MB, and `manifest.json`
lists each record that is not copied, with a hash.

**The signals from an AG-UI stream need a reporter in the call path [Call].** The gateway reads the
event names and the error codes of a stream that passes, and reports tokens only, as the header
signal of SMA-1053 does. This is the optional new issue F3 of section 17. Without it, the probe paths and the
model `User-Agent` are the only sources.

Probe rules for detection (SMA-1052):

- The probe sends GET requests only, to the registered origin only: `/.well-known/agent-card.json`,
  `/.well-known/agent.json`, `/openapi.json`, `/docs`, `/ping`, `/health`, `/info`, `/ok`,
  `/version`, and the Helikon marker. The probe keeps only the status of `/docs`, `/ping` and
  `/health`, and not the body.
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
| The known fields of the run input: messages, tools, state, context, `runId`, `parentRunId` (8.3) | The credential of the caller |
| The bound thread id | The original `threadId`, `forwardedProps`, and each field that the gateway does not know |
| The address of the gateway as the peer | The address of the client, a forwarded address |
| The `user-agent` of the gateway | The `user-agent` and each other header of the client |
| The credential of the gateway for this agent, when one is set | The principal, the org, the key id and the name of the caller |
| The time and the size of each call | If two calls come from one client or from two, except through the bound thread id |

Content is not private from the agent. Each text that a client sends in a message gets to the agent.

### 11.2 What the client sees of the agent

| The client sees | The client does not see |
|---|---|
| The label, the description and the protocol (the descriptor) | The URL of the agent |
| Each event of the answer, with its content, except `RAW` events and the field `rawEvent` | The answer headers of the agent, except the content type |
| The original `threadId` in `RUN_STARTED` and `RUN_FINISHED` | The bound thread id, except where the agent puts it into text (8.4) |
| An error code of the gateway | An error body and a status text of the agent |
| The time of each event | The health state, the detected framework and the credential |

A person with `ReadAgents` or `ManageExternalAgents` sees more in the console (12). That is a right
on the registry, not a right of a caller.

### 11.3 The audit record of a call

> **Note (SMA-1044).** Some facts of this section differ from the code. See section 4.1 of
> `docs/superpowers/specs/2027-01-01-sma-1044-agent-call-record-design.md`.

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
- the entry path, and the run id of the gateway (8.2)
- operation: `run` for AG-UI. For A2A, the method.
- **`resume`: true when the run input holds a `resume` value that is not empty (SMA-1072, point S2)
  [Call].** The record already names the caller. So a record with `resume = true` says who answered
  an interrupt, and when. The decision itself (approve or deny) is content, and the record does not
  hold it. The durable record of a decision is the approval row (part 2, 6.1), and this record
  holds its id.
- the names of the top-level keys of the body that the gateway dropped (8.3), at most 16 names of
  at most 64 bytes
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
  buttons and no URL path. The call page of an agent needs `InvokeAgent` on that agent.
- The framework shows with its source ("detected", "set by an admin", or `unknown`), and with the
  note that it is a hint and not verified. Each text of an agent shows as plain text.
- **The call page (SMA-1069).** `agents-console` has no route that sends a stream to the browser
  **[Read]**. `gateway-console` has the pattern (`ts/apps/gateway-console/lib/chat-route.ts`). The
  call page uses a server route that calls `POST /agents/{label}/ag-ui` with the access token of the
  person and the header `paigasus-org`. The page keeps the conversation and the thread id in the
  memory of the browser. It sends no `tools`, no `state`, and no `system` or `developer` message.
- **The entry paths.** The registration form has the three paths with no default. The first slice
  offers only `interactive`.
- **The right on one agent.** The detail page has "who can call this agent": the role grants of
  `agent_user` with the scope of this agent (6.4).
- **Approvals.** Part 2, section 6.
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
| T4 | One caller reads the thread or the task of a different caller. | AG-UI: the keyed hash of 8.4. A2A: the owner record of 8.9, also for `referenceTaskIds`. | The body is built from known fields (8.3), because `thread_id` went around the hash **[Measured]**. A thread id in `state` or in text is not changed. Code of a developer that selects a session by a different field. Two keys of one service account share threads by design, and so do the end users of an application that uses one service account. |
| T5 | A caller forges the message history. | `system` and `developer` messages are refused by default (8.3). The guide says that an agent must not decide authorization from the history. | A tool call with no result is refused (8.3). Other forged `assistant` and `tool` messages pass, and so do `context`, `state` and `tools`. An adapter can put them into its prompt. The gateway cannot verify a history. |
| T6 | A callback address in an A2A push notification configuration: the agent calls an address that the caller selected. | The gateway refuses each request that holds a push notification configuration, and each method that sets one. The card that the gateway makes says that push is off. | None in the gateway. An agent that a person calls directly is outside Paigasus. |
| T7 | A stolen service credential of the gateway for the agent host. | The role `agent_gateway` holds one read action and one report action in the first slice (6.2). Part 2 adds actions for approvals and for a decision for a different principal. With it, a person can: read the URL of each agent of each org, read sealed blobs that the person cannot open, claim probe work, write false health and detection values, The person cannot call an agent, cannot change the registry, cannot open a credential, and cannot read policies or model routes. The value goes only to the configured agent host, over TLS or loopback. The scope of the key gives no limit here: the Root grant is the control. | False observations, and probes that do not run because of false claims. If the owner selects one credential for IAM and the agent host, the agent host also holds the read rights of the gateway on policies, MCP servers and model routes. |
| T8 | A person with the manage action sends the calls of an agent to a different host or path. | The change record keeps the caller, the old and the new origin, and a digest of each URL (5.6). The credential does not follow a URL change (9.2). The narrow role keeps this right away from other rights (6.3). | The person gets the content of each later call. This is a right that the role gives. |
| T9 | A kind check is missing, and an external row is used as a hosted agent. | A foreign key refuses an inbox for an external agent, so no run, lease or event can exist for it. This key is temporary (5.5): the inbox issue of part 2 replaces it by kind checks. `AgentService` treats an external row as absent. The table check keeps the hosted fields of an external row empty. One test for each statement of 5.5. | A new statement in later work that reads `agent` directly with no kind filter. It can show an external row, but it cannot run one. A rule in `rs/CLAUDE.md` says it. |
| T10 | Text of an agent attacks the console: a card, a label, a description, tool arguments. | The agent host limits length and control characters. The console shows plain text, never HTML and never a link. | None known. |
| T11 | Each pod of the cluster can reach the gRPC port of the agent host. The chart has no NetworkPolicy **[Read]**. | Each RPC needs a credential and an IAM decision. | A pod can send many requests. A NetworkPolicy is an operator task until the chart has one. |
| T12 | A caller keeps many streams open and uses the capacity of the gateway and of the agent. | The limits of 8.7 for each principal and each org, and the total stream time. | An agent with small capacity can be full below the limits. |
| T16 | An event of the agent gives a secret of the agent to a caller. | The gateway drops `RAW` events and `rawEvent` (8.3): they held the model credential on LangGraph **[Measured]**. | Text, tool results, state snapshots and `RUN_ERROR` texts pass. A developer who puts a secret there gives it to each caller. |
| T17 | A caller selects state or sends an approval through a field that the gateway does not bind. | The body is built from known fields (8.3): `thread_id`, `forwardedProps` and unknown keys do not get to the agent. | Code of a developer that selects a session by `state`, `context` or `runId`. Only two adapters were measured. |
| T18 | A caller forges a tool call in `messages`, and the agent runs it. | A tool call with no result is refused (8.3). | An adapter that runs a call from the history in a different way. A forged `assistant` text still reaches the model. |
| T19 | A stop does not stop: a disabled agent, a closed page or a limit ends the stream, and the tool runs on. | None. AG-UI has no cancel (4.7). | The tool that runs at that time finishes on Strands (sync tool) and LangGraph. No new model request starts **[Measured]**. |
| T20 | A caller with a right on agent A calls agent B. | The invoke action has the agent as its resource (6.4), and the decision comes after the route lookup (8.2). | An admin who gives `agent_user` at the org gives each agent of the org. |
| T21 | An admin registers an agent, and it gets calls on a path that the admin did not intend. | The entry paths have no default (5.2). | An admin with `ManageExternalAgents` can open each path. |

Part 2, section 9 has the threats of the inbox path, of subagent calls and of approvals.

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
5. The audit record of a call can be lost (11.3).
6. A change of the thread key loses each thread (8.4).
7. The address controls of 8.6 depend on the operator when a private target exists.
8. The IAM action set grows by four actions and three roles in this document, and part 2 adds more.
9. A rollback of the agent host after `m0016` needs a database restore (7.6).
10. A later statement that reads `agent` with no kind filter can show an external row in a hosted
    view. The foreign key prevents a run, not a wrong list.
11. The gateway is not a plain pass-through of AG-UI (8.3). It has types for AG-UI 1.0 and a list of
    known fields. Each one follows versions of adapters that Paigasus does not control.
12. No stop reaches a tool that runs (T19).
13. The rules of 8.3 rest on measurements of two Python adapters in one version each, and of
    Helikon. A different adapter can have a different hole.
14. The first slice needs a change of the authorization model of IAM (6.4). It is the largest new
    risk of the slice: a defect there is a defect of each decision on an agent.

## 15. Results of SMA-1065

SMA-1065 ran Helikon (`runtime-agentcore` 0.6.16), Strands (`strands-agents` 1.71.0, `ag_ui_strands`
1.2.0, with and without a file session manager) and LangGraph (`langgraph` 1.3.6, `ag-ui-langgraph`
0.2.0, SQLite store, three adapter settings) behind a recording proxy, with a mock model. The source
is `docs/superpowers/specs/2026-12-28-sma-1065-spike-findings.md`. One run
gives about 94 MB of records, and the repository holds the verdict files and 59 selected records. The author of this document read the report, and not the
verdict files, which come with a later commit.

"Measured" means that a run shows it. "Read in code" means that only the installed code says it.

| No. | Statement of the first draft | Result | Change here |
|---|---|---|---|
| P1 | `threadId` is only a top-level field of events. | Measured. Helikon: yes. Strands: yes in events; the id is also in the text of the `THREAD_BUSY` error and in HTTP 422 bodies. LangGraph: also in `RAW` frames and in `rawEvent`, not with `emit_raw_events=False`. A tool can return the id. | 8.3 drops `RAW` and `rawEvent`. 8.4 says that the bound value is not a secret. The gateway sends no 422 body (8.8). |
| P2 | An adapter accepts a UUID version 8 as the thread id. | Measured: each agent accepted it with no change, in 9 to 15 runs each. The stored key was equal on `strands-s2` and `langgraph-l1`, the two variants where it was checked. No agent checks the form. | None. 8.4 is confirmed. |
| P3 | Two callers with different bound values share no state. | Measured: isolated for history, interrupt and parallel run. **But `thread_id` with no `threadId` went around the hash:** read and write on Strands with a session manager and on LangGraph. On Strands with no session manager, only the error `PENDING_INTERRUPTS` for the thread of the other caller showed. | 8.3: a body from known fields, and `threadId` is necessary. |
| P4 | `runId` and `parentRunId` pass. | Measured: no agent uses them as a key for state. Code of a developer can (read in code). | None. 8.4 says it. |
| P5 | An interrupt is found through the thread. | Measured: Strands needs the thread and the interrupt id. LangGraph needs the thread only and ignores the id. A caller with the id of a different caller got nothing of that caller. On LangGraph, that id resumed the caller's own open interrupt. | 8.5 is confirmed. The approval key does not use the interrupt id (part 2, 6.5). |
| P6 | A top-level check finds a resume. | Measured: false for a plain proxy, because LangGraph reads an approval from `forwardedProps`. | With 8.3, `resume` is the only channel, so the check of 11.3 is right. |
| P7 | A closed connection stops the agent. | Measured: Helikon stops. Strands: the model stream and an async tool stop, a sync tool runs to its end (about 17.7 s more). LangGraph: the model answer and each tool run to their end. No new model request. Limits: Anthropic format, one ASGI server, the LangGraph cause not read in code. | 4.7, 7.3, 8.7, T19, risk 12. |
| P8 | Idle 600 s, first byte 30 s, keep-alive 15 s. | Measured: 310 s with no event passed on the three, on a path with no idle limit. Strands and LangGraph sent no byte. Not measured: the time to the answer headers, a load balancer in the path. | 8.7: the values stay, and the keep-alive of the gateway is necessary. |
| P9 | An error before the first event is an HTTP status that is not 200. | Measured: Strands and LangGraph: 422 or 415, no event. Helikon: 400 with an event stream, or 200 with `RUN_ERROR`. AG-UI 1.0 permits `RUN_ERROR` as the first event. | 8.3 and 8.8. No design change. SMA-1066 gets the Helikon faults. |
| P10 | The refusal of `system` and `developer` has a use. | Measured: they reach the model only on Helikon. LangGraph was tested only with `system` as the first message. | The default stays. The reason is true for Helikon only. |
| P11 | The gateway does not check the order of events. | Measured: no deviation on Strands and LangGraph. Three on Helikon (8.3). | SMA-1066 and SMA-1069. No gateway rule. |
| P12 | The detection table. | Measured. | 10.3 is filled. |
| P13 | The OpenTelemetry scope is not used. | Measured: `strands.telemetry.tracer`, `langsmith` (one mode). Helikon none (read in code). | None. The values are in 10.3. |
| P14 | AG-UI first is workable for the three frameworks. | Measured: each did a basic run through the proxy. | The direction stays. 4.7 states the larger cost. |
| P15 | No other input field selects a thread or a resume. | Measured: `forwardedProps`, `state`, `context`, `parentRunId` did not select a thread. **`forwardedProps.command.resume` ran an approved tool on LangGraph, in six forms.** Strands: no. | 8.3 drops `forwardedProps`. Point S5. |
| P16 | One standard form for an approval and its resume; a job cannot change the call. | Measured: **the forms differ** (part 2, 6.4). After a bad body, each tested approval of that LangGraph interrupt failed. `edit` ran a different tool. While an interrupt was open, no changed message or `state` changed the call. Without an interrupt, Strands with no session manager ran a forged tool call. Read in code only: how to tell a tool approval from a different question. | Part 2, 6.4: the approval format, and the gateway builds the resume. 8.3: the tool call rule. |
| P17 | An agent keeps an interrupt through a restart. | Measured: yes with a durable store (Strands with a session manager, LangGraph with SQLite), also after `SIGKILL`. No with memory only. No adapter has an expiry (read in code). Limits: seconds and not hours; no kill during a write; no two replicas. | Part 2, 6.3: an agent needs a durable store. The inbox path waits with rows only (part 2, 5.4). |
| P18 | A run with no resume does not run the tool; a second answer is refused; ids are unique. | Measured: no agent ran the tool in a run with no resume, **except** LangGraph after an edited user message, where the old approval ran a new call. A second approval had no effect, **except** two at the same time on LangGraph: the tool ran two times in 3 of 3 tries. Strands ids repeat with a repeated tool call id, and the old approval ran the second call. | Part 2, 6.5: one run for each thread, one resume, and a key with no value of the agent. |

**Still not measured,** from section 12 of the report: a wait of hours; a kill during the write of
the state; two replicas of an agent with one store; an approval and a denial at the same time; an
interrupt that is not a tool approval, in a run; the strict resume mode of LangGraph and
`replay_history_into_strands=False`; `forwardedProps.node_name`; reasoning on the OpenAI format; a
different ASGI server; a load balancer in the path. A2A was not in the spike.

A second check of SMA-1065, the delegation check, measured the token of a subagent call. Part 2,
section 10 has its results.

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
- The body rules of 8.3 (SMA-1040): a body with `thread_id` and no `threadId` gives 400; `thread_id`,
  `forwardedProps`, `forwarded_props` and an unknown key do not get to the agent; a tool call with
  no result gives 400, and a call with its result passes; no header of the client gets to the agent.
- The tool call rule (SMA-1040): the history `[call X, result X, changed call X]` gives 400; a call
  whose result comes before it gives 400; no history that passes has a call without a result after
  the steps of the Strands and LangGraph adapters that remove or merge messages.
- The event rules of 8.3 (SMA-1040): a `RAW` event, a field `rawEvent` and the `input` of
  `RUN_STARTED` do not get to the client; a `RUN_ERROR` and a `SUBAGENT_ERROR` event have only the
  fields of the list, with the fixed text; no frame has text of a comment, U+0085, U+2028 or U+2029.
- The fixtures of SMA-1065 are the test input for these rules, where the license permits it.
- The entry path (SMA-1039, SMA-1040): a new agent with no path gets 404 on the route; the
  registration refuses `agent_call` and `inbox` in the first slice; the call record holds the path.
- The right on one agent (F1, SMA-1040): a person with `agent_user` at agent A calls A and gets 404
  for B; a person with `agent_user` at the org calls the two; a role at an agent of org X permits no
  agent of org Y, in a test where the two agents have the same UUID; a person with `GrantRole` at
  the org can grant at an agent, and a person with no `GrantRole` cannot; an agent of an archived org
  is not callable; the labels `mcp`, `inbox-run` and `approvals` are refused; `IsAuthorized` on an agent PRN of an org that does not exist is a denial and not
  an internal error; a request with the context `entry_path` gets a decision and not an evaluation
  error; a grant of a role that holds no agent action is refused for the scope of an agent.
- The path tag (SMA-1040): the test vector of 8.4 holds `interactive`, and a hash with a different
  tag is different.
- The reserved names (SMA-1040): a `CUSTOM` event of the agent with the name `paigasus.x`, and an
  interrupt with the reason `paigasus:x`, do not get to the client; a header `paigasus-delegation` of
  the client does not get to the agent.
- The run id (SMA-1040): each call has a run id of the gateway in the log, and two calls with one
  `runId` of the client have two ids.
- Part 2, section 12 has the tests of the inbox path, of subagent calls and of approvals.

## 17. Changes to the sibling issues

Acceptance criterion 10 asks for these updates. This run did not edit an issue. The list is the work
for after Gate 1.

**The first slice [Call].** One Helikon agent that serves AG-UI, registered, listed, and called
from the console, on the path `interactive` only. It contains:

- SMA-1039: the record in shape C, with `entry_paths` and the temporary foreign key on `inbox`.
- **F1 (new, IAM): permissions for each agent** (6.4): the resource type `Agent`, the loader, the
  role grant with the scope of an agent, `InvokeAgent` with its declared context, and the grant
  screen.
- SMA-1063: the gateway reads the registry.
- SMA-1040: the route, with the body from known fields, the tool call rule, the event rules, the
  path check, the decision on the agent after the lookup, the path tag in the thread hash, the run id
  of the gateway, and the reserved names and paths.
- SMA-1041 and SMA-1066 in parallel, then SMA-1069, then SMA-1042.

What is in the slice only because it is expensive to add later: the permissions for each agent, the
path tag in the thread hash (a later change loses each thread), the run id of the gateway, and the
reserved names.

**The slice is larger than the first draft.** F1 is new, and its size is L: an estimate of the
author with no measurement. SMA-1040 grows by an estimate of 2 to 4 days, which depends on the field
table of 8.3 that does not exist yet.

**After the first slice.** Part 2, section 11 has the order and the issues B1, B2, C1 to C6 and D1
to D7: the complete live path (SMA-1043 to SMA-1047, SMA-1049, SMA-1064), the inbox path, one
approval system, the live approval, subagent calls. Then A2A (SMA-1056, SMA-1070, SMA-1071,
SMA-1068) and detection (SMA-1050 to SMA-1055).

| New issue | Content | Size | After |
|---|---|---|---|
| F1 (SMA-1073) | IAM: the resource type `Agent`, its parent rule, the role grant with the scope of one agent, `InvokeAgent` with its context, `agent_user`, the screens (6.4). SMA-1048 can become this issue. | L | Nothing |
| F2 (SMA-1074) | The list `forwarded_props_keys` of an agent: the field, the route answer, the gateway rule, the console field. | S | SMA-1040, SMA-1039 |
| F3, optional (SMA-1075) | A reporter for the stream signals of 10.3 (event names, error codes), tokens only. | S | SMA-1051, SMA-1047 |

| Issue | Change |
|---|---|
| SMA-1039 | The shape is C of 5.1: `kind`, the unique constraint, `agent_external`, `agent_observation`, `agent_change`, the field `entry_paths`, and the column and foreign key on `inbox`, marked temporary. A service `ExternalAgentService`, not new RPCs on `AgentService`. `ListAgents` gets no kind filter. The label is in `agent.name` and cannot change. The capability number is 19. New in IAM: `ManageExternalAgents` and `external_agent_registrar`; `InvokeAgent` and `agent_user` (with F1); `ReadAgentRoutes`, `ReportAgentObservations` and `agent_gateway`, with the classes of 6.3. The two actions do not go to `tool_policy_reader`. The change record replaces "one log line", for external agents, and it needs the caller and the key id in the transaction. The route answer also holds the description and `allow_system_messages`. The gateway services do not use the key scope rule, and they need a self-query on the Root node. The statement list of 5.5 replaces its list of four checks. |
| SMA-1040 | The private address rule is `[[agents.private_target]]`: its acceptance says "private refused" with no exception. New: `[agents] denied_targets` and the start warning. The body is parsed and serialized again, and a duplicate key is refused. A role list, not only a refusal of two roles. The bound thread id has the encoding of 8.4, and a test vector goes into the spec. The principal is the service account. The gateway replaces each top-level `threadId` that holds the bound value. The body limit is 4 MiB. The error names of 8.8, with entries in `error.proto`. Types of its own, not `ag-ui-core`. `extra_ca_bundle_path`. Each body with the key `resume` is refused (8.5). The body is built from known fields: `threadId`, `runId` and `messages` are necessary, and `forwardedProps`, `thread_id` and each unknown key are dropped (8.3). A tool call with no result is refused. `RAW` events and `rawEvent` are dropped. The first step is the field table of 8.3. A header and a log line name the dropped keys. The tool call check follows the order and refuses a repeated id. The text of a `RUN_ERROR` and of a `SUBAGENT_ERROR` event is replaced. The comment lines of the agent pass without their text until SMA-1043. The bound value as a UUID version 8 is measured. |
| SMA-1041 | A section of its own. Buttons need `ManageExternalAgents`. A new client for `ExternalAgentService`. The error text for a name that the other kind holds. |
| SMA-1042 | An entry in `[[agents.private_target]]` with the smallest range, and `denied_targets` with the real addresses of IAM and of the agent host, because the homelab uses loopback forwarders. A NetworkPolicy for the agent, because the first slice has no credential. A second service account with `agent_gateway`, and its key as a SealedSecret. The acceptance line of 7.5. No Root key: 6.2 closes the key scope question. |
| SMA-1043 | The defaults of 8.7. The reason codes of the `RUN_ERROR` event. The end of open streams when a route changes (7.3). Read the interrupt fields in the specification first. |
| SMA-1044 | The field list of 11.3, with `resume`, `route_generation`, the bound thread id and the optional fields. A stream of its own, `GATEWAY_AGENT_CALLS`. The limits of the record, the drop metric and the log line at the start of a call. |
| SMA-1045 | A second HPKE `INFO` constant and a type tag. The context holds `credential_generation` and the full URL, not the route generation and the origin. Each URL change removes the credential, and the update must say what happens to it. An archive removes it. The credential RPCs need `ManageExternalAgents`. The reseal needs a gateway command and a write RPC, after SMA-994. |
| SMA-1046 | The gateway sends no principal (9.4). The Helikon marker must be outside the `AuthLayer`. |
| SMA-1047 | Two fields: reachability from a probe, and the credential result from a real call. The RPC names `ClaimAgentProbes` and `ReportAgentObservations`, both with the action `ReportAgentObservations` on the Root node. The claim id and the `route_generation` fence. Separate due times for health and detection. The periods of 10.2. Disabled agents are probed. The `health_path` rule. |
| SMA-1048 | Replaced by F1: the agent is a resource in IAM, and a role grant can have the scope of one agent, for a person and for a key. It moves into the first slice. |
| SMA-1049 | The role is `external_agent_registrar`. A job with this role can bind only its own service account (5.4). The chart does not expose the agent host API outside the cluster. The issue needs a decision on the exposure, or a note that the command works only inside the cluster. |
| SMA-1050 | The data is in `agent_observation`. A URL change clears the detection result. The declared value is in `agent_external`, and the change record holds its changes. |
| SMA-1051 | The fixtures come from SMA-1065, not from "the spike of SMA-1038". The rules are the table of 10.3 with its measured values. Section 11 of the spike report puts the detection text below SMA-1040: it belongs here and to SMA-1052. |
| SMA-1052 | A detection probe carries no credential. The paths, the size limit and the time limit of 10.3. The probe also asks `/docs`, `/ping` and `/health`, and keeps only their status. |
| SMA-1053 | The map comes from `ListAgentModelPrincipals`, each 300 s. One service account belongs to one agent, with a unique index. |
| SMA-1055 | The names of 10.4. No answer header. The marker document is outside the authentication. |
| SMA-1056 | One registration has one protocol. An agent with AG-UI and A2A has two registrations. |
| SMA-1061 | The guide: the history rule, thread ids that nobody can guess for an application with many end users, the thread key, the three time limits of 7.3, the private address list and `denied_targets`, the roles, the rollout order of 7.6, and the limits of the audit record. |
| SMA-1063 | The `[agents]` keys of 7.1, with a credential of its own. The address of the agent host is on the deny list, but a name that does not resolve does not stop the start. T1 and T2. `UNIMPLEMENTED` is 503. The load timeout is 3000 ms. The `IsAuthorized` test comes first. |
| SMA-1064 | The TLS code of IAM is in the IAM service crate. The move to a library is the first step. |
| SMA-1069 | The person needs `agent_user` at the org or at the agent. |
| SMA-1070 | The store is decided: Redis, `[agents.a2a] redis_url`. The issue does not compare the sealed id again. The owner is the service account for an API key. |
| SMA-1072 | The person who started the run decides on the call page. The page sends decisions, and the gateway builds the resume (part 2, 6.5). It comes after C6 of part 2. Point S2 is decided (11.3). |
| SMA-1039, more | The role name is `agent_gateway`, not `agent_route_reader`, because the role later holds more actions. |
| SMA-1043, more | The interrupt passes to the client. Each `resume` stays refused until C6 of part 2. The gateway sends its own keep-alive comment and drops the comments of the agent; until then the first slice passes them. The console text and the guide say that the end of a stream does not stop a tool that runs. The Helikon event faults are not in this issue: see SMA-1066 and SMA-1067. |
| SMA-1044, more | The call record holds the id of the approval row. |
| SMA-1061, more | The guide: a caller selects what the agent gets with `url` and `file` sources (8.3); the gateway rule does not protect a graph that can get to a tool node before a model node in the same run, also not from an answered call (8.3); tool call ids must be unique in a thread, and a vendor that uses `call_0` in each turn gets 400 (8.3); the entry paths; a job uses the inbox; `forwardedProps` does not pass; only the thread id is bound; a closed connection is not a cancel; LangGraph should set `emit_raw_events=False`. Part 2, section 11 adds the approval and subagent topics. |
| SMA-1065, more | Done. Section 15 has its results. Its section 11 assigns two texts to the wrong issues: the Helikon event faults belong to SMA-1066 and SMA-1067, and the detection text belongs to SMA-1051 and SMA-1052. |
| SMA-1066 | Helikon AG-UI faults from the spike: `TOOL_CALL_RESULT` needs a `messageId`; reasoning must use the `REASONING_*` events; a `messageId` must be unique in a thread; a refused body must be an HTTP error with no event stream; a body with no `messages` must give the same result on the two model formats. If SMA-1066 does not cover Helikon event conformance, these points need an issue of their own in the Helikon repository. |
| SMA-1067 | Helikon has no interrupt on AG-UI: a deferred approval is a denial with `CUSTOM helikon.permission_denied`. An interrupt in `RUN_FINISHED.outcome` and a `resume` are necessary before a Helikon agent can use human approval. The form should be `approved-flag`, so the gateway needs no third format. |
| SMA-1069, more | Until SMA-1066 is done, the console parser must read the Helikon forms of 8.3. After a stream that was cut in a tool call, the console adds a `tool` message with an error text before the next run. The console shows the header `paigasus-agent-dropped-fields`. |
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
- The results of SMA-1065 come from its findings report. The author of this document did not read
  the verdict files and did not run the spike again.
- Each rule of 8.3 that follows a measured adapter is verified for that adapter version
  only.
- The fields of AG-UI 1.0 messages, content parts, tool calls and tools, and its list of roles.
  SMA-1040 reads them in the schema (8.3).
- A tool of the client with the name of a tool of the agent that needs approval.
- The text of a `RUN_ERROR` event after a real vendor error.
- The 1.0 names of the A2A methods other than `SendMessage`.
- If each field of each Helikon `CUSTOM` event is free of a thread id.
- If the gateway exports OpenTelemetry data. Only the absence of a receiver was checked.
- The list of the gateways that the protocol research compared. The issue does not have it.
- Each [Read] fact was read by a search agent or by the spec challenger and not run. The author did
  not open each file again.
- The TypeScript statements of section 12 had one reader only.
- The IAM facts of 6.4. One search agent read them at `9b61d7e2`. The code was not run. The design
  of the resource type `Agent` has no prototype: that a Cedar entity with a parent that IAM does not
  store works with the slice loader and the caches is not shown.
- That the role templates permit a resource below the scope of a grant (`resource in ?resource`)
  for the new type with no template change.
- Part 2, section 13 has the points of the inbox path, of subagent calls and of approvals.


## 20. Left to the builder

The exact names of columns, messages and error texts, the names of helpers, the split into
migrations inside one issue, and the split into commits. The names of actions, roles, services,
RPCs, settings and routes in this document are fixed after Gate 1, because more than one issue uses
them.
