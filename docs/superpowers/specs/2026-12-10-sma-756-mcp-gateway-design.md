# SMA-756: MCP gateway, phase 1 (tools only)

Linear: SMA-756 (parent SMA-747). ADR-0027, decision (j). Builds on SMA-749 (the interceptor and the
`ToolCallDecider` port), SMA-751 (IAM tool catalog and policy sets), SMA-752 (`InvokeTool`
decisions), SMA-753 (history), SMA-754 and SMA-855 (detectors, result screening) and SMA-755
(decision log). Related: SMA-794 (credential-injecting egress proxy). Follow-ups filed during the
brainstorm: SMA-917 (team and key grants in IAM) and SMA-918 (resources and prompts with Cedar).

Status: revision 4. Approved by Sven at Gate 1 on 2026-12-10, with Q8-A and Q9-B, after the
builder check and the adversarial challenge (verdict "needs rework", folded in; see Appendix A).

## 1. Intent

The gateway checks the tool calls that a model proposes. It cannot see if a tool really ran, or
what the tool really returned (ADR-0027, "Negative and risks"). An MCP gateway closes that gap. The
agent connects to the gateway as its MCP server, and the gateway forwards to the real MCP server.
The gateway then sees the real call and the real result.

The same Cedar policy must cover both paths. The MCP path uses the same
`Pgs::Gateway::Action::"InvokeTool"` decision, the same Redis history and the same
`ToolDecisionEvent` log as the LLM path.

A tool that a policy forbids must not be visible, and it must not be callable. The gateway hides it
in `tools/list` and refuses it again on `tools/call`, so a hardcoded tool name cannot get through.
LiteLLM uses the same two-layer model.

## 2. Goals, non-goals, anti-goals

### Goals

- G1. A tenant registers its upstream MCP servers in IAM, one record for each server (§ 5.1).
- G2. The gateway exposes one MCP endpoint for each registered server: `/mcp/{label}`, over the
  streamable-HTTP transport (§ 5.2).
- G3. `tools/list` hides each tool that no input can make allowed (§ 5.5.2).
- G4. `tools/call` is decided with `InvokeTool` before the gateway forwards it. A denied call does
  not reach the upstream server in enforce mode (§ 5.5.3).
- G5. The real result of an allowed call is screened with the SMA-855 rule before the client sees
  it (§ 5.5.4).
- G6. The gateway writes the call and the result to the history and to the decision log, on the
  same scopes and in the same format as the LLM path (§ 5.7).
- G7. `context.request.key` (the API key id) is a new Cedar context field on both paths, so a
  tenant can narrow from org to team to key with Cedar `forbid` policies (§ 5.6).
- G8. The gateway forwards only an allowlist of MCP messages, and it parses every message strictly
  (§ 5.3, § 5.4).

### Non-goals

- Resources, prompts, completions and logging. Sampling, elicitation and roots requests from a
  server. These are SMA-918. MCP tasks are also not supported.
- Team grants and key grants stored in IAM, and a console screen for them. These are SMA-917.
- Stored upstream credentials. The gateway forwards a credential that the client sends (§ 5.2.3).
  Stored secrets are for SMA-794.
- One combined `/mcp` endpoint that merges all servers.
- A console screen to register servers. Phase 1 has the IAM API and the gateway export route only
  (§ 5.1.4).
- An import that writes to the catalog in one step. The export route only reads (§ 5.1.4).
- The stdio transport and the old HTTP+SSE transport.
- Stream resumption (`Last-Event-ID`) (§ 5.4.6).
- Mapping LLM function names to MCP tool names. Each path uses the name it sees (§ 3, Q5).
- The webhook detectors (SMA-856) and the judge model (SMA-857) on the MCP path (§ 5.5.5).
- Screening of tool descriptions and input schemas in `tools/list` (tool poisoning). See § 9.

### Anti-goals (a failure even if the code works)

- A tool that a policy denies runs on the upstream server in enforce mode.
- The gateway reaches a private, loopback, link-local, cloud-metadata or other non-global address
  that the operator did not allow for that org (§ 5.8).
- The upstream credential appears in a log line, a metric, a decision event, a `Debug` output, or
  a request to any server other than the one in the route.
- A caller learns that a label exists in another org.
- A server-to-client request (sampling, elicitation, roots) reaches the client.
- The gateway decides on one reading of a message and forwards bytes that the server reads
  differently (§ 5.4.1).
- Log-only mode changes a response that the client sees, other than these changes, which apply in
  every mode: the capability and method allowlist (§ 5.4), the removal of `instructions`, the
  `invalid_name` hiding (§ 5.1.3), the byte caps, the floor (§ 5.5.6), and the re-serialisation of
  messages that the gateway parsed (§ 5.4.1).

## 3. Decisions

### 3.1 Taken in the brainstorm (2026-12-10)

| Id | Question | Decision |
|---|---|---|
| Q1 | Who registers servers and holds credentials | **B.** A registry for each org in IAM. No stored secrets. The client sends the upstream credential in a header, and the gateway forwards it to that one server. |
| Q2 | Narrowing from org to team to key | **A.** Cedar context only: `context.request.scope` (exists) and `context.request.key` (new). Follow-up SMA-917 for grant records in IAM. |
| Q3 | Endpoint shape | **A.** One endpoint for each server: `/mcp/{label}`. The tool names on the wire do not change. |
| Q4 | Methods other than tools | **A.** Tools only. Follow-up SMA-918 for resources and prompts. |
| Q5 | One policy on two paths | **A.** Each path decides and writes history under the name it sees. The principal and key histories are shared. |
| Q6 | How to build | **Approach 1.** A thin JSON-RPC proxy in `paigasus-gateway`. The pure parts go in `paigasus-gateway-core`. |
| Q7 | MCP tool names outside the catalog grammar | **B.** Widen the grammar of the name part for MCP names (§ 5.1.3). A name outside the wider grammar is always hidden and refused. |

### 3.2 Taken at Gate 1 (2026-12-10)

