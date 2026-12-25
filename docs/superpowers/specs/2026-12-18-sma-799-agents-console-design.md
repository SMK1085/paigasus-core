# SMA-799: the agents console

- Linear: SMA-799. Project: Paigasus Agent Host.
- Builds on: SMA-787 (inbox), SMA-788 (timers), SMA-789 (memory), SMA-790 (runs), SMA-852 (agent
  registry), SMA-795 and SMA-954 (approvals), SMA-911 (agent-host chart), SMA-513 (zones).
- Status: approved by Sven on 2026-12-18, with the two decisions marked **[S]** in §3 and §5.4.

Marks: **[S]** is a decision of Sven. **[C]** is a call of the author that Sven can change.

## 1. Intent

An operator has no place today to find a problem with an always-on agent and to correct it. Dead
events, runs, timers and memory are visible only in the Postgres of the agent host. This issue adds
a third console zone, `agents`, and the API that it needs.

**Done when:** an operator finds a dead event, replays it, and approves the deferred call that it
produced, all from the console.

## 2. Goals, non-goals, anti-goals

Goals:

- G1. A zone `ts/apps/agents-console` at `/agents`, on the shared shell, auth and SDK.
- G2. A list and a detail page of agents: definition, linked principals, recent runs with outcome.
  The runs arrive with PR 2.
- G3. Inbox events by status, and the replay of a dead event.
- G4. A queue of pending approvals. The owner decides there.
- G5. Timers: list, cancel, pause and resume. A separate issue delivers this goal (§5.4).
- G6. Memory: the owner reads and edits files. An admin of a service-account inbox does the same.
  An admin of a person's inbox sees names and sizes only.

Non-goals:

- N1. The dreaming changelog. Dreaming (SMA-796) does not exist. SMA-796 adds its own view. **[C]**
- N2. Create, edit or archive an agent from the console. The issue asks for a list and a detail. **[C]**
- N3. Delivery settings, dead deliveries and credentials in the console. Their APIs exist. **[C]**
- N4. The cancel of a running run. ADR-0028 names it, but this issue does not list it. **[C]**
- N5. A move of the emailed approval page. It stays at `/gateway/approvals/[token]`. **[S]**
- N6. REST mirrors of the new RPCs. The console is the only client. **[C]**
- N7. The kind test does not get the zone, because the agent host does not run there. **[C]**

Anti-goals:

- A1. An admin approves a call for another person.
- A2. An admin reads an event body, an error text, timer text, approval arguments or memory content
  of another person. This includes a leak through an error message, a log line or a page payload.
- A3. An agent uses this API to replay its own events, change its own memory or decide its own calls.
- A4. A replay skips the injection screen or the tool permission check.

## 3. Who can do what

Two access levels exist on an inbox. The rule is the rule of the delivery settings
(`application/delivery/mod.rs`, `access`).

- **Owner:** the caller is the principal of the inbox, and is a member of its org.
- **Admin:** the caller has `ManageAgents` on the org of the inbox. Today this is the role
  `agent_admin`. The role `org_admin` has `ReadAgents` only, so it sees the agent list and not the
  operation data.

**Inboxes of a service account [S].** The principal of an inbox can be a service account. No person
is then the owner, so nobody could read a body or correct a memory file. For such an
inbox, an admin gets the owner column, except the approval decision. No personal data is at risk, and
`ManageAgents` can already change the instructions of the agent. The approval decision stays refused,
as it is today. The approval prompt (tool, prompt and arguments) of such an inbox also stays hidden
from an admin: `ListPendingApprovals` gives every admin the reason `not_owner`. No call defers for a
service account today, so no such row exists, and the stricter rule costs nothing. **Exception:** the
INFO log line of an owner decision keeps the tool name, because SMA-795 requires it.

When the host cannot learn the kind of the principal from IAM, it treats the principal as a person.
**Limit:** the kind comes from the principal check that the worker pool builds. A host with
`worker.enabled = false` has no such check. It treats every principal as a person. An admin of a
service-account inbox then sees the admin view only. The boot writes one info line for this.

