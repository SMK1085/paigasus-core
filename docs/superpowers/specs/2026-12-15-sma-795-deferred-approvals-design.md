# SMA-795: deferred tool calls: pause the run, request an approval, resume on the reply (design)

Linear: SMA-795. Related: SMA-785 (ADR-0028, the agent host, decision (g)), SMA-786 (skeleton,
§6.2 and the SMA-795 handoff), SMA-787 (event inbox, claim and trust on `source`), SMA-788
(timers, NG4 and `TimerOrigin::System`), SMA-790 (worker run loop and the run commit), SMA-791
(compaction, AG3), SMA-792 (outbox, G9 and N5), SMA-793 (tool-call permissions, N1), SMA-794
(credential egress proxy, `REQUIRED_MIGRATION`), SMA-799 (the agents console), SMA-803 (the
Helikon deferral API).

Status: revision 3, draft for Gate 1 (2026-12-15). Revision 2 added Sven's D8 and D9, and the
coordinator's calls C23 to C32 that answer the open questions of revision 1. Revision 3 folds the
spec-challenger findings (B1, M1 to M11, the minor findings and the questions). It adds the
coordinator's calls C33 to C57, and it removes Q8. Revision 3 reverses one rule of revision 2: a
stale event of a predecessor thread does not supersede (ADR (f)).

## 1. Intent

A background agent must be able to ask a person before it does something risky. The person is
not at a terminal. They can answer an hour later or a day later. A worker must not wait for that
answer, because a waiting worker blocks its inbox and wastes a slot.

So a `Defer` decision ends the run cleanly. The host stores the session with the open tool call.
It sends an approval request to the inbox principal, by webhook and by email. The principal
opens a link, signs in, and approves or denies. The reply becomes an inbox event. The next claim
of that inbox resumes the same session on any worker, and the host runs the call or refuses it.

Today a `Defer` acts as a `Deny` (SMA-793 §5.7). The policy machinery, the Helikon resume API
(SMA-803), the `thread.open_deferral` column, the outbox exempt lane and the system timer origin
all exist. This issue connects them.

**Done when:** an agent proposes an external write, and the run ends. The principal approves one
day later. A new worker resumes the same session and runs the call exactly once.

## 2. Goals, non-goals, anti-goals

### Goals

- G1. A `Defer` decision ends the run with the outcome `deferred`. The run commit stores one
  `pending_tool_call` row per deferred call, sets `thread.open_deferral`, inserts one expiry
  timer per call and queues one `ApprovalRequest` per call. The worker then moves on.
- G2. The `ApprovalRequest` goes through the SMA-792 outbox, in the exempt lane. The webhook gets a
  structured CloudEvent (`agents.outbox.approval_request`). The email gets a text/plain message
  with a signed link to a confirmation page.
- G3. A reply endpoint records the decision of the inbox principal and inserts an
  `agents.approval.decision` inbox event in the same transaction (D6).
- G4. The normal claim path takes the decision event. It waits while the deferred turn has an
  open call. It resumes the saved session when every call of the turn has a resolution (D5).
- G5. An expiry timer resolves an open call as denied ("approval expired"). A new event whose
  `threadid` names the deferred thread itself resolves every open call as superseded. An event
  whose `threadid` names a predecessor of the deferred thread does not supersede (ADR (f)). An
  event with no `threadid` starts a new thread and supersedes nothing. In these two cases the old
  thread waits until a decision or the expiry (§6.11).
- G6. Only the inbox principal can decide (D1). A forwarded link alone decides nothing.
- G7. Several threads of one inbox can each wait for approvals. Each thread resumes on its own.
- G8. An approved call runs at most once, also after a crash (D4).
- G9. A confirmation page in gateway-console at `/gateway/approvals/[token]`, and an agents client
  in `@paigasus/sdk` (D3, PR 2).

### Non-goals