| Id | Question | Decision |
|---|---|---|
| Q8 | Which role holds the new action `InvokeMcpTool` | **A.** A new system role `mcp_user`. Reason: if `gateway_user` held it, every existing key and principal with `gateway_user` would get MCP egress on deploy, and a tenant could not give model access without MCP access (§ 5.2.2). |
| Q9 | How a tenant gets a server's `tools/list` to import | **B.** A gateway export route, `GET /mcp/{label}/tools`, returns the unfiltered list to a catalog manager (§ 5.1.4). |

### 3.3 Prior art (research on 2026-12-10)

Most MCP gateways expose one combined `/mcp` with a name prefix (AgentCore `target___tool`, Envoy
`backend__tool`, Cloudflare portals, agentgateway). LiteLLM and agentgateway also offer one endpoint
for each server. Most products store a credential on each upstream entry. A client header is
forwarded only through an explicit allowlist (Envoy, LiteLLM, IBM ContextForge
`X-Upstream-Authorization`). AgentCore forwards sampling only when the client declared it. LiteLLM
drops it. No product scans sampling or resource content. The Docker MCP Gateway had a
tool-shadowing CVE from a flat namespace.

## 4. Approaches

1. **A thin JSON-RPC proxy in `paigasus-gateway` (chosen).** The service crate does the
   streamable-HTTP transport with axum and reqwest. It parses every JSON-RPC message strictly. It
   forwards an allowed message that it does not change as the original bytes, and it re-serialises
   a message that it changed (§ 5.4.1). The pure logic is in `paigasus-gateway-core`.
   It reuses auth, the policy cache, the history, the detectors and the decision log, and it needs
   no new runtime dependency. The cost: the gateway owns the SSE framing, the session header and
   the protocol-version check.
2. **rmcp in `paigasus-gateway`.** Not chosen. rmcp is made for endpoints, not for proxies. It
   decodes into typed structs and encodes again, so it can drop unknown fields. It can also fail
   on a new protocol version before rmcp supports it.
3. **A separate service, `paigasus-mcp-gateway`.** Not chosen. Auth, the policy cache, the history,
   the detectors and the decision log must first move into shared libraries.

## 5. Design

### 5.1 IAM: the server registry and tool names

#### 5.1.1 Data

A new table `mcp_server` in the IAM database (migration `m0020`, after `m0019_agent_policy_set`):

| Column | Type | Rule |
|---|---|---|
| `org_id` | UUID | Part of the primary key. |
| `label_key` | TEXT | Part of the primary key. The normalised label, as `name_key` in `tool_catalog_entry`. |
| `label` | TEXT | The label as the tenant wrote it. Grammar `^[A-Za-z0-9_-]{1,64}$`. |
| `url` | TEXT | The streamable-HTTP endpoint of the server. |
| `enabled` | BOOLEAN | A disabled server behaves as an unknown label. |
| `created_at`, `updated_at` | TIMESTAMPTZ | |

The label is the namespace of the server's tools in the catalog. A call to `create_issue` on the
server `github` is decided as `github.create_issue`.

The label shares the namespace with the OpenAI Responses `server_label` (the LLM path decides a
hosted-MCP approval as `server_label.name`, `paigasus-gateway-core/src/policy/mapping.rs:103`). A
tenant who uses the same label on both gets one set of catalog names for both. The tenant guide
says so.

**URL rules at save time.** IAM checks the syntax only:
- the scheme is `https` or `http`;
- the URL has a host, and it has no user info, no query string and no fragment;
- the URL is at most 2048 bytes.

The URL must not hold a secret. IAM refuses a query string for this reason. IAM does not check
addresses: the gateway is the single control for addresses (§ 5.8). The audit log and every log
line show the URL with its path removed (the `redact_url` rule of
`paigasus-agent-host-core/src/outbox/address.rs:91`).

**A URL change.** A change of the URL of an existing label is allowed. The audit event marks it
(`url_changed = true`), because every `label.*` permit then applies to a different server. The
tenant guide warns about it.

**Limits.** At most 50 servers for each org (an IAM setting).

#### 5.1.2 RPCs, actions and delivery

- Three new RPCs on `ToolPolicyService` in `contracts/proto/paigasus/iam/v1/iam.proto`:
  `PutMcpServer`, `DeleteMcpServer` and `ListMcpServers`. Each change writes an audit event.
- Two new IAM actions, as the catalog pattern (`ManageToolCatalog` and `ReadToolCatalog`):
  `ManageMcpServers` (Put and Delete) and `ReadMcpServers` (List). Both are held by the admin roles
  only, because the URL path can identify a private system.
- New IAM error reasons in the IAM range: an invalid label, an invalid URL, too many servers, a
  duplicate label.

**Delivery to the gateway.** The registry of an org travels in the response of
`GetCompiledToolPolicies`, in a new repeated field with the enabled servers (label and URL). The
gateway reads it from the fetched response (the `TenantPolicies` value), not from the compiled set.
So a tenant set that does not compile does not hide the registry.

A change to the registry publishes a new event `iam.policy.mcp_servers.changed`
(`paigasus-iam-core/src/domain_event.rs`, next to `iam.policy.tool_settings.changed`). The gateway
already subscribes to `iam.policy.>`. Today every event on that subject clears the whole cache, not
one org (`adapters/nats/policy_events.rs:11`). The new event does the same. The subject goes in the
IAM publish list in `ops/nats/subjects.env`, and `repo:nats-permissions` must pass.

**Rollout.** The new response field is an additive proto3 field. An old gateway ignores it. A new
gateway that reads an old IAM gets an empty list, so every label gives 404. IAM is deployed first.

#### 5.1.3 Tool names (Q7)

The catalog grammar today allows `[A-Za-z0-9_-]{1,64}` for each part and at most one dot
(`paigasus-iam-core/src/tool_policy/name.rs`).

- The grammar and `parse_qualified` move into `paigasus_kernel::tool_policy`, because
  `paigasus-gateway` does not depend on `paigasus-iam-core`. IAM and the gateway then use one
  parser and one `name_key` normaliser (ADR-0005). The parser takes the source as an input,
  because the grammar now depends on the source.
