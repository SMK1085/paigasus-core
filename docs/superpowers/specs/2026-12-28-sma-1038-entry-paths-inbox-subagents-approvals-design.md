# SMA-1038, part 2: entry paths, external agents on the inbox, subagent calls and approvals

- **Issue:** SMA-1038. Part 0 of SMA-1037.
- **Date:** 2026-12-28
- **Status:** approved at Gate 1 on 2026-12-28. The words of the owner, as the coordinator of the
  work gave them: "yes approved, go ahead with the PR, ADR and Linear issues". The coordinator states
  that the approval covers each recommendation of this text. Each reason in this text is the reason
  of the author, unless a line quotes the owner.
  Sven decided the model of section 1 before that.
- **Part 1:** `2026-12-28-sma-1038-external-agents-design.md` has the registry, the gateway route
  for live calls and the first slice. This document builds on it and does not repeat it. "Part 1,
  8.3" means section 8.3 of that document.
- **ADR:** ADR-0034, https://app.notion.com/p/444830e8fbaa810e85fffd704bd8b3ed . `2026-12-28-sma-1038-adr-0034-draft.md` has the text as it was
  at Gate 1.
- **Code base:** paigasus-core at `9b61d7e2`, paigasus-helikon at `6ced66e5`

Labels:

- **[Sven]** is a decision by Sven, in his words or by a clear statement to the coordinator.
- **[Call]** is a decision by the author. It is open to correction at Gate 1.
- **[Approved]** is a [Call] that Sven approved at Gate 1 on 2026-12-28. The reason in the text is
  the reason of the author, not of the owner.
- **[Read]** is a fact read in the source on 2026-12-28. Nobody ran the code.
- **[Measured]** is a result of a run in SMA-1065: the spike findings
  (`2026-12-28-sma-1065-spike-findings.md`) or the delegation check
  (`2026-12-28-sma-1065-delegation-check-findings.md`). "Read in code" in such a line means that no run shows it.

Paths: `H` = `rs/crates/services/paigasus-agent-host/src`, `I` =
`rs/crates/services/paigasus-iam/src`, `IC` = `rs/crates/libs/paigasus-iam-core/src`.

## 1. What the owner decided

**[Sven]**, as the coordinator gave it on 2026-12-28:

- O1. Background jobs, schedules and events use the inbox and the outbox of the agent host. The
  direct gateway path is for live calls, such as the console.
- O2. An agent has a set of permitted entry paths: `interactive`, `agent_call`, `inbox`. The
  default is deny. There is no fixed agent type. Each run records its path.
- O3. An external agent on the inbox has a run kind of its own in the worker, not `AgentRunner`. An
  interrupted remote run ends as "unknown", with no automatic retry.
- O4. Subagent calls: IAM must permit the user (live) or the inbox principal (no user present). If
  that principal cannot use agent B, agent A gets the IAM denial. A is checked too.
- O5. Permissions are for each agent, also for a person. The invoke action has the agent as its
  resource. This is in the first slice.
- O6. If B needs an approval: on a live run it goes back to the user of A. On a run with no user it
  goes out through the outbox, and the decision comes back through the inbox.
- O7. Depth 1 in the first version. If the user closes the console, the approval stays open until
  it expires.
- O8. One approval system: one page and one set of rules, for hosted runs and external inbox runs.
  Two tables at first are accepted. This also closes the gap for hosted agents whose inbox belongs
  to a service account.
- O9. On a live run, the console shows the stored request of the platform. A cannot change it or
  decide. The live wait is about 2 minutes, then A gets "pending".

The words of the owner for O4 and O6: "if a user has access to agent A but not B, A should not be
able to call agent B with an IAM deny result. If a user has access to both and agent B (the
subagent) needs an approval than we need a way to surface this to A which in turn gets it from the
user", and "That only applies if agent A is user-facing, if it is not, e.g. a schedule we need the
inbox/outbox pattern."

This replaces the earlier design, in which a background job called the gateway, polled for a
decision and sent the resume.

## 2. Where the code does not permit a decision as written

Each line is a fact of the code today and the work that the decision needs. None of them stops a
decision.

| Decision | The code today **[Read]** | What is necessary |
|---|---|---|
| O5: the agent is the resource of the invoke action | IAM knows four resource types: Root, Organization, Team, Project (`IC/authz/schema.rs:14-18`, `IC/tenancy.rs:146-153`). An agent PRN exists only in the agent host. `IsAuthorized` on an agent PRN gives an internal error, not a denial (`I/adapters/persistence/pg_entity_slice.rs:172`). A role grant has only these four scopes (`IC/authz/model.rs:104-118`). | A new resource type in IAM, a rule for its parent org, and a role grant with the scope of one agent. Part 1, 6.4 has the design. It is a new issue in the first slice. |
| O4: IAM decides for a principal that is not the caller | It works, but the caller needs `ListRoleGrants` on the resource (`I/application/authorize.rs:128-133`). No narrow action exists. | A narrow action for the gateway and the agent host (4.2). |
| O4, O2: the path and "no user present" as an input of a decision | A request with a context that is not empty gets a denial: the Cedar schema declares no context for an action (`IC/authz/engine.rs:109-114`; the reading of one search agent). No context key is in use. | The schema declares the context of the invoke action (4.3). |
| O4: "A is checked too" | IAM has two kinds of principal: user and service account (`IC/principal.rs:10-13`). An agent has no identity in IAM. A hosted agent has no service account of its own. | For an external A: its registered service account (part 1, 5.4). For a hosted A: a list of permitted callees in the agent record, not an IAM decision (7.3). |
| O3: a run kind of its own | The worker has one runner behind a trait (`H/application/worker/ports.rs:221`), wired to Helikon (`H/main.rs:601`). The agent record has no kind. The worker takes only inboxes of agents whose model the host serves (`active_agent_join!`). Admission checks the model too (`H/application/agents/mod.rs:331`). The run timeout is inside the Helikon runner. | A runner that selects by kind, and changes at each of these places (5.2). |
| O3: "unknown", with no automatic retry | No run status "unknown" exists (`paigasus-agent-host-core/src/run.rs:21`). After a crash or a lost lease, nothing is written, the events stay pending, and a new run takes them: up to 5 attempts (`claim.max_attempts`). No end "fail and never retry" exists for a crash. | A durable mark before the call to the agent, and a rule at the claim (5.3). The nearest code is the `executing` mark of an approved tool call, which gives `outcome_unknown`. |
| O6, detached call: the call is in the commit of A | The run commit writes session rows, memory, outbox messages, deferrals and timers in one transaction (`H/adapters/persistence/run_commit/commit.rs:195-339`). It cannot insert an inbox event, and it refuses a timer for a different inbox (`commit.rs:379`). | An insert of an inbox event for a different inbox in the commit (7.3). |
| O6: the request goes out through the outbox when no user is the inbox principal | The gate denies when the inbox principal is not a user (`H/adapters/approvals/gate.rs:206-209`). The outbox sends only to the channels of the inbox principal (`run_commit/outbox.rs`). Only the inbox principal can decide (`H/application/approvals.rs:720`). | The approver rule `role`, a list of receivers, and a second rule for who decides (6.2). The schema permits a different receiver: `outbox_message.principal_id` has no foreign key. |
| O1: an external agent has an inbox | An inbox is made only by `CreateInbox`, never by an event. Part 1 planned a foreign key that forbids an inbox for an external agent. | The foreign key stays in the first slice, marked as temporary. The inbox issue removes it (5.2). |
| O6, live: the agent host runs an agent and returns the result | No RPC submits an event and waits for the run. | Not necessary in the first version: a hosted agent is not a callee on a live run (7.1). |

## 3. Entry paths

An entry path says how a run of an agent starts.

| | `interactive` | `agent_call` | `inbox` |
|---|---|---|---|
| Who starts the run | A client with a credential of its own, on the gateway route of part 1, 8 | Agent A, during a run of its own | An event, a schedule or a timer in the inbox of the agent host |
| The subject (whose rights) | The caller | The subject of the run of A: the user of a live run, or the inbox principal | The inbox principal |
| How the call gets to an external agent | The gateway | The gateway (live), or the worker through the gateway (no user) | The worker, through the gateway |
| Where an approval request goes | To the person on the run | Live: to the user of A, in the console. No user: the outbox. | The outbox |
| Where the decision comes back | The person, to the agent host | Live: the user, to the agent host. No user: the inbox. | The inbox |
| The approval row | `agent_interrupt_approval` | Live: `agent_interrupt_approval`. No user: `pending_tool_call`. | `pending_tool_call` |