A caller who is both is an owner. Any other caller gets `Forbidden`. An admin of an inbox of a
service account gets `NOT_OWNER` for its approvals, and `approval-forbidden` for a decision.
An unknown inbox gives the same answer as a refused one (`deny_unknown`). An IAM outage gives
`Unavailable`, and never a shorter list.

| Data or action | Owner | Admin **[S]** |
|---|---|---|
| Event: type, source, time, status, attempts, dead reason | yes | yes |
| Event: body, subject, `last_error` text | yes | no |
| Replay a dead event | yes | yes, with the limit of §5.2 |
| Run: status, report kind, `error_class`, times, tokens | yes | yes |
| Run: `final_output`, `error` text | yes | no |
| Timer: kind, status, times, cron and zone | yes | yes |
| Timer: note, failure text | yes | no |
| Timer: cancel, pause, resume | yes | yes |
| Approval: that one waits, agent, created and expiry time | yes | yes |
| Approval: tool, prompt, arguments | yes | no |
| Approval: decide | yes | **no** |
| Memory: path, size | yes | yes |
| Memory: content, create, edit, delete | yes | **no**, except for an inbox of a service account |

Rules for every new RPC:

- **The server removes private fields.** It does not send them and expect the console to hide them.
  A response states the access level, so the page can show "Only the owner can see this".
- **Only an OIDC user is accepted.** An API key is refused. The console is the only client, and this
  keeps a leaked owner key away from memory and approvals. **[C]**
- **A request with the header `paigasus-agent-egress` is refused,** as `ApprovalDesk` does (A3).
- **Every write makes one log line** with the action, the caller PRN, the inbox and the row id. It
  has no path, body, note or content. The line of a memory write has no row id, because the only id
  of a file is its path, and a path never goes into a log. New counters count replays by result, timer changes and memory
  writes. A decision from the queue uses the existing reply counters.

The owner must be able to find their own inboxes with no role. `ListAgents` needs `ReadAgents`, so a
new list RPC covers this (§5.1).

## 4. Approaches

- **A. Vertical parts, as a stack of PRs (chosen by Sven [S]).** Each PR adds an API and its page. Each
  API gets its shape from a real page. The main flow works after PR 2. The cost is one pass of CI
  and review for each PR.
- **B. The full API first, then the console.** Two PRs. Each is very large, and nothing is usable
  until the second one merges. Late page needs change a merged contract.
- **C. Pages in gateway-console.** It avoids the zone registration. It does not deliver the zone of
  the issue, and it mixes agent operation with model access.

| PR | Content |
|---|---|
| 1 | The zone, its registration everywhere, the agent list and detail (existing API) |
| 2 | `OperatorService` with inboxes, events, replay, runs. The approvals queue. The done-when test |
| 3 | Memory |
| - | Timers: a separate issue, with the wiring of §5.4 **[S]** |

Each PR starts from `main` after the one before it merged. Only the last PR names
SMA-799 in a way that closes it.

## 5. The API of the agent host

### 5.1 Contract

A new gRPC service `OperatorService` in `contracts/proto/paigasus/agents/v1/agents.proto`. All lists
use `page_size` and `page_token`. The token of `ListAgents` holds one ascending UUID, so the
newest-first lists need a new cursor of (time, id), bound to the inbox and the filter. Every RPC names an inbox by PRN, except the
first one.

| RPC | PR | Notes |
|---|---|---|
| `ListOperatedInboxes(org_prn, agent_prn?, needs_attention?)` | 2 | All inboxes of the org for an admin, else the caller's own. Each has the agent name, the principal, the access level, and the exact counts of dead events and open approvals. `needs_attention` keeps inboxes with one or more of these. One inbox exists per agent and principal. A caller with no access and no inbox gets an empty list |
| `GetOperatedInbox(inbox)` | 2 | One inbox with the same fields and counts as the list. The access rule of the inbox applies |
| `ListInboxEvents(inbox, status?)` | 2 | Newest first |
| `GetInboxEvent(inbox, event)` | 2 | The body for the owner. The runs that claimed it |
| `ReplayInboxEvent(inbox, event)` | 2 | §5.2 |
| `ListRuns(inbox or agent)` | 2 | Newest first. By agent, it holds only the inboxes that the caller can see |
| `ListMemoryFiles(inbox)` | 3 | Path and size. No page token: the port has no paging, and `max_store_files` (default 512) limits the list. This differs from the general rule of this section |
| `GetMemoryFile`, `PutMemoryFile`, `DeleteMemoryFile` | 3 | §5.5. The owner, and the admin of a service-account inbox |
| `ListTimers(inbox)`, `PauseTimer`, `ResumeTimer`, `CancelTimer` | timer issue | §5.4. The list holds `active`, `paused` and `failed` |

