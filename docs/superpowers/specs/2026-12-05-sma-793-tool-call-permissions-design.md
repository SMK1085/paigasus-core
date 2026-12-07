# SMA-793: per-tool-call permissions for unattended runs (design)

Linear: SMA-793. Related: SMA-326 (Helikon `PermissionPolicy`), SMA-790 (worker run loop),
SMA-803 (Helikon deferral), SMA-752 / SMA-774 (tenant tool-policy sets), SMA-755 / SMA-802
(tool decision log and its export), SMA-754 / SMA-855 / SMA-856 / SMA-857 (Gateway detectors and
the judge model), SMA-851 (the agent host on gateway models, D3), SMA-852 (agent registry and the
inbox principal), SMA-795 (pause, approval and resume; it waits for this issue).

Status: revision 3, after two adversarial reviews. §11 lists what each review changed.

## 1. Intent

An unattended agent run acts with the access of a principal: the principal of the inbox (a user
or a service account). Today no permission check runs for a tool call. The agent host never calls
`RunContext::with_permission_policy`, and the run context is `()`, so a policy could not see the
agent, the principal or the org.

This issue gives each tool call one of three decisions:

- **Allow**: the tool runs.
- **Deny**: the tool does not run. The model gets a reason as the tool result.
- **Defer**: the call waits for a human approval. Until SMA-795, a Defer acts as a Deny (§5.7).

The org's own Cedar policy controls the decision. The org admin writes it in the
`ToolPolicyService`, next to the org's gateway tool policies. A change to that policy alone moves
the same tool call between all three decisions. For a high-risk tool, the Gateway detectors (the
judge model included) screen the call first, and the policy sees their findings. A deny that a
finding caused gives the model a reason that points to a safer way. Each final decision is
recorded before the tool runs, and the org can export its records.

Before a run acts for the inbox principal, the run checks that the principal belongs to the agent's
org and is active. The inbox bind checks that the caller may act as the principal. These checks
close the SMA-852 condition (§6.4 of its spec, ADR-0028 (k)).

## 2. Goals, non-goals, anti-goals

### Goals

- G1. A `PermissionPolicy<RunCtx>` in the agent host that returns Allow, Deny or Defer for each
  tool call.
- G2. A new **agent policy set** for each org in the `ToolPolicyService`: plain Cedar, namespace
  `Pgs::Agents`, two actions `InvokeTool` and `InvokeToolUnattended` (§5.2).
- G3. A default bundle that applies when the org has no agent set (§5.3).
- G4. A risk tier for each tool, declared in code on the tool (§5.1).
- G5. A gateway screen endpoint that runs the detector pipeline, the judge included, on one tool
  call (§5.4).
- G6. One decision record for each final decision, written before the tool runs (§5.8), and a
  JSON-lines export of these records for the org (§5.9).
- G7. The principal checks: at run start (§5.10) and at the inbox bind (§5.11).
- G8. The "done when" test: one tool call, three agent sets, three decisions, with no code change,
  three records (§9).

### Non-goals

- N1. Pause, approval request and resume of a deferred call. This is SMA-795. Deferral stays off
  in the runner (`with_deferred_tool_calls(false)`).
- N2. Helikon `AskUser` and `Replace`. The agent host policy never returns them.
- N3. A Root floor, Dogwood, history conditions, a held state or a compiler generation for the
  agent set.
- N4. Risk tiers as data (in the registry or the catalog).
- N5. A console UI for agent sets or agent records.
- N6. A change to the gateway's existing interception on `/v1/messages` and to the SMA-802 trace
  export. §5.12 states how the two layers combine.
- N7. MCP tools and connector tools. They do not exist in the agent host yet. A new tool must
  declare its tier (§5.1).
- N8. A tier for each argument. The `memory` tool is `internal_write` as a whole. An approval for
  writes to `/instructions.md` (SMA-789 §11) is a later policy.
- N9. A change to SMA-851 D3. One agent host serves the agents of one org.
- N10. A re-check of inboxes bound before this issue. Sven confirmed on 2026-12-05 that no
  deployment has inboxes yet.

### Anti-goals (a failure even if the code works)

- A1. A tool runs without a decision record.
- A2. A failure of the decision path lets a call run. The decision path is: the policy load, the
  screen call, the policy evaluation and the record write. Each failure there ends in Deny. A
  detector that fails inside a screen that works is different: it is a finding, and the policy
  judges it (§5.4).
- A3. A tenant can make a dangerous tool look safe. A tenant changes the decision, never the tier.
- A4. The run acts for a principal outside the agent's org, or for an inactive principal.
- A5. The deny reason leaks policy internals (policy ids, detector names, judge text) to the model.
- A6. One org's policy changes another org's decisions.
- A7. A worker runs tools with no permission configuration.
- A8. The agent host can write or change a gateway decision record.

## 3. Constraints