Rules:

- **The field.** `agent_external.entry_paths` is a set of the three names. The default is empty, so
  a new agent accepts no call until an admin selects a path. A change needs `ManageExternalAgents`,
  goes into the change record, and increases `route_generation`. The route answer holds the set.
- **A hosted agent** runs only from the inbox today **[Read]**. Its set is `{inbox}` by rule, with no
  column. A column for hosted agents comes with the first second path for them (7.3) **[Call]**.
- **The check.** The service that starts a run checks the path before each other step: the gateway
  for `interactive` and `agent_call`, the worker for `inbox`. A path that is not in the set gives
  the same answer as an unknown label.
- **The record.** Each run holds its path: the call record of the gateway (part 1, 11.3), the run
  row of the agent host, and each approval row.
- **The thread.** The path is a part of the thread hash (part 1, 8.4). So a thread of one path is
  never a thread of a different path.
- **No type.** An agent can have each combination. The paths that an agent has say what it is.
- **`agent_call` has one more condition:** the conformance step of 9.1.
- **The first slice** has only `interactive`. The other two names are reserved values that the
  registration refuses until their issues exist.

A caller with an API key can use `interactive`. That is a live call of an application. A job that
needs an approval, a schedule or a retry belongs on `inbox` **[Sven]** (O1).

## 4. Permissions

### 4.1 The right on one agent

The action is `InvokeAgent`, and its resource is the agent. Part 1, 6.4 has the design, because the
first slice needs it. A role at the org permits each agent of the org. A role at one agent permits
that agent.

### 4.2 A decision for a principal that is not the caller

A subagent call and an inbox run need "can principal S invoke agent B", asked by the gateway or by
the agent host.

- A new IAM action `CheckAgentInvoke`. A caller that holds it at Root can ask `IsAuthorized` for a
  different principal, only for the action `InvokeAgent`. The rule at
  `I/application/authorize.rs:128-133` gets this second case. `ListRoleGrants` is not given to the
  gateway: it permits the question for each action.
- The role `agent_gateway` holds it at Root, because one gateway serves each org. The role
  `agent_host` holds it at the org: that role has only the scope of an org **[Read]**
  (`roles.rs:416-419`), and the action is checked on the org of the agent.
- Each decision is fresh. IAM keeps a decision for at most 30 s **[Read]**
  (`decision_cache_ttl_secs`), so a removed right applies after at most that time.

### 4.3 The context of a decision

The Cedar schema declares a context for `InvokeAgent`. Each attribute is text and optional, because
the wire type is a map of text to text and each value arrives as text **[Read]**
(`I/adapters/grpc/authz.rs:266`):

- `entry_path`: `interactive`, `agent_call` or `inbox`
- `attended`: `true` when a person is on the run, `false` when not
- `via_agent`: the id of the calling agent

A policy such as "no call with no person" or "agent B only as a subagent of A" is then possible.
Only the operator of the platform can write a policy today: `PutPolicy` needs Root **[Read]**. A
policy screen for an org is not in this design. The starter roles do not read the context. **The declaration is in the first slice [Call]**,
with `entry_path = interactive`, because the gateway sends the context from its first release, and a
request with a context that the schema does not know is denied today.

### 4.4 The two checks of a subagent call

A call from A to B passes only when both are permitted **[Sven]** (O4):

1. **The subject:** `IsAuthorized(principal = subject, InvokeAgent, resource = B, context)`.
2. **The calling agent:**
   - External A: `IsAuthorized` for the registered service account of A (part 1, 5.4), with the
     credential of A itself, for the action **`CallAgentAsAgent`** on B. So that service account is
     now an input of an authorization decision. The action is not `InvokeAgent`: a grant of
     `InvokeAgent` would also let A call the live route of B with its own key, with no check of the
     user, no tool server and no depth limit. A new role `agent_caller` holds `CallAgentAsAgent`,
     with the scope of an org or of one agent. No route accepts this action alone.
   - Hosted A: B must be in the list `callable_agents` of the record of A. A person with
     `ManageAgents` sets it. This is a check in the agent host, not an IAM decision, because a hosted
     agent has no identity in IAM.

A refusal of 1 gives A the result `agent-call-denied: the user has no right on this agent`. A
refusal of 2 gives `agent-call-denied: this agent cannot call that agent`. Each is a normal tool
result with an error mark.

## 5. An external agent on the inbox

### 5.1 The flow

1. An admin adds `inbox` to the paths of the external agent B, and makes an inbox for (B, P) with
   `CreateInbox`. P is a user or a service account. `CheckPrincipalBind` guards it, as today.
2. An event, a schedule or a timer enters the inbox. The worker claims the thread.
3. The worker checks P with `CheckAgentPrincipal`, as today, and the right of P on B (4.2).
4. The worker runs the kind `remote`: it calls the gateway, and the gateway calls B over AG-UI.
5. The gateway reads the stream to its end and gives the worker the result: finished with the final
   text, an error, or an interrupt that it read in the approval format of B (6.4).
6. The commit writes the run, and for a finished run an outbox message with the final text to P
   **[Call]**. An external agent has no `send_message` tool, so the final text is its message.

The agent host makes no call to a tenant URL (part 1, anti-goals). The gateway has the address
rules and the credential of B.

**The call from the worker to the gateway.** A new route, `POST /agents/inbox-run`, with the agent
PRN, the subject P, the thread id of the inbox, the event text and a run id.

- The caller is the agent host, with its gateway API key **[Read: `gateway.api_key_file`]**. It
  needs the new action `RunAgentForInbox` on the org of the agent. The role `agent_host` holds it,
  with the scope of an org. So a key of one agent host does not reach a second org.
- The gateway checks: the action, the path `inbox` in the route, and the right of P on B (4.2)
  again. It trusts the agent host for the statement "this run is for P".
- **What a stolen key of the agent host can do.** In its org, it can start a run of each agent with
  the path `inbox`, for each principal P that has a right on that agent, with a thread and a text
  that the thief selects. The second check limits P and nothing more.
- **A request id is used one time.** Each request holds an id of its own and a deadline. A run and
  a later resume or deny resume of that run have different request ids. The gateway keeps each id in
  Redis until the deadline is past, and refuses a second request with that id and each request after
  its deadline. With Redis down, the route refuses. The deadline limits when a call starts, not
  when it ends. So the wait of 5.3 counts from the deadline.
- The thread id for B is the hash of part 1, 8.4 with the path tag `inbox`, the org, P, the agent id
  and the thread id of the inbox.
- The body rules and the event rules of part 1, 8.3 apply. The worker sends one user message.

### 5.2 Changes in the agent host

- **The runner.** A runner that selects by `agent.kind`: `hosted` gives the Helikon runner, and
  `external` gives the remote runner. The trait exists **[Read]**.
- **The inbox query.** `active_agent_join!` and the admission check select by model **[Read]**. An
  external agent has no model. They get a second branch for the kind `external` with the path
  `inbox`.
- **The time limit.** The remote runner has its own limit, `run.remote_timeout_secs`, default 300.
  The Helikon runner has its limit inside **[Read]**.
- **Not for a remote run:** memory, timers of the agent, the sandbox, compaction, the tool policy
  of the host and the model credential. The session rows hold the event and the final text only.
  The history is in the store of the agent.
- **The foreign key of part 1, 5.5.** The first slice makes it, with the note "temporary". This
  issue removes the constant column and the key, and replaces them by the path check in
  `CreateInbox`. Each statement that part 1, 5.5 lists as "safe because it goes through an inbox"
  must then name the kind or work for the two kinds. The list there is the review list. The egress
  proxy statement is one of them.

### 5.3 "Unknown", with no automatic retry

An AG-UI run cannot be sent two times with no risk: on Strands (a sync tool) and on LangGraph, a
closed connection does not stop a tool, and it runs to its end **[Measured]**. Helikon stops.