> **Note (2026-12-21).** Sweep PR 675 changed the attention rule. An inbox of an archived agent
> never needs attention, because no worker reads its events. The counts of open approvals now
> use `statement_timestamp()` and not `now()`. All queries of the list and of the inbox view share
> one rule for an open approval.

Two RPCs join `ApprovalService` in PR 2, because `ApprovalDesk` owns the approval rules:

- `ListPendingApprovals(org_prn, inbox_prn?)`: the open rows that are not expired, the earliest expiry
  first. Each row has the access level.
- `DecidePendingApproval(inbox, approval_id, decision)`: §5.3.

After the access check, an id that belongs to another inbox gives `NotFound`. The query always binds
the inbox.

New error reasons, each in `error.proto` and the error registry: `event-not-dead` (931),
`replay-ends-approval` (932) (both PR 2), `memory-conflict` (933), `invalid-memory-file` (934) and
`memory-limit-reached` (935) (all PR 3), `timer-not-active` (timer issue).
`agent-archived` and `approval-forbidden` exist.

### 5.2 Replay

A replay is one conditional update in one transaction:

- It needs `status = 'dead'` and an agent that is not archived.
- It sets `status = 'pending'`, `attempts = 0`, `not_before = now()`, and clears `claimed_run_id`,
  `parked_on`, `last_error` and `dead_reason`.
- It keeps `thread_id`. The claim already moves an event of a closed thread to a successor thread.
- It records `replay_count + 1`, `replayed_at` and `replayed_by`.

The normal claim then takes the event. So the screen runs again, and every tool call gets the normal
permission decision (A4). A screened event can be replayed, and it can die again.

Two replays at the same time: one succeeds. The other gets `event-not-dead`, and the page then
shows the current state. An archived agent gives `agent-archived`.

**A thread that waits for an approval now.** An event that names this thread supersedes it, and that
ends the open calls of the owner. The transaction reads the thread first, under its row lock, in the
lock order of the commit and of the archive (the agent `FOR SHARE`, then the thread, then the
event). The claim has its own order (the lease, the deferred threads, then the events), with no agent
lock:

- The replay would supersede: an admin gets `replay-ends-approval`. The owner must confirm it with an
  explicit flag. Only the owner decides a call, so an admin must not end one. This follows from A1.
- The replay would park: it is accepted. The answer says `waiting_on_approval`, and the page shows why
  the event does not run yet.

The check holds at the time of the replay. A call that opens later gets the behavior of any new event.

The confirm dialog says that a tool call of an earlier attempt can run again. For a screened event the
dialog says: "The screen checks the event again. A tool call that already ran can run again." The text
never says that no tool ran, because the console cannot prove it. There is no limit on the
number of replays. The page shows `replay_count`. **[C]**

Cases that the plan must prove with a test:

- The death of an event can close its deferred thread (SMA-795 C28). A replay must run on a live
  thread, and must not reopen the closed one.
- A dead decision or expiry event of a resolved call. Alone in its batch, its replay ends as
  `skipped`. In a mixed batch it goes `done`, and the model does not see it. No tool runs twice.
- A replayed event shares its batch with newer events of its thread, because the claim is in order of
  `received_at`.

**Migration m0014** adds to `inbox_event`: `dead_reason` (`max_attempts` or `screened`),
`replay_count`, `replayed_at` and `replayed_by`. It adds indexes on `inbox_event (inbox_id, status,
received_at DESC, id DESC)`, on dead events by inbox, on `run (inbox_id, started_at DESC, id DESC)`
and on `run_event (event_id)`. Both writers of `dead` set the reason. The column is nullable, and NULL
shows as "unknown". Old dead rows get `screened` when `last_error` starts with `screened: `. A row with the error
`rolled back` or with no error gets NULL. Any other row gets `max_attempts`. The admin sees this word and not the error text.