- The namespace (the server label) keeps the old grammar.
- A qualified name splits at the **first** dot only. The rest is the name, and it can contain more
  dots.
- The name part of an entry with `source = 'mcp'` accepts the tool-name grammar of the MCP
  2025-11-25 spec: ASCII letters, digits, `_`, `-` and `.`, 1 to 128 characters. The builder checks
  the exact grammar in the published spec text and uses it.
- Entries from other sources keep the old grammar.
- A Cedar action id is a string, so the wider names need no Cedar change. A test compiles and
  decides a policy on `github.repos.list`.
- `ImportTools` with the MCP format puts an out-of-grammar name in `skipped`. It does not refuse
  the whole document.
- On the MCP path, a name outside the wider grammar is always hidden in `tools/list` and refused on
  `tools/call`, whatever the policy says. The gateway counts it.
- **Case.** `name_key` makes a name lower case. MCP says that tool names SHOULD be case-sensitive.
  So `Search` and `search` on one server share one Cedar action. The gateway applies the existing
  `name_collision` check to each `tools/list` page: both tools get the finding. `tools/call` keeps
  no list, so it cannot see a collision. The tenant guide says so. No other change is made to a
  name.

#### 5.1.4 Exporting a server's tools for import (Q9)

In enforce mode, the gateway hides every tool that is not in the catalog. So the MCP endpoint cannot
show the full list. A separate export route gives it to a catalog manager:

- `GET /mcp/{label}/tools`. It exists with `[mcp] enabled = true`, in the same route group, body
  cap and rate limit as § 5.2.
- **Auth.** The caller authenticates as in § 5.2.2. The gateway checks the IAM action
  `ManageToolCatalog` against the org PRN, with the caller's own credential. The caller does not
  need `InvokeMcpTool`. An unknown, disabled or foreign label gives the same 404 as § 5.2.2.
  IAM does not apply the scope of an API key to this check. So the gateway refuses an API key
  with a team or project scope itself, with 403 `insufficient-permissions`, before it asks IAM.
- **The upstream credential** comes in `paigasus-upstream-authorization`, as in § 5.2.3.
- **Steps.** The gateway sends `initialize` (with no client capabilities and the newest supported
  version), then `notifications/initialized`, then `tools/list` until `nextCursor` is absent, then
  `DELETE` for the session. All upstream rules apply: the address check (§ 5.8), the status table
  (§ 5.2.5), the version check (§ 5.3), the strict parse (§ 5.4.1) and the caps.
- **Limits.** At most 20 pages and at most 4 MiB in total (settings). Over a limit gives 502
  `mcp-upstream-unavailable`, with the detail in the log.
- **Answer.** `200` with `{"tools": [...]}`: every tool item of every page, unfiltered and in the
  MCP form. This is the document that `ImportTools` accepts with the MCP format and the label as
  the namespace. The gateway applies no policy, no detector and no hiding to it, because it is a
  read for an admin, not a call. It also returns tools with names outside the grammar, and
  `ImportTools` lists them in `skipped` (§ 5.1.3).
- **Records.** The route writes no decision event and no history. It writes one log line with the
  org, the label and the tool count, and it counts the outcome
  (`gateway_mcp_tool_exports_total{outcome}`).
- The route only reads. The tenant calls `ImportTools` with the answer. The tenant guide shows the
  two steps.

### 5.2 The route, auth and upstream connection

#### 5.2.1 Route

- `POST`, `GET` and `DELETE` on `/mcp/{label}`.
- The routes exist only with `[mcp] enabled = true` (default `false`). Boot validation refuses
  `[mcp] enabled = true` unless `[tool_policy]` is enabled with `source = "iam"`. Reason: the
  registry comes from IAM, and the MCP path must never run without a policy.
- The route group has a request body cap, `[mcp] max_request_bytes` (default 1 MiB).
- Order of checks: authentication, then authorization, then the request rate, then the label.

#### 5.2.2 Auth

- The caller authenticates as on `/v1/chat/completions`: an API key or an OIDC bearer, with the
  `paigasus-org` header for OIDC.
- A new IAM action, `InvokeMcpTool`, is checked against the scope PRN with the caller's own
  credential, on `POST`, `GET` and `DELETE`. It is a write action, so the `forbid-archived-writes`
  policy covers it. `STARTER_POLICY_REVISION` goes to 12, with its hash.
- A new system role `mcp_user` holds `InvokeMcpTool` (Q8). A tenant grants it at an org, team or
  project node, with the same scope kinds as `gateway_user` (`paigasus-iam-core/src/authz/roles.rs`).
  `platform_admin` also holds the action. `gateway_user` does not.
- The gateway finds `{label}` in the cached registry of the caller's org.
  - An unknown label, a disabled server and a label of another org give the same 404
    `mcp-server-not-found`.
  - A key with root scope has no org (`KeyScope::NoOrg`), so every label gives 404.
  - When the gateway has no registry for the org (the policy lookup is unavailable), the answer is
    503 `mcp-registry-unavailable`, not 404.

#### 5.2.3 The upstream credential

- The client sends the upstream credential in the header `paigasus-upstream-authorization`. The
  gateway forwards its value as `Authorization` to the server of the route, and to no other host.
- The gateway never logs, stores, hashes or measures this value. The SMA-760 redaction rule applies
  to every type that holds it.
- The caller's own `Authorization` header (the Paigasus credential) is never forwarded.

#### 5.2.4 Headers

The gateway forwards only these client headers: `Content-Type`, `Accept`, `Mcp-Session-Id` and
`MCP-Protocol-Version`, plus `Authorization` from § 5.2.3. It forwards only `Content-Type` and
`Mcp-Session-Id` from the server. It sends the server one request id header for support. It sends
no trace or correlation id of its own.

#### 5.2.5 Upstream status codes