- **The mark.** Before the worker sends the call, it writes a time to a new column
  `run.remote_sent_at`, in a transaction of its own, with the condition that its lease token is
  still the current one. Only then it calls the gateway. The mark is a column and not a run status:
  the commit and the claim need the status `running` **[Read]** (`commit.rs:69`, `claim.rs:66`).
- **After the mark, each end of the run is final.** Its events are set to done, and no path sets
  them back to pending. This is a change at each end path of the worker **[Read]**, which today lets
  the events run again: a shutdown, so each rolling deploy (`discarded`, `run.rs:647`), a cancel and
  a failed commit (`transient`, `run.rs:675`, `:765`), and a deterministic failure with a backoff
  (`commit.rs:334`).
  - A run whose result the worker has is committed with that result.
  - Each other end after the mark is the new status `unknown`, with an outbox message to P: "The run
    of agent B was interrupted. Its result is not known."
- **The claim.** A claim that finds a run of that thread with the mark and no end does not run
  again. It ends that run as `unknown`, as above.
- **A worker that lost its lease.** The mark needs the current lease token, so a worker with an old
  lease cannot write it. A worker that has the mark and then stalls can send late: the gateway
  refuses a request id a second time and after its deadline (5.1). That is the fence.
- **A failure before the mark** is a normal transient failure, with the retry of today.
- **A failure that the gateway reports before it sent a byte to B** is the one case that runs again
  after the mark: the worker removes the mark in the same transaction as the transient end. The
  gateway says which case it is. A refusal for a used request id or for a deadline that is past is
  not this case: it always gives `unknown`.
- **Events with no attempt left.** The claim sets events with no attempt left to `dead` before it
  looks at threads **[Read]** (`lease_store/claim.rs:241-251`), and an operator can replay a dead
  event. So the claim ends marked runs of an inbox as `unknown`, with the message to P, before that
  step.
- **After `unknown`, the thread waits.** The next event of that thread does not run before the
  deadline of the last request of the old run plus `run.remote_hold_secs`, default 300. The row
  holds that deadline with the mark. A stalled worker can send until the deadline, and the tool of
  that call can then still run. The hold does not cover a tool that runs longer than the hold.
- This is new behaviour. Today a crash leaves the run row in "running" and the events pending, and
  a new run takes them, up to 5 times **[Read]**. The status `unknown` and the end with no retry do
  not exist.

### 5.4 An approval on an inbox run

Step 5 returns an interrupt. Then:

1. The run ends as `deferred`. The commit writes one row in `pending_tool_call` for each call, the
   deferral, the expiry timer and the outbox message, as for a hosted agent. The row has
   `enforcement = agent` (6.1).
2. The approver decides (6.2). The decision and the inbox event `agents.approval.decision` are one
   transaction, as today **[Read]**.
3. The worker claims the thread and starts a resume run. It sets the rows to `executing` first, as
   for a hosted call. Then it sends only the ids of the approval rows to the gateway. **The gateway
   reads the stored decisions from the agent host itself,** with its own credential, and builds the
   resume in the format of B (6.4). So a stolen key of the agent host cannot state a decision.
4. A crash after `executing` gives `outcome_unknown`, as for a hosted call. The approved call does
   not run a second time. The thread of B then has an interrupt that nobody answers: the rule of 6.6
   applies.
5. **When the gate refuses.** The gate of a hosted agent refuses before the call: no channel, or
   the limit of open rows **[Read]** (`gate.rs:203-219`). An interrupt of an external agent exists
   at B already. So for a refusal, the agent host stores the rows with the decision "deny" and the
   decider "the gate", with the reason of the refusal. The worker then asks the gateway at once for
   the resume, with the row ids and a request id of its own. The gateway reads these stored
   decisions as it reads each other one (step 3), so the source of a deny is the same. The run ends
   with that result.

Nothing waits in memory between step 1 and step 3: only rows.

## 6. Approvals: one system

### 6.1 One service, two tables

**[Sven]** (O8). One `ApprovalService`, one decision RPC, one approvals page, one set of states, one
set of rules for an approver (SMA-954), one hash function and one redaction.

| | `pending_tool_call` (exists, `m0013`) | `agent_interrupt_approval` (new) |
|---|---|---|
| For | A run from the inbox: hosted and external | A live run: `interactive`, and `agent_call` with a user |
| Why | The row needs an inbox, a thread and a run of the host | A live run has none of them |

New fields in the two tables:

- `entry_path`
- `subject_prn`: whose run it is
- `approver_rule`: `subject` or `role` (6.2)
- `enforcement`: `host` (the host runs the tool and compares the hash before the call) or `agent`
  (an external agent runs it, and nothing compares the hash)
- `root_run_id`, and for an agent call the calling agent

One table for all is possible later. It needs the three foreign keys of `pending_tool_call` to
permit null, and a migration of open rows.

### 6.2 Who approves

| Run | Approver | How the approver learns of it |
|---|---|---|
| `interactive`, the caller is a person in the console | That person (`subject`) | The call page |
| `interactive`, each other caller | Nobody. The interrupt cannot be resumed (6.5). | Not applicable |
| `agent_call`, live, the subject is a person | That person (`subject`). A person with the approver role cannot decide it. | A card in the console (section 8) |
| `agent_call`, live, the subject is not a person in the console | Nobody. The gateway stores no row, sends "deny" for each call to B at once, and returns the error result `agent-approval-needs-inbox`. | Not applicable |
| `inbox`, P is a user | P (`subject`), as today | The outbox, as today |
| `inbox`, P is a service account | A person with the new role `agent_approver` at the org (`role`) | The outbox, to each holder of the role who has a channel |
| `agent_call` with no user | The rule of the inbox of the run that asks | The outbox |

- The rules of SMA-954 apply to each decision: an OIDC user, a token of an approver client, no
  agent egress marker, a member of the org.
- **The role rule closes the gap for hosted agents [Sven]** (O8). Today the gate denies with no
  question when the inbox principal is a service account **[Read]** (`gate.rs:206-209`).
- **`agent_approver`** holds the new action `DecideAgentApprovals`, with the scope of an org. The
  right is checked at the time of the decision.
- **The receivers.** The agent host needs the holders of the role. `ListRoleGrants` is not the way:
  `agent_host` does not hold it, it answers each question on grants, and it is off when
  `authz.admin_enabled` is off **[Read]** (`roles.rs:306`, `grpc/authz.rs:389`). So IAM gets a narrow
  RPC, `ListAgentApprovers`, that returns only the principals who can `DecideAgentApprovals` in one
  org. It is a part of C1. The outbox insert gets a list of receivers. With no holder who has a
  channel, the gate denies, as it does today for a user with no channel. A platform admin who can
  decide through a Root grant is in the list only if the RPC returns Root holders: C1 decides it.
- **The role rule does not change the rules of SMA-954 for a user inbox.** There, only the inbox
  principal decides, as today. A holder of `agent_approver` cannot decide for a user inbox.
- **A person who controls the service account can approve its run, if that person holds
  `agent_approver` [Approved].** In a small org, one person has each role. The agent host asks IAM
  with `CheckPrincipalBind` at the decision, stores the answer in the row, and the page shows a
  warning. The alternative is a rule of two people, as a later switch.
- **The notification is in the first approval release [Approved].** For the inbox paths it is the
  outbox, which exists. Without it, an approval of a service-account inbox has no approver who knows
  of it.
- Each approver of the org sees the arguments of each service-account run. A later setting can name
  the approvers of one inbox.

### 6.3 What an approval of an external agent is worth

- For `enforcement = host`, the platform runs the tool and compares the arguments. The decision
  binds the call.
- For `enforcement = agent`, the tool name and the arguments come from the agent. Nothing compares
  them before the call. An agent with a defect, or a hostile agent, can show one call and run a
  different one, or run a tool with no interrupt. The page says: "The agent sent this request.
  Paigasus cannot check it, and cannot check what the agent runs after your decision."
- A control that an agent cannot go around needs the tool behind the MCP route.
- The agent needs a durable store for its threads. With state only in memory, a restart loses the
  interrupt **[Measured]**: the approver decided, and no tool ran.
- While an interrupt was open, the tool ran with the original arguments on Strands and LangGraph in
  each test that tried to change them **[Measured]**. That is evidence for two adapters, not a
  property that the platform enforces.