**Metric:** `agent_host_event_replays_total{result}` counts each replay that reaches the store, with
the results `replayed`, `not_dead`, `archived`, `ends_approval`, `not_found` and `error`.

**Accepted limits of a replay:**

- An admin replay of an event that is bound to a deferred thread can close the thread and abandon
  its open approval. This happens when the runs of the event fail five more times, for example in an
  outage. The time is about 15 minutes with the default settings: the five failed claims take 450
  seconds (30, 60, 120 and 240 seconds of delay), and the event becomes dead at the next claim after
  a further 480 seconds. The time depends on `retry.*` and `claim.max_attempts`. This cause existed
  before this issue.
- `waiting_on_approval` means that the next claim parks the event. It can be false for such an event.
- `confirm_end_approval` names no approval id, so a different approval that opened between the two
  dialogs also ends.
- The server cannot prove that the owner read the prompt on the by-id path.

Each migration of this issue needs a manual rollback block in the README of the agent host, and a test
that runs it, as m0013 has.

### 5.3 Decide from the queue

The token of the email proves that the caller has the link. In the queue the caller is known, and
the row id replaces the token. All other checks of `ApprovalDesk` stay:

- 0: no agent marker. 1: a valid credential. 2: an OIDC user. 2a: an approver client (SMA-954).
- 4: the caller is the inbox principal and a member of the org. This now comes before step 3. An
  unknown inbox and a caller who is not the owner both get `approval-forbidden`. If the row came
  first, a stranger could test which ids exist.
- 3: the row exists in this inbox. No MAC, because no token exists. 4a: the agent is not archived.
- 5 and 6: the same decision, conditional update and event.

The approver client check (step 2a) applies to approvals only. A replay and a private read have no
such check.

The two entry points must share one implementation of steps 0 to 2a and 4 to 6. The row id alone
decides nothing. An admin who calls it gets `approval-forbidden`.

`ListPendingApprovals` applies steps 0, 1 and 2. The private fields need steps 2a and 4 also. A row
without them states the reason: `not_owner` or `approver_client_required`. The second one is a wrong
configuration, and the page must not tell an owner that they are not the owner. The answer never holds
a token or a nonce. When `[approvals]` is not configured, the tab stays visible and says so.

The console uses the shared OIDC client `paigasus-console`, so `approver_clients` needs no new entry
in a chart deployment.

### 5.4 Timers

**No agent can make a timer today.** The four timer tools exist, but no code registers them for
a run, and no code calls `PgTimerStore::apply_in` in the run commit. So a Timers page would always be
empty. **[S]** A separate issue does the wiring, the Timers page and the rules below. SMA-799 closes
with PR 3. This section is the input of that issue. The wiring lets agents wake themselves,
which has a cost and a risk that a console issue must not hide.

**Migration m0015** adds the status `paused`. The scheduler reads only `active` rows, so a paused
timer does not fire.

- **Pause:** `active` to `paused`. **Cancel:** `active` or `paused` to `cancelled`. Both are one
  conditional update, so a timer that fires at the same moment wins or loses as a whole.
- **Resume of a schedule:** the next slot is computed from now. Missed slots do not fire. **[C]**
- **Resume of a follow-up:** it keeps its time. If that time is past, it fires at once. **[C]**
- A resume sets `fire_attempts = 0`. A resume on an archived agent is refused.
- Only timers with origin `agent` are listed and changed. A system timer is the expiry of an
  approval, and a person must not stop it.
- Paused timers count against `max_active_per_inbox`. If they did not, an agent could fill the cap
  during a pause, and a resume would break it.
- The timer tool of the agent shows a paused timer as paused. The agent can cancel it and cannot
  resume it. If the agent did not see it, it would make the same schedule again.
- The archive of an agent cancels paused timers also.
- The rollback block of m0015 moves `paused` rows to `cancelled` before it restores the old CHECK. An
  older binary cannot read `paused`.

### 5.5 Memory

The API uses the `MemoryStore` port, so it works with the Postgres and the S3 adapter. The scope
comes from the inbox (its agent and principal), and never from the request.