| Upstream answer | To the client |
|---|---|
| 200 (JSON or SSE) | Handled by § 5.4. |
| 202 | 202, no body. |
| 400, 404, 405 | The same status. The body goes with it only when it is a JSON-RPC error with the id of the request or the id `null` (final review I2). For a held `tools/call`, that error goes through the result decision of § 5.5.4 first. A replace gives the notice result with 200. Every other body is not sent: the client gets the status with an empty body and no `Content-Type`. A JSON-RPC message among them (a result, a request, a notification, an error with another id such as `"server-error"`) is counted as dropped. A 404 means "session expired" in MCP, and the client must initialize again. |
| 401, 403 | 502 `mcp-upstream-unauthorized`. Reason: a 401 from the gateway would make the client blame the Paigasus credential or start OAuth discovery against the gateway. |
| 429 | 429, with `Retry-After`. |
| 3xx | 502 `mcp-upstream-unavailable`. The gateway follows no redirect. |
| 5xx, a connect failure, a timeout, a refused address | 502 `mcp-upstream-unavailable`. One reason for all of them, so the client cannot use the gateway to scan ports. The log and the metric keep the detail. |

#### 5.2.6 Upstream connection

- reqwest with a separate client for MCP: `redirect(Policy::none())` and `.no_proxy()` (the default
  reads `HTTPS_PROXY`, see `adapters/detectors/webhook.rs:101`). The address check of § 5.8 is on
  this client.
- Timeouts: connect 5 s. For a JSON answer, a total of 60 s. For an SSE answer, an idle time of
  60 s between events and a total stream time of 1 hour. All are settings in `[mcp]`.
- A body cap for a JSON answer and an event cap for each SSE event (both settings, default 4 MiB).
  These follow SMA-759: the cap applies while the gateway reads the body.
- `[mcp] extra_ca_file` (optional) adds CA certificates to the platform trust store, for in-cluster
  `https` servers with a private CA. The name says "extra" because it adds, it does not replace
  (`rs/CLAUDE.md`).

### 5.3 Protocol versions

- The gateway supports MCP `2025-06-18` and `2025-11-25`.
- In the `initialize` request, the gateway lowers `params.protocolVersion` to the newest supported
  version when the client asks for a newer one.
- It reads `protocolVersion` in the `initialize` result. If the server still chose an unsupported
  version, the gateway sends a JSON-RPC error `mcp-protocol-unsupported` to the client. It also
  sends `DELETE` with the new session id to the server.
- The gateway sends one `DELETE` with the new session id for each 200 answer to `initialize` that
  it does not give to the client with that id. This covers a refused answer (an unsupported version,
  a malformed JSON answer, an SSE answer that ends early) and a client that leaves while the gateway
  reads the answer. A guard holds the id from the answer head until the answer goes to the client,
  and the `DELETE` runs on its own task, so a client that leaves cannot cancel it. The gateway never
  sends this `DELETE` for a session id that the client sent in `Mcp-Session-Id` and the server
  repeats. That id belongs to the client.
- Every request other than `initialize` must carry `MCP-Protocol-Version` with a supported version.
  Without the header (MCP then means `2025-03-26`) or with another value, the gateway answers 400
  `mcp-protocol-unsupported`. Reason: the gateway keeps no session state, so it checks each
  request.
- The `2026-07-28` version (stateless, multi-round-trip requests) is open item O1 (§ 8).
  SMA-934 adds it: see `docs/superpowers/specs/2026-12-23-sma-934-mcp-2026-07-28-design.md`.

### 5.4 Messages

#### 5.4.1 Strict parsing

- Every message in both directions is parsed with the strict reader of
  `paigasus-gateway-core/src/json.rs`. It refuses duplicate keys and keys that are equal after case
  folding, as it does today for tool arguments (`json.rs:4-40`). The MCP keys join the case-fold
  set: `jsonrpc`, `id`, `method`, `params`, `name`, `arguments`, `result`, `error`, `tools`,
  `content`, `structuredContent`, `isError`, `capabilities`, `protocolVersion`, `instructions`,
  `task`, `nextCursor`, `_meta`.
- A malformed client message gets `-32600` (invalid request). The gateway does not forward it.
- A malformed server message is never forwarded. For a `tools/call`, the client gets the notice
  result (§ 5.5.3) in enforce mode and a `mcp-upstream-unavailable` error in the other modes.
- The gateway re-serialises a message only when it changes the message: the `initialize` request
  and result, and a `tools/list` result with hidden tools. A replaced result is the notice of the
  gateway. Every other message goes as the original bytes. This includes a decided `tools/call`
  request and a `tools/call` result that passes. The strict reader is the guard for these
  messages: the server and the client must read the same values that the gateway decided on.
- In every object of a message, at every depth, two sibling keys that are equal after case folding
  make the message malformed. This rule has no key list, and it also applies inside `arguments`,
  `structuredContent` and `_meta` (final review I1). Reason: a client that matches keys without
  case, and keeps the last key, can read a value that the gateway did not decide on or scan.
- A JSON-RPC batch (an array) gets `-32600`. MCP `2025-06-18` removed batches.

#### 5.4.2 Classification

The gateway classifies each message by the pair (kind, method). The kinds are request,
notification and response. An allowlist decides: a message that is not in a "forward" row is not
forwarded. A new method in a later MCP version is therefore refused.

| Kind and method | Direction | Gateway action |
|---|---|---|
| request `initialize` | client → server | Forward without `sampling`, `elicitation`, `roots` and `tasks` in `capabilities`. Lower the version (§ 5.3). |
| response to `initialize` | server → client | Keep only `capabilities.tools` (with `listChanged`). Remove every other capability (including `tasks`) and `instructions`. Check the version. |
| notification `notifications/initialized` | client → server | Forward. |
| request `ping` | client → server | Forward. |
| request `ping` | server → client | Do not forward. The gateway answers the server itself with `{"result":{}}` (§ 5.4.3). |
| notification `notifications/cancelled`, `notifications/progress` | both | Forward. |
| request `tools/list` | client → server | Forward. Filter the response (§ 5.5.2). |
| request `tools/call` | client → server | Decide, then forward or refuse (§ 5.5.3). Screen the response (§ 5.5.4). |
| notification `notifications/tools/list_changed` | server → client | Forward. |
| request `resources/*`, `prompts/*`, `completion/complete`, `logging/setLevel`, `tasks/*`, any other | client → server | Answer `-32601` (method not found). Do not forward. |
| request `sampling/createMessage`, `elicitation/create`, `roots/list`, any other | server → client | Do not forward. The gateway answers the server with `-32601` (§ 5.4.3). Count it. |
| any other notification | client → server | Drop. Answer 202. |
| any other notification | server → client | Drop. Count it. |
| any response | client → server | The gateway never forwards a server request, so a client response has no target. Answer 202 and drop it. |