### 6.4 The approval format, and the resume that the gateway builds

The form of an interrupt and of its resume is different for each framework **[Measured]** (part 1,
section 15, P16). So:

- `agent_external.approval_format` is a field of the registration **[Approved]**: `none` (the
  default), `approved-flag` (the Strands adapter 1.2.0) or `decisions-list` (the LangGraph adapter
  0.2.0). An admin selects it. Detection only suggests a value in the console. The detected value
  never gets to the gateway.
- **The gateway builds each resume itself,** from stored decisions, with only "approve" and "deny".
  It never sends a `resume` of a caller, and never `edit` or `respond`. The resume run has the bound
  thread id, a run id, `messages: []` and the `resume` field. This body worked on Strands with a
  session manager and on LangGraph **[Measured]**.
- **Several calls in one run are one group.** One row for each call, with a position. The page
  shows the group in order, and a person decides each call. The gateway sends all decisions one
  time, in order. A part is never sent: Strands refuses it, and on LangGraph it blocks the interrupt
  **[Measured]**.
- **What each reader accepts.**
  - `approved-flag`: each entry of `outcome.interrupts[]` has the reason `tool_call`, a
    `toolCallId` and a `metadata.tool_name` (read in code by the spike).
  - `decisions-list`: exactly one `CUSTOM on_interrupt` event in the run, with `action_requests`
    and `review_configs` of equal length, and each `allowed_decisions` holds `approve` and `reject`
    (read in code by a reviewer, not measured).
- **Each other case fails closed, and it is visible.** The value `none`, a wrong selection, a form
  of a later adapter version, and an interrupt that is not a tool approval: the gateway stores no
  row, and the run ends with the error `agent-approval-format-unknown`. On the inbox, the run ends
  as failed with that reason, and P gets a message.
- This is an exception to "the gateway does not change the content of AG-UI". The gateway has a
  reader and a writer for each format. A framework with a new form has no approval until a gateway
  release.
- Helikon has no interrupt on AG-UI **[Measured]**. SMA-1067 must add one, in the form
  `approved-flag`.

### 6.5 The live approval of an `interactive` run

A person runs an external agent on the call page, and the run ends with an interrupt.

1. The gateway reads the interrupt and writes the group to the agent host (`OpenAgentApprovals`)
   before it sends the interrupt to the client. With no answer in 5 s, it sends a `RUN_ERROR` with
   `agent-approval-unavailable` and no interrupt.
2. The call page shows the stored request, and the person decides each call.
3. The page starts a run with `resume: [{"interruptId": "<approval id>", "payload": {"decisions":
   ["approve", "deny"]}}]`. The gateway sends the decisions, the bearer token of the person and the
   agent egress marker to the agent host (`DecideAndResumeAgentApproval`).
4. The agent host authenticates the person itself, applies the rules of SMA-954, checks that the
   person is the subject of the rows, writes the decisions and sets the rows to "resumed" in one
   conditional update. `decided_by` never comes from a field that the gateway fills.
5. The gateway builds the resume and sends it.

Rules:

- **Only a person in the console can resume [Call].** Only the agent host has `approver_clients`,
  so it decides if a caller is such a person. Each other caller on `interactive`, an API key or an
  OIDC token of a different client, gets 409 `agent-approval-needs-inbox` for a `resume`. A job
  that needs an approval uses the inbox. This replaces the poll route and the job rules of the
  earlier draft.
- **The setting `interrupt_approval`.** `human` is the default. With `caller`, the gateway passes
  the `resume` of each caller as it is, stores no row, and the caller is responsible. Only a person
  with `ManageExternalAgents` and `DecideAgentApprovals` can select `caller`, with an OIDC token of
  an approver client. It is for an application with a user interface of its own. It never applies
  to `agent_call` or `inbox`.
- **The key of a group** is (org, agent id, bound thread id, approval id, position). The gateway
  makes the approval id. No value of the agent or of the client is in the key: the client selects
  the `runId`, Strands interrupt ids can repeat, and LangGraph ignores the interrupt id
  **[Measured]**.
- **One resume for each group.** The conditional update has one winner, also with several gateway
  replicas. Two approvals at the same time ran the tool two times on LangGraph **[Measured]**.
- **One run for each thread at one time,** for an agent with `human` and a format. `BeginAgentRun`
  takes a lock in PostgreSQL and returns a run token. On the path `interactive`, a run with no
  `resume` sets each open group of the thread to "superseded" before it is sent. On `agent_call`, a
  call on a thread with an open group returns "pending" (section 8). Reason **[Measured]**: on LangGraph, an edited user
  message makes a new call, and the old approval then ran the new call.
- **The lock ends when the agent ended the run.** After a closed client or a limit, the lock stays
  for `approvals.thread_hold_secs`, default 300, because a tool ran about 18 s after a closed
  connection **[Measured]**.
- **A gateway replica that stops with a lock.** The lock is a row with an expiry time, not a
  session lock. `BeginAgentRun` sets the expiry to the maximum stream time plus the hold time, and
  the agent host frees an expired lock at the next `BeginAgentRun` of that thread. So a thread is
  blocked for at most that time after a crash of a replica.
- **Times.** `approvals.ttl_secs` (default 72 h **[Read]**) is the limit for the decision. No
  measured adapter has an expiry of its own (read in code).
- **A change of the URL or of the format** sets each open group of the agent to "superseded". The
  row holds a digest of the URL, and the gateway builds the resume in the format of the row.
- **A resume run that breaks after the first byte:** the rows stay "resumed", and the outcome is
  not known. LangGraph shows the interrupt again on the next run if the call did not run. Strands
  does not: the thread is lost.
- **The decision and the resume are two steps in the data.** A row goes from "open" to "decided" to
  "resumed". `DecideAndResumeAgentApproval` does the two for the call page. For a held subagent call
  (section 8), the person decides with `DecideAgentApproval`, and the waiting gateway reads the
  state with the long poll `WaitAgentApprovalDecision` and takes the resume with
  `ReleaseAgentResume`. The conditional update to "resumed" has one winner in each case.
- **The agent host is necessary** for each run on an agent with `human` and a format. The route
  cache does not cover it.

RPCs of `AgentRouteService` for this part: `BeginAgentRun`, `EndAgentRun`, `OpenAgentApprovals`,
`DecideAndResumeAgentApproval`, `WaitAgentApprovalDecision`, `GetAgentApprovalDecisions` (for 5.4),
`ReleaseAgentResume`, `ReportAgentResumeEnd`. Each needs the action `RecordAgentInterrupts` on
`agent_gateway`.

### 6.6 An interrupt that nobody answers

On Strands, a thread with an open interrupt refuses each run with no resume **[Measured]** (spike
findings, section 6: `PENDING_INTERRUPTS`). So an interrupt that gets no answer blocks its thread.

**Case 1: a stored group that did not run.** The group is "superseded", expired, cancelled, or
decided more than `approval_resume_secs` before.

- Before the gateway sends a run with no resume on that thread, it sends a resume with "deny" for
  each call of the group. It takes the group with the same conditional update as a normal resume, so
  a deny and an approval never go out for one group.
- The gateway reads the answer of the deny resume to its end. It is a full run of B.
- If that run ends with no interrupt, the gateway sends the new run.
- If it ends with a new interrupt, or the stream breaks, the thread is blocked (case 2), and the
  new run is not sent.

**Case 2: each other case.** The gateway sends no deny, because it has no stored group or the call
possibly ran:

- rows in `executing`, "resumed" or `outcome_unknown` with no known end
- an interrupt with no row: after `agent-approval-format-unknown`, after
  `agent-approval-unavailable`, or after a worker crash before the commit of the interrupt

The thread is then **blocked**: the agent host keeps a mark for the bound thread, and each run on it
gets the error `agent-thread-blocked`.

- On the live path, the client starts a new thread.
- On the inbox path, the worker uses a successor thread at B for the next event: the thread hash
  gets a counter that the inbox thread row holds. The history at B is lost, and P gets a message.
- No RPC opens a blocked thread again in the first version.

Not measured: a deny resume for a superseded group on each adapter, and a successor thread.

## 7. Subagent calls

### 7.1 Scope of the first version

- **Depth 1 [Sven]** (O7). A calls B. B cannot call C. The gateway and the agent host refuse a
  second level.