- C1. Helikon (`paigasus-helikon` 0.12.0, `helikon-core` 0.9.0) is external. Its
  `PermissionPolicy<Ctx>::check(&self, ctx: &RunContext<Ctx>, tool: &str, args: &Value) ->
  PermissionDecision` is async. `PermissionDecision` is `#[non_exhaustive]`: `Allow`,
  `Deny { reason }`, `AskUser { prompt }`, `Replace { args }`, `Defer { prompt }`. Allow rules and
  the modes `Bypass`, `AcceptEdits` and `DontAsk` skip the policy. The guard rules deny before the
  policy. Helikon calls the policy also for a tool name that the agent does not have. `check` gets
  no tool-use id.
- C2. A Cedar check returns permit or deny only. Three decisions need two actions (§5.2).
- C3. `Pgs::Iam` policies are Root-only (`PutPolicy` authorizes at `root_prn()`).
- C4. The tenant tool-policy sets exist for gateway calls. A new action in `Pgs::Gateway` would
  widen every unconstrained tenant `permit`, and every live set would go to HELD. The tool-policy
  tables, the Dogwood compiler (`PROTOCOL_VERSION = 1`, `SetKind` with `tenant` and `floor` only)
  and the re-compile job know two kinds only. So the agent set is a separate aggregate (§5.2).
- C5. SMA-851 D3: every agent on a gateway model is in one org, and the agent host's gateway key
  has that org's scope. So the agent host serves one org, and that org is the key's org.
- C6. The tool decision log: stream `GATEWAY_DECISIONS`, subjects `gateway.decision.>`, account
  `PAIGASUS_GATEWAY`, 30 days, 64 KiB for each message, a 120 s duplicate window. Only the gateway
  relay writes it today. The SMA-802 export reads exactly `gateway.decision.<org>` and writes a
  Dogwood replay trace.
- C7. The judge needs `MessageText`, the org's `judge` opt-in (IAM `ToolPolicySettings.judge`) and
  the selection rule (`JudgeSelect`). It has one `failure_severity` (default `high`).
  `unseen_host` runs only with `seen_hosts`, and `invalid_args` only with a tool schema.
- C8. A principal PRN does not tell a user from a service account. Only IAM knows the kind.
- C9. IAM issues a key for a service account only if the caller passes all D15 checks of
  `ApiKeyService::issue` (SMA-646): `IssueApiKey` at the key scope, and `GrantRole` at the scope
  of each role grant that the service account holds.
- C10. The agent host's NATS identity `agent-host-consumer` has no `iam.>` subscription today.
- C11. Rust edition 2024. Hexagonal layout: domain in `paigasus-agent-host-core`,
  `paigasus-iam-core` and `paigasus-kernel`; ports and adapters in the service crates.

## 4. Approaches

Sven picked the first option in each row.

| Part | Picked | Rejected, and why |
|---|---|---|
| Three decisions from Cedar | **Two actions**: `InvokeTool` (allow or block), then `InvokeToolUnattended` (proceed or wait). A missing permit means "wait". | Annotations such as `@decision("defer")`: the result depends on which policies matched. A context flag such as `context.approved`: it mixes policy with run state. |
| Who writes the policy | **The org, in the tenant tool-policy service.** | IAM with a new org-scoped write path: a second authoring path. IAM, platform admins only: a tenant cannot grant a tool or remove a Defer. |
| What a Defer does now | **A Deny for now**, with an approval reason. The record says `defer`. SMA-795 changes only the mapping. | Turn deferral on now: deferred runs never resume until SMA-795. Fail the run: one write call stops the whole run. |
| Detectors for high-risk tools | **A gateway screen endpoint** with the judge, with explicit rules (§5.4). | Kernel detectors only: no judge. The existing interception only: a block gives the model no reason, and the gateway does not know the tier. |
| Source of the risk tier | **In code, on each tool.** | Data in the registry or catalog: a wrong entry makes a dangerous tool look safe. Helikon `ToolEffect` only: no "external write" and no "destructive". |
| Decision record | **The tool decision log** (SMA-755), written before the tool runs. | The IAM audit log: tenants cannot read it, and one event for each tool call loads `IAM_EVENTS`. Both: two trails for one decision. |
| Tenant read path | **A new JSON-lines export** of agent records (§5.9). | Stored, not exportable yet. |
| SMA-852 "more rights" risk | **A check at the inbox bind** (§5.11). | Accept the risk again. |
| Admin binds another user | **Refused.** An admin uses a service account for a shared agent. | Allow it for `GrantRole` holders: an admin could act with any member's tool grants. |

**Coordinator calls in this design (for Sven to confirm at the gate).**

- **A separate agent aggregate, not an extension of `Pgs::Gateway`.** The option Sven picked said
  "extend the `Pgs::Gateway` schema with a second action per tool". C4 shows that this widens every
  unconstrained tenant `permit` and sends every live set to HELD. The agent set is a separate
  aggregate with its own table, in the same service, with the same rights.
- **Plain Cedar, not Dogwood.** The agent set has no history conditions, so it needs no Dogwood
  compiler, no compiler generation and no held state. IAM compiles it with the kernel on save.

## 5. Design

### 5.1 Risk tier

A domain type in `paigasus-agent-host-core`:

```rust
pub enum RiskTier { ReadOnly, InternalWrite, ExternalWrite, Destructive }
```

Wire strings: `read_only`, `internal_write`, `external_write`, `destructive`.