Rules for `tools/call`:
- A `tools/call` with no `id` or with `id: null` gets `-32600`.
- A `params.name` that is not a string gets `-32602` (invalid params).
- An absent `params.arguments` is `{}`.
- A `tools/call` with `params.task` gets `-32602`. Phase 1 does not support tasks, and the client
  must not expect a task result that never comes. The builder checks the 2025-11-25 schema for
  every other field that changes how a server answers a forwarded request (open item O6).

#### 5.4.3 Answering a server request

The gateway answers a server request that it does not forward (a `ping`, or a request that the
allowlist refuses). The answer is a `POST` to the server with the same `Mcp-Session-Id`. So the
server does not wait for an answer that never comes, and a server that closes a session after a
ping timeout does not close it.

#### 5.4.4 Sessions

- The server issues `Mcp-Session-Id`. The gateway passes it to the client unchanged.
- The history session id is a UUID derived from a keyed hash of (org, principal, label,
  `Mcp-Session-Id`), with the HMAC key of `HmacHistoryDigester` (`adapters/history/digest.rs`).
  Reason: `Histories.session` is a `Uuid`, and the principal must be part of it, so a server that
  gives one id to every client cannot mix the histories of two principals.
- Without a session id (a stateless server), each request is its own session. Session rules then
  never see an earlier call. The tenant guide says so.
- `context.session.turn` is `0` on the MCP path. The MCP path has no conversation turns. The tenant
  guide says so.
- `DELETE /mcp/{label}` is forwarded. The gateway keeps no session state of its own, so a restart
  or a second replica does not break a session.
- Two callers of one org can send the same session id to the server. The binding of a session to a
  credential is the server's task: the upstream credential goes with each request.

#### 5.4.5 SSE

- A `POST` answer can be `application/json` or `text/event-stream`. The gateway reads SSE event by
  event, applies § 5.4.2 to each message, and writes each allowed event to the client in order. It
  uses the SSE re-framer of `paigasus-gateway-core/src/sse.rs`, which drops `id:` and `retry:`
  fields, so the client does not try to resume.
- A `POST` holds one message, because batches are refused. So a `tools/call` `POST` has one call.
  The gateway holds the event that carries its response until the result decision is done
  (§ 5.5.4). Progress notifications before the response pass through at once.
- A response on the stream whose `id` is not the `id` of the `POST` is dropped and counted.
- When the stream ends, or the client disconnects, before the response, the client gets
  `mcp-upstream-unavailable` (if it is still connected). The pending history event is settled as
  not completed.
- `GET` (the stream that the server starts) is forwarded with the same filter. A response on it has
  no call, so it is dropped and counted.

#### 5.4.6 No resumption

Phase 1 does not support stream resumption. A `GET` with `Last-Event-ID` gets 400
`mcp-protocol-unsupported`. Reason: a replayed result has no call on that connection, so the gateway
cannot decide it, and the allowlist must fail closed. The builder checks the 2025-11-25 rules on
SSE polling (a server may close a stream and expect a resumed `GET`). With such a server, a call
ends with `mcp-upstream-unavailable` (open item O7).

### 5.5 Tool decisions

#### 5.5.1 The pure core

A new module `mcp` in `rs/crates/libs/paigasus-gateway-core` holds the pure logic. It is
synchronous and does no I/O: the strict parse of § 5.4.1, the classification of § 5.4.2, the
`initialize` rewrites, the mapping from a `tools/list` item and from a `tools/call` request to
`ToolInvocation`, the list filter, and the notice results.

#### 5.5.2 `tools/list`

- For each tool, the name for the policy is `{label}.{name}`.
- The gateway uses the optimistic evaluation (`paigasus_kernel::tool_policy::decide_tool`), the
  same one that the LLM request side uses to remove a definition. It hides a tool only when no
  input can make the call allowed.
- A tool that is not in the tenant catalog gets the parent `Unregistered`, so the default policy
  hides it.
- `nextCursor` passes through. The gateway filters each page on its own.
- Each hidden tool gives one decision record with `side = request` and the action "remove
  definition", as on the LLM request side.
- In log-only mode the gateway hides nothing for a tenant policy, and it records what it would
  hide. In `off` mode it hides nothing for a tenant policy and records nothing.

#### 5.5.3 `tools/call`

- The name for the policy is `{label}.{params.name}`. `context.input` is `params.arguments`.
- `Declared` is `Declared::Yes`. Reason: the server that receives the call is the source of its
  tools, and the gateway keeps no list. The catalog decides whether the tool is known
  (`Unregistered`).
- The ingress is `mcp`. `context.request.model` is the empty string. The tenant guide says so.
- The decider is the same `CedarDecider` as on the LLM path, with the same cache entry of the org.
  The tenant mode and the fail setting come from that entry.
- The built-in call-side detectors run (§ 5.5.5).
- The gateway writes a pending `call` event to the history before the decision, with
  `call_id: None`, so no `c:` link is written. JSON-RPC ids such as `1` would collide. It settles
  the event after the decision.
- **Allow:** the gateway forwards the request.
- **Deny in enforce mode:** the gateway does not forward. It answers the client with a JSON-RPC
  result: a `CallToolResult` with `isError: true` and one text item with the notice. Reason: MCP
  sends tool failures as results, so the model sees the notice and can continue. The notice text is
  the same fixed text as on the LLM path. The notice has no `structuredContent`, also when the tool
  declares an `outputSchema`: the gateway does not invent data.