- **Live:** A is an external agent on `interactive`, and B is an external agent with the path
  `agent_call`. A hosted agent is not a callee on a live run in the first version **[Call]**: the
  agent host has no RPC that runs an agent and returns the result **[Read]**.
- **No user:** A runs from the inbox. B is a hosted agent or an external agent with the path
  `agent_call`.

### 7.2 Live: the run token and the agent tool server

**The token [Sven, 2026-12-28].** The owner asked for an on-behalf-of (OBO) token from the start.
The approved form: the gateway mints it at the first call to A, it stays encrypted and opaque to A,
it ends with its run, and it uses the standard OBO meaning.

It says "agent A acts for subject S in run R". It is not a right. Each call still gets the two
decisions of 4.4.

- **The meaning is the delegation of RFC 8693,** not impersonation (RFC 8693, section 1.1): the
  agent keeps an identity of its own. `sub` is the party that the token is about, and `act` names
  the current actor (section 4.1).
- **The claims:**

  | Claim | Value |
  |---|---|
  | `iss` | The gateway |
  | `aud` | The agent tool server |
  | `sub` | The PRN of the subject: the user of a live run. With no user, the inbox principal. |
  | `act.sub` | The registered service account of A |
  | `jti` | The token id |
  | `txn` | The root run id |
  | `iat`, `exp` | The issue time and the expiry time |
  | org, run, bound thread of A, depth | Private claims |
  | `attended` | True on a live run with a person. False with no user. |

- **The token is opaque, and its format can change.** The gateway encrypts the claims (AEAD), so
  the agent cannot read them. The agent still gets no readable identity of the caller (part 1, 9.4).
  **The stable contract for a developer is: the two places of the token (below), and the rule "copy
  it, do not read it".** A later version can change the encoding with no change of agent code.
- The key is `[agents] delegation_key_file`, 32 bytes, with a current and a previous key.
- **The token ends with its run.** When the gateway makes the token, it writes a key "run open" to
  Redis, with the maximum stream time. When the run ends, it removes the key. The tool server
  refuses a token with no such key. With Redis down, each subagent call is refused.
- The gateway sends the token to A in the request header `paigasus-delegation`. It never puts it
  into the body: a token in `context` reached the model request and the session file on Strands, and
  a token in `state` reached the AG-UI events **[Measured]**.
- **The gateway never forwards a value of a client for the two token places,** and it calls B with
  no token. B is called by the gateway, with the credential of the gateway for B.
- With the header, and correct code of the developer, no token was in a model request, an AG-UI
  event, a session file, a checkpoint or a log, in 195 tokens for each framework **[Measured]**. Not
  measured: a debug log level, a crash dump.

**Why the gateway mints the token and no token service does [Call].** RFC 8693 defines an exchange
at an authorization server, and a signed token that a different party verifies. Inside Paigasus,
the gateway is in the path of the two hops (the client to A, and A to B), and it asks IAM for each
call. So no second verifier exists: the service that makes the token is the only service that reads
it. An exchange endpoint and a signature would protect a hop that does not exist. A later issue
(section 11, X1) makes IAM a token service of RFC 8693 with signed tokens. Its trigger is the first
service outside Paigasus that must verify a token.

**How other systems do it** (each page was opened on 2026-12-28 by a search agent, not by the
author):

- Amazon Bedrock AgentCore: the runtime validates the token of the user, takes `iss` and `sub`,
  asks for a "workload access token" with the identity of the agent, and gives it to the agent code
  in a header of the call. The page calls it an "opaque access token" that holds the user and the
  agent identity. This is the same shape: the platform mints, and the agent copies.
- Keycloak 26.8: each hop gets a new token through a token exchange with its own audience, and the
  agent sends its own token as `actor_token`, so the result has `act`. The page calls this a preview
  feature.
- Zitadel: token exchange with an `actor_token`. The result has `act` with the `iss` and the `sub`
  of the actor. The page says that it makes no distinction between impersonation and delegation.
- The MCP specification (2026-07-28, authorization security considerations): a server must check
  that a token was issued for it, and must not pass the token that it received to an upstream
  service. The tool server follows the two rules: it checks `aud`, and B gets no token.

**The agent tool server.** A new MCP server in the gateway, at `POST /agents/mcp`. It is new code:
the MCP route of today is a proxy and passes no such call **[Read]**.

- `tools/list` returns one tool for each agent that the caller can call.
- `tools/call` takes `task` (text) and an optional `thread` (a name).
- **The token can be in two places [Measured]:** the HTTP header `paigasus-delegation` (LangGraph
  sends a per-call value there) or `params._meta["io.paigasus/delegation"]` (Strands sends a
  per-call value only there). **If the two are present and different, the call is refused** with
  `agent-call-delegation-conflict`. If the two are equal, or one is present, the call continues.
  LangGraph also sends the header on `initialize`; the server reads the token only on `tools/call`.
- The checks, in order: the credential of the caller, which must be the registered service account
  of an agent A; the token (it opens, `aud` is the tool server, it is not expired, `act.sub` is the
  service account of the API key that calls, its run is open); the depth; the path
  `agent_call` of B; the two decisions of 4.4; the limit of calls for each root run (default 16).
- With no token, the call is refused with `agent-call-delegation-required`.
- Then the gateway calls B over AG-UI, with the body rules of part 1, 8.3. The result of the tool
  is the final text of B, as plain text. It is content that nobody verified.
- **The thread of B** is the hash of part 1, 8.4 with the path tag `agent_call`, the org, the
  subject, the id of A, the id of B, the bound thread id of A and the thread name. The model
  controls only the thread name. So B keeps threads apart by user, by calling agent and by
  conversation.

**The time of a call [Measured].**

- A held call of 30, 60, 120 and 180 s passed on Strands and LangGraph with the default settings.
- With no byte, each client closes at 300 s. On Strands, the MCP session of the process then stops:
  open calls of other users fail, and each later call fails until a restart. On LangGraph, an SSE
  answer that the client leaves gives an AG-UI run of A that does not end.
- No client sent a progress token, so progress notifications are not a keep-alive. Comment lines in
  an SSE answer are: a call of 330 s passed with a comment each 10 s.
- So: the tool server answers each `tools/call` as an SSE stream with a comment each 10 s. The
  total time of a call has the limit `agent_call_max_secs`, default 240. At the limit, the gateway
  closes its connection to B and returns the error result `agent-call-timeout`. That does not stop
  B: a tool of B can run to its end.
- **The budget of one call** holds the first run of B, the approval wait and the resume run. The
  gateway starts no resume with less than `agent_call_min_resume_secs`, default 90, left. It then
  returns "pending" (section 8, step 8), and the next call of the tool does the resume.
- The gateway handles `notifications/cancelled`: Strands sends it at a client timeout and keeps the
  HTTP request open **[Measured]**. The gateway then ends the call as at a closed connection.

**A closed console [Measured].** A keeps its MCP call open when the user leaves. So the gateway
cannot wait for A to close the call.

- The gateway is the proxy of the run of A. When the client of that run closes, the gateway removes
  the "run open" key and ends each held call of that run: it closes its connection to B and returns
  an error result that A drops.
- The held call can be on a different gateway replica than the run of A. So the replica that holds
  a call reads the "run open" key again each 5 s, and ends the call when the key is gone.
- The "run open" key has an expiry time of its own, the maximum stream time. After a crash of the
  gateway, a token stays usable until then.
- It starts no resume of B for a run that is closed.
- An approval of B that is open stays open until it expires **[Sven]** (O7).

### 7.3 A call with no user

A runs from the inbox. The call is asynchronous, with events **[Call]**. A synchronous call inside
the run of A would hold a worker slot while B needs one more, would run B again when A runs again
after a crash, and would need a stop in the middle of a tool call for an approval.

Hosted A:

1. The model of A calls the new host tool `call_agent(agent, task)`.
2. The host checks at once: the tool policy, the list `callable_agents` of A, the path of B, and
   the right of the inbox principal P on B (4.2), with `attended = false`. A denial is the tool
   result. So A gets the IAM denial **[Sven]** (O4).
3. On permit, the tool buffers the call, as `send_message` buffers a message **[Read]**. The result
   is "queued, call id X. The result arrives as an event."