- `PutMemoryFile` carries the version that the page read, or "must not exist" for a new file. A
  change in between gives `memory-conflict`. The page keeps the text of the user and offers a reload.
- `MemoryWorkspace` cannot be used directly. It takes its version from its own read, so it would
  overwrite a newer file. A new function in the core crate takes the path, the content and the version
  of the client. It checks the path, NUL, the caps and a file against a directory of the same name. It
  builds a `MemoryCommitSet`, which carries the expected version in both adapters.
- A write to the memory of an archived agent is refused with `agent-archived`. A read is allowed. An
  archive can land between the check and the write. This race is accepted.
- Three reasons, each with metadata that holds no path, content or version:

| Reason | HTTP / gRPC | Metadata |
|---|---|---|
| `memory-conflict` | 409 / `ABORTED` | none. The file changed, or it is missing, or it exists |
| `invalid-memory-file` | 400 / `INVALID_ARGUMENT` | `rule`: `path-invalid`, `path-is-directory`, `path-under-file` or `content-nul` |
| `memory-limit-reached` | 409 / `FAILED_PRECONDITION` | `limit`: `file-bytes`, `store-bytes` or `store-files` |

- **The CR rule.** A textarea changes CR and CRLF to LF. So the console shows a file that holds a CR
  as view only, and the user who may edit can still delete it. A file over 131,072 bytes is also view only,
  because the body of a Server Action is at most 1 MB.
- **Accepted races.** (1) The archive race above. (2) A write whose client disconnects after the
  commit can have no log line and no count. The write itself is correct. The flag that says a run is
  active can also be wrong: a later run, or a crashed run that no claim has closed yet.
- A run that writes the same path gets a conflict at its commit, and tries again. Its model and tool
  calls then repeat. The page warns before a save while a run of the inbox is active.

### 5.6 Capabilities

The zone id must be a service slug, and slugs come from the enum `Capability`. New keys, each reported
only when the gRPC listener serves it:

- `agents.registry` (PR 1): `AgentService`.
- `agents.operations` (PR 2, number 11): `OperatorService` events, inboxes and runs.
- `agents.approvals` (PR 2, number 12): `ApprovalService`. The number 10 is `iam.invitations`.
- `agents.memory` (PR 3, number 13): the memory RPCs of `OperatorService`. The host reports it only
  when gRPC is served and `memory.backend` is `postgres`, because the worker pool reads only that
  store. A host with S3 memory has no Memory tab.
- `agents.timers` (timer issue).

The console hides each section on its own when its key is absent. So a new console works with an older
agent host. Approvals are the exception: the tab shows "Approvals are not configured on this host".

Discovery reads `/v1/service-info` over HTTP (port 8086), and not over the gRPC port. The handler has
no state today. It must learn which gRPC services are mounted. A host with no gRPC port reports none.

## 6. The console

The app copies the structure of gateway-console. The server calls gRPC with the bearer of the
session. The browser never gets a token or the address of the agent host.

```
/agents                                landing (public)
/agents/orgs/[org]                     agents, inboxes that need attention (?inboxes=attention|all)
/agents/orgs/[org]/agents/[agent]      definition, its inboxes with principal
/agents/orgs/[org]/inboxes/[inbox]     tabs: Events | Runs | Approvals | Memory
/agents/orgs/[org]/approvals           every pending approval the caller can see
```

The done-when flow on the inbox page:

```
Support triage · inbox of ana@example.com                        You are the owner
[ Events ]  Runs   Approvals (1)   Memory

 Status: ( Dead )  Pending  Done
 ┌─────────────────────────────────────────────────────────────────────┐
 │ com.example.ticket.created   /webhooks/desk   14:02   dead · 5 tries │
 │ Reason: max attempts                         [ Details ]  [ Replay ] │
 └─────────────────────────────────────────────────────────────────────┘
        │ Replay → "A tool call that already ran can run again." → confirm
        ▼
 The event is pending. The page updates until the run ends.
 Run ended: deferred. 1 call waits for your approval.   [ Go to approvals ]
        ▼
 tool: send_refund   arguments: {...}   expires in 23 h   [ Approve ]  [ Deny ]
```

- The inbox section of the organization page has the filter `?inboxes=attention|all`. The default is
  `attention`. When `ListAgents` is forbidden for the caller, the default is `all`, and the section is
  titled "Your inboxes".