- **Deny in log-only mode:** the gateway forwards, and it records the decision.
- **Policy unavailable:** the tenant's fail setting decides (open: forward; closed: the notice).

#### 5.5.4 The real result

The rule is the SMA-855 rule of the LLM path (`paigasus-gateway-core/src/policy/plan.rs:372-437`),
with the real call as the earlier call:

- The built-in result-side detectors run on every text that the client can show to a model:
  - each `text` item;
  - the text of an embedded `resource` item;
  - the `uri`, `name`, `title` and `description` of a `resource_link` item;
  - `structuredContent`, as JSON text;
  - the `message` and `data` of a JSON-RPC error from the server.
- A content item that the gateway cannot scan follows the `UNSCANNED_SHAPE` rule of the LLM path.
  The builder confirms how that rule treats `image` and `audio` items (open item O5).
- Without findings, the result passes.
- With findings, the gateway decides the differential pair. A is the decision on (the call, its
  real input, the result findings). B is the decision on (the call, its real input, no findings).
  The result is blocked when A is Deny and B is Allow.
- **Block in enforce mode:** the client gets a `CallToolResult` with `isError: true` and the notice.
  The gateway never edits the text of a result. It replaces the whole result or nothing.
- The record has `side = request`, with `REPLACE_RESULT` when it is enforced and `SCREEN_RESULT`
  when it is not.
- A JSON-RPC error from the server that has no finding passes. It is recorded as a result event.
- **A result over a cap.** The client gets the notice result in every mode, because the gateway
  cannot scan the result. The record has a new `DecisionBasis` value, `DECISION_BASIS_TOO_LARGE`
  (an additive change to `tool_decision.proto`).

#### 5.5.5 Detectors on the MCP path

- The built-in detectors run on calls and results.
- Detectors that read the conversation (for example "host not seen in the conversation") have no
  conversation and give no finding.
- The webhook detectors (SMA-856) and the judge model (SMA-857) do not run on the MCP path in
  phase 1. Reason: a webhook would send real tool results to a third party, and the judge costs
  tokens that the MCP path does not charge. A later issue can add them with an explicit tenant
  opt-in and a charge rule.

#### 5.5.6 The floor

- A deny with `floor_denied` is enforced in every mode, on `tools/list`, `tools/call` and the result,
  as SMA-751 D33 states for the LLM path.
- When the floor is unavailable, the global floor fail setting decides
  (`application/tool_policy/request.rs:597-602`), not the tenant setting.

### 5.6 Kernel change: `context.request.key`

- `paigasus_kernel::tool_policy::RequestInfo` gets `key: String`: the API key id, or the empty
  string for an OIDC caller. The attribute is **required**, and `RequestInfo::new` takes it as a
  fourth argument. The two production call sites (`application/tool_policy/request.rs:422,462`) and
  the MCP path fill it.
- Reason for "required": an optional attribute fails open. A key-level forbid needs
  `context.request has key`, so any decision without the key skips the forbid. With a required
  attribute, a decision without the key makes the policy error, and an errored forbid denies.
- The Cedar schema gets `request.key: String`. `TOOL_SCHEMA_REVISION` goes from 2 to 3, with its
  hash and the `base_schema.json` fixture (`paigasus-iam-core/src/tool_policy/schema.rs:21,420,458`).
  `compare.rs` accepts an added attribute (`compare.rs:122-130`).
- **Deploy order.** The builder checks whether `decide` validates the request context against the
  schema. Then the plan sets the deploy order (gateway or IAM first) so that no time exists where
  decisions error for every tenant (open item O3).
- **Scope semantics.** `context.request.scope` is the exact scope PRN of an API key. For an OIDC
  caller it is always the org PRN (`adapters/http/auth.rs:342-372`). The match is a string match,
  with no hierarchy: a key at a project under a team does not match the team PRN.
- The tenant guide gets one example for each level:
  - a team (API keys only): `forbid (principal, action == Pgs::Gateway::Action::"github.delete_repo",
    resource) when { context.request.scope == "<team PRN>" };`
  - a key: `forbid (principal, action == …, resource) when { context.request.key == "<key id>" };`

The builder checks the exact action syntax against the compiled schema. The examples show the
intent only.

### 5.7 History and the decision log

- History: the scopes are the same as on the LLM path: session (§ 5.4.4), principal and key. A
  `call` event uses the name `{label}.{name}`.
- A `result` event is written against the reserved `event_id` of its call. It is marked as observed
  by the gateway, not claimed by the client. The builder checks whether the Redis model can hold
  this mark without a schema change (open item O4).
- The observed result waits for the settle task of the same call (SMA-753). A failed append of the
  call event also loses the result, because the store writes a result only while its call event
  exists. The `gateway_tool_history_store_errors_total{op="append"}` counter counts that failure.
- The gateway never stores result content. It stores only the argument fields that policies use,
  plus the argument hash (ADR-0027 (g)).
- Decision log: `ToolDecisionEvent` with `ingress = "mcp"`. `ToolRef.namespace` holds the label,
  and `ToolRef.name` holds the bare name, so the label does not count against the 128-byte limit of
  `name`. The builder checks the constraint on the `ingress` field before the value `mcp` is added.
- The MCP path sends no `: paigasus-decision` comment and no `paigasus-tool-decisions` header.

### 5.8 Egress safety (SSRF)

- The address code exists in the agent host: `canonical` and `is_global`
  (`paigasus-agent-host-core/src/outbox/address.rs:12-87`), `FilteringResolver` with its `Lookup`
  trait (`paigasus-agent-host/src/adapters/outbox/resolver.rs`), and the IP-literal check of
  `parse_webhook_target` (`paigasus-agent-host/src/application/delivery/target.rs:29-47`). This
  code moves into a shared library crate (name left to the plan), and both services use it.
- The gateway allows only global addresses, per that code. It refuses loopback, private, link-local
  (including `169.254.169.254`), CGNAT, multicast, unspecified, IPv4-mapped and IPv4-compatible
  IPv6, NAT64 `64:ff9b::/96`, `0.0.0.0/8`, 6to4, Teredo, `198.18.0.0/15` and `240.0.0.0/4`.