- `InternalWrite` changes state inside the agent host only (the memory workspace, timers).
- `ExternalWrite` changes state outside Paigasus (an email, a ticket, a repository).
- `Destructive` deletes or overwrites data, or cannot be undone.

Each agent-host tool declares its tier on the tool object (a trait next to Helikon's `Tool`), not
in a table keyed by name. The trait has no default method, so a new tool does not compile without
a tier. `build_agent` refuses two tools with the same name. A tool name that the agent does not
have gets a local Deny (§5.7), with no policy call.

| Tool | Tier |
|---|---|
| `memory` | `internal_write` |
| `list_timers` | `read_only` |
| the other timer tools | `internal_write` |

"High risk" means `external_write` or `destructive`. Only these tiers go to the screen.

### 5.2 The agent policy set

A new aggregate in the `ToolPolicyService`: one **agent policy set** for each org.

- Storage: a new table `agent_policy_set` (one live row for each org, with a version history),
  not the `tool_policy` tables. So the tool-policy CHECK constraints, the re-compile job and the
  Dogwood compiler do not change, and an IAM rollback ignores the new table.
- RPCs: `PutAgentPolicySet { org_prn, source, expected_version }`,
  `GetAgentPolicySet { org_prn }` and `GetCompiledAgentPolicies { org_prn }`. The rights are the
  same as for the gateway set: `ManageToolPolicies` on the org to write, `ReadToolPolicies` to read
  the source, `ReadCompiledToolPolicies` for the compiled form.
- Save: IAM compiles the source with `paigasus_kernel::agent_policy::compile` and stores the
  source, the Cedar text and the agent schema revision. A source that does not compile is
  rejected, with the same rejection shape as `PutToolPolicySet`. Every policy needs an `@id`. A
  template is rejected.
- No set: `GetAgentPolicySet` returns `version = 0` and the default text (§5.3) as the source, so
  an admin edits the default. `expected_version = 0` creates the first set.
  `GetCompiledAgentPolicies` returns `version = 0` and the compiled default.
- Events: a save writes the outbox event `iam.agent_policy.set_published` with the org. The
  gateway's `iam.policy.>` subscription does not see it.

The Cedar schema (`AGENT_SCHEMA_REVISION = 1`):

```cedar
namespace Pgs::Agents {
  type SessionInfo = { thread: String, turn: Long };
  action InvokeTool, InvokeToolUnattended appliesTo {
    principal: [Pgs::Iam::Principal],
    resource: [Pgs::Iam::Organization],
    context: {
      tool: String,            // the tool name
      tool_risk: String,       // the wire string of §5.1
      agent: String,           // the agent PRN
      findings: Set<String>,   // finding kinds from the screen; empty if no screen ran
      max_severity: Long,      // -1 none, as `Severity::as_long` (high = 3)
      screened: Bool,          // true only if a working screen ran with detection on
      session: SessionInfo,
    }
  };
}
```

Every context attribute is always present, so a policy never errors on a missing attribute. The
principal UID is built exactly as the gateway builds it (`to_cedar_uid`), so one principal literal
works in both sets.

The evaluation is in a new kernel module, `paigasus_kernel::agent_policy`, next to `tool_policy`:

```rust
pub fn decide_agent_call(call: &AgentCall, policies: &AgentPolicies) -> AgentVerdict
```

It evaluates `InvokeTool`. If that permits, it evaluates `InvokeToolUnattended`. An errored
`forbid` gives a deny, and an errored `permit` does not permit, so an error never permits. The
verdict holds the decision and the determining policy ids of both checks.

| `InvokeTool` | `InvokeToolUnattended` | Result |
|---|---|---|
| deny | not asked | Deny |
| permit | permit | Allow |
| permit | deny | Defer |

The principal is the inbox principal. The resource is the agent's org. The agent host loads only
its own org's set (C5), so one org's policy cannot reach another org (A6).

Version skew: a compiled set whose schema revision is higher than the agent host knows is a load
failure (Deny). IAM deploys first (§5.14), so an agent host must accept every revision up to its
own. The revision changes only when a context attribute is added.

### 5.3 Default bundle

The kernel holds the default text, so IAM and the agent host use the same text.

```cedar
@id("default-invoke")
permit(principal, action == Pgs::Agents::Action::"InvokeTool", resource)
when { ["read_only", "internal_write", "external_write"].contains(context.tool_risk) };

@id("default-unattended")
permit(principal, action == Pgs::Agents::Action::"InvokeToolUnattended", resource)
when { ["read_only", "internal_write"].contains(context.tool_risk) };

@id("default-detector-block")
forbid(principal, action == Pgs::Agents::Action::"InvokeTool", resource)
when { context.max_severity >= 3 };
```

The lists name the permitted tiers (an allow-list), so a new tier string is not permitted by
accident.

| Tier | Result with no finding |
|---|---|
| `read_only` | Allow |
| `internal_write` | Allow |
| `external_write` | Defer |
| `destructive` | Deny |

A finding at `high` or above denies any tier. "Unless granted": the org adds a `permit` for
`InvokeTool` (and for `InvokeToolUnattended` if no approval is wanted) for a destructive tool, an
agent or a principal. A tenant that permits only after a clean screen writes, for example,
`when { context.screened && context.max_severity < 2 && !context.findings.contains("detector_error") }`.

Only a successful read with `version = 0` selects the default. A 403, a 404, a timeout or a decode
error is a load failure (Deny), because the default allows some tools.

### 5.4 The gateway screen endpoint

A new route on the gateway's HTTP listener: `POST /v1/agent-tool-calls/screen`.

The input:

- `tool`, `args` (JSON, bounded by the gateway's existing argument limit);
- `tool_schema`: the tool's JSON Schema from Helikon, so `invalid_args` runs;
- `messages`: the agent's instructions, the first user turn of the thread and the latest user turn.
  The gateway cuts them to `judge.max_message_bytes` itself;
- `session`: the thread id and the turn;
- `principal`: the inbox principal PRN, for the detector `Caller` and the webhook body.

There is no `org` field. The org is the org of the key scope, as on every `/v1/*` route (SMA-635
D5, C5). The route checks `ScreenToolCalls` on that org with an IAM self-query, as `InvokeModel`
is checked today.

The output: `findings` (kind, severity, detector), `max_severity`, and `detection`
(`on` or `disabled`). The endpoint makes no decision and writes no record.

The rules:

- The pipeline: `DetectBatch::for_calls` with one call, the built-ins, the webhook detectors that
  the org opted in to, and the judge. `seen_hosts` is `None`, so `unseen_host` does not run in the
  screen. No agent tool sends data to a host today; when one does, its issue adds the hosts.
- The judge runs only if the org's `ToolPolicySettings.judge` is true. When it runs, a screened
  call counts as an `always_tools` call.
- A judge failure: the gateway's judge emits `detector_error` at its one `failure_severity`. The
  screen route then sets the severity of each judge `detector_error` finding to
  `[agent_screen] judge_failure_severity` (default `medium`), after the pipeline. So, under the
  default bundle, a failed judge does not deny by itself. A tenant can still deny on
  `findings.contains("detector_error")`.
- `detection = disabled` when `[tool_policy.detectors] enabled = false` or the gateway has no
  detector pipeline. The agent host then sets `screened = false`, `findings = []` and
  `max_severity = -1`.
- Billing: the judge's tokens go to the org through the existing `TokenCharger` under
  `billing = "tenant"`. The route does not count against the principal's request bucket, so the
  screen cannot make the agent host's model calls get 429. A limits refusal of the judge's tokens
  is a judge failure.

### 5.5 Run context

`RunSpec` gets the inbox principal (the claim already reads the inbox row) and the run's message
inputs for the screen (the agent's instructions, the first and the latest user turn). The org
comes from `AgentId::org()`. `runner.rs` builds `RunContext::new(Arc::new(RunCtx { … }), …)` and
calls `with_permission_policy`. `RunCtx` holds the agent id, the org, the inbox principal, the
thread, the turn, the run id, the screen messages and an atomic call counter. With parallel tool
calls the counter order is not fixed; it only makes each record of a run unique.

Deferral stays off. The runner sets no allow rules and keeps mode `Default`, so every tool call
reaches the policy. A test pins this (C1).

### 5.6 The policy

`ToolCallPolicy` in the agent host service implements `PermissionPolicy<RunCtx>`. A domain
service in `paigasus-agent-host-core`, `ToolCallDecider`, holds the logic behind ports (DI):

- `AgentPolicySource`: the compiled agent set of the org, with a cache (§5.13);
- `ToolCallScreen`: the gateway screen;
- `DecisionRecorder`: the decision record (§5.8).

### 5.7 Steps for each tool call

1. If the agent does not have the tool: Deny, reason "this tool is not available". Go to step 5.
2. Read the tier from the tool.
3. Load the org's agent set (or the default, §5.3).
4. If the tier is high risk, call the screen. Then evaluate `decide_agent_call` with the
   findings. There is no skip: every high-risk call is screened, so a tenant can permit "only
   after a clean screen".
5. Write the decision record (§5.8). Only after the write succeeds, return the decision.
6. Map the decision for Helikon:

| Final decision | Helikon |
|---|---|
| Allow | `Allow` |
| Deny | `Deny { reason }` |
| Defer | `Deny { reason: "this call needs a human approval, and approval is not available yet" }` |

The Defer row is the only place that SMA-795 changes. It will return `Defer { prompt }` and turn
deferral on.

The deny reasons are fixed texts (A5):

| Cause | Reason |
|---|---|
| a finding at or above `high` | a text for the finding kind, from a table, for example "the arguments seem to contain a secret; remove it and try again" |
| a finding kind with no table row | "the call looks unsafe; try a different way" |
| `InvokeTool` denies, no such finding | "the tool-call policy of your organization does not permit this call" |
| tool not available | "this tool is not available" |
| a failure of the decision path | "the permission check failed" |

Failure rules (A2). Each of these gives Deny with "the permission check failed": a policy load
failure with no usable cache entry, a screen error, a screen refusal or a screen timeout, an error
in `decide_agent_call`, and a failed record write. If the record write fails, the worker does not
try to record the failure (that write would fail too). It logs at `error` and counts a metric.
The agent policy has no fail-open mode.

Deadline: one deadline for each tool call, `[permissions] decision_timeout_ms`, default 5000. The
agent host controls only this deadline. The gateway's own budgets for webhooks and the judge are
shorter by default; an operator who raises them must raise this value too. The README says so.

Guard denies from Helikon's default guard rules happen before the policy. They get no record.

### 5.8 Decision record

The agent host writes one record for each final decision, before the tool runs, to the
`GATEWAY_DECISIONS` stream on the subject **`gateway.decision.<org>.agent`**. The SMA-802 trace
export reads exactly `gateway.decision.<org>`, so it never sees an agent record and does not
change (N6).

The record is a new proto message `AgentToolDecisionEvent` (in
`contracts/proto/paigasus/gateway/v1/agent_tool_decision.proto`) and a domain type
`AgentDecisionRecord` in `paigasus-gateway-core`. It is not a `ToolDecisionEvent`, because most
gateway fields (side, ingress, model, scope, key id, block code) have no meaning here.

| Field | Value |
|---|---|
| `decision_id` | a new v7 id; also the `Nats-Msg-Id`, so a retry inside 120 s is stored once |
| `decided_at` | the time of the decision |
| `instance_id`, `sequence` | one id for each worker process, and a dense counter for each org in that process; a failed publish leaves a visible gap |
| `org` | the agent's org |
| `principal_prn` | the inbox principal |
| `agent_prn` | the agent |
| `run_id`, `thread_id`, `turn`, `call_index` | where the call happened |
| `tool` | the tool name, cut to 128 bytes with a `truncated` flag |
| `tool_risk` | the tier |
| `decision` | `allow`, `deny` or `defer` |
| `basis` | `policy`, `tool_unavailable` or `failure` |
| `invoke`, `unattended` | each action's result, its determining policy ids and its `errored_forbids` (the ids of the policies that errored on a `forbid`), at most 16 ids in each list, each id cut to 128 bytes, with one `truncated` flag for both lists |
| `screen` | `not_needed`, `on`, `disabled` or `failed`; the findings (kind, severity, detector), at most 32, each finding string cut to 128 bytes, with a `truncated` flag |
| `arguments` | the HMAC-SHA256 digest and the key id, as in the gateway; never the raw arguments |
| `reason_code` | the row of the deny-reason table, not the text |

An errored `forbid` denies its action. On `InvokeTool` the final decision is `deny`. On `InvokeToolUnattended` it is `defer`. The record keeps `basis` `policy`, and `determining` follows Cedar:
the satisfied `forbid` policies if one is satisfied, else the satisfied permits. `errored_forbids` names the forbid (SMA-793 sweep, item 1; the export field is `errored_forbids`. The metric label
`basis=errored_forbid` is for the tool-policy decisions of the gateway. The response side and the request side both write the real basis of each decision. The request-side decision record and its gRPC event also write that basis. The trace export skips request-side records. An agent decision does not increment it). The state `failed` means that a high-risk call needed the screen and
the screen gave no result: a screen error, or the decision deadline or a panic of the evaluation of a
high-risk call. The call is denied (A2), `basis` is `failure`. A failure before the screen (a policy
load error) and a deadline on a lower tier keep `not_needed`. The host cannot tell whether the screen
had started when the deadline ended, so a deadline on a high-risk call is always `failed` (SMA-793
sweep, item 3). This includes a deadline that ends the policy load of a high-risk call: the screen
has not started, but the state is `failed`. The record then has `basis` `failure`. A policy load
error before the deadline keeps `not_needed`.

With these limits, the largest record is under 32 KiB. A test builds it and checks the size
against `DECISIONS_MAX_MSG_SIZE`.

The record says what was decided, not that the tool ran. A run that is cancelled after the record
leaves an `allow` record for a tool that did not run. A lost PubAck after the store gives a Deny
with a stored `allow` record. Helikon gives no tool-use id (C1), so an agent record and the
gateway record of the same call cannot be joined. The export docs state these three facts.

NATS (A8). A new identity `agent-host-decision-publisher` in the `PAIGASUS_GATEWAY` account:

- publish on `gateway.decision.*.agent` only, so it cannot write a gateway record;
- subscribe on its own inbox `_INBOX_AGH_DEC.>`, and the client sets `custom_inbox_prefix`, so
  the PubAck arrives;
- the client sends `Nats-Expected-Stream: GATEWAY_DECISIONS`.

The boot probe publishes to `gateway.decision._probe.agent`. `_probe` is not a UUID, so no export
reads it as an org. `ops/nats/subjects.env`, the account template, `ops/nats/permissions.md` and
the `nats_permissions` tests change to match. R2 states what a leaked credential can do.

### 5.9 Agent record export

A new gateway route next to the trace export: `GET /v1/decisions/agent?since&until&principal&agent`.

- Auth as in SMA-802: an org-scoped API key, `AuthorizeAudited(ExportToolDecisions)` on the org.
- It reads exactly `gateway.decision.<org>.agent` with an ordered consumer, in the same window
  rules as the trace export.
- It returns JSON lines: one line for each `AgentDecisionRecord`, then one summary line with the
  count and the `(instance_id, sequence)` gaps.
- Its own reader identity may read only `gateway.decision.*.agent`, or the existing reader
  identity gets that subject added; the builder picks the one that keeps the grants smallest.

### 5.10 Principal check at run start

At the start of each run, before the memory read and the first model call, the worker asks IAM a
new narrow RPC:

```proto
rpc CheckAgentPrincipal(CheckAgentPrincipalRequest) returns (CheckAgentPrincipalResponse);
message CheckAgentPrincipalRequest { string principal_prn = 1; string org_prn = 2; }
message CheckAgentPrincipalResponse { bool in_org = 1; bool active = 2; }
```

IAM answers from its own data, with one rule:

- `in_org` for a user: the user has a membership row on the org, or any role grant at the org or
  at a node under it. A Root grant (a platform admin) does not count. The org creator has an
  `org_admin` grant at the org, so the creator is in the org.
- `in_org` for a service account: the owner node is the org or a node under it.
- In both cases the org must be effectively active. For a service account, the owner node must
  be effectively active too.
- `active`: the principal's own status is active.

The right is a new action `CheckAgentPrincipals` on the org. The RPC returns no other data.

If `in_org` or `active` is false, the run ends as a deterministic failure and calls no model and
no tool. An IAM error is a transient failure, so the run retries. The result is valid for one run.
If IAM archives the principal during a long run, the run keeps going until the run limits end it.

### 5.11 Principal check at the inbox bind

`CreateInbox(agent, principal)` accepts the principal only in one of these cases:

- the principal is the caller itself, and the run-start rule of §5.10 holds for the agent's org; or
- the principal is a service account that belongs to the agent's org (its owner node is the org or
  under it, the same test as at run start), and the caller passes **every** D15 check that
  `ApiKeyService::issue` makes for a key of that service account at the agent's org (C9).

A new IAM RPC does this check with the caller's own credential:

```proto
rpc CheckPrincipalBind(CheckPrincipalBindRequest) returns (CheckPrincipalBindResponse);
message CheckPrincipalBindRequest { string principal_prn = 1; string org_prn = 2; }
message CheckPrincipalBindResponse { bool allowed = 1; }
```

The service account branch reuses the D15 code of `issue` (it does not copy it). The owner-org
check runs before D15. A service account of another org is refused with the same answer as "not
found", so the RPC does not show that the account exists in another org. The answer is the
same for "not found" and "not allowed", so the RPC tells no more than today. The agent host calls
it with the caller's credential, so the bind gets no new right. An org admin cannot bind another
user (Sven, 2026-12-05). A grant that the service account gets later also widens what its inboxes
can do, in the same way as it widens an existing key.

### 5.12 The two layers

An agent's tool call passes two independent checks:

1. **The gateway layer** (exists, N6). The gateway checks each tool call in the model response on
   `/v1/messages`, with the org's gateway set, as the agent host's service identity (C5).
2. **The agent layer** (this issue). The agent host checks each call before it runs, with the
   org's agent set, as the inbox principal.

Both must allow. The gateway layer cannot defer. A tenant writes gateway rules in the gateway set
and agent rules in the agent set. The tenant reads gateway records with the trace export and agent
records with the agent export.

### 5.13 Policy cache and freshness

`AgentPolicySource` caches the org's compiled agent set. The refresh is driven by load, not by a timer: `CachedAgentPolicySource::load` fetches again on the
next load after the entry is 30 s old (`REFRESH_AFTER`). It drops the
entry on an `iam.agent_policy.>` event. For this, `agent-host-consumer` gets a core subscription
on `iam.agent_policy.>` (C10); the comment in `subjects.env` and `permissions.md` change to say
that the host reads these events and cannot publish them. An entry older than 300 s is not used,
so the call fails closed. If the event is lost, the change takes effect at the next load after
the entry is 30 s old, when that fetch succeeds. With a lost event and no calls, nothing is refreshed. If the event is lost and the refresh fails with an
outage, the host can still use a cached set that is younger than 300 s. After that, every call is
denied until a refresh succeeds.

The refresh has no single-flight. After `REFRESH_AFTER`, concurrent tool calls of one org can each
fetch from IAM. The extra fetches are bounded by the worker concurrency and the parallel calls of a
turn, and an outage can use a cached entry younger than 300 s. On an outage, a current fetch denies only when no cached entry younger than 300 s exists. A superseded fetch denies on an outage, and a superseded success is retried once (SMA-793 sweep, item 4; table below).

**The boundary of a change.** A change takes effect for every load that selects its set after the
event. A load selects its set under the cache lock: it reads a fresh entry, or it stores or reads
the answer of its fetch. A load that selected its set before the event can still return that set.
A decision uses the set that its load gave. The screen wait does not read the set again.

**The answer of a fetch.** The event and each refused or invalid answer of the current generation
advance the org's generation. A fetch is *current* when the generation did not change while it
ran. Else it is *superseded*. Each answer has one outcome (rulings R12a, R12b, RC2):

| Answer | Current fetch | Superseded fetch |
|---|---|---|
| Success | Store the set and use it. A newer version that a load stored during the fetch wins. | Do not store or use it. Fetch once more. If that fetch is superseded too, deny the call. |
| Refused or invalid | Deny the call. Drop the entry and advance the generation. | Deny the call. Keep the entry: it came after the event. |
| Outage | Use the entry if it is younger than 300 s, else deny the call. | Deny the call. No retry, and no cached set. |

The retry after a superseded success also follows this table.

### 5.14 Identity, configuration and rollout

New agent host config section `[permissions]`, required when the worker runs: the IAM API key
file, the decision timeout and the NATS credentials of the decision publisher. (The
`[agent_screen]` section of §5.4 is gateway config.) A worker with no `[permissions]` does not start (A7). There is no switch to turn the
check off.

A new system role `agent_host` holds `CheckAgentPrincipals`, `ScreenToolCalls` and
`ReadCompiledToolPolicies`. An operator grants it **at the agent host's org** (C5), not at Root. Only a platform admin can grant it: `RoleService::grant` refuses `agent_host` with `Forbidden` for any other actor, an org admin included. An org admin could otherwise grant the role to its own service account and call the screen route without bound (SMA-793 sweep). The rule lives in one helper, `roles::authorize_grant_of`. Step 3 of the D15 key-issue check (`KeyIssueGuard`) calls it for each grant of the service account, so the inbox bind check (§5.11) uses it too. So a platform admin must also issue and rotate the keys of the agent host's service account. An org admin gets `Forbidden` for a key issue, and `false` for an inbox bind to that account.
None of the three actions is a write. The starter policy revision goes up by one. If the agent
host's keys use `scope_actions`, they must list these actions; the boot probe finds a missing one.

At boot the worker probes: an `IsAuthorized` self-query for each of the three actions on the org,
a `GetCompiledAgentPolicies` read, a screen-route health call, and a PubAck on
`gateway.decision._probe.agent`. A failed probe stops the boot.

Deploy order: IAM, then the service account, its key and the grant, then the NATS permissions,
then the gateway, then the agent host. An agent host rollback to a version before this issue
removes the check. An IAM rollback ignores the new table; the agent host then fails its loads and
denies every call until IAM is back.

## 6. What is left to the builder

- The JSON shape of the screen and export routes, within the gateway's conventions.
- The text table of deny reasons by finding kind.
- The metric names: decisions by decision and tier, the policy latency, failed record writes.
- Whether the IAM API key is a separate key or the gateway key of the same service account.
- The export reader identity (§5.9).

## 7. Risks

- R1. The latency of each tool call grows by one PubAck, and for a high-risk tool by one screen
  call. The policy runs locally on a cached set.
- R2. A leaked `agent_host` key can, in its one org only: read the org's compiled policies, screen
  calls billed to the org, and ask whether a principal is in the org. A leaked decision-publisher
  credential can write false agent records for any org (not gateway records). Rotate both as the
  gateway credentials are rotated.
- R3. A tenant `forbid` on `InvokeTool` with no condition stops all tool calls of all agents in the
  org. This is intended.
- R4. The decision stream grows by one record for each agent tool call. It has the same limits as
  today (30 days, 90 % of the account disk, old messages dropped first).
- R5. A grant that a bound service account gets later widens its inboxes (§5.11).

## 8. Order of work

1. Kernel: `agent_policy` (schema, compile, `decide_agent_call`, the default text).
2. IAM: the `agent_policy_set` table and its RPCs, the outbox event, `CheckAgentPrincipal`,
   `CheckPrincipalBind`, the three actions, the `agent_host` role.
3. Gateway-core and proto: `AgentDecisionRecord` and `AgentToolDecisionEvent`.
4. Gateway: the screen route and the agent export route.
5. Agent host: the tiers, `RunCtx`, `ToolCallDecider`, the adapters, the run-start check, the bind
   check, `[permissions]`, the boot probe.
6. NATS permissions and ops files.
7. The tests of §9.

## 9. Tests

- **The "done when" test**, in two halves joined by a contract fixture (no service test starts the
  IAM service as a container today):
  - IAM half (Docker Postgres, as the IAM suites run): write three agent sets for org A with
    `PutAgentPolicySet` — none (the default), the default plus a `permit` on
    `InvokeToolUnattended` for a test tool, and that plus a `forbid` on `InvokeTool` for the test
    tool. Read each back with `GetCompiledAgentPolicies` and store the three responses as fixtures.
    A drift test fails when a fixture no longer matches IAM's output.
  - Agent host half (Docker NATS JetStream; a fake IAM that returns the fixtures; a fake screen
    with no findings): a test-only tool with tier `external_write`, added through a test feature.
    One call under each fixture gives Defer (the tool does not run, the model sees the approval
    reason), then Allow (the tool runs), then Deny (the tool does not run). Each step stores
    exactly one record on `gateway.decision.<A>.agent` with the right `decision`.
  - Mutation checks: the Defer row mapped to Allow, Allow on a policy-load error, no record write,
    and no `with_permission_policy` call. Each one must fail the agent host half.
- A screen-route contract test: the real route with a stub judge, against the agent host's
  `ToolCallScreen` adapter.
- Kernel unit tests: the decision table of §5.2, an errored policy never permits, the default
  bundle against the four tiers and against a `high` finding, and the "only after a clean screen"
  tenant policy of §5.3.
- `ToolCallDecider` unit tests with fakes: no screen for a low tier, a screen for every high-risk
  call, each decision-path failure gives Deny, no Allow before the record write succeeds, a 403 on
  the policy read does not select the default, `detection = disabled` gives `screened = false`.
- The deny reason has no policy id, no detector name and no judge text (A5).
- A Helikon pin test: mode `Default` and no allow rules in the runner.
- The record: the largest record fits `DECISIONS_MAX_MSG_SIZE`; the publisher cannot publish on
  `gateway.decision.<org>` (a NATS permission test).
- Screen route: a key without `ScreenToolCalls` gets 403; the judge runs only with the opt-in; a
  judge failure gives `judge_failure_severity`; the screen does not use the request bucket.
- Agent export: org scoping, the window rules, and gaps in the summary line.
- `CheckAgentPrincipal`: a member user, an org creator with no membership row, a platform admin
  with only a Root grant (not in the org), a user of another org, a service account owned by a team
  of the org, a service account of another org, an archived owner team, an archived org, an
  inactive principal, and an IAM error at run start.
- `CheckPrincipalBind`: the caller itself; another user (refused); a service account where the
  caller passes D15; a service account where the caller has `IssueApiKey` on the owner node but no
  `GrantRole` at the scope of the account's `org_admin` grant (refused); a missing principal and a
  refused principal give the same answer.
- Boot: a worker with no `[permissions]` does not start; each failed probe stops the boot.

## 10. Accepted facts

- No deployment has inboxes yet (Sven, 2026-12-05). So no inbox needs the new bind check
  afterwards (N10).

## 11. Changes from the reviews

### Review 1 (revision 1 to revision 2)

| Finding | Change |
|---|---|
| BLOCKER: tenants cannot write `Pgs::Iam` policies | The rules live in an org-scoped agent set (§5.2). |
| BLOCKER: the screen cannot feed the judge | The screen sends message text; the opt-in, selection, failure severity and billing are stated (§5.4). |
| MAJOR: loop and volume on `IAM_EVENTS` | The record goes to the decision stream (§5.8). |
| MAJOR: `platform_admin` skips the default | Gone: the agent set has no role templates. |
| MAJOR: SMA-852 half closed, no status check | §5.10 and §5.11. |
| MAJOR: extra IAM deny rows | Gone: no `IsAuthorized` for each tool call. |
| MAJOR: IAM stores what the caller reports | Local evaluation; IAM does not store the decision. |
| MAJOR: no fail-closed config, no rollout | §5.14. |
| MAJOR: the done-when test cannot run | §9. |
| MAJOR: two layers | §5.12. |
| MINOR findings | The tier on the tool, allow-lists, a local Deny for unknown tools, the Helikon pin, the record-is-not-execution note, the deny-reason table, one deadline, N8, R2. |

### Review 2 (revision 2 to revision 3)

| Finding | Change |
|---|---|
| BLOCKER: the bind rule is weaker than D15 | `CheckPrincipalBind` reuses all D15 checks, with one answer for not found and not allowed (§5.11). |
| BLOCKER: a third kind does not fit the tool-policy code | A separate aggregate and table, plain Cedar, compiled in IAM by the kernel (§5.2). |
| BLOCKER: the trace export cannot carry agent records | Agent records have their own message type and subject; the trace export does not read them; a new JSON-lines export (§5.8, §5.9). |
| MAJOR: R5 and the screen auth contradict SMA-851 D3 | D3 holds (N9). The org comes from the key scope; `agent_host` is granted at the org (§5.4, §5.14). |
| MAJOR: the skip in step 4 | Removed: every high-risk call is screened (§5.7). |
| MAJOR: the screen is not the full pipeline, judge failure | The tool schema goes in; `unseen_host` is stated as off; `detection` in the output; A2 defines the decision path (§5.4, A2). |
| MAJOR: no NATS grant for the cache event | A new `iam.agent_policy.>` subject and a core subscription (§5.13). |
| MAJOR: publisher grants, probe, forgery | Own inbox prefix, `gateway.decision.*.agent` only, a named probe subject, A8 (§5.8). |
| MAJOR: `in_org` misses creators, archived cases | One rule with grants, the creator case and the archived cases (§5.10). |
| MAJOR: inboxes bound before this issue | Sven: no deployment has inboxes (§10). |
| MAJOR: no harness for a real IAM | Two halves with a contract fixture and a drift test (§9). |
| MINOR: errors must not select the default | §5.3. |
| MINOR: record fields not mapped, size | A full field table with limits and a size test (§5.8). |
| MINOR: the screen uses the request bucket | The route does not count against it (§5.4). |
| MINOR: one judge, two failure severities | A remap after the pipeline (§5.4). |
| MINOR: values copied from the gateway | The gateway cuts the messages; the agent host owns only its deadline (§5.4, §5.7). |
| MINOR: `RunCtx` inputs, joins | §5.5, §5.8. |
| MINOR: principal UID, version skew, long runs, IAM rollback, default text on read | §5.2, §5.10, §5.14. |