- An admin may not be able to read the email of a principal, because `agent_admin` does not have
  `ListMemberships`. The page then shows the PRN.
- A memory path never goes into a page URL, because `callIam` logs the request path.
- A user with no role sees only their own inboxes, and no agent list.
- The page polls while the replayed event is pending. It stops after a limit and shows a refresh
  button. The builder chooses the interval and the limit.
- Approval details and the decision form have one implementation that both zones use. The builder
  chooses the package. The check rules of the email flow do not change.
- For an admin, a private field shows "Only the owner can see this", not an empty field.
- Event bodies, notes, prompts and memory are untrusted text. The page shows them as plain text, with
  no HTML or Markdown rendering.
- Dynamic pages send `no-store`. Log lines hold no content.

## 7. Registration of the zone (PR 1)

- **Chart:** `zones.agents` with `enabled: false`, base path `/agents`, and the console image. Its
  backend is the agent host of the chart. `paigasus.validate` refuses the zone unless the `iam` zone,
  `agentHost.enabled` and `agentHost.grpcPort` are set. `paigasus.serviceSlugs` gets `agents`.
- **Version skew:** an older iam-console or gateway-console does not know the slug `agents`. It fails
  at the first request when the zone is on. The chart pins all console images. So the zone must stay
  off until the pinned images know the slug. The README and the upgrade notes say this.
- **First release:** the image does not exist before PR 1 merges. Use the `UNRELEASED_CHAINS`
  mechanism that the agent host used in SMA-911.
- **Identity provider:** the shared client needs the redirect URI `/agents/auth/callback` and the
  logout URI. This is a manual step for an operator, and the runbook must state it.
- **Switcher:** both existing consoles list the new zone.
- **Two-zone assumptions:** `ci/images/run.sh` near line 2620 supports exactly two zones. It needs a
  rewrite for N zones, not a third literal.
- **Other places:** `moon.yml`, `ci/images/chains.toml`, `ci/release-plan`, `ci/affected-graph`,
  `ci/next-public` (floor 3), `ci/helm-render`, the workflows `ci.yml`, `images.yml`, `chart.yml` and
  `release.yml`, `ci/actionlint/release_guard.py`, `ci/kind/run.sh`, the kind realm, `ts/tooling/dev-stack.ts`, and the dev environment of console-core.
  The plan must search for `gateway-console` again and account for each hit.
- **Copies that no gate requires:** the bounded hydration wait, the read-only e2e scan and the
  staged-build test (`ts/CLAUDE.md`). The new app must have them.

## 8. Tests

- **Done-when, backend (Rust, Postgres, scripted model):** an event dies, a replay makes it pending,
  the run defers a call, the queue lists it, the owner decides by id, and the tool runs once.
- **Done-when, console (Playwright, fakes):** the same flow through the pages.
- **Access matrix:** one table-driven test over every new RPC for an owner, an admin, an `org_admin`,
  another member, a user of another org, an API key, a wrong client and a marked request. It includes an
  unknown inbox, an unknown approval and an IAM outage. For the admin, it puts a
  known secret text in every private field, and asserts that the text is in no answer and no log line.
- **Replay:** two at once, not dead, archived, and each case of §5.2 (supersede, park, closed
  thread, trigger, mixed batch).
- **Timers (timer issue):** pause against a fire at the same time, resume after missed slots, and the cap.
- **Memory:** a stale version, a file against a directory, the caps, and both adapters.
- **Chart:** the goldens with the zone on and off, and one fixture for each new refusal.

## 9. Left to the builder

Field numbers and message names, page sizes, the poll interval, component structure, the package of
the shared approval form, and the text of the pages within the rules above.

## 10. Risks

- **PR 1 touches many CI gates.** Most of its work is registration, not pages.
- **A replay repeats side effects.** The agent host cannot know which external effects happened. The
  dialog warns. The tool permission check still applies.
- **A replayed event that always fails** can use the attempts of newer events of the same thread.
- **An admin has weak facts about a dead event.** This is the cost of the privacy rule. The admin
  sees the dead reason and the `error_class` of the runs, and asks the owner for the error text.