- The check covers a DNS name (in the resolver, and the gateway connects to the checked address)
  and an IP-literal host (before the send, because reqwest does not call the resolver for it).
  Decimal and other legacy IPv4 forms are canonicalised first.
- TLS SNI and the `Host` header keep the DNS name.
- **Private targets for each org.** The operator can allow private ranges for named orgs only:
  ```toml
  [[mcp.private_target]]
  org = "<org uuid>"
  cidrs = ["10.20.0.0/16"]
  ```
  Plain `http` is allowed only to an address in a private target of the caller's org.
- The gateway always refuses the addresses of its own dependencies (Redis, NATS, IAM, the upstream
  model providers in its config), also when a private target covers them.
- The gateway connects directly. If SMA-794 adds an egress proxy, the address check must move to
  that proxy, and this section must change.

### 5.9 Errors

HTTP-level failures before a JSON-RPC message exists use the gateway envelope of
`adapters/http/error.rs`. Failures of one JSON-RPC message use a JSON-RPC error with the gateway
reason in `error.data.reason`. New gateway reasons in `error.proto`, from 325:

| Reason | Where |
|---|---|
| `mcp-server-not-found` | HTTP 404: unknown, disabled or foreign label, or a root-scope key. |
| `mcp-registry-unavailable` | HTTP 503: the gateway has no registry for the org. |
| `mcp-upstream-unavailable` | HTTP 502 or JSON-RPC error: see § 5.2.5. |
| `mcp-upstream-unauthorized` | HTTP 502: the server answered 401 or 403. |
| `mcp-protocol-unsupported` | HTTP 400 or JSON-RPC error: a version, a batch, or `Last-Event-ID`. |

The `MANIFEST` in `ci/error-registry/check.py` has one row for each file that emits reasons. The
builder adds or updates the rows for the files that emit these reasons.

### 5.10 Limits and cost

- The existing request rate limit applies to each `POST`, `GET` and `DELETE` on `/mcp/{label}`,
  with the same key as on the LLM path.
- A spent token budget does not block MCP. MCP calls charge no tokens. `Limits::admit` checks the
  budget today (`application/limits.rs:102-135`), so the MCP path uses a request-only admission.
- Open streams are capped for each org (default 100) and for each principal (default 10).
- Authentication costs 2 to 3 IAM RPCs for each HTTP request (`adapters/http/auth.rs:22`), and one
  tool call takes about three MCP requests. Phase 1 accepts this cost and measures it with
  `gateway_iam_calls_total`. An auth cache is a follow-up if the rate is a problem.

### 5.11 Metrics and alerts

New names in `paigasus-observability/src/names.rs`. They are primed at zero. No label carries a
server label, a tool name, an org or a principal.

- `gateway_mcp_messages_total{direction, class, outcome}`: class is a row of § 5.4.2.
- `gateway_mcp_upstream_duration_seconds{outcome}`.
- `gateway_mcp_upstream_refusals_total{reason}`: `address`, `redirect`, `cap`, `status`.
- `gateway_mcp_tools_hidden_total{mode, reason}`: reason is `policy` or `invalid_name`.
- `gateway_mcp_streams_open`.
- `gateway_mcp_tool_exports_total{outcome}` (§ 5.1.4).

Alerts: a rise in `gateway_mcp_upstream_refusals_total{reason="address"}` (a sign of SSRF probes),
and a high rate of `mcp-upstream-unavailable`. The existing `gateway_tool_policy_*` metrics count
the MCP decisions.

### 5.12 Configuration

A new `[mcp]` table in `gateway.toml` and `gateway.toml.example`: `enabled`, `max_request_bytes`,
the timeouts and stream time, the two caps, the two stream caps, `extra_ca_file`, and the
`[[mcp.private_target]]` list. The Helm chart gets the same values (see `charts/CLAUDE.md`).

### 5.13 Documentation

- `docs/tool-policies/tenant-guide.md`: a section on MCP servers. It covers registration, the
  `mcp_user` role, the export and import steps (§ 5.1.4), the `{label}.{name}` names and the case rule, the shared namespace with
  Responses `server_label`, the narrowing examples and scope semantics (§ 5.6), `model == ""` and
  `turn == 0`, stateless servers, the limit on session rules across the two paths, and the URL
  change warning.
- `docs/ops/RUNBOOK-tool-policies.md`: the `[mcp]` settings, private targets, the new metrics and
  alerts.
- ADR-0027 (Notion): an amendment for decision (j) that points to this spec.

## 6. Testing

- **Pure core:** unit tests and property tests for the strict parse, the classification, the
  `initialize` rewrites, the list filter and the notice results. The property tests generate
  arbitrary JSON-RPC messages and check that no message outside the allowlist is forwarded. They
  include duplicate keys, case variants and escaped keys (`"method"` with a Unicode escape).
- **Service:** integration tests with a fake MCP server (axum). They cover JSON and SSE answers, a
  server `ping`, a server request during a call, `list_changed`, each status of § 5.2.5, a slow
  server, a stream that ends before the response, a large result, a session id, `DELETE`, and a
  `GET` with `Last-Event-ID` (expected: 400).
- **Export route:** several pages, the page and byte limits, a caller without `ManageToolCatalog`
  (403), a caller with only `mcp_user` (403), the `DELETE` at the end, and an answer that
  `ImportTools` accepts unchanged.
- **Policy:** log-only against enforce, fail-open against fail-closed, a hidden tool that is called
  by a hardcoded name (G4), a floor `forbid` in tenant mode `off`, a key-level `forbid`, the
  differential result rule, and a `Search`/`search` collision.
- **Credential:** capture every request of the fake server and every log line, and check that the
  upstream credential appears only in the `Authorization` header of the route's server.
- **SSRF:** an injectable `Lookup`. Cases: a name that resolves to `127.0.0.1` and to
  `169.254.169.254`, the IP literals `10.0.0.5` and `[::ffff:127.0.0.1]`, `http://2130706433/`, a
  redirect, a run with `HTTPS_PROXY` set, a private target for one org that does not apply to
  another org, and a gateway dependency address inside a private target.