4. The run of A ends. One commit writes a row `agent_call` (X, queued, the run of A, the callee, P,
   the root run), the inbox event `agents.subagent.call` for the inbox (B, P) with the id `call:X`,
   and a timeout timer. This insert is new code: the commit writes no inbox event today **[Read]**.
5. The worker runs B: a hosted run, or the remote run of 5. It checks the right of P again, because
   time passed.
6. If B needs an approval, the rules of the inbox of B apply (6.2, 5.4). The request goes out
   through the outbox, and the decision comes back through the inbox **[Sven]** (O6).
7. The commit of B writes the event `agents.subagent.result` (id `result:X`) to the inbox of A and
   sets `agent_call` to done. The worker runs A with the result as a delimited block.

- The ids `call:X` and `result:X` use the dedup rule of the inbox **[Read]**: a repeat changes
  nothing.
- **Each call has a thread of its own at B,** with the call id in its name. A run takes a batch of
  events **[Read]**, so two calls on one thread could give one final text for the two.
- **The result goes to A, not to P.** A run of B for a subagent call writes no outbox message with
  the final text (5.1, step 6). An approval request of B still goes out.
- **The limit of calls covers the chain.** The run of A that a result event starts has the
  `root_run_id` of the first run, and the limit of calls for each root run (default 16) counts each
  call of the chain. Without it, A and B could call each other with no end, each time at depth 1.
- A remote run of B that ends as `unknown` gives A a result event with that state.
- **The path of B is `agent_call`, not `inbox`.** An inbox of an agent with no path `inbox`
  accepts only the event `agents.subagent.call`, and the events that belong to a run that it
  started: `agents.approval.decision` for an approval row with the path `agent_call`, and the expiry
  timer of such a row. So B can ask for an approval and resume. A run of B that a subagent call
  started cannot call an agent (depth 1, 7.1): the host refuses `call_agent` in it, and the tool
  server refuses its token. So no result event and no timeout event of a call comes to such an
  inbox. The inbox query of the worker, its
  path check and the route `/agents/inbox-run` accept an external B with the path `agent_call` for a
  run that this event starts, and with the path `inbox` for each other run. The request to the
  gateway names the path, and the thread hash and the call record hold `agent_call`.
- **The inbox (B, P) must exist.** An inbox is never made by an event **[Read]**. The agent host
  makes it at the first permitted call **[Call]**, in the commit of A, not through the RPC
  `CreateInbox`. The check there is: B has the path `agent_call`, and P passed the checks of step 2.
  `CreateInbox` still needs the path `inbox`. An inbox that was made this way accepts only the
  events above until B gets the path `inbox`.
- **The bind rule for this inbox.** `CreateInbox` asks IAM with `CheckPrincipalBind` and the
  credential of the caller **[Read]**. Its purpose is that a caller cannot bind a principal that it
  does not control. Here no caller selects P, and the commit has no credential of a caller. The
  conditions are:
  - P is the principal of the inbox of A that runs. That inbox passed `CheckPrincipalBind` when an
    admin made it.
  - B is in the org of A. A call to an agent of a different org is refused.
  - IAM permits `InvokeAgent` for P on B, asked by the agent host with `CheckAgentInvoke` (4.2).
    An admin gave that right.
  - B is in `callable_agents` of A, or the action `CallAgentAsAgent` permits A. An admin set that.
  - `CheckAgentPrincipal` runs at each run of B, as for each inbox: P is in the org and active.
  The inbox row keeps "made by a subagent call" and the id of A.
- **Such an inbox does not become a normal inbox by itself.** When B gets the path `inbox`, the
  inbox (B, P) still accepts only the events above, and a run from it cannot call an agent. An
  admin must call `CreateInbox` for (B, P). That call does the normal `CheckPrincipalBind` check
  and removes the mark. Only then the inbox accepts other events, and its runs can call agents. A person does not own such an
  inbox through this rule: P gets no right that it did not have. This changes that rule of ADR-0028 for this case.
- The timeout timer gives A the event `agents.subagent.timeout`. A late result still arrives, with
  a mark.

External A on the inbox: the remote run of A gets a token with `sub` = the inbox principal and
`attended` = false. The tool server
then does not run B. It gives the call to the agent host, which does steps 4 to 7. The tool result
is "queued".

### 7.4 What a developer must do

For A, on a live run **[Measured]**, with no Paigasus SDK:

| Framework | Work |
|---|---|
| Strands | An `invocation_state_provider` that copies the header, and a tool function or a tool subclass that passes the value as `meta`. 20 lines, public API only. |
| LangGraph | ASGI middleware, a `ContextVar` and a tool call interceptor. 13 lines, public API only. It is not a documented path of the adapter. `langchain-mcp-adapters` 0.3.2 needs `mcp` below 2.0. |
| Helikon | Not possible today (read in code, not run). The MCP headers are fixed when the client is built, and a tool call has no run context. The smallest change: `call_tool_raw` gets a `meta` argument, and `McpTool` gets a function from the tool context to that value. Three places in `paigasus-helikon-mcp`. |

For B: the path `agent_call`. For an approval: an interrupt, a durable store and a registered
format.

### 7.5 The named fallback: the client runs the call

The gateway adds the agents that the user and A can call to `tools` of the run input of A, as tools
of the client. The model of A calls one, and the run ends. The console then calls B as the user, and
sends the result to A in the next run.

- **It works on Strands with no developer code, and on LangGraph with 19 lines [Measured].**
- No token is at A. So the main threat of 9.1 does not exist on this path.
- The call of B has the real credential of the user, and an interrupt of B is a normal interrupt of
  a run of the user (6.5).
- Its limits: it works only with a client that runs the loop, such as the console. Each call ends a
  run of A. On Strands, `RUN_FINISHED` has the outcome `success` and no interrupt, so the client
  must find the open tool call itself. With no stop rule, a LangGraph graph answers "not a valid
  tool" and continues. Helikon drops `tools`, so it is not possible there. A is not between B and
  the user, which is not what O6 says.
- It is the fallback for an agent whose developer code the admin does not trust with a token, and
  the design to select if the threat of 9.1 is not acceptable.

## 8. The approval of a subagent on a live run

**[Sven]** (O6, O9).

1. The user U sends a message. The gateway calls A with a token. The model of A calls `agent_B`.
2. The tool server passes the checks, takes the thread lock of B and calls B. B ends with an
   interrupt.
3. The gateway reads the interrupt in the format of B and writes the group, with `entry_path =
   agent_call`, the subject U, the rule `subject` and the calling agent A.
4. **The gateway holds the tool call of A,** with comment lines. The limit is
   `approval_wait_secs`, default 120.
5. **The console shows the stored request of the platform.** While a run is open, its server route
   asks the agent host for the open approvals of this root run. The card shows the agent B, the
   tool, the arguments, and "called by A in this conversation". The content does not come from A.
6. U decides on the card. The console calls the agent host with the token of U. The agent host
   applies the rules of SMA-954 and checks that U is the subject.
7. The waiting gateway sees the decision, takes the one resume, builds it in the format of B and
   sends it. B runs the call and ends. The gateway returns the text of B as the tool result. The
   model of A continues in the same run.

**When the wait ends with no decision:**

8. The gateway returns a normal tool result: "Agent B waits for an approval of the user. Call this
   tool again when the user decided." Only the text reaches the model: the structured content of a
   result was in no model request **[Measured]**.
9. A ends its run. The card stays, because the console reads it from the platform.
10. U decides, and sends a message. The model of A calls `agent_B` again. The gateway finds the
    decided group on the thread of B, ignores the new arguments, resumes B and returns the result.

**Limits of step 10 [Call].** The new call can have a different task than the approved one: the
user approved X and then wrote "do Y". So:

- A decision can be used for a resume only for `approval_resume_secs`, default 600, after the
  decision. After that, the group is handled as in 6.6, and the next call of the tool starts a new
  run of B with its new task.
- The approval rows hold the task text of the first call, redacted and cut as the arguments.
- The card has "cancel" after a decision, until the resume.
- The tool result starts with a fixed line that names the stored task: "This is the result of the
  approved request: <the task text of the first call>". The new task did not run, and the result
  says so.
- A call of `agent_B` on that thread with an open group that has no decision returns "pending"
  again, and starts no new run of B.