- N1. The MCP Apps interactive card (D2). A follow-up Linear issue owns it. A webhook receiver
  can show the structured event, but its "button" can only be a link to the confirmation page.
  Under C13 a bot or an API key cannot decide, so a button that decides directly is not possible
  (coordinator's call C52).
- N2. Delegate approvers and admin approvers. They come later, with ADR-0028 decision (k) (D1).
- N3. The approval views of the agents console (SMA-799). SMA-799 can move the page of D3 later.
- N4. Inbound email replies (SMA-792 N1). A reply to the approval email does nothing.
- N5. NATS fan-out of approval events (SMA-792 N3).
- N6. Exactly-once tool execution. The guarantee is at most once (D4). An unknown outcome is
  told to the model, not hidden.
- N7. A free-text comment from the approver to the model. The decision is approve or deny only
  (C26).
- N8. A Helikon change. This issue uses the Helikon 0.9.0 API as it is (§6.11, C25).

### Anti-goals (a failure even if the code works)

- A1. An approved call runs twice. This includes a crash, a lease loss, a duplicate reply, a
  retried event and two workers on one inbox.
- A2. A token alone approves or denies a call. Each decision needs an authenticated inbox
  principal.
- A3. The raw tool arguments appear in the outbox, an email, a webhook, a NATS message, a log, a
  metric or an API response. Only `SessionEvent::ToolDeferred` holds them.
- A4. A person who is not the inbox principal decides a call. This includes a forwarded link and
  an API key that an automation or the agent itself holds.
- A5. A thread waits forever. Every open call ends by a decision, by expiry or by a superseding
  message.
- A6. A deferred thread starts a fresh session because time passed (`claim.thread_ttl_secs`).
- A7. A late reply, an expiry event or a timer event changes a call that is already decided.
- A8. The model sees the approval token, the approval link or the decision event as input.
- A9. A deferred call runs with arguments other than the arguments that the approver saw.

## 3. Constraints

- Postgres is the source of truth (ADR-0028 (a)). Expiry and "first decision wins" use the
  database clock and conditional `UPDATE`s.
- One writer per session at a time. Helikon requires it (`runner.rs:105-107` in
  `paigasus-helikon-core-0.9.0`). The inbox lease gives it. So every step that resumes a session
  runs under the lease.
- A fence locks the lease row first and checks the expiry in a new statement
  (`lock_live_lease`, `adapters/persistence/lease_store/mod.rs:133`; `rs/CLAUDE.md`, "Postgres
  fences").
- The run commit is one transaction, and the lease row is the first lock
  (`run_commit/commit.rs:6-23`).
- `paigasus-agent-host-core` must not depend on Helikon (SMA-790 §3).
- Contracts are additive only. `buf breaking` refuses a removed or renumbered field.
- The unique key of a deferred call is `deferral_id`, not `call_id` (SMA-786 handoff (a),
  `2026-11-19-sma-786-agent-host-skeleton-design.md:618-619`).
- A number that does not survive a round trip through `f64` cannot be deferred. The host denies
  the call and states the reason (SMA-786 handoff (b), lines 620-622).
- Helikon redacts secrets in the `PendingToolCall` of the `RunResult`. The raw arguments exist
  only in `SessionEvent::ToolDeferred`. A fan-out carries `args_hash` and a redacted display copy
  (SMA-786 handoff (c), lines 623-626).
- Trust decisions use the CloudEvents `source`, never `type` alone (SMA-787 §5.2, line 167).
- The email channel sends text/plain only (SMA-792 §5.8).
- `paigasus-sdk` has one hand-written HTTP surface, `chat.ts`. A test enforces it
  (`ts/packages/paigasus-sdk/tests/http-surface.test.ts`). Other clients use Connect-ES gRPC.

## 4. Decisions by Sven

These nine decisions are Sven's. The words are his. D8 and D9 came after revision 1.

- **D1. Approvers.** ONLY the inbox principal, as the accepted SMA-785 ADR §(g) says. The reply
  endpoint authenticates the approver through IAM and checks approver PRN == inbox principal
  PRN. This replaces issue scope item 5's "principals Cedar allows". Delegates and admins come
  later with ADR decision (k).
- **D2. MCP Apps card.** OUT of scope, to a follow-up Linear issue. SMA-795 sends the structured
  `ApprovalRequest` as a CloudEvent by webhook (receivers can build buttons) and a signed link by
  email.
- **D3. Email link target.** A confirmation page in gateway-console at
  `/gateway/approvals/[token]`. It signs in through the existing `@paigasus/auth`, and shows the
  tool, the redacted display args and the prompt, with Approve and Deny buttons. A server action
  calls the agent host with the user's token. This needs a new agents client in `@paigasus/sdk`.
  SMA-799 (agents-console) may move the page later.
- **D4. Crash safety: AT MOST ONCE.** Before an approved call runs on resume, the host commits a
  marker in its own transaction (`pending_tool_call.state = executing`, with the run id). A later
  run that finds `executing` with no `ToolReturned` does not run the tool again. It gives the
  model the result "outcome unknown: the approved call may or may not have run".
- **D5. Resume rule.** As the ADR says: a thread resumes only when every open call of its
  deferred turn has a resolution. "Independent" means across threads.
- **D6. Approach A.** The reply endpoint checks the token and the approver, and records the
  decision on `pending_tool_call` with a conditional `UPDATE … WHERE state = 'open'`. The first
  decision wins, and a later reply is stale. In the SAME transaction it inserts an
  `agents.approval.decision` inbox event (host-written, with its own trusted `source`). The
  normal claim path takes it. Expiry timer events and superseding user messages go through the
  same claim path. Approaches B and C are rejected (§5).
- **D7. Delivery.** Two stacked PRs. PR 1 is Rust, contracts and the README. PR 2 is the
  gateway-console page and the SDK agents client. PR 1 must NOT contain the key SMA-795 in its
  title, body or commits.
- **D8. Service-account inboxes.** Service-account inboxes are expected. When the host is about
  to defer a call, it checks the inbox principal kind through IAM. For a non-user principal
  (service account, agent principal), it denies the call at once with a reason like "no approver
  available: the inbox principal cannot sign in". §6.3 gives the constant
  (`APPROVAL_NO_APPROVER`) and the IAM call.
- **D9. TTL.** The default TTL is 72 hours (C19 stays).

### 4.1 Corrections to the brief, measured in the code

- The Helikon error for a missing resolution is `InvalidResume::UnresolvedDeferrals { missing }`
  (`paigasus-helikon-core-0.9.0/src/deferral.rs:140`). No variant `MissingResolutions` exists.
  D5 holds as written.
- `Runner::resume` takes no input. On a session with open deferrals it returns
  `RunError::InvalidResume` (`runner.rs:162-164`). The host resumes with `Runner::run` and an
  `AgentInput` that carries one resolution per open call (`AgentInput::with_resolution`,
  `agent.rs:120-127`). `TokioRunner` then builds the `ResumePlan`
  (`paigasus-helikon-runtime-tokio-0.4.0/src/lib.rs:134`).
- The workspace uses `paigasus-helikon = "=0.12.0"` (`paigasus-agent-host/Cargo.toml:59`). It
  resolves to `paigasus-helikon-core` 0.9.0 (`rs/Cargo.lock:3760-3761`).

## 5. Approaches

| Approach | Trade-off | Decision |
|---|---|---|
| **A. Decision row plus inbox event.** The endpoint records the decision on the row and inserts an `agents.approval.decision` event in one transaction. The claim path resumes. | One resume path for replies, expiry and supersede. The lease, the retry rules and the dead-event rules of the inbox apply with no new code. Each resume is visible as an inbox event. One extra event row per decision. | **Chosen by Sven (D6).** |
| B. Row only, plus a sweeper loop that finds resolved turns and resumes them. | No event row. A second loop with its own lease logic. Resumes are not visible in the inbox, so the console and the metrics of the inbox miss them. | Rejected. |
| C. The endpoint resumes the session directly. | Fast feedback. It bypasses the inbox lease (A1), and it holds a model run inside an HTTP handler, which Helikon warns against (`runner.rs:77-83`). | Rejected. |

## 6. Design

### 6.1 The life of a deferred call

```
run R1 ── policy: Defer ──▶ Helikon ends the turn: StopReason::Deferred { calls }
   │
   └─ run commit (one txn): run.status = deferred, session (ToolDeferred, raw args),
        pending_tool_call rows (open), thread.open_deferral = true,
        expiry timers (system), outbox ApprovalRequest (exempt) per call
                         │
   outbox dispatcher ────┴──▶ webhook CloudEvent / email with the link
                                              │
   principal: /gateway/approvals/<token> ─▶ sign in ─▶ Approve
                                              │
   reply endpoint (one txn): row open → decided (decision approve), insert decision event
                                              │
   claim on any worker ─▶ resolution step (txn under the lease):
        still open?  → run.status = waiting, triggers done, others parked, no model run
        all decided? → approved rows → executing (D4 marker), commit_or_poison
                         │
        Runner::run with resolutions ─▶ the tool runs once ─▶ the model continues
                         │
   run commit (one txn): session (ToolReturned), rows → resolved, timers cancelled,
        thread.open_deferral = false (true again if the run deferred again)
```

### 6.2 The state machine

The ADR states are `open → approved | denied | expired | superseded → resolved`. Revision 3
keeps the decision of the person apart from the progress of the row (coordinator's call C36):

- `decision` is `approve` or `deny`. Only the reply endpoint writes it, and only once. It never
  changes after that. `decided_by` and `decided_at` go with it.
- `state` shows progress only: `open`, `decided`, `expired`, `superseded`, `executing`,
  `resolved`. The ADR state `approved` is `decided` with `decision = 'approve'`. The ADR state
  `denied` is `decided` with `decision = 'deny'`. D4 adds `executing` after an approval.

| From | To | Who | When |
|---|---|---|---|
| `open` | `decided` (with `decision`) | the reply endpoint | the inbox principal decides before `expires_at` |
| `open` | `expired` | the resolution step | an expiry event names the call, or `expires_at <= now()` |
| `open` | `superseded` | the resolution step | a superseding event is in the claimed batch (§6.11) |
| `decided` (`approve`) | `executing` | the resolution step | every call of the turn has a resolution (the D4 marker) |
| `executing`, `decided` (`deny`), `expired`, `superseded` | `resolved` | the run commit of the resuming run | Helikon recorded a `ToolReturned` for the call |
| any state but `resolved` | `resolved` (outcome `abandoned` or `refused`) | a commit that closes the thread (§6.12) | the session cannot resume, the thread closes, the events went `dead`, or the agent is archived |

No transition changes `decision`. A hash mismatch is not a transition of one row. It is a defect
of the thread (§6.12): the thread closes, the mismatching row gets the outcome `refused`, and the
other live rows get `abandoned` (C36).

Changes in `rs/crates/libs/paigasus-agent-host-core/src/deferral.rs`:

- `PendingToolCallState` (lines 14-21) changes to `Open`, `Decided`, `Expired`, `Superseded`,
  `Executing`, `Resolved`. Nothing outside tests uses the enum today. A new enum `Decision`
  holds `Approve` and `Deny`. A new method `decide(decision)` allows only `Open → Decided`, and
  it sets the decision once. A new method `start_executing` allows only `Decided` with
  `Approve`. `resolve` (lines 53-55) allows only `Executing`, `Decided` with `Deny`, `Expired`
  and `Superseded` (coordinator's call C36). A new method `abandon(outcome)` allows every state
  except `Resolved`, with the outcome `Abandoned` or `Refused`.
- A new enum `ResolutionOutcome`: `Executed`, `Denied`, `Expired`, `Superseded`, `OutcomeUnknown`,
  `Refused`, `Abandoned`. The `resolved` row stores it, so the history keeps what happened.
- `PendingToolCall` (lines 59-71) holds the raw args today. Nothing uses the struct outside
  tests. It changes to hold `display_args: String` (JSON text, maybe cut), `display_truncated: bool` and
  `args_hash: ArgsHash` in place of `args` (coordinator's call C1: the raw args stay only in the
  session, SMA-786 handoff (c)). It also gets `id: PendingCallId` (a UUID newtype in `ids.rs`)
  and `thread: ThreadId`.
- `value_object_tests.rs:191-197` covers the new transitions. Every transition that the table
  does not list returns `DomainError::InvalidTransition`.
- **A pure planner (coordinator's call C44).** A new pure function in core,
  `plan_resolution(rows, batch, now, run) -> ResolutionPlan` (the builder names it). `rows` are
  the live rows of the thread. `batch` is the class of each claimed event (§6.11). The function
  uses the state methods above and returns a list of row changes, each with its expected state,
  plus the run status (`waiting`, `skipped` or run), the events to mark `done` and the timers to
  cancel. It reads no clock and no database. The adapter applies each change with
  `WHERE id = $1 AND state = <expected>`. A row count other than 1 rolls the transaction back
  and drops the claim, because another writer changed the row under the lease (a defect). Timer
  cancels go through the timer store (`PgTimerStore`, `adapters/persistence/timer_store.rs:23`), not raw SQL in the
  claim. Property tests run the planner without Postgres (§11).

### 6.3 Turning deferral on

Today `run_context` sets `.with_deferred_tool_calls(false)`
(`adapters/helikon/permissions.rs:225-229`). The policy maps `FinalDecision::Defer` to a `Deny`
with `APPROVAL_NEEDED` (`permissions.rs:213-217`; `permission/reasons.rs:16`). The Defer row of
SMA-793 §5.7 is the only row that this issue changes (SMA-793 N1, spec line 355).

New behaviour:

- When `[approvals]` is configured (§6.14), `run_context` sets `.with_deferred_tool_calls(true)`.
  When it is not configured, a NEW Defer stays a Deny with `APPROVAL_NEEDED`. This is the
  rollout switch (coordinator's call C2: an operator turns deferral on by giving the token key).
- **The resume side runs everywhere (coordinator's call C39).** Only two things need
  `[approvals]`: the switch for new deferrals, and the reply routes. Every other part of this
  design runs in every PR-1 binary, with or without the section: the liveness rule, the parking
  of agent-timer events, the trigger filter, the resolution step, the C4 bypass, the resume
  input and every cleanup of §6.12. A resuming run also sets `.with_deferred_tool_calls(true)`,
  so Helikon accepts the resolutions. A new Defer in that run still meets the first precondition
  below, so it is a Deny with `APPROVAL_NEEDED` when `[approvals]` is absent. So a decision that
  arrives on a replica with no `[approvals]` still resumes the thread. When an operator removes
  `[approvals]`, the open rows still end: their expiry timers fire (on any replica with
  `timers.enabled`), and the thread resumes with "approval expired".
- The flush turn of compaction keeps deferral off. A flush turn has no approver.
- The two test contexts that set the flag (`classify.rs:774`, `refused_tool.rs:179`) keep `false`.
  They test the deny path.
- `FinalDecision::Defer` maps to `PermissionDecision::Defer { prompt }` when every precondition
  below holds. Otherwise it maps to a `Deny` with a fixed reason. Each new reason text is a
  constant in `permission/reasons.rs`, with a `code::` entry.
- **The preconditions run inside the decider (coordinator's call C41).** Today the policy adapter
  maps Defer to Deny after `Decider::commit` (`decider.rs:262`) records `defer`. In revision 3 the
  decider gets the precondition inputs through a small core port (the builder names it). It
  checks them after `evaluate` (`decider.rs:222`) and before `commit`. A failed precondition
  commits a `deny` record with the basis `POLICY` and the reason code of the failed row (for
  example `APPROVAL_NO_APPROVER`). So the decision log shows what the model saw. A Defer that
  passes still records `defer`.
- **The record of an approved call on re-check (C41).** When the policy reaches `Defer` for a call
  of the approved multiset (C4 below), the decider records `allow` with a new basis `APPROVAL`
  and the approver PRN. The contract change is additive: `AgentDecisionBasis` gets
  `AGENT_DECISION_BASIS_APPROVAL = 4;` and `AgentToolDecisionEvent` gets
  `string approver_prn = 22;` (`contracts/proto/paigasus/gateway/v1/agent_tool_decision.proto:27-32`,
  `:61-83`). `Basis` (`decider.rs:34-41`) and `AgentRecordBasis`
  (`paigasus-gateway-core/src/decision_log/agent.rs:46`) get `Approval`, and both mappings
  (`agent.rs:256-258`, `:332-337`) get the new arm. `from_agent_event` refuses an unknown basis
  with `BadEnum`, and the gateway export skips such a record (`agent_decision_export.rs:288`). So
  the gateway with the new mapping deploys before the agent host that writes `APPROVAL` (§6.18).
  The recorder of the agent host calls `from_agent_event` too (`recorder.rs:175`), so both sides
  change in one PR through the shared crate.

| Precondition, checked in this order | Deny reason when it fails (fixed text) |
|---|---|
| `[approvals]` is configured | `APPROVAL_NEEDED` (unchanged) |
| The inbox principal is a user (D8, below) | `APPROVAL_NO_APPROVER`: "no approver available: the inbox principal cannot sign in" |
| Every number in the args survives an `f64` round trip (§6.5) | `APPROVAL_UNHASHABLE`: "this call cannot wait for an approval: an argument holds a number that the host cannot check" |
| The principal has at least one enabled delivery channel at run start | `APPROVAL_NO_CHANNEL`: "this call needs a human approval, and the principal has no delivery channel" |
| The inbox has fewer than `approvals.max_open_per_inbox` open calls, counted at run start plus the calls that this run deferred | `APPROVAL_LIMIT`: "this call needs a human approval, and the inbox has too many open approval requests" |

- **The principal kind (D8).** No IAM RPC that the agent host may call returns the kind of an
  arbitrary principal. The kind is not in the PRN (`paigasus-iam-core/src/value.rs:115-133`).
  `CheckAgentPrincipal` (`contracts/proto/paigasus/iam/v1/iam.proto:457`, response at lines
  468-471) already runs at the start of every run, for the inbox principal (SMA-793 §5.10;
  `adapters/permissions/principal_check.rs:34-40`). IAM reads the stored principal kind in that
  check already (`paigasus-iam/src/application/agent_principals.rs:165`). So PR 1 adds one field,
  `PrincipalKind principal_kind = 3;`, to `CheckAgentPrincipalResponse` (the enum is at
  `iam.proto:44-48`). `PrincipalStanding` (`permission/ports.rs:109-114`) gets `kind`, and
  `IamClient::check_agent_principal` (`adapters/iam/client.rs:172-185`) copies it. The worker puts
  the kind into `RunCtx`. The policy reads it from there (coordinator's call C23: no new IAM call
  and no cache, because the run-start answer is valid for one run).
- **A principal outside the org.** IAM answers a principal that is not in the org like a missing
  one (`agent_principals.rs:169-173`). So IAM sets `principal_kind` to
  `PRINCIPAL_KIND_UNSPECIFIED` whenever `in_org` is false, and the kind tells the caller nothing
  about principals of other orgs (coordinator's call C47). An IAM test covers it.
- **Fail closed (coordinator's call C24).** Only `PRINCIPAL_KIND_USER` passes. `SERVICE_ACCOUNT`,
  `UNSPECIFIED` and any unknown value give `APPROVAL_NO_APPROVER`. An older IAM does not send the
  field, so it reads as `UNSPECIFIED`, and every Defer is a Deny until IAM is deployed. IAM has
  no "agent principal" kind today. Such a kind would also deny. An IAM error at run start is
  already a transient run failure (SMA-793 §5.10), so the policy never runs with an unknown
  answer, and a deferral never happens without the check. Deploy order: IAM first (§6.18).
- **The prompt** is a fixed host text: "The agent wants to run the tool `<tool>`. A policy needs
  your approval for this call." (coordinator's call C3: no model text in the prompt, so the
  approval surface shows no text that the model chose, except the args.) Helikon redacts it as
  well. When the thread has a resolved row with the outcome `outcome_unknown` and the same
  `(tool, args_hash)`, the prompt gets a second fixed line: "Warning: an earlier approved call
  with the same tool and arguments may have run already. Its outcome is unknown." (coordinator's
  call C53: the approver must know that an approval can make the call run a second time.)
- **The re-check on resume.** On `Approved`, Helikon runs the deny rules, the mode and the policy
  again (ADR (g)). A `Defer` then counts as answered. But a precondition Deny would deny an
  approved call, for example when the principal removed a channel after the approval. So the
  `RunCtx` of a resuming run holds the approved `(tool, args_hash)` pairs as a one-shot
  multiset: one entry per `executing` row of this run. When the policy reaches `Defer` for a call
  whose pair is in the multiset, it removes one entry and returns `Defer` with no precondition
  check (coordinator's call C4). A second call with the same pair in the same run does not find
  an entry, so it meets the preconditions like any new call. The bypass runs before the
  `[approvals]` row of the table, so it works on a replica with no `[approvals]` (C39). A Deny
  from Cedar, a guard or the screen still wins, as Helikon requires. The policy computes the
  hash of the args that it receives. On resume Helikon takes them from the `ToolDeferred` event
  that the session reader loaded from Postgres, so they are in the stored form of §6.5 (C46).
- An `AgentAsTool` sub-run (depth > 0) cannot defer. Helikon turns its `Defer` into a `Deny`
  (ADR (g)). Nothing changes here.

### 6.4 The defer commit

`classify.rs:150` maps `StopReason::Deferred` to a deterministic failure today. It changes:

- `RunEnd` (`application/worker/ports.rs:88-113`) gets `Deferred { output, calls, usage }`.
  `calls` are the Helikon `PendingToolCall`s of the `RunResult`. They are the redacted copies.
- `RunClass` (`paigasus-agent-host-core/src/run.rs:102-118`) gets
  `Deferred { output, usage, calls: Vec<DeferredCall> }`. `RunStatus` (lines 18-25) has `Deferred`
  already. It gets `Waiting` and `Skipped` (§6.11).
- `StopReason::Deferred` with an empty `calls` list is a host defect. It stays a deterministic
  failure.

The worker builds one `DeferredCall` per call before the commit. It finds the
`SessionEvent::ToolDeferred` row with the same `deferral_id` in `RunOutput.session`, and it
computes `args_hash` from the raw args of that row (§6.5). A call with no matching row is a
defect: the run fails as deterministic, and nothing defers. The display copy comes from the
redacted Helikon call (§6.5).

The commit is the full commit of SMA-790, with `status = 'deferred'`. After the session write
(step 3) and the outbox step (5a), a new step 5b runs in the same transaction.

**One clock read and an injected port (coordinator's call C37).** The row, the token MAC, the
timer, the email body and the webhook data all hold `expires_at`. They must agree to the second.
So step 5b reads `SELECT now()` once, after the lease lock, as the scheduler does
(`scheduler.rs:266`, `db_now_in`). A domain port in core (the builder names it, for example
`ApprovalIssuer`) takes that instant, the calls, the agent name, the inbox and the config. It
returns the rows, the timers, the tokens and the rendered outbox messages. The port is injected
into the committer, so a test can give a fixed clock and a fixed nonce source. The SQL then
binds the values that the port returned. No statement of step 5b calls `now()` for these
columns.

1. Insert one `pending_tool_call` row per call, state `open`, with
   `expires_at = now + approvals.ttl_secs`, rounded up to the next whole second
   (`round_up_to_second`, `timer/mod.rs:224`; the rule of SMA-788 §6.1). A CHECK in m0013 holds
   `expires_at` to a whole second (§6.6), so the Unix seconds in the MAC are exact. A unique
   violation on `(inbox_id, deferral_id)` is a defect and rolls back the commit.
2. `UPDATE thread SET open_deferral = true` for the run's thread.
3. Insert one system timer per call (§6.13), with `next_fire_at = scheduled_at = expires_at`.
4. Queue one `ApprovalRequest` outbox message per call through `write_outbox`
   (`run_commit/outbox.rs:42`), with `kind = 'approval_request'` and `pacing_exempt = true`
   (§6.8). Today `write_outbox` writes only the kind `Message` (`outbox.rs:54`). It changes to
   take the kind and the payload per message, so one function writes both kinds.

**The message limit (coordinator's call C48).** Approval requests do not count against
`outbox.max_messages_per_run` (`config.rs:208`). That limit bounds what the model sends, and the
number of approval requests is bounded by `approvals.max_open_per_inbox`. They do count in
`agent_host_outbox_messages_total`. That counter has no label today (`run_commit/commit.rs:140`;
`docs/ops/RUNBOOK-agent-host.md:172`). It gets a `kind` label, `message` or
`approval_request`. The runbook row, the README (line 1426) and `main.rs:978` change with it.

`run.report` is `message` when the run also queued a `send_message` message, otherwise
`silent`. An approval request does not count (coordinator's call C5: the report says what the
agent sent). `/messages/recent.md` gets no line for an approval request.

A commit that fails with `LeaseLost` or `OutcomeUnknown` writes nothing that matters here. The
deferred call did not run, so a repeat of the run is safe.

### 6.5 The args hash and the display copy

- **The hash.** `args_hash` is SHA-256 over the RFC 8785 (JCS) form of the raw args. It is 32
  bytes in the database and 64 lowercase hex characters on the wire. The existing
  `canonical_json` (`paigasus-agent-host-core/src/json.rs:15`) is not RFC 8785: it sorts keys by
  UTF-8 bytes, not by UTF-16 code units, and it does not use the ECMAScript number form. So a new
  module `paigasus-agent-host-core/src/jcs.rs` does it (coordinator's call C6: a small local
  module with the `ryu-js` crate for the number text, or `serde_jcs` if `cargo deny` and `osv`
  accept it; the builder chooses and tests against the RFC 8785 Appendix B vectors).
- **The number rule.** A JSON number passes when its value as `f64` gives the same number back:
  an integer `n` passes when `|n| <= 2^53`, and a float always passes. The check runs only in the
  policy, before `Defer` (§6.3). JCS writes every number as an `f64` (RFC 8785 §3.2.2.3). So
  after the rule, the hash does not depend on the form of a number.
- **Both sides hash the stored form (coordinator's call C46).** The worker does not hash the
  in-memory args. It hashes the args of the `ToolDeferred` row in the form that Postgres stores
  and gives back from `jsonb`. At the defer commit, the worker computes the hash from the
  session rows as `prepare_rows` writes them (`session_store.rs:44`; it changes U+0000 to
  U+FFFD). At the resolution step (§6.11), the worker reads the same row back from
  `session_event` and hashes it again. So a change that `jsonb` makes (key order, number text,
  duplicate keys) cannot make the two hashes differ. A Postgres round-trip test proves it (§11).
  The defer commit hashes an in-memory `f64`, and the resolution step parses the `jsonb` text
  again. The default serde_json parser can change the low bit of a float (`1.5777777777770001`),
  so the agent host turns on the serde_json feature `float_roundtrip`.
- **The display copy.** The `args` of the redacted Helikon call, as canonical JSON text. It is cut
  to `approvals.display_args_max_bytes` at a character boundary. `display_truncated` is then
  `true`. Cut text is not valid JSON. Each reader shows it as plain text.
- **Who sees what.** The row, the outbox payload, the email, the webhook and the API hold
  `args_hash` and the display copy. The raw args exist only in the `session_event` row of
  `ToolDeferred`, as today. A log line never holds the display copy or the prompt.

### 6.6 Data model: migration m0013

One migration, `m0013_create_pending_tool_call`, after `m0012_create_credential`
(`adapters/persistence/migration/mod.rs`).

```sql
CREATE TABLE pending_tool_call (
  id uuid PRIMARY KEY,                       -- the host id; the token carries it
  inbox_id uuid NOT NULL REFERENCES inbox (id),
  thread_id uuid NOT NULL,
  run_id uuid NOT NULL,                      -- the run that deferred the call
  deferral_id text NOT NULL CHECK (char_length(deferral_id) BETWEEN 1 AND 64),
  call_id text NOT NULL CHECK (char_length(call_id) BETWEEN 1 AND 256),
  tool text NOT NULL,
  handoff_path text[] NOT NULL,
  prompt text NOT NULL,                      -- redacted
  display_args text NOT NULL,                -- redacted, maybe cut
  display_truncated boolean NOT NULL,
  args_hash bytea NOT NULL CHECK (octet_length(args_hash) = 32),
  token_nonce bytea NOT NULL CHECK (octet_length(token_nonce) = 16),
  state text NOT NULL CHECK (state IN ('open','decided','expired','superseded','executing','resolved')),
  decision text CHECK (decision IN ('approve','deny')),  -- written once, by the reply endpoint
  outcome text CHECK (outcome IN ('executed','denied','expired','superseded','outcome_unknown','refused','abandoned')),
  expires_at timestamptz NOT NULL
    CHECK (isfinite(expires_at) AND expires_at = date_trunc('second', expires_at)),
  decided_at timestamptz,
  decided_by text,                           -- the approver principal PRN
  executing_run_id uuid,
  executing_at timestamptz,
  resolved_run_id uuid,
  resolved_at timestamptz,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE (inbox_id, deferral_id),
  FOREIGN KEY (thread_id, inbox_id) REFERENCES thread (id, inbox_id),
  FOREIGN KEY (run_id, inbox_id) REFERENCES run (id, inbox_id),
  CHECK ((state = 'resolved') = (outcome IS NOT NULL)),
  CHECK ((decision IS NULL) = (decided_by IS NULL)),
  CHECK ((decision IS NOT NULL) <= (decided_at IS NOT NULL)),
  CHECK ((state = 'decided') <= (decision IS NOT NULL)),
  CHECK (state <> 'executing' OR (coalesce(decision = 'approve', false) AND executing_run_id IS NOT NULL))
);
CREATE INDEX pending_tool_call_live ON pending_tool_call (thread_id) WHERE state <> 'resolved';
CREATE INDEX pending_tool_call_open_inbox ON pending_tool_call (inbox_id) WHERE state = 'open';
CREATE INDEX pending_tool_call_open_age ON pending_tool_call (created_at) WHERE state = 'open';
CREATE INDEX pending_tool_call_outcome_unknown ON pending_tool_call (thread_id)
  WHERE state = 'resolved' AND outcome = 'outcome_unknown';
```

The builder can reshape the CHECKs, within these rules: `resolved` has an outcome; `decision`
and `decided_by` are both set or both empty; `decided` has a decision; `executing` has an
approval and its run; `expires_at` is a whole second. The expiry and the supersede set
`decided_at` with no decision, so `decided_at` alone does not imply a decision.

**Retention (coordinator's call C51).** The rows are kept as audit data. v1 has no retention job
for them. A row holds no raw args and no token (the token is not stored, only its nonce).

Other statements of m0013:

- `ALTER TABLE timer ADD COLUMN deferral_id text`, with
  `CHECK (deferral_id IS NULL OR (origin = 'system' AND kind = 'follow_up'))`, and a partial
  index on `(inbox_id, deferral_id) WHERE deferral_id IS NOT NULL AND status = 'active'`.
- `ALTER TABLE inbox_event ADD COLUMN parked_on uuid` (nullable, the deferred thread that a
  parked event waits for, §6.11 and C33), with a partial index on `(inbox_id, parked_on) WHERE
  parked_on IS NOT NULL AND status = 'pending'` for the unpark `UPDATE`.
- `run.report`: drop `run_report_check` (m0009, `m0009_create_outbox.rs:99-100`) and add it again
  with `status IN ('completed', 'stopped', 'deferred')`.
- `run.status` has no CHECK (m0005 says so), so `deferred`, `waiting` and `skipped` need no
  statement.

**Single use.** One token exists per row. The conditional `UPDATE … WHERE state = 'open'` makes
it single use: the first decision moves the row out of `open`, and every later decision with the
same token is stale. No separate nonce table is needed (coordinator's call C7). The 16-byte
`token_nonce` is random per row. It goes into the MAC, so a row id alone cannot make a token,
even with the database rows in hand.

**`thread.open_deferral`** (m0003, line 26). The defer commit sets it. The run commit of the
resuming run clears it, unless that run deferred again. Every commit that closes a thread clears
it (§6.12, C35). Compaction already refuses a thread with an open deferral
(`run_commit/compaction.rs:36`, `:147-149`; `session_reader.rs:16`).

**The manual rollback of m0013 (coordinator's call C40).** The agent-host README gets a block
`#### m0013: pending tool calls` next to `#### m0012: the credential vault` (line 740). A schema
test runs its SQL, as `the_manual_rollback_of_m0012_in_the_readme_works` does
(`tests/schema_pg.rs:796`). The block says, in this order:

1. Do not start the old pods again until the block has run. An old host does not know the rows,
   and it would run a deferred thread without resolutions.
2. `UPDATE run SET report = NULL WHERE status = 'deferred'`, because the old `run_report_check`
   does not allow `deferred`.
3. `UPDATE thread SET closed = true, open_deferral = false WHERE open_deferral`. A session with an
   open deferral cannot run again without resolutions. Then unpark every parked event:
   `UPDATE inbox_event SET not_before = now() WHERE parked_on IS NOT NULL AND status =
   'pending'`.
4. Set each delivery of an `approval_request` message that is still `pending` or `sending` to
   `dead`, with the error `rolled back`: `UPDATE outbox_delivery SET state = 'dead', last_error =
   'rolled back', claim_expires_at = NULL WHERE state IN ('pending', 'sending') AND message_id IN
   (SELECT id FROM outbox_message WHERE kind = 'approval_request')`. The old dispatcher accepts
   this kind, and it would send an approval link for a call that no longer exists.
5. Set each inbox event of the approval feature that is still `pending` to `dead`, with the error
   `rolled back`: `UPDATE inbox_event SET status = 'dead', last_error = 'rolled back' WHERE status
   = 'pending' AND (source = 'urn:paigasus:agents:approval' OR (source =
   'urn:paigasus:agents:timer:system' AND envelope -> 'data' ->> 'deferralId' IS NOT NULL))`. The
   old binary would claim these decision and expiry events. It would start an agent run on a new
   thread and show them to the model as ordinary events. Agent timers stay unchanged.
6. Cancel the active system timers that carry a deferral id first (`UPDATE timer SET status =
   'cancelled' WHERE deferral_id IS NOT NULL AND status = 'active'`). Then `DROP TABLE
   pending_tool_call`, drop the `timer.deferral_id` index and column, drop the
   `inbox_event.parked_on` index and column, and restore `run_report_check` of m0009.
7. `DELETE FROM agent_host_migrations WHERE version = 'm0013_create_pending_tool_call'`.

The test checks that `up` applies m0013 again after the block. It also checks that a pending
`approval_request` delivery is `dead` and that a pending `message` delivery stays `pending`. It also
checks that a pending decision event and a pending expiry event are `dead`, and that an ordinary
event and an agent timer event stay `pending`. The egress sidecar of the old release waits for
m0012, so it starts after step 7.

**The egress sidecar.** `the_sidecar_waits_for_the_last_migration`
(`migration/mod.rs:59-65`) requires that the last migration is
`paigasus_egress_core::control::REQUIRED_MIGRATION`. So PR 1 changes that constant to
`m0013_create_pending_tool_call` (`rs/crates/libs/paigasus-egress-core/src/control.rs:25`, and
its test at line 357).

### 6.7 Proto messages and the JSON strategy

All additions go into `contracts/proto/paigasus/agents/v1/agents.proto`. They are additive.

```proto
// Direction: out. CloudEvents `type`: `agents.outbox.approval_request`. The envelope `source` is
// `urn:paigasus:agents:outbox`, and `threadid` is the thread of the call.
message ApprovalRequest {
  string deferral_id = 1;
  string call_id = 2;
  string tool = 3;
  // A fixed host text, redacted.
  string prompt = 4;
  // The redacted args as JSON text. It is cut, and not valid JSON, when display_args_truncated.
  string display_args = 5;
  bool display_args_truncated = 6;
  // SHA-256 of the RFC 8785 form of the raw args, 64 lowercase hex characters.
  string args_hash = 7;
  google.protobuf.Timestamp expires_at = 8;
  // The confirmation page, with the token.
  string approval_url = 9;
  // The approval token. It decides nothing without a signed-in inbox principal.
  string token = 10;
  string inbox_prn = 11;
  string agent_id = 12;
  string agent_name = 13;
}

enum ApprovalDecisionKind {
  APPROVAL_DECISION_KIND_UNSPECIFIED = 0;
  APPROVAL_DECISION_KIND_APPROVE = 1;
  APPROVAL_DECISION_KIND_DENY = 2;
}

// Direction: host to agent (inbox). CloudEvents `type`: `agents.approval.decision`. The envelope
// `source` is `urn:paigasus:agents:approval`, `actorprn` is the approver, `time` is the decision
// time and `threadid` is the thread of the call.
message ApprovalDecision {
  string deferral_id = 1;
  ApprovalDecisionKind kind = 2;
}
```

- `TimerFired` gets `optional string deferral_id = 8;`. Only an approval expiry timer sets it.
  The worker trusts it only when the `source` is `urn:paigasus:agents:timer:system`
  (`adapters/timer_event.rs:20`). This is the structured expiry field; the free-text `note` does
  not name the call (coordinator's call C8).
- An `ApprovalService` for the reply endpoint (§6.10), with `Approval`, `ApprovalState`
  (`UNSPECIFIED`, `OPEN`, `DECIDED`, `EXPIRED`, `SUPERSEDED`, `EXECUTING`, `RESOLVED`; the
  decision is the separate field `decision`, C36),
  `GetApprovalRequest { token }`, `GetApprovalResponse { approval }`,
  `DecideApprovalRequest { token, decision }` and `DecideApprovalResponse { approval }`. `Approval`
  holds `deferral_id`, `tool`, `prompt`, `display_args`, `display_args_truncated`, `args_hash`,
  `expires_at`, `state`, `agent_name`, `inbox_prn`, and, when decided, `decision` and
  `decided_at`. It never holds the token or the raw args. The builder fixes the field numbers.
- `contracts/proto/paigasus/common/v1/error.proto` gets four reasons after
  `ERROR_REASON_VAULT_UNAVAILABLE = 925` (line 499): `approval-not-found`, `approval-forbidden`,
  `approval-expired` and `approval-closed`. Each needs its row in `ci/error-registry/check.py`
  (`repo:error-code-single-site`).
- The envelope rule of `agents.proto` (lines 14-16) holds: no message repeats `id`, `source`,
  `type`, `time`, `subject`, `threadid`, `actorprn`, `correlationid` or `schemaversion`.

**The InboxEvent proto and the Rust proto3 JSON strategy (the SMA-787 handoff).** SMA-787 handed
this decision to the first issue that puts an `agents/v1` message into an inbox event
(`2026-11-20-sma-787-event-inbox-design.md:71-75`). The decision (coordinator's call C9):

- No `InboxEvent` proto message. The CloudEvent envelope is the event, and `data` is the proto3
  JSON of one `agents/v1` message, as ADR (e) says.
- The Rust side writes proto3 JSON by hand with `serde_json`, as `timer_fired_data` does
  (`adapters/timer_event.rs:34-56`). A unit test checks every key against the
  `FILE_DESCRIPTOR_SET` descriptor and every enum value against the enum, as
  `the_data_matches_the_timer_fired_descriptor` does (line 200). No `pbjson` dependency.
- The worker reads `ApprovalDecision` and `TimerFired.deferralId` with `serde_json`. It reads
  only these fields, and it ignores unknown fields.

### 6.8 The outbox payload, the email and the webhook

`OutboxPayload::ApprovalRequest {}` (`paigasus-agent-host-core/src/outbox/mod.rs:36`) gets the
fields of the proto message: `pending_call`, `deferral_id`, `call_id`, `tool`, `prompt`,
`display_args`, `display_truncated`, `args_hash`, `expires_at`, `approval_url` and `token`. The
dispatcher needs the payload for the webhook data, so `ClaimedItem` (`outbox/mod.rs:199-212`) gets
`payload` (coordinator's call C10).

The defer commit also writes the `subject` and the `body` columns of `outbox_message`, so the
email adapter sends them as it sends a message (C10):

- Subject: `Approval needed: <agent name> wants to run <tool>`. Control characters become
  spaces. The line is at most 200 characters.
- Body (text/plain):

```
The agent "<agent name>" wants to run the tool "<tool>".

<prompt>

To approve or deny, open this link and sign in:
<approval_url>

Argument hash: <args hash>
This request expires at <expires_at, UTC, RFC 3339>.
The link alone does not approve. Only you can decide. If you do nothing, the
request expires and the agent does not run the tool.

Arguments (secrets removed; the agent wrote them, so check them):
> <display args, pretty JSON or the cut text, one line each>
> ...
[The arguments are cut. The full arguments are on the confirmation page only as the hash.]
```

- The real link and the hash come before the args (coordinator's call C49). Each line of the
  display args starts with `> `. So text in the args that looks like a link or an instruction is
  always below the real link, and it is always marked as quoted agent text.

- `approval_url` is `approvals.link_base_url` + `/` + the token. The token is base64url, so the
  URL needs no escape.
- The webhook sends one CloudEvent: `type` `agents.outbox.approval_request`, `source`
  `urn:paigasus:agents:outbox`, `id` the outbox message id, `threadid`, `correlationid` the run
  id, and `data` the proto3 JSON of `ApprovalRequest`. The signature headers are those of
  SMA-792 §5.7.
- The exempt lane skips quiet hours and the digest. It has its own rate limit,
  `outbox.exempt_rate_limit_per_hour` (SMA-792 §5.6). A request held by that limit waits. Its
  expiry still runs, so a slow channel can make a call expire (risk R3).
- The token is stored in `outbox_message.payload` and `body` until retention deletes the row
  (`outbox.retention_days`). This is accepted, because the token alone decides nothing (A2).

### 6.9 The approval token

Format: `v1.<b64url(id ‖ nonce)>.<b64url(mac)>`, with no padding.

- `id` is `pending_tool_call.id` (16 bytes). `nonce` is `token_nonce` (16 bytes).
- `mac` is HMAC-SHA256 through `aws_lc_rs::hmac` (`hmac::sign` and `hmac::verify`), and the
  args hash is `aws_lc_rs::digest::SHA256` (coordinator's call C38). `aws-lc-rs` is the one
  crypto provider of the workspace (`rs/Cargo.toml:167-170`), and the agent host has it already
  (`paigasus-agent-host/Cargo.toml:53`). The `hmac = "0.13"` and `sha2 = "0.11"` crates are
  dev-dependencies only (`Cargo.toml:133-137`). They stay the independent test oracle, as for
  the webhook signature. Revision 2 named them as runtime crates, which was wrong. The MAC is
  under the key of `approvals.token_key_file`, over the
  length-prefixed fields: the text `paigasus-approval-v1`, `inbox_id`, `thread_id`, `id`,
  `deferral_id`, `call_id`, `args_hash`, `expires_at` as Unix seconds, and `nonce`. This is the
  ADR set (inbox, thread, call, args hash, expiry), plus the deferral id, the row id and the
  nonce (coordinator's call C11).
- Verification: parse the format, load the row by `id`, and call `hmac::verify` over the fields
  of the stored row. `hmac::verify` compares in constant time, so no `subtle` dependency is
  needed. A key in `approvals.previous_token_key_file` is tried second, so an operator can rotate
  the key without breaking open links (two phases, §6.18).
- Every failure (bad format, unknown id, wrong MAC) gives the same answer, `approval-not-found`.
  So the endpoint is no oracle for row ids.
- The token is unguessable: 128 random bits in the nonce and a 256-bit MAC under a secret key.
- No log line, metric label, span attribute or error text holds a token (coordinator's call
  C50). Measured: the agent-host HTTP router has no request trace layer today
  (`adapters/http/mod.rs`, `adapters/boot.rs`). If the builder adds one, it records the route
  template (`MatchedPath`), never `url.path` or the URI, for the approval routes. The gRPC
  transport carries the token in the request body, not in the path. The gateway-console side is
  in §6.16.

### 6.10 The reply endpoint

One application service, `ApprovalDesk` (the builder names it), with two transports, as
`DeliveryAdmin` has (`adapters/http/mod.rs:47`, `adapters/grpc/delivery_service.rs`):

- HTTP: `GET /v1/approvals/{token}` and `POST /v1/approvals/{token}` with the body
  `{"decision": "approve" | "deny"}`. The routes are mounted when `[iam]` and `[approvals]` are
  set.
- gRPC: `ApprovalService.GetApproval` and `ApprovalService.DecideApproval`. The SDK of PR 2 uses
  this transport (§3, coordinator's call C12).

**Order of checks** (POST; GET runs steps 1 to 5 and returns the `Approval`):

| Step | Check | HTTP | gRPC |
|---|---|---|---|
| 1 | `Authorization: Bearer` present and active in IAM (`adapters/http/auth.rs:85`) | 401 `invalid-token` | `UNAUTHENTICATED` |
| 1a | IAM cannot be reached | 503 `iam-unavailable` | `UNAVAILABLE` |
| 2 | The caller is an OIDC user (`CallerKind::Oidc`, `application/auth.rs:49-54`). An API key is refused. | 403 `approval-forbidden` | `PERMISSION_DENIED` |
| 3 | The token parses, the row exists, and the MAC verifies | 404 `approval-not-found` | `NOT_FOUND` |
| 4 | `caller.principal` equals the `principal_id` of the row's inbox (D1), AND the org of the inbox is in the caller's `member_orgs` (`CallerKind::Oidc`) | 403 `approval-forbidden` | `PERMISSION_DENIED` |
| 4a | The agent of the inbox is archived (`agent.archived_at IS NOT NULL`) | 409 `approval-closed` | `FAILED_PRECONDITION` |
| 5 | The body parses to approve or deny (POST only) | 400 `invalid-request-body` | `INVALID_ARGUMENT` |
| 6 | The conditional update (below) | see below | see below |
| — | A database error | 503 `store-unavailable` | `UNAVAILABLE` |

Step 2 is coordinator's call C13. An API key can sit in an automation, or in the credential
store that the agent itself uses through the egress proxy (SMA-794). A decision with such a key
is not a human decision, and it could let an agent approve its own call (A4). The ADR says "the
approver signs in there", which an OIDC token matches. The authentication runs before the token
check, so an anonymous caller learns nothing about a token.

Step 4 also checks the org (coordinator's call C47). A principal PRN alone does not name an org,
and a user can leave an org. The check applies to GET and to POST. Step 4a follows from C43:
an archived agent never resumes, so its calls are closed.

**Step 6, one transaction:**

```sql
UPDATE pending_tool_call
   SET state = 'decided', decision = $decision, decided_at = now(), decided_by = $approver_prn
 WHERE id = $id AND state = 'open' AND decision IS NULL AND expires_at > now()
RETURNING inbox_id, thread_id, deferral_id;
-- one row: insert the event in the same transaction, through insert_event_in
COMMIT;
```

The event insert uses `insert_event_in` (`adapters/persistence/inbox_repository.rs:115`). It takes
the open transaction as its connection, so the endpoint does not write its own `INSERT` and the
dedup rule of the inbox applies (coordinator's call C45). The event has `source`
`urn:paigasus:agents:approval`, `ce_id` `approval:<row id>`, `type` `agents.approval.decision`
and the row's thread. `insert_event_in` returns no row when the agent of the inbox is archived
(line 114). The endpoint then rolls back and answers `approval-closed`.

| Result | HTTP | gRPC | Body |
|---|---|---|---|
| One row updated | 200 | `OK` | the `Approval` with the new state and decision |
| No row; the stored `decision` equals the request and `decided_by` is the caller | 200 | `OK` | the `Approval` (an idempotent retry, coordinator's call C14) |
| No row; the row has no `decision`, and `expires_at <= now()` or state `expired` | 410 `approval-expired` | `FAILED_PRECONDITION` | none |
| No row; any other case (another decision, superseded, archived) | 409 `approval-closed` | `FAILED_PRECONDITION` | none |

C14 and the "closed" answer read `decision`, never `state`. So a row that went on to `executing`
or `resolved` still answers a retry of the same decision with 200. A row with a decision answers
by that decision also after `expires_at` (the ledger ruling of the final review): the same
decision gives 200, and another decision gives 409. Only a row with no decision gives 410.

- The `ce_id` is fixed per row, so a retry can never insert a second event.
- The envelope is built with `paigasus-cloudevents`: `actorprn` the approver, `time` the
  transaction `now()`, `threadid` the thread, `schemaversion` 1, `data` the `ApprovalDecision`.
- The trust rule. Only this endpoint writes `urn:paigasus:agents:approval`. HTTP ingress sets
  `urn:paigasus:agents:http:<prn>` (`adapters/http/ingress.rs:37`, `:104`) and refuses a `type`
  that starts with `agents.` (line 98). NATS sources must start with `urn:paigasus:agents:nats:`
  (`config.rs:740`). So the worker trusts the decision event on `source` alone.
- The endpoint does not take the inbox lease. It writes only the row and the event. The resolving
  step reads the row under the lease (§6.11).

### 6.11 The claim and the resume

**Event classes.** The claim and the worker put each event of a deferred inbox into one class
(coordinator's call C34):

- **Trigger.** An event that exists only to wake a deferred thread: a decision event
  (`source = 'urn:paigasus:agents:approval'`), or an expiry event
  (`source = 'urn:paigasus:agents:timer:system'` with `data.deferralId` set).
- **Superseding.** An event that is not a trigger and not a timer event, and whose own
  `threadid` is the deferred thread itself (the end of the chain). This covers HTTP ingress and
  NATS events (coordinator's call C15: the host cannot tell a person from a system, and Helikon
  forbids new input before the results anyway, `deferral.rs:415-424`).
- **Parked.** Every other event whose resolved thread has `open_deferral = true`: an agent timer
  event, and an event whose `threadid` names a PREDECESSOR of the deferred thread. ADR (f)
  (`2026-11-18-sma-785-agent-host-adr-design.md:268-276`) says: "A stale event of an older
  thread in the chain does not resolve a call of its successor." So such an event does not
  supersede. Revision 2 said the opposite, which was wrong.
- **Normal.** Every event whose resolved thread has no open deferral, and every event with no
  `threadid`.

An event with no `threadid` never supersedes. The claim groups it with the other events that have
no thread, and it starts a new thread (SMA-787 §8.3 step 6). The deferred thread then waits for a
decision or for the expiry. The same holds for an event whose `threadid` the ingress dropped
because it does not belong to the inbox.

**Parking (coordinator's call C33).** ADR (f) uses one predicate both to select an inbox and to
claim events, "so an inbox whose only pending events wait on an approval is idle and is not
selected again". Today the claim takes `claimable.first()` (`claim.rs:190`) BEFORE it resolves
the threads (`claim.rs:195`) and groups them (`claim.rs:199-201`). `CANDIDATES_SQL`
(`lease_store/mod.rs:83-94`) selects an inbox for any pending event with `not_before <= now()`.
So a parked event at the head of the inbox blocks every later event, and the inbox is selected
again and again. Revision 3 fixes both:

1. m0013 adds `inbox_event.parked_on uuid` (nullable): the deferred thread that a parked event
   waits for.
2. In the claim, after `resolve()` and before the choice of the oldest event, the claim removes
   every parked event from `claimable`. In the same transaction it sets, for each of them,
   `parked_on` to the deferred thread and `not_before` to the earliest `expires_at` of the open
   rows of that thread. When no row is open, it uses the latest `expires_at` of the live rows.
   The claim then picks the oldest event of what is left. If nothing is left, the claim commits
   the parking and returns no claim.
3. `CANDIDATES_SQL` needs no new term: a parked event has `not_before` in the future, so it does
   not make the inbox a candidate.
4. Unparking. The resolving commit of §6.11, every commit that closes a thread (§6.12, C35) and
   the dead-event step (C28) run
   `UPDATE inbox_event SET not_before = now(), parked_on = NULL WHERE inbox_id = $1 AND
   parked_on = $thread AND status = 'pending'` in the same transaction. A parked event keeps its
   `attempts`, because no run claimed it.
5. A lost timer. A parked event that comes due again while its thread still has an open row with
   `expires_at <= now()` is claimed when it comes due. It stays Parked: it is not a trigger. The
   resolution step then expires the overdue rows (C16). A parked event waits at least 60 seconds
   before it is tried again, also when the computed time is in the past. So a lost expiry timer
   delays the end of a call. It does not stop it.

**Classification on every claim (coordinator's call C34).** The worker classifies the `passed`
events (the events that the screen passed, `application/worker/run.rs:225-229`), not
`claim.events`. It does this on every claim, also on a thread with no open deferral, and before
it renders anything. It removes each trigger from `passed`, so no trigger is ever rendered to the
model (A8). The triggers go `done` with the run. A batch that held only triggers, and finds no
live row to resolve, becomes a run with the status `skipped` and no model call. A decision or
expiry event that arrives after its call is resolved is therefore always harmless.

**Claim changes** (`adapters/persistence/lease_store/claim.rs`):

- The parking step above, between step 5 (`resolve`) and step 6 (the group). `CLAIMABLE_SQL`
  (`claim.rs:55-60`) also returns `source`, the deferral id of `data` (when the source is the
  system timer source) and the `open_deferral` of the resolved thread, so the claim can classify
  in Rust. A pure core function does the classification, so a unit test covers it.
- **Liveness** (`LIVENESS_SQL`, `claim.rs:73-76`; `run_thread`, lines 263-279). A thread with
  `open_deferral = true` is live, whatever its `last_run_at`. Without this rule a reply after
  `claim.thread_ttl_secs` (default 86400, `config.rs:1465`) starts a fresh thread, and the
  done-when test fails (A6). A `closed` thread is still not live.

- **Dead events (coordinator's call C28).** The claim moves exhausted events to `dead` in its own
  transaction (`DEAD_SQL`, `claim.rs:47-52`, `RETURNING e.id`). A new step follows in the same
  transaction. For each dead event whose resolved thread has `open_deferral = true`, the host runs
  the thread-close cleanup of §6.12 (C35) on that thread: it abandons the live rows, cancels
  their timers, clears `open_deferral`, unparks the parked events and closes the thread.

  The thread must close. Its session still holds a `ToolCall` with no result, so a later run on it
  without resolutions fails with `InvalidResume` (`runner.rs:162-164`). The next event of that
  thread then goes to a successor thread with a fresh session. No tool runs. The host logs this at
  `error` and counts it as `abandoned`. So no thread waits forever (A5).

**The resolution step.** After a claim, when the run's thread has `open_deferral = true`, the
worker runs the step before any model call. It runs after the run-start principal check of
SMA-793 §5.10. So a run whose principal IAM now reports as removed, inactive or out of the org
fails before the step, and no marker is written (§6.12).

0. **Before the transaction.** The worker reads the session and the live rows of the thread. It
   computes the hash of the raw args of each `ToolDeferred` event in the stored form (§6.5, C46),
   and Helikon's `open_deferrals(events)` (`deferral.rs:236`). No lock is held for this work.
1. Open the transaction. `lock_live_lease`. A lost lease drops the claim, as today.
2. Lock the rows of the thread with `state <> 'resolved'`, `FOR UPDATE`, in `id` order. Read
   `SELECT now()` once.
3. Call the pure planner (§6.2, C44) with the rows, the classes of the `passed` events, the
   instant and the run. The planner does steps 4 to 9 below and returns a `ResolutionPlan`. The
   adapter applies it with the guarded `UPDATE`s of §6.2.
4. **Expiry.** For each claimed expiry event, the named row goes from `open` to `expired`. Every
   open row with `expires_at <= now` also goes to `expired`. This covers a lost or late timer
   (coordinator's call C16).
5. **Supersede.** If the batch holds a superseding event, every `open` row goes to `superseded`.
6. **Wait.** If a row is still `open`: move the run to `waiting` (fenced by its token), mark the
   triggers `done`, park the other claimed events again (step 2 of Parking), and commit. No
   model call runs, and `thread.last_run_at` does not change.
7. **Check.** Compare the set of `deferral_id`s of the rows with the `open_deferrals` of step 0. For
   each row with the decision `approve`, compare the hash of step 0 with `args_hash`. Any
   difference is a defect of the thread. The plan is then the thread-close cleanup of §6.12,
   with the outcome `refused` for a row whose hash differs and `abandoned` for the others (C36).
   No tool runs (A9).
8. **Marker (D4).** Every row with `state = 'decided'` and `decision = 'approve'` goes to
   `executing`, with `executing_run_id = $run` and `executing_at = now`. The step marks ALL
   approved calls of the turn in this one commit, before `Runner::run` (coordinator's call C29).
   Helikon runs the approved calls inside the run, and it has no hook before each call on resume
   (`PreToolUse` does not fire again, ADR (g)). So a per-call marker is not possible without a
   Helikon change. After a crash, a call that never started also gets "outcome unknown". That is
   the safe direction: no call runs twice.
9. **Consistency check.** A trigger that names a row that is already `resolved`, or a deferral id
   with no row, is stale. The classification of C34 already removed it from the input. The step
   only logs it at `debug`.
10. **Commit through `commit_or_poison`** (`lease_store/mod.rs:148`; coordinator's call C57). Any
    error of the commit, including an error whose outcome is unknown, poisons the handle and
    drops the claim. `Runner::run` does not start. The marker is then either durable or absent,
    and the next claim reads the rows again.

**The resume input.** The worker builds an `AgentInput` with one resolution per row of the
deferred turn, and the rendered superseding and parked events as messages:

| Row at the start of the run | Helikon resolution | Outcome at the run commit |
|---|---|---|
| `executing` by this run | `Approved` | `executed` when the tool wrapper saw the invoke, else `refused` |
| `executing` by an earlier run | `Denied { "outcome unknown: the approved call may or may not have run" }` | `outcome_unknown` |
| `decided`, decision `deny` | `Denied { "the approver denied this call" }` | `denied` |
| `expired` | `Denied { "approval expired" }` | `expired` |
| `superseded` | `Denied { "superseded by a new user message" }` | `superseded` |

Helikon shows a `Denied` reason to the model as `permission denied: <reason>`
(`resume_exec.rs:83`). For the outcome-unknown row the model so reads "permission denied:
outcome unknown: the approved call may or may not have run". This is accepted for v1, with no
Helikon change (coordinator's call C25).

**The run-start memory block (coordinator's call C55).** The worker puts the run-start memory
text into the user message of a run (`turn.memory`). `prepare_rows` removes that part before the
session write (`session_store.rs:40-60`). A resume with no rendered event has no user message. If
the worker added a user message with only the memory part, the stored row would be a
`user_message` with empty content. So a resuming run with no rendered event sends no user
message and no memory block. The model continues from the session, which already holds the
earlier turn. A resuming run with rendered events sends the memory block with them, as today. A
test asserts that no stored `user_message` has empty content.

**The tool wrapper of a resuming run (coordinator's call C54).** The worker must tell `executed`
from `refused`: the Helikon re-check can deny an approved call, and the tool then does not run.
Helikon calls `Tool::invoke(ctx, args)` (`tool.rs:96-100`), and that call carries no `call_id`.
So the worker wraps each tool of a resuming run. The wrapper records the pair `(tool, hash of
args)` of each real invoke in a per-run multiset, then calls the tool. At the run commit, an
`executing` row of this run whose pair is in the multiset gets `executed` and removes one entry.
Otherwise it gets `refused`. The finding asked for a key per `call_id`. The Helikon API does not
give one to a tool, so the pair is the key (reported to the coordinator).

The worker then calls `Runner::run` with deferral on (C39). Helikon writes the results of all
resolved calls before any new input (ADR (g)). Helikon runs the approved calls of the turn
concurrently, up to the tool limit (`run_with_limit`, `resume_exec.rs:124`). The re-check of §6.3
applies.

**The run commit of the resuming run** (the full commit, in the same transaction):

- the session (each `ToolReturned`);
- each row of the deferred turn goes to `resolved` with its outcome, `resolved_run_id = $run`
  and `resolved_at = now()`, through the guarded `UPDATE` of §6.2;
- cancel the expiry timers of those rows through the timer store;
- `thread.open_deferral = false`, unpark the events parked on the thread, then step 5b of §6.4
  when this run deferred again;
- the claimed events, triggers included, go to `done`.

The run's status is `completed`, `stopped` or `deferred`, by how the resumed run ended.

**At most once (D4), case by case.**

| Event | What the next run sees | Result |
|---|---|---|
| An error or an unknown outcome at the marker commit | `executing` by an earlier run, or `decided` | `commit_or_poison` drops the claim and `Runner::run` does not start (C57); the next run gives outcome unknown, or marks again |
| A crash after the marker commit and before the tool | `executing` by an earlier run | outcome unknown; the tool does not run |
| A crash after the tool and before the run commit | `executing` by an earlier run | outcome unknown; the tool does not run again |
| A lease loss or `OutcomeUnknown` at the run commit, and the commit did not land | the same as above | outcome unknown |
| The run commit landed and the worker then crashed | `resolved` rows | the triggers are removed (C34); a batch of only triggers is `skipped` |
| A transient failure after the marker (`RunEnd::Transient`, `HostFault`) | `executing` by an earlier run | outcome unknown, also when the tool never started (risk R1) |
| Two replies at the same time | one `UPDATE` wins | the other gets 409 or 200 (C14) |

### 6.12 Failures of a resuming run, and the thread-close cleanup

**The thread-close cleanup (coordinator's call C35).** Any commit that sets `thread.closed = true`
on a thread with `open_deferral = true` also does, in the same transaction:

1. every row of the thread with `state <> 'resolved'` goes to `resolved`, with the outcome
   `abandoned` (or `refused` for a hash mismatch, §6.11 step 7);
2. the active expiry timers of those rows go to `cancelled`, through the timer store;
3. `open_deferral` is cleared;
4. the events parked on the thread are unparked (§6.11, C33).

Today two statements close a thread: `CLOSE_THREAD_SQL` of the run commit
(`run_commit/commit.rs:67`, used at `:184`) and of compaction (`run_commit/compaction.rs:173`).
The cleanup goes into one helper that both call. Compaction refuses a thread with an open
deferral today, so its path is a guard only. The run commit closes a thread on every
`RunEnd::Deterministic { close_thread: true }`. `ModelError::ContextLengthExceeded` is such an
end (`adapters/helikon/classify.rs:219`, test at `:621`), and so is a run whose last call fills
the window (test at `:581-595`). A resuming run can hit either, so the cleanup must run there
too. The dead-event step (C28), `InvalidResume` (C17), the check of §6.11 step 7 and the
archive of an agent (C43) use the same helper. A test covers each caller (§11).

**The cases.**

- `RunError::InvalidResume` (for example `SessionModified` or `CallNotInHistory`) cannot be fixed
  by a retry. A mismatch in step 7 of §6.11 is the same case. The failure commit then closes the
  thread (`close_thread = true`) with the cleanup above (coordinator's call C17). The claimed
  events back off as today. On the next claim they go to a successor thread. The triggers there
  are stale, and a superseding event starts a fresh session. The host logs this at `error`.
- Any other deterministic failure keeps the rows as they are, unless it closes the thread. The
  events back off and come back, and the marker rule applies. When the events go `dead`, the
  dead-event step of §6.11 runs the cleanup (C28).
- **A principal change after the decision (coordinator's call C27).** The reply endpoint checks
  the approver PRN and the org membership (D1, C47). It does not check the principal standing.
  The resuming run starts with the existing `CheckAgentPrincipal` (SMA-793 §5.10). When the
  principal is removed, inactive or no longer in the org, that check ends the run as a
  deterministic failure before the resolution step. No marker is written and no tool runs. The
  events back off and finally go `dead`. The dead-event step then runs the cleanup.
- **An archived agent (coordinator's call C43).** `acquire_next` never selects the inbox of an
  archived agent: `CANDIDATES_SQL` joins only agents with `archived_at IS NULL`
  (`active_agent_join!`, `lease_store/mod.rs:46-56`). And when an agent is archived between the
  claim and the run, the agent resolver answers `NotFound`, which the worker treats as a
  transient failure (the test `a_resolver_error_is_transient`, `application/worker/run.rs:1104`).
  So for an archived agent the dead-event path never runs, and revision 2's C27 was wrong on this
  point. Instead, `ArchiveAgent` does the cleanup itself. `archive` in
  `adapters/persistence/agent_registry.rs:349-359` already cancels the timers of the agent in its
  transaction (`CANCEL_TIMERS_SQL`, line 54). It also runs, in the same transaction, the cleanup
  for every thread of the agent's inboxes with `open_deferral = true`. The reply endpoint answers
  `approval-closed` for an archived agent (§6.10 step 4a). This answers Q8 of revision 2.

### 6.13 The expiry timer

- One timer per deferred call, inserted in the defer commit (§6.4 step 3): `origin = 'system'`,
  `kind = 'follow_up'`, `thread_id` the call's thread, `next_fire_at = scheduled_at = expires_at`,
  `deferral_id` set, and the fixed `note` "approval expiry". The `note` column is `NOT NULL`
  (`m0004_create_timer.rs:31`).
- The insert does not use `TimerWorkspace`. So `timers.min_follow_up_delay_secs`,
  `timers.max_horizon_days` (`config.rs:361-365`, enforced in `timer/workspace.rs:295-325`) and
  the agent caps and budget do not apply. Only `Agent` timers count against them (SMA-788 §6.1).
  `approvals.ttl_secs` has its own range (§6.14).
- **The types.** `TimerParts` (`timer/mod.rs:177-198`) and `Timer`
  (`timer/mod.rs:202`) get `deferral_id: Option<DeferralId>`. `Timer::new` accepts it only with
  `TimerOrigin::System` and `TimerKind::FollowUp`, the same rule as the CHECK of §6.6.
  `TIMER_COLUMNS` (`adapters/persistence/timer_rows.rs:17`) and `row_to_view` (line 51) read the
  new column. The insert of the timer store (`insert_timer`, `timer_store.rs:247`) writes it.
- The scheduler select (`adapters/persistence/scheduler.rs:268`) reads the column through
  `TIMER_COLUMNS`. The scheduler copies `timer.deferral_id` into `TimerFired.deferralId`
  (`adapters/timer_event.rs:34`). The `source` is `urn:paigasus:agents:timer:system`.
- A fired timer becomes `done`, as any follow-up. A resolving commit cancels the timers that have
  not fired. An expiry event that arrives after the call is decided is stale (§6.11, C34).
- **Where the timers must run (coordinator's call C18, restated by C39).** `Config::validate`
  refuses `[approvals]` when `worker.enabled` is true (`config.rs:766`) and `timers.enabled` is
  false (`config.rs:347`) on the same replica. Only a replica whose worker can defer new calls
  needs the scheduler next to it. A replica with the reply routes and no worker does not need
  it. The resume side (C39) needs no `[approvals]` and no scheduler. A lost or late timer is
  covered by the overdue rule of §6.11 step 4 and by the due parked events of §6.11 (Parking,
  item 5).

### 6.14 Configuration

`ApprovalsConfig` in `config.rs`, like `OutboxConfig` (line 194). The section is optional. When it
is absent, a new Defer stays a Deny and the reply routes are not mounted. The resume side still
runs (§6.3, C39).

| Key | Default | Range | Meaning |
|---|---|---|---|
| `approvals.token_key_file` | none (required in the section) | file of at least 32 bytes | The HMAC key of the tokens. The same file on every replica. |
| `approvals.previous_token_key_file` | none | file of at least 32 bytes | An old key. Tokens are checked against it second. |
| `approvals.link_base_url` | none (required) | an `https` URL with no query or fragment | The base of the confirmation page, for example `https://console.example.com/gateway/approvals`. |
| `approvals.ttl_secs` | `259200` (72 h) | 300 to 2592000 (30 days) | The time from the defer commit to the expiry. |
| `approvals.display_args_max_bytes` | `4096` | 256 to 16384 | The cut length of the display copy. |
| `approvals.max_open_per_inbox` | `20` | 1 to 500 | The most open calls of one inbox. |

The environment form follows the existing rule, for example `AGENT_HOST_APPROVALS__TTL_SECS`.

- **The TTL default is 72 hours (Sven's D9).** It is longer than one day, so the done-when case
  fits with margin. A deployment that needs a weekend to fit can set a longer value, up to 30
  days.
- `Config::validate` refuses: a missing key file or a short key; a `link_base_url` that is not
  `https` (a dev flag allows `http`, as for SMTP `tls = "none"`); `[approvals]` without `[iam]` or
  `[outbox]`; `[approvals]` with `worker.enabled` and without `timers.enabled` (§6.13, C18).

### 6.15 Metrics and logs

New names go into `rs/crates/libs/paigasus-observability/src/names.rs`. The
`observability-drift` gate checks them.

- `agent_host_approval_requests_total`: deferred calls committed.
- `agent_host_approval_replies_total{result}`: `recorded`, `repeated`, `closed`, `expired`,
  `forbidden`, `not_found`.
- `agent_host_approval_resolutions_total{outcome}`: the seven outcomes of §6.2.
- `agent_host_approval_wait_seconds`: a histogram from `created_at` to `decided_at`, for
  approvals and denials by a person.
- `agent_host_approvals_open`: a gauge of rows in `open`, set by the existing once-a-minute
  housekeeping (coordinator's call C20).
- `agent_host_approval_oldest_open_seconds`: a gauge of the age of the oldest `open` row
  (`now() - min(created_at)`, 0 when no row is open), set by the same housekeeping. The partial
  index `pending_tool_call_open_age` of §6.6 serves it. It shows a stuck approval before the
  expiry ends it.
- `agent_host_outbox_messages_total` gets the label `kind` (`message`, `approval_request`), C48.
- **Priming.** At boot the host sets every series of each new counter to zero: each `result`
  of the replies counter, each `outcome` of the resolutions counter, the requests counter and
  both `kind` values of the outbox messages counter. A new series that starts at 1 is not seen
  by `increase()` (the Prometheus first-sample rule).
- `agent_host_runs_total` (`names.rs:228`) gets the status values `deferred`, `waiting` and
  `skipped`. No new label.

Logs: an `info` line per state change, with the row id, the deferral id, the run id and the tool
name through `log_tool_name`. A `warn` line for `outcome_unknown` and for a hash mismatch. An
`error` line for `abandoned`. No log line holds the token, the URL path of the approval routes,
the raw args, the display copy or the prompt.

### 6.16 PR 2: the gateway-console page and the SDK agents client

**SDK** (`ts/packages/paigasus-sdk`):

- A new entry `./agents` in `package.json` `exports`, file `src/agents.ts`. It exports
  `createAgentsClient(options, auth)` for `ApprovalService`, built like `iam.ts`: the cached gRPC
  transport of `transport.ts`, the `bindAuth` proxy and the required `Auth`. It imports the
  service from `@paigasus/proto/agents`, which the proto package exports already
  (`ts/packages/paigasus-proto/package.json`, line 14).
- `tests/server-guard.test.ts` reads the `exports` map, so the new entry is covered with no new
  test row. `tests/http-surface.test.ts` stays green, because the client is gRPC.
- A new `tests/agents.test.ts`: the bearer reaches the call, a client per request, and the error
  map of the four new reasons.
- The `_comment_entries` text of `package.json` names six entries today. It changes to seven.

**Page** (`ts/apps/gateway-console`):

- **Its own route group** (coordinator's call C31): `app/(approval)/layout.tsx` and
  `app/(approval)/approvals/[token]/page.tsx`. It does NOT use the `(console)` layout. That
  layout reads the gateway and IAM service states and the scopes of the user
  (`app/(console)/layout.tsx:28-33`), and it builds the gateway shell. An approver may have no
  gateway role and no scope. The `(approval)` layout needs only a session. It renders a minimal
  shell with the `Providers` of `app/providers.tsx`, as `app/(public)/layout.tsx` does, plus the
  session view.
- **The session.** The page calls `requireSession` from `@paigasus/auth/server`
  (`ts/packages/paigasus-auth/src/server.ts:31`) with
  `{ returnTo: '/gateway/approvals/<token>' }`. Without `returnTo`, `requireSession` sends the
  user back to `${basePath}/` after sign-in (`next/get-session.ts:102`, `:133-134`). The console
  runtime's `currentSession` passes no `returnTo` (`paigasus-console-core/src/runtime.ts:57`), so
  the page does not use it.
- **The sign-in return path.** Two paths reach sign-in. With no session cookie, the proxy
  middleware redirects first, with `returnTo = basePath + pathname + search`
  (`paigasus-auth/src/middleware.ts:127-134`; the route is not in `publicPaths`,
  `apps/gateway-console/proxy.ts:31`). With a stale cookie, `requireSession` redirects with the
  explicit `returnTo`. `handleLogin` checks the value with `validateReturnTo`
  (`paigasus-auth/src/http/routes.ts:170`). The token is base64url with two dots, so it passes as
  a path segment. A test covers both paths (§11).
- Configuration: a server-only URL of the agent host gRPC endpoint in `lib/config.ts`, read from
  `PAIGASUS_AGENTS_GRPC_URL` (§6.18). No `NEXT_PUBLIC_` name (`repo:next-public-free`). When the
  variable is not set, the page answers "Approvals are not available in this deployment."
- The server component calls `GetApproval` with the session token. It shows the agent name, the
  tool, the prompt, the display args in a preformatted block marked "written by the agent", the
  args hash, the expiry time and the state.
- Approve and Deny are two buttons of one form. A server action calls `DecideApproval` with the
  user's token from `requireSession()` (an action is its own request, so it reads the session
  itself, as the `(console)` layout comment says, `app/(console)/layout.tsx:7-8`). It never takes a token from the client other than the
  approval token. The result replaces the buttons.
- Answers: not found → "This approval link is not valid."; forbidden → "Only the owner of this
  agent inbox can decide."; expired → "This request expired. The agent did not run the tool.";
  closed → the recorded decision.
- The route sends `Referrer-Policy: no-referrer` and `Cache-Control: no-store`. The page has no
  navigation entry.
- **No token in logs or traces (coordinator's call C50).** Measured: gateway-console has no
  OpenTelemetry setup and no `instrumentation.ts`, and no package of `ts/packages` imports an
  OpenTelemetry SDK. The proxy middleware logs no path. So no span holds `url.path` today. PR 2
  adds a rule and a test: the page, its server action and the SDK client never log the path or
  the token, and an error answer never echoes them. If a later change adds tracing, the
  approvals route must record the route template (`/approvals/[token]`), never `url.path`. The
  sign-in redirect does carry the path in `returnTo` (below). That value stays in the auth flow
  and is not logged by `@paigasus/auth`.
- Tests: unit tests for the action and the state rendering; one e2e test in the existing kind
  tier when the agent host is in that tier, otherwise an integration test with a fake service.

### 6.17 README updates (PR 1)

In `rs/crates/services/paigasus-agent-host/README.md`:

- A new section `## Approvals` before `## Migrations` (line 1438): the life of a call, the states,
  the token, the routes with the status table of §6.10, the config keys, the metrics, the
  rollout (key file, `link_base_url`, timers on, IAM first) and the at-most-once rule. It states
  the supersede rule: only an event whose `threadid` names the deferred thread itself
  supersedes; an event of a predecessor thread is parked; an event with no `threadid` starts a
  new thread, and the old thread waits for a decision or the expiry. It states the
  service-account rule of D8, the thread-close cleanup of C35, the archive rule of C43, the
  residual self-approval risk of §9 (R9), and that only the deferral switch and the routes need
  `[approvals]` (C39).
- `## Migrations`: the block `#### m0013: pending tool calls` with the manual rollback (§6.6,
  C40), after `#### m0012: the credential vault` (line 740).
- The outbox metrics list (line 1426): the `kind` label of `agent_host_outbox_messages_total`
  (C48).
- `## Event ingress` (lines 520-583): the new routes, and the note that `agents.approval.decision`
  is a host event that ingress cannot send.
- `### Tool-call permissions` (line 431): Defer now pauses the run when `[approvals]` is set, and
  the new deny reasons.
- `## Timers` (line 1184): the system expiry timer and its exemption from the agent limits.
- `## Outbox` (line 1263): the approval request kind, its subject and body, and the token in the
  payload.
- The configuration table near the top (from line 9) and `agent-host.toml.example`.
- `rs/crates/services/paigasus-egress-proxy/README.md` line 11: the sidecar now waits for
  `m0013_create_pending_tool_call`.

### 6.18 The Helm chart and the rollout order

The chart rules are in `charts/CLAUDE.md`. The agent host reads `agentHost` only through
`paigasus.agentHostInto` (`templates/_agent-host.tpl`). `agentHost.configToml` is raw TOML that
goes into a ConfigMap, and it must hold no secret. `agentHost.secretFiles` mounts each listed
Secret key read-only at `/etc/paigasus/agent-host-secrets/<name>/<key>`
(`charts/paigasus/values.yaml:284-286`; `templates/agent-host-deployment.yaml:108-111`, `:125-131`).

**PR 1** (coordinator's call C32: no new template value, because the generic paths carry all of
it):

- `[approvals]`, `link_base_url` and `[timers] enabled = true` go into `agentHost.configToml`.
  The agent host refuses a bad combination at boot (§6.14). The chart does not parse
  `configToml`, so it cannot refuse it earlier.
- The token keys go in through `agentHost.secretFiles`, for example
  `{name: approvals-key, secretName: <secret>, key: token-key}` and a second entry
  `{name: approvals-previous-key, secretName: <secret>, key: previous-token-key}`. Each entry
  mounts one key in its own directory, so the two names must differ. `configToml` names the mounted paths. Every replica mounts the same
  Secret, so every replica has the same keys.
- **A key rotation has two phases (coordinator's call C56).** Phase 1: put the NEW key in
  `previous-token-key` and keep the old key in `token-key`, then bump
  `agentHost.secretsVersion` (`values.yaml:287-288`) so the pods roll. Every replica now accepts
  both keys, and every replica still signs with the old key. Phase 2, after every pod runs phase
  1: swap the two, so the new key signs and the old key only verifies. Roll again. Remove the old
  key after `approvals.ttl_secs`, when no open link uses it. A one-phase swap fails during the
  roll: an old pod cannot verify a token that a new pod signed.
- Documentation: the `values.yaml` comments of `secretFiles` and `configToml` name the new keys,
  `charts/paigasus/README.md` "The agent host (`agentHost`)" (line 397) gets an approvals
  paragraph, and `docs/ops/RUNBOOK-agent-host.md` gets the approvals keys and metrics. A YAML
  comment in a template renders into the golden files (`charts/CLAUDE.md`). This change edits
  only `values.yaml` comments and the README, so no golden file and no negative-control fixture
  changes. If the builder edits a template, the rules of `charts/CLAUDE.md` apply in full.

**PR 2:**

- The agent-host Service has one port, `http` 8086 (`templates/agent-host-service.yaml:16-19`).
  The gRPC listener exists only when `grpc_addr` is set (`paigasus-agent-host/src/main.rs:233`).
  PR 2 adds an optional `agentHost.grpcPort`. When it is set, the Deployment gets a container
  port `grpc`, the Service gets a port `grpc`, and the operator sets the same port in
  `grpc_addr` of `configToml`.
- `templates/console-env-configmap.yaml` gets `PAIGASUS_AGENTS_GRPC_URL`, built like
  `PAIGASUS_IAM_GRPC_URL` (line 11): `http://<agent-host service>:<grpcPort>`, only when the agent
  host is enabled and `grpcPort` is set. The value is server-only. `ci/helm-render/fixtures/`
  holds a whole-file copy of this template (`leaked-value`). PR 2 re-syncs that copy, keeps its
  mutation and updates the golden files.
- Network reachability: the chart renders no NetworkPolicy today. The gateway-console pods reach
  the agent-host Service inside the namespace. An operator with their own NetworkPolicy must
  allow gateway-console to the agent-host `grpc` port. The runbook says so.

**Rollout order:**

1. IAM, with `CheckAgentPrincipalResponse.principal_kind` (§6.3), and the gateway with the
   `APPROVAL` basis mapping of C41. An older IAM makes every Defer a Deny, which is safe. An
   older gateway export skips the `allow` records with the new basis.
2. The agent host image of PR 1, with no `[approvals]` section. Its boot runs m0013. The egress
   sidecar of the same release waits until `agent_host_migrations` holds
   `m0013_create_pending_tool_call` (`paigasus-egress-proxy/src/migrations.rs:10-28`). The sidecar
   and the agent host deploy together, so the wait ends at the first boot of the new host. Do not
   deploy a new sidecar next to an old agent host: it waits for ever. A rollback below m0013 uses
   the README block of §6.6 (C40) and needs the old sidecar too.
3. The gateway-console image of PR 2 and `agentHost.grpcPort`. The page answers "Approvals are
   not available" until step 4 is done.
4. The token key Secret, then `[approvals]` in `configToml`, with `timers.enabled = true` on each
   replica with a worker. From now on, a Defer pauses the run, and each email link opens a page
   that exists. The resume side runs from step 2 on (C39), so a later removal of `[approvals]`
   leaves no thread that waits forever.

## 7. Coordinator's calls (not decided by Sven)

| Id | Call | Reason |
|---|---|---|
| C1 | `PendingToolCall` drops the raw args for the display copy and the hash. | SMA-786 handoff (c): the raw args live only in the session. |
| C2 | New deferrals turn on only when `[approvals]` is configured. The resume side does not need it (C39). | A safe rollout: no key, no link, so no new deferral. |
| C3 | The prompt is a fixed host text. | The approval surface shows no model text except the marked args. |
| C4 | Approved `(tool, args_hash)` pairs skip the precondition checks on re-check, as a one-shot multiset (one entry per `executing` row of the run). The bypass runs before the `[approvals]` precondition. | A removed channel must not deny a call that a person approved, and one approval must not cover a second identical call. |
| C5 | `run.report` ignores approval requests. | The report says what the agent sent. |
| C6 | A local RFC 8785 module (or `serde_jcs`), tested on the RFC vectors. | The existing `canonical_json` is not RFC 8785. |
| C7 | Single use comes from the row state, not a nonce table. | One token per row, and the first decision closes the row. |
| C8 | `TimerFired.deferral_id` plus `timer.deferral_id`. | A structured field, not text in `note`. |
| C9 | No `InboxEvent` message; hand-written proto3 JSON checked by descriptor tests. | The existing pattern of `TimerFired`, with no new dependency. |
| C10 | `ClaimedItem` gets the payload; subject and body are rendered at commit. | The webhook needs the structure; the email reuses the message path. |
| C11 | The MAC also covers the row id, the deferral id and a random nonce. | The deferral id is the key (SMA-786 (a)); the nonce makes a token underivable from rows. |
| C12 | One service, HTTP and gRPC. | The SDK uses gRPC only; scripts and receivers can use HTTP. |
| C13 | Only OIDC users can decide; API keys get 403. | A key can be held by an automation or the agent itself (A4). |
| C14 | A repeat of the same decision by the same principal answers 200. The check reads `decision` and `decided_by`, not `state`. | A safe retry after a lost response, also after the row moved on. |
| C15 | Every non-host, non-timer event whose own `threadid` is the deferred thread supersedes. An event of a predecessor thread is parked, not superseding (ADR (f)). An event with no `threadid` starts a new thread and supersedes nothing. | Helikon forbids new input before the results; the host cannot tell a person from a system; ADR (f) says a stale predecessor event does not resolve a call of its successor. |
| C16 | The resolution step also expires overdue rows. | A lost or delayed timer must not keep a call open. |
| C17 | `InvalidResume` closes the thread and abandons the rows. | The session cannot resume, and A5 forbids a thread that waits forever. |
| C18 | `[approvals]` with `worker.enabled` needs `timers.enabled` on the same replica. A replica with only the reply routes does not (restated by C39). | No expiry, no end for an unanswered call; only a replica that can defer makes timers. |
| C19 | TTL default 72 hours (now Sven's D9), range 5 minutes to 30 days. | Longer than one day, so the done-when case fits. |
| C20 | A gauge of open rows and a gauge of the age of the oldest open row, from housekeeping. | The existing once-a-minute pattern of the outbox gauges; the age shows a stuck approval. |
| C21 | Run statuses `waiting` and `skipped` for runs with no model call. | The run row exists from the claim, and the metrics must not count such runs as `deferred` or `completed`. |
| C22 | Error reasons 926 to 929. | The next free numbers after 925. |
| C23 | The principal kind comes from a new field of `CheckAgentPrincipalResponse`, read once at run start; no cache. | The run-start check exists and IAM reads the kind there already; no RPC returns the kind of another principal. |
| C24 | Only `PRINCIPAL_KIND_USER` can defer; any other value, an older IAM included, denies with `APPROVAL_NO_APPROVER`. | Fail closed. An IAM error already fails the run before the policy runs. |
| C25 | Accept `permission denied: outcome unknown: …` for v1; no Helikon change. | The text is honest; a new Helikon resolution kind is not worth a release now. |
| C26 | No approver comment in v1 (N7). | A comment is untrusted text in the session, and the issue does not need it. |
| C27 | The endpoint checks PRN equality and the org membership (C47), not the principal standing; the run-start check stops a removed principal, and the dead-event step cleans up. An archived agent is C43, not this path: `acquire_next` never selects its inbox and the resolver's `NotFound` is transient. | One place decides standing (SMA-793 §5.10), and a decision never runs a tool for a principal who lost access. |
| C28 | When an event of a deferred thread goes `dead`, the claim runs the thread-close cleanup (C35) and closes the thread. | A5: no thread waits forever, and the session cannot run again without resolutions. |
| C29 | The marker covers ALL approved calls of the turn in one commit before `Runner::run`. | Helikon has no hook before each call on resume; the safe direction is "outcome unknown". |
| C30 | PR 1 uses a branch with no key, for example `feature/deferred-approvals-host`. Its title, body, commit subjects and commit bodies carry no SMA-795 key and refer to the issue by its title. PR 2 uses `feature/sma-795-deferred-tool-calls-pause-run-request`. This spec and its plan go into PR 1; their path and text contain the key, but no commit subject or body of PR 1 does. After PR 1 merges, the coordinator checks SMA-795 in Linear and moves it back to In Progress if it closed (precedent SMA-751). | D7, and Linear links a PR by its branch name too. |
| C31 | The approval page has its own route group `(approval)` that needs only a session. | The approver may have no gateway role or scope, and the `(console)` layout reads both. |
| C32 | The chart gets no new value in PR 1: `configToml` and `secretFiles` carry the section and the keys. PR 2 adds `agentHost.grpcPort` and `PAIGASUS_AGENTS_GRPC_URL`. | The generic paths exist; the gRPC port is new reachability that only PR 2 needs. |
| C33 | Parked events leave `claimable` after `resolve()` and before the choice of the oldest event. The claim sets `parked_on` and `not_before` (the earliest open `expires_at`). Every resolving or closing commit unparks them. | ADR (f): the predicate selects inboxes and claims events; a parked event must not block its inbox or make it a candidate again. |
| C34 | The worker classifies the `passed` events on every claim, before it renders. Triggers leave the input and go `done` with the run. A batch of only triggers is `skipped`. | A8 on every path, not only on a deferred thread; a late trigger is always harmless. |
| C35 | Every commit that closes a thread with `open_deferral` abandons the live rows, cancels their timers, clears the flag and unparks the events, in the same transaction, through one helper. | `ContextLengthExceeded` and the window rule close a thread on a normal run end, and A5 forbids rows that wait on a closed thread. |
| C36 | `decision` (`approve`/`deny`, written once) is apart from `state` (progress only). A hash mismatch is a thread defect: the row gets `refused`, the others `abandoned`. No `approved → denied` transition. | A decision of a person must never be rewritten; C14 and the page read one stable field. |
| C37 | The defer commit reads `SELECT now()` once after the lease lock. An injected core port builds the rows, the timers, the tokens and the messages from that instant. `expires_at` is a whole second by CHECK. `write_outbox` takes the kind. | The MAC, the email, the timer and the row must agree on `expires_at`; a fixed clock makes the commit testable. |
| C38 | HMAC and SHA-256 through `aws_lc_rs`; no `subtle`; RustCrypto stays the dev-only test oracle. | `aws-lc-rs` is the one crypto provider of the workspace and is a dependency already; `hmac::verify` is constant time. |
| C39 | Every resume-side behaviour runs in every PR-1 binary. Only the deferral switch and the reply routes need `[approvals]`. | A decision or an expiry must end its thread on any replica, also after an operator removes the section. |
| C40 | A README block `#### m0013` for the manual rollback, run by a schema test. | The pattern of m0012 (`tests/schema_pg.rs:796`); a rollback with open deferrals must close those threads. |
| C41 | The preconditions run inside the decider before `commit`: a failed precondition records `deny` with its own code. An approved call on re-check records `allow` with the new basis `APPROVAL` and `approver_prn`. | The decision log must show what the model saw; the contract change is additive. |
| C42 | Self-approval through a vault-stored IdP refresh token gets no code in SMA-795. It is residual risk R9 with two mitigation options, and a follow-up issue. | The `azp` route is an IAM contract change outside this issue, and D1 is accepted. |
| C43 | `ArchiveAgent` runs the thread-close cleanup for the deferred threads of the agent's inboxes in its own transaction. The endpoint answers `approval-closed` for an archived agent. | The dead-event path never runs for an archived agent; this answers Q8. |
| C44 | A pure planner in core returns the row changes; the adapter applies them with `WHERE state = <expected>` guards and fails on a row-count mismatch. | Property tests without Postgres; a lost update under the lease shows up as a defect, not as a silent overwrite. |
| C45 | The reply endpoint inserts the decision event through `insert_event_in` inside its transaction. | One insert path with the dedup rule and the archived-agent answer of the inbox. |
| C46 | Both sides hash the args in the stored `jsonb` form. The number rule runs only before Defer. | `jsonb` can change key order and number text; JCS turns each number into an `f64`. |
| C47 | The owner check also requires that the inbox org is in the caller's `member_orgs`, for GET and POST. IAM sends `principal_kind` UNSPECIFIED when `in_org` is false. | A PRN does not name an org; IAM must not tell the kind of a principal of another org. |
| C48 | Approval requests do not count against `outbox.max_messages_per_run`. They count in `agent_host_outbox_messages_total` with a new `kind` label. | The limit bounds model output; `max_open_per_inbox` bounds approval requests. |
| C49 | The email puts the real link and the hash before the args, and prefixes each arg line with `> `. | Text in the args must never look like the real link or a host instruction. |
| C50 | No token in a log, span or error, on the host and on the page. A future trace records the route template, not `url.path`. | The token is a bearer of a decision link; no tracing exists today, so a rule and a test hold it. |
| C51 | Rows are kept as audit data, with no retention job in v1. | The rows hold no raw args and no token; an audit needs the history. |
| C52 | A webhook "button" can only be a link to the confirmation page. | Under C13 a bot or an API key cannot decide. |
| C53 | The prompt gets a fixed warning line when the thread has an `outcome_unknown` row with the same `(tool, args_hash)`. | The approver must know that the call may have run already. |
| C54 | A resuming run wraps its tools and records each real invoke as `(tool, args_hash)` in a per-run multiset, to tell `executed` from `refused`. | `Tool::invoke` gets no `call_id` in Helikon 0.9.0. |
| C55 | A resuming run with no rendered event sends no user message and no memory block. | `prepare_rows` would store an empty `user_message`. |
| C56 | A key rotation has two phases: add the new key as the previous key first, then swap. | Every replica must verify a new token before any replica signs one. |
| C57 | The marker commit goes through `commit_or_poison`; any error drops the claim with no `Runner::run`. | The marker must be durable before a tool runs, or the run must not start. |

## 8. What is left to the builder

- The names of types, modules and functions, within the semantics above.
- The proto field numbers of `ApprovalService` and its messages.
- The exact CHECK constraints of m0013, within the rules of §6.6.
- The SQL of the claim change, as long as the tests of §11 cover it.
- The text layout of the email and the page, within §6.8 and §6.16.
- The choice between a local RFC 8785 module and `serde_jcs` (C6).

## 9. Risks

- R1. At most once is conservative. The marker covers all N approved calls of the turn in one
  commit (C29). A crash or a transient failure after the marker gives "outcome unknown" for all N
  calls, also for each call that never started. Helikon runs the approved calls of a turn
  concurrently, up to the tool limit (`resume_exec.rs:124`). So after a crash ANY subset of the
  N calls may have run, not only a prefix. The model sees the same text for all N. The result is
  honest but unclear, and no call runs twice. The warning line of C53 tells the approver of a
  later identical call.
- R2. The model sees `permission denied: outcome unknown: …` (§6.11). The prefix is a Helikon
  fact, accepted for v1 (C25).
- R3. A channel outage or the exempt rate limit can hold an approval request until the call
  expires. The agent then gets "approval expired".
- R4. The token sits in the outbox row and in mail archives. It decides nothing alone, but a
  signed-in inbox principal who gets a forwarded copy can still decide. That is the intended
  approver.
- R5. The display copy is model text. A model can write misleading args. The page and the email
  mark the args as agent text, and the hash binds the run to exactly what was shown.
- R6. An inbox whose principal is a service account gets no deferral at all: each Defer is a
  Deny with `APPROVAL_NO_APPROVER` (D8). An agent of such an inbox cannot do a call that a policy
  defers. Until IAM sends `principal_kind`, this is true for every inbox (C24).
- R7. Every non-host event whose own `threadid` is the deferred thread supersedes (C15). So an
  unrelated automated event that names the thread cancels the open calls. An event of a
  predecessor thread is parked until the thread resumes (ADR (f)). An event with no `threadid`
  cancels nothing: it starts a new thread, and the old thread waits until a decision or the
  expiry. A user who means "cancel that" but sends no `threadid`, or the `threadid` of an older
  thread, therefore does not cancel.
- R8. The resolution step adds one short transaction to each claim of a deferred thread.
- R9. Self-approval through a stored IdP credential (a residual risk of D1, coordinator's call
  C42). C13 refuses API keys. But an inbox principal can put an IdP refresh token of their own
  account into the credential vault (SMA-794). An agent with an egress tool to the IdP token
  endpoint could then get an OIDC access token of the principal and call the reply route as
  that user. The agent would approve its own call. SMA-795 adds no code against this, because D1
  is accepted and the fix is outside this issue. Two mitigation options for the follow-up issue
  of §10: (a) the egress proxy refuses the agent host's own origins, and the IdP token endpoint,
  as egress hosts and as credential hosts; (b) the reply endpoint requires that the OIDC token
  was issued to the console client, checked through the `azp` (client id) claim in an IAM
  introspection field. Option (b) is an IAM contract change. SMA-954 builds option (b) and closes
  the cookie path. See `2026-12-17-sma-954-approval-client-binding-design.md`.
- R10. The parked events keep a `not_before` in the future. A thread whose timer is lost and
  whose events are all parked ends only when a parked event comes due at the earliest
  `expires_at` (§6.11, Parking item 5). This is the TTL, so the delay is bounded.

## 10. Order of work and the PR split

**PR 1** (Rust, contracts, the IAM field, the chart documentation, the README) on a branch with
no key, for example `feature/deferred-approvals-host`. Its title, body, commit subjects and commit
bodies do not contain the issue key; they name the issue by its title (D7, C30). This spec and
the plan go into PR 1. Their path and text contain the key, which is accepted, because Linear
reads titles, bodies, commits and branch names. After PR 1 merges, the coordinator checks SMA-795
in Linear and moves it back to In Progress if it closed.

1. Core: the state machine with `Decision`, `ResolutionOutcome`, `PendingToolCall`, `ids.rs`
   `PendingCallId`, the pure planner (C44), the event classifier (C34), the approval issuer port
   (C37), the RFC 8785 module and the number rule, `RunClass::Deferred`,
   `RunStatus::{Waiting, Skipped}`, `OutboxPayload::ApprovalRequest`, the `Timer` field. Unit
   tests and property tests.
2. Contracts: `ApprovalRequest`, `ApprovalDecision`, `ApprovalDecisionKind`,
   `TimerFired.deferral_id`, `ApprovalService`, `CheckAgentPrincipalResponse.principal_kind`, the
   four error reasons, the error registry rows, `AGENT_DECISION_BASIS_APPROVAL` and
   `approver_prn` (C41) with the `paigasus-gateway-core` mapping. IAM fills `principal_kind`
   (`paigasus-iam/src/application/agent_principals.rs`, `adapters/grpc/authz.rs`), UNSPECIFIED
   when `in_org` is false (C47).
   `contracts:generate` regenerates the Rust, Python and TypeScript bindings in this PR (the
   codegen-drift gate).
3. Migration m0013 (with `inbox_event.parked_on`), the `REQUIRED_MIGRATION` change, and the
   README rollback block with its schema test (C40).
4. The permission mapping, the preconditions inside the decider (C41), `run_context` with
   deferral on.
5. `RunEnd::Deferred`, `classify.rs`, the defer commit (§6.4), the expiry timer insert, the
   outbox payload, the email text and the webhook data.
6. The token module, `ApprovalsConfig`, the reply endpoint on HTTP and gRPC.
7. The claim changes (parking C33, liveness, dead events), the classification (C34), the
   resolution step, the tool wrapper (C54), the resume input, the resolving commit, the
   thread-close helper and its callers, `ArchiveAgent` (C43), §6.12.
8. Metrics with priming, logs, `main.rs` wiring, README, `agent-host.toml.example`.

**Follow-up issue (not in SMA-795):** the self-approval mitigation of R9 (C42). The coordinator
opens it with the two options of R9.

**PR 2** (stacked on PR 1, branch `feature/sma-795-deferred-tool-calls-pause-run-request`): the
SDK agents client, the gateway-console page (§6.16), `agentHost.grpcPort` and
`PAIGASUS_AGENTS_GRPC_URL` in the chart with the fixture re-sync and the golden files (§6.18).

## 11. Tests

The Postgres tests are Docker-gated like the other stores. Fault injection uses the existing
`FaultPoint` (`paigasus-agent-host-core/src/fault.rs:9-13`). The existing stage `AfterRun`
(reached at `application/worker/run.rs:359`, after `Runner::run` and before the run commit) is
the point "after the tool and before the commit", so no new stage is needed there. One new
stage, `AfterExecutingMarker`, follows the marker commit.

**The done-when test (end to end, Postgres, scripted model).** A test tool of tier
`ExternalWrite` counts each run in a table. The default policy defers it.

1. Worker A claims a user event. The scripted model calls the tool. The run ends `deferred`.
   Assert: one `open` row, `thread.open_deferral`, one active system timer, one approval request
   in the outbox with `pacing_exempt`, the tool count 0, and worker A is free for the next claim.
2. Set `thread.last_run_at` and the row's `created_at` back by 25 hours (the database clock
   decides the rest). Stop worker A.
3. Approve through `POST /v1/approvals/{token}` as the inbox principal (a fake IAM).
4. Worker B, a new pool on the same database, claims the decision event. It resumes the same
   thread (no new thread, A6). The tool count is 1. The model gets the tool result and finishes.
   The row is `resolved` with outcome `executed`. The timer is `cancelled`. `open_deferral` is
   false.
5. Replay the same decision event id and post the same approval again. The tool count stays 1.

**Crash safety (D4).**

- A fault at `AfterExecutingMarker`: the next run gives outcome unknown, and the tool count is 0.
- A fault at `AfterRun` on a resuming run: the next run gives outcome unknown, and the tool count
  stays 1.
- The run commit of a resuming run lands, and the test then forces `CommitError::OutcomeUnknown`
  to the worker (the commit landed, the worker does not know it). The worker drops the claim.
  The decision event is `done`. The test then inserts a second decision event with a new `ce_id`
  for the same row. The next claim classifies it as a trigger, finds no live row, and the run is
  `skipped`. The tool count stays 1.
- A marker commit that fails (a forced error in `commit_or_poison`): `Runner::run` does not start,
  and the tool count is 0 (C57).
- Two worker pools race on one inbox with a decision event: the tool count is 1.
- Mutation check: remove the marker `UPDATE`. The crash test must fail (the tool runs twice).
- Mutation check: remove the open-deferral term of the liveness rule. The done-when test must
  fail (a fresh thread after 25 hours).
- Mutation check: remove the parking step. The parking tests below must fail.

**Replies.**

- A duplicate approve by the same principal: 200 both times, one event.
- Approve, then deny: the deny gets 409 `approval-closed`.
- Two concurrent replies: exactly one `UPDATE` wins, one event row.
- A reply after `expires_at` to a row with no decision: 410, no event. A reply after `expires_at`
  to a decided row: 200 for the same decision, 409 for another decision.
- Wrong approver: another OIDC user of the same org with a valid token gets 403, and the row stays
  `open` (D1).
- A forwarded link: a second user opens the page and posts the token: 403. The inbox principal
  can still approve after that.
- An API key of the inbox principal: 403 (C13).
- A token with one changed byte, a token from another row, a token signed with another key, a
  bad format: 404 each, with the same body. A token under the previous key verifies.
- No log line or metric holds the token (a capture-the-logs test).

**Expiry, supersede and waiting.**

- Expiry: the system timer fires, the next run gives "approval expired", and the tool count is 0.
  An overdue row with a lost timer expires in step 3 when another trigger arrives.
- The timer insert ignores `timers.min_follow_up_delay_secs` and `max_horizon_days`, and the
  agent caps do not count it.
- Supersede: a user message whose `threadid` is the deferred thread resolves every open call as
  superseded and runs the model with the message after the denial results.
- No supersede by a predecessor (ADR (f)): a user message whose `threadid` names a predecessor of
  the deferred thread is parked. The open calls stay open. After the approval, the thread
  resumes, and the parked message runs after the tool result.
- No supersede: a user message with no `threadid` starts a new thread. The deferred thread keeps
  its open calls, and a later approval still resumes it.
- Parking (B1): an agent timer event is the OLDEST pending event of the inbox, on a deferred
  thread. A later user event of another thread is claimed and runs at once. The timer event gets
  `parked_on` and a future `not_before`, and it keeps its `attempts`. After the approval, the
  resolving commit unparks it, and it runs in the next claim.
- Parking (B1): an inbox whose only pending events are parked is not selected by
  `CANDIDATES_SQL`, and `acquire_next` returns no lease for it.
- A parked event that comes due while a row of its thread is overdue wakes the thread, and the
  overdue row expires (Parking item 5).
- Two calls in one turn: approve one. The run is `waiting`, the model is not called, and the event
  is `done`. Approve the second. The thread resumes with both results.
- A trigger on a thread with no open deferral (C34): a decision event for a resolved row, alone
  in the batch, gives `skipped`; together with a user event, the user event runs and the model
  input holds no trigger.
- Two threads of one inbox each wait: an approval of thread 1 resumes only thread 1 (G7).
- A late expiry event after an approval: the run is `skipped`.

**Preconditions and data rules.**

- A number over 2^53 in the args: Deny with `APPROVAL_UNHASHABLE`, nothing deferred.
- No delivery channel: Deny with `APPROVAL_NO_CHANNEL`. The open-call limit: Deny with
  `APPROVAL_LIMIT`.
- No `[approvals]` section: Defer stays a Deny with `APPROVAL_NEEDED` (the SMA-793 tests stay
  green).
- The re-check on resume after the principal removed every channel: the approved call still runs
  (C4).
- A changed `ToolDeferred` args row (a test that edits the session row): the hash check refuses
  the call (A9).
- `InvalidResume`: the thread closes, the rows are `abandoned`, the next user event starts a
  successor thread.
- The thread-close cleanup (C35), once per caller: a resuming run that ends with
  `ContextLengthExceeded`, a hash mismatch, a dead event and `ArchiveAgent`. Each leaves no live
  row, no active expiry timer, `open_deferral = false` and no parked event.
- `ArchiveAgent` (C43): the rows of the agent's deferred threads are `abandoned`, and the reply
  endpoint answers 409 `approval-closed` for one of them.
- A resume on a replica with no `[approvals]` (C39): the decision was made through a replica
  with the section. A worker of a pool with no `[approvals]` claims the event and resumes the
  thread, and the tool count is 1. A new Defer in that run is a Deny with `APPROVAL_NEEDED`.
- The manual rollback of m0013 (C40): the README block runs on a database with an open
  deferral, and `up` applies m0013 again after it.
- Dead events (C28): a resume that fails deterministically `max_attempts` times. The claim moves
  its events to `dead` and, in the same transaction, abandons the rows, cancels the timers,
  clears `open_deferral` and closes the thread. The tool count stays 0. The next event that
  names the thread goes to a successor thread. Mutation check: remove the dead-event step, and the
  test must fail.
- A principal change (C27): approve, then make the fake IAM answer `active = false` for the
  principal. The resuming run fails at run start, no marker is written, the tool count is 0, and
  after `max_attempts` the rows are `abandoned`.
- A user of another org with the same principal PRN shape and a valid token gets 403 (C47), on
  GET and on POST.
- The decision record (C41): a failed precondition records `deny` with its reason code, not
  `defer`; an approved call on re-check records `allow` with basis `APPROVAL` and the approver
  PRN; the gateway-core mapping round-trips the new basis.
- The C4 multiset: two calls with the same `(tool, args)` in one resumed run, one approved. The
  first call meets no precondition; the second meets them all.
- The principal kind (D8), with a fake IAM: `PRINCIPAL_KIND_SERVICE_ACCOUNT` gives a Deny with
  `APPROVAL_NO_APPROVER` and no row; `PRINCIPAL_KIND_UNSPECIFIED` (an older IAM) gives the same
  Deny; `PRINCIPAL_KIND_USER` defers. An IAM error at run start fails the run as transient, and
  nothing defers. The `IamClient` maps the new field into `PrincipalStanding`
  (`principal_check.rs` tests). IAM: `CheckAgentPrincipal` returns the stored kind for a user and
  for a service account, and `PRINCIPAL_KIND_UNSPECIFIED` for a principal that is not in the org
  (C47).
- Batch marker (C29): a turn with two approved calls and a fault at `AfterExecutingMarker`. The
  next run gives "outcome unknown" for both, and both tool counts are 0.
- No raw args anywhere: the raw args of a test call hold a known secret and a marker. The display
  copy that the redaction gives replaces the secret with `[REDACTED]` and does not hold the
  marker. The secret and the marker are absent from the row, the outbox payload, the email body,
  the webhook data, the API response and the logs. Each of them exists only in `session_event`.
  The outbox payload and the email body hold the display copy, not the raw args. Non-secret text
  that the display copy keeps can show in these places, because they export the display copy
  (§6.5).
- RFC 8785: the Appendix B number vectors, key order by UTF-16 code units, and a stable hash for
  one value with two key orders.
- The stored form (C46), against a real Postgres: args with `1.0`, `1e2`, a duplicate key and a
  U+0000 go through the session write and back from `jsonb`. The hash at the defer commit equals
  the hash at the resolution step.
- The planner (C44): property tests over random rows and batches. No transition leaves the table
  of §6.2, `decision` never changes, and a batch with a superseding event leaves no `open` row.
- One clock (C37): with a fixed clock port, the row, the timer, the MAC input and the email body
  hold the same `expires_at`, a whole second.
- The tool wrapper (C54): an approved call that the re-check denies resolves as `refused`; an
  approved call that runs resolves as `executed`.
- No empty user message (C55): a resume with no rendered event stores no `user_message`.
- The `kind` label (C48) and the priming of every new counter series at boot.
- Proto3 JSON: descriptor tests for `ApprovalRequest`, `ApprovalDecision` and the new
  `TimerFired` field, as for `TimerFired` today.
- The webhook signature verifies, and the email headers and body match §6.8.
- Compaction still refuses a thread with an open deferral (the existing test stays green).
- `the_sidecar_waits_for_the_last_migration` passes with m0013.

**PR 2.** The SDK tests of §6.16. A test that no log line of the page or its action holds the
token (C50). The page: each of the four error answers, the approve and deny
action, a user with no gateway role and no scope who still sees the page (C31), and the sign-in
redirect that returns to `/gateway/approvals/<token>` on both paths: no cookie (the middleware)
and a stale cookie (`requireSession` with `returnTo`). The chart: `helm-render` with and without
`agentHost.grpcPort`, the re-synced `leaked-value` fixture and the golden files.

## 12. Open questions

None. Revision 3 answers Q8 of revision 2 with C43: `ArchiveAgent` cleans up the deferred
threads of the agent, because the dead-event path never runs for an archived agent.