- **Interop:** one test against a real MCP **client** SDK and one against a real MCP **server**
  SDK. The client test checks that the client accepts the notice result. The plan picks the SDKs
  and states the effect of a dev-dependency on `repo:deny`, `repo:machete` and the lockfile
  (a container can avoid a Rust dependency).
- **Red-first proof:** for G3, G4, the credential rule, the SSRF check and the strict parse, delete
  the feature line and show that a test fails.

## 7. Delivery

Two PRs, in this order:

1. **IAM and kernel:** the name grammar in the kernel (§ 5.1.3), the `mcp_server` table, the RPCs
   and their actions, the registry in the fetch response, the `iam.policy.mcp_servers.changed` event
   and its subject in `ops/nats/subjects.env`, the `InvokeMcpTool` action and the `mcp_user` role, the
   starter policy revision, and the required `context.request.key` with its schema revision.
2. **Gateway:** the shared address library, the `[mcp]` routes and the export route, the core module, the proxy, the
   decisions, the metrics and alerts, the error reasons, the Helm values and the documentation.

PR 1 must not name SMA-756 in its title, body or commits, so that Linear does not close the issue
early. The deploy order between the two PRs follows open item O3.

## 8. Open items for the builder

- O1. MCP `2026-07-28`. Read the published spec text. If it is final and its wire format is clear,
  propose an addition. If not, file a follow-up and keep phase 1 at two versions.
  SMA-934 does this: see `docs/superpowers/specs/2026-12-23-sma-934-mcp-2026-07-28-design.md`.
- O2. Which MCP version current client SDKs request by default. If it is newer than `2025-11-25`,
  the lowering in § 5.3 handles it. Confirm with the interop test.
- O3. Whether `decide` validates the request context against the schema, and the deploy order for
  the required `request.key`.
- O4. Whether the history `result` event can carry an "observed" mark without a Redis schema change.
- O5. How the `UNSCANNED_SHAPE` rule treats `image` and `audio` items.
- O6. Every field of the 2025-11-25 schema that changes how a server answers a forwarded request
  (beyond `params.task`).
- O7. The 2025-11-25 rules on SSE polling, and whether common servers use them.

## 9. Risks

- The gateway owns the streamable-HTTP details. A later MCP version can break the proxy. The
  allowlist makes this fail closed.
- A client that sends the upstream credential trusts the gateway with it. A gateway compromise
  exposes the credentials that pass through it during the compromise.
- Tool poisoning: a server can put instructions in a tool `description` or `inputSchema`, or change
  them after the import. Phase 1 does not screen them. A check of the live schema against the
  catalog entry is a possible follow-up.
- A session rule does not see events from the other path (Q5).
- A tool that a server adds after the import is hidden until the tenant imports it again.
- The IAM RPC cost of authentication (§ 5.10).
- `name_key` folds case, so two tools that differ only in case share one policy (§ 5.1.3).

## Appendix A. Challenge changelog (2026-12-10)

The spec challenger (Opus) returned "needs rework": 3 BLOCKER, 16 MAJOR, 15 MINOR, 5 QUESTION.

**Folded in (all BLOCKER and MAJOR findings):**
- SSRF: IP literals, the environment proxy, the full non-global range list, the shared address
  library (§ 5.8).
- Parser differential: strict parsing in both directions, the MCP case-fold keys, and
  re-serialisation of decided messages (§ 5.4.1).
- The result rule: the SMA-855 differential pair, `side = request` with `REPLACE_RESULT` or
  `SCREEN_RESULT`, and a new `DECISION_BASIS_TOO_LARGE` (§ 5.5.4).
- The session id: a keyed UUID with the principal, `turn = 0`, `call_id: None` (§ 5.4.4, § 5.5.3).
- The registry dependency: boot validation, the registry read from the fetched response, 503 when
  it is unknown, and the corrected invalidation text (§ 5.1.2, § 5.2).
- Private targets for each org, and the denied dependency addresses (§ 5.8).
- The server `ping` (§ 5.4.2, § 5.4.3).
- The upstream status table (§ 5.2.5).
- The version check on every request, and the version lowering (§ 5.3).
- MCP tasks (§ 5.4.2).
- Unscanned text: `instructions`, embedded resources, resource links and server errors (§ 5.4.2,
  § 5.5.4). Description screening is a non-goal with a risk line (§ 9).
- Stream end and no resumption (§ 5.4.5, § 5.4.6).
- `InvokeMcpTool`: a write action, the starter policy revision, two registry actions, and the role
  as Gate 1 decision Q8-A, `mcp_user` (§ 5.2.2).
- The scope example and its semantics (§ 5.6).
- A required `context.request.key` (§ 5.6).
- The case-folding claim (§ 5.1.3).
- The delivery list (§ 7).
- Stream caps, the token budget and the IAM RPC cost (§ 5.10).
- Webhook and judge detectors: not on the MCP path in phase 1 (§ 5.5.5).
- A secret in the URL: no query string, path redaction, admin-only read (§ 5.1.1, § 5.1.2).
- The floor in every mode, and the floor outage rule (§ 5.5.6).

**Folded in (MINOR):** the migration number, the shared parser home, `skipped` on import, the
log-only exceptions, `ToolRef.namespace`, the `MANIFEST` text, the classification gaps, the body
cap, the CA setting, no correlation ids, the `model == ""` note, the URL change flag, root-scope
keys, the test gaps, alerts, and the simpler one-call text.

**Questions:**
- How a tenant imports a server's tools: Gate 1 decision Q9-B, the export route (§ 5.1.4).
- The shared namespace with Responses `server_label`: yes, stated in § 5.1.1.
- The default SDK version: open item O2, with the version lowering of § 5.3.
- `InvokeMcpTool` and the rate limit on `GET` and `DELETE`: yes, both (§ 5.2.2, § 5.10).
- A result keyed on the reserved event id: open item O4.

**Rejected:** none. Every finding had code evidence or a protocol reason, and none re-opened a
decision from § 3.1.