Rules:

- **A carries nothing that matters.** No tool argument, no `_meta` value and no elicitation answer
  of A is a decision. The gateway sends no argument of A in the resume. So A cannot change the
  request, cannot decide, and cannot change the approved call.
- **A cannot forge a card.** The gateway drops each `CUSTOM` event of an agent whose name starts
  with `paigasus.`, and each interrupt whose reason starts with `paigasus:`. These names are
  reserved in the first slice (part 1, 8.3).
- MCP form elicitation is never used: the client, which is A, would give the answer.
- `interrupt_approval = caller` does not apply here: the caller is A.
- With the format `none`, the tool result is the error `agent-approval-format-unknown`.
- **The user closes the console:** the held call ends (7.2). The rows stay open until they expire
  **[Sven]** (O7). They show on the approvals page of U. A decision alone runs nothing. The next
  call of `agent_B` in that conversation resumes B. With no such call, the rows end at their expiry
  time.
- Step 10 depends on the model: it must call the tool again. **Not measured with a real model.**
  ADR-0028 refused a design for hosted agents that depends on a second call of the model. Here the
  cost of a model that does not call again is an approval that runs nothing.

What a bad agent A can still do: hide the request (nothing is approved, and the card still shows),
tell the user a false reason (the card shows the true tool and arguments), cause B to ask for a
harmful action through the task text (the user sees the arguments), and ask many times (the limit of
open rows applies).

## 9. Threats

### 9.1 The main threat: A uses the token of a different user

**[Measured]** Developer code that keeps the token in a module variable sent the token of a
different run in 325 of 500 calls on Strands and in 314 of 500 on LangGraph (63 to 65 percent), with
overlapping runs. Correct code had 0 wrong calls of 500. The token check cannot see the error: the
token is valid and belongs to the same agent.

**No standard that was checked prevents this.** The error is in one process that holds valid tokens
of two active users and sends the wrong one. RFC 8693 names who acts for whom, and says nothing on
it. DPoP (RFC 9449) binds a token to a key of the client: the same process has the key, and signs a
valid proof for the wrong token. Section 7 of RFC 9449 covers the replay of a captured proof with a
second token, which is a different attack. Mutual TLS binds to the same client too. The pages of
AgentCore, Keycloak, Zitadel and MCP describe no control for it. AgentCore says of its variant with
a user id that the binding "relies on the calling workload passing the correct userId".

The result: a call of B with the rights of a different user, on the thread of that user at B. B can
return data of user 1 into the conversation of user 2.

What limits the damage:

- **The token ends with its run** (7.2). So the wrong user is always a user whose run of A is open
  at the same time. A token of an earlier run is refused.
- **The two checks of 4.4.** The call needs a right of that other user on B, and a right of A on B.
  It cannot reach an agent that A cannot call.
- **An approval goes to the subject of the token.** A call of B that needs an approval shows a card
  to user 1, who did not ask for it and can deny it.
- **The call record** holds the token id, the run, the subject and the two decisions. It can be
  lost (part 1, 11.3). It does not show that the token was wrong.
- **A conformance step before `agent_call` [Call].** A registered agent can call the tool server
  only after an admin enabled "can call agents" for it. The console asks for a statement that the
  agent passed the conformance kit: the delegation check of SMA-1065, as a test that a developer
  runs against the agent with a mock model. The change record keeps who enabled it. **The platform
  cannot run this test itself,** because it cannot make the model of a real agent call a tool.
- **The fallback of 7.5** has no token at A.

**The risk that stays.** An agent A with this defect gives the rights and the data of one user to a
different user who uses A at the same time, for each agent B that the two can call and that needs no
approval. In detail:

- B returns data of user 1 to user 2.
- B writes or acts in the name of user 1, with a task that user 2 gave.
- The text of user 2 is stored in the thread of user 1 at B.
- The audit record names user 1 as the subject of the call.
- If B asks for an approval, user 1 sees a card in a conversation of their own and can approve a
  request of user 2. With step 10 of section 8, user 2 can then get the result.
- The window is the time that the run of user 1 is open: up to the maximum stream time, also after
  a crash of the gateway that leaves the "run open" key.

**A control that could find it, not proven [Call].** The gateway is the proxy of the AG-UI stream
of each run of A. A real tool call of the model of A shows in that stream as tool call events. So the
tool server could accept a call with the token of run R only if the stream of run R shows a call of
that tool with the same task. A token of a different run would then have no such call.

- It is not proven. In old fixtures of the spike, LangGraph often sent `TOOL_CALL_END` only after
  the tool started (8 of 10 cases, as a different agent counted them; the author did not count
  again). So a strict check could refuse correct calls. A check on `TOOL_CALL_START` or on the
  arguments has other limits: the events come from A, and two users can send the same task.
- The test issue X2 (section 11) measures it on Strands, LangGraph and Helikon. It comes before the
  subagent issues are complete, and it decides if D2 gets this check.

Without that check, no control of the platform finds the error. The conformance step is a statement
of a person. An org that cannot accept this must use the fallback of 7.5 or not permit `agent_call`.

### 9.2 Other threats

| Threat | Control | What stays |
|---|---|---|
| A job approves its own call. | A job uses the inbox. Only a person decides, with the rules of SMA-954. The gateway builds each resume. | A person who controls the service account and holds the approver role (6.2). |
| A stolen credential of the gateway writes a decision. | The agent host authenticates each person itself (6.5). | The credential can open false groups and take the thread lock. |
| A stolen gateway key of the agent host starts inbox runs. | The action `RunAgentForInbox` on the org of the agent, the second check of the right of P, and the run id that passes one time (5.1). The gateway reads decisions from the agent host itself (5.4). | In its org: a run of each agent with the path `inbox`, for each P with a right on it, with a text that the thief selects. No approval. |
| An agent shows one call and runs a different one, or asks for no approval. | None (6.3). | The whole risk. |
| The model of A is prompt-injected. | It can call each agent that the user and A can both call, up to the limit of calls. It cannot read the token when the developer keeps it out of the model input. | Calls that the user did not want, inside these rights. |
| A remote run is sent two times. | The mark `remote_sent` (5.3). | A run with an unknown result, and a message to P. |
| A cycle or a second level. | The depth in the token and in the row `agent_call`. With no user, the limit of calls for each root run covers the chain of result events (7.3). | Up to 16 calls in one chain. |
| An external agent A calls B on the live route with its own key, and not as a subagent. | Check 2 uses `CallAgentAsAgent`, not `InvokeAgent` (4.4). | An admin who gives `agent_user` to the service account of an agent permits it. |
| An approval loop: A asks again and again. | The limit of open rows (20 for each principal and agent) and the limit of calls for each root run. | Many cards inside the limits. |
| An admin opens a path by error. | The default is deny. A change is in the change record. | An admin with `ManageExternalAgents` can open each path. |

### 9.3 Sources

- RFC 8693, OAuth 2.0 Token Exchange: https://www.rfc-editor.org/rfc/rfc8693 (sections 1.1, 2.1,
  4.1, 4.4)
- RFC 9449, DPoP: https://www.rfc-editor.org/rfc/rfc9449 (sections 2, 7, 11.4)
- MCP, authorization security considerations:
  https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization/security-considerations.md
- Amazon Bedrock AgentCore, workload access token:
  https://docs.aws.amazon.com/bedrock-agentcore/latest/devguide/get-workload-access-token.html
- Keycloak, multi-hop delegation:
  https://www.keycloak.org/2026/12/keycloak-as-authorization-server-for-multi-hop-delegation
- Zitadel, token exchange: https://zitadel.com/docs/guides/integrate/token-exchange

## 10. What was measured, and its limits

The findings are in `2026-12-28-sma-1065-delegation-check-findings.md`, and the code and the
verdict files are below `docs/spikes/sma-1065/delegation/`. The code uses the harness of the spike
in `docs/spikes/sma-1065/harness/`.

The delegation check ran a real Strands agent and a real LangGraph agent as A, with a mock model, a
stub tool server and a recording proxy, on one machine. Versions: `strands-agents` 1.71.0 with `mcp`
2.3.0, `ag_ui_strands` 1.2.0, `langgraph` 1.3.6, `ag-ui-langgraph` 0.2.0, `langchain-mcp-adapters`
0.3.2 with `mcp` 1.30.0. A second agent computed the token test and the hold test again from the raw
records.

Not measured:

- Helikon: nothing ran.
- If a real model calls the tool again after "pending" and a user message.
- What the gateway does with a token: the stub only recorded it.
- A gateway that speaks MCP `2026-07-28`. The stub spoke `2025-11-25`.
- IAM, the inbox path, a resume after 30 minutes, the homelab TLS proxy.
- `auto_reconnect` on Strands, and a progress callback.
- A resume run on LangGraph with the `ContextVar` path.
- More than one process of A, a different ASGI server, two runs at the same time on one thread.
- Developer code that keeps a stale token for each thread.
- The token in a crash dump or at a debug log level.

## 11. Build order and issues

After the first slice (part 1, section 17):

1. **Complete the live path:** SMA-1043, SMA-1044, SMA-1045, SMA-1046, SMA-1047.
2. **The inbox path for an external agent:** B1, B2. Then a schedule or an event can run an
   external agent. This is the second client of the owner.
3. **One approval system:** C1 (the role rule; it closes the hosted gap alone), C2, C3, then C4 and
   C5 for external agents.
4. **Live approval:** C6, with SMA-1072.
5. **Subagent calls:** D1 to D6.
6. A2A and detection, as in part 1.

| Issue | Content | Size | After |
|---|---|---|---|
| B1 (SMA-1077) | Agent host: the remote runner, the inbox query and the admission for the kind `external`, the mark `remote_sent`, the status `unknown`, the removal of the temporary foreign key with the review list of part 1, 5.5, the final text as an outbox message. | L | First slice |
| B2 (SMA-1076) | Gateway: the route `POST /agents/inbox-run`, the action `RunAgentForInbox`, the run id that passes one time, the path tag `inbox`, the result for the worker. IAM: the action `CheckAgentInvoke`, and the two actions on `agent_host`. | M | First slice |
| C1 (SMA-1078) | Approver rule `role` for a service-account inbox: the gate, the decision rule, `DecideAgentApprovals`, `agent_approver`, the IAM RPC `ListAgentApprovers`, the receivers, the outbox insert with a list, the `CheckPrincipalBind` flag. It works for hosted agents alone. | L | Nothing |
| C2 (SMA-1079) | The new fields of `pending_tool_call`, and the page: one list for each path. | M | C1 |
| C3 (SMA-1080) | The approval format: the field, the reader and the writer `approved-flag` in the gateway, tests with a real Strands agent. | M | SMA-1043 |
| C4 (SMA-1081) | An approval on a remote inbox run (5.4), and the deny resume and the blocked thread of 6.6. | M | B1, B2, C2, C3 |
| C5 (SMA-1082) | The format `decisions-list`, tests with a real LangGraph agent. | M | C3 |
| C6 (SMA-1083) | Live approval of an `interactive` run: `agent_interrupt_approval`, the lock, the RPCs, the gateway flow (6.5). | L | C1, C2, C3 |
| D1 (SMA-1084) | IAM: `CallAgentAsAgent` and `agent_caller`, and the two checks. Gateway: the token and the "run open" key. The service account of an agent with its unique index (part 1, 5.4), moved here from SMA-1053, because the tool server finds agent A by it. | M | First slice, B2 |
| D2 (SMA-1086) | The agent tool server: the two token places, the checks, the hold with comments, the time limits, `notifications/cancelled`, the closed console. It has the switch "can call agents" from its first release, default off, so no agent can call the server before an admin enabled it. | L | D1 |
| D3 (SMA-1087) | The approval of a subagent on a live run: the held call, "pending", the card in the console. | L | D2, C6 |
| D4 (SMA-1088) | The conformance kit, and the console step that asks for the statement before the switch of D2 goes on. No agent outside a test gets the switch before D4 is done. | M | D2 |
| D5 (SMA-1089) | A call with no user: `call_agent`, `agent_call`, the events, the inbox event in the commit, the inbox at the first call, `callable_agents`. For an external A on the inbox, also D1, D2 and D4. | L | B1, C1 |
| D6 (SMA-1090) | Helikon: a value for each call in the MCP client, from the run context. A Helikon issue. | S | Nothing |
| X1, later (SMA-1092) | IAM as a token service of RFC 8693 with signed tokens. Trigger: the first service outside Paigasus that must verify a token. | L | A need |
| X2 (SMA-1085) | A test: can the gateway match a call of the tool server with the tool call events in the AG-UI stream of A, on Strands, LangGraph and Helikon, with no refusal of a correct call. It must be done before D2 is complete. | M | SMA-1065 fixtures |
| D7, optional (SMA-1091) | The fallback of 7.5 in the gateway and the console. | M | SMA-1069 |

Changed issues: SMA-1072 comes after C6 and uses 6.5. SMA-1067 (Helikon interrupt) must use the
form `approved-flag`. SMA-1061 (the guide) gets 7.4, 6.3 and the conformance kit. The issues N1 to
N6 and N9 of the earlier draft are replaced by C1 to C6. An approval on A2A has no design and no
issue yet. It comes after C6.

## 12. Tests that these issues must have

- B1: for each end path after the mark (a crash, a shutdown, a cancel, a failed commit, a lost
  lease with a live worker): one run with the status `unknown`, no second call to the agent, and
  one message. A second request with a used run id is refused by the gateway. A crash before the mark gives a retry. An external agent with no path
  `inbox` gets no inbox.
- B2: the route refuses a caller with no `RunAgentForInbox`, an agent with no path `inbox`, and a
  principal with no right on the agent.
- C1: a hosted agent with a service-account inbox asks an approver, and no longer denies. A person
  with no role cannot decide. A person with the role cannot decide for a user inbox.
- C3, C5: the tests of each format with the real adapter: approve, deny, two calls in one run, a
  wrong format, two resumes at the same time with one effect.
- C6: no interrupt with no stored group. An edited message supersedes the group. A stolen gateway
  credential cannot write a decision. A caller that is not a person in the console cannot resume.
- D2: a token with a wrong `aud`, and a token whose `act.sub` is not the caller, are refused. A
  header `paigasus-delegation` of a client does not get to A or to B. A token in the header, in `_meta`, in the two with equal values, and in the two with
  different values. A token of a closed run. A call of 330 s ends at the limit with comments before
  it. A second level is refused.
- D3: a second call with a different task returns the result with the line that names the stored
  task. A decision older than `approval_resume_secs` starts no resume. With less than the minimum
  rest time, the call returns "pending". A cannot decide with a tool argument. A forged `paigasus.` event does not get to the client.
  After a closed console, B is not resumed and the rows stay open.
- D4: the kit finds the module variable error.
- D5: A and B that call each other stop at the limit of the root run. The crash matrix on the
  commit of A gives one `agent_call`, one call event and one result event. Four chains with a worker limit of 2 do not stop.

## 13. Not verified, and open

- The six sources on tokens (RFC 8693, RFC 9449, the MCP page, the AgentCore page, the Keycloak page,
  the Zitadel page): a search agent opened each page and reported quotes. The author did not open
  them again.
- The count "8 of 10" for `TOOL_CALL_END` on LangGraph comes from a different agent.

- Each **[Read]** fact had one reader, a search agent. Nobody ran the code. This includes the facts
  of section 2.
- That a request with a context is denied today. One search agent read it in `engine.rs`.
- The gateway facts on the MCP route come from the design proposal of a different agent, marked
  there as read by a search agent.
- That `CheckPrincipalBind` can be asked for the approver.
- The deny resume and the successor thread of 6.6, on each adapter.
- The points of the short second check (the claim step for dead events, the kernel function) had
  one reader and no challenge after the fix.
- The code facts that the spec challenger added in the fourth round (the end paths of the worker,
  the wire type of the context, the roles of `agent_host`, `ListRoleGrants`). The author read only
  `paigasus-kernel/src/cedar.rs:18-22` again. The fixes of that round had one short second check
  (see the report of the work), not a full challenge.
- Each framework fact is true for one version of one adapter.
- The points of section 10.
- The size of each issue is an estimate with no measurement.
- No design exists here for: a hosted agent as a callee on a live run, depth 2, A2A approval, and
  one physical approval table.
