# SMA-963: agent timers in a run, and the Timers page

- Linear: SMA-963. Project: Paigasus Agent Host. Split out of SMA-799 on 2026-12-18.
- Builds on: SMA-788 (timers), SMA-790 (run loop and commit), SMA-799 (agents console).
- The approved rules: `docs/superpowers/specs/2026-12-18-sma-799-agents-console-design.md`, §3 and
  §5.4. This document does not change them. It adds the decisions below and the details for the
  builder.
- Status: approved by Sven on 2026-12-21. Revised after a builder check and an adversarial
  challenge (§11).

Marks: **[S]** is a decision of Sven. **[C]** is a call of the author that Sven can change.
**[799]** is a rule that SMA-799 approved.

Paths without a prefix are under `rs/crates/services/paigasus-agent-host/`. `core/` is
`rs/crates/libs/paigasus-agent-host-core/src/`.

## 1. Intent

No agent can make a timer today. SMA-788 made the four timer tools and `PgTimerStore::apply_in`.
No production code registers the tools for a run, and the run commit does not call `apply_in`.
So a Timers page would always be empty.

This issue lets an agent wake itself, and gives the operator the control to stop it.

**Done when:** an agent makes a schedule in a run. An operator sees it in the console and pauses
it, and it does not fire. The operator resumes it, and it fires at the next slot.

## 2. Goals, non-goals, anti-goals

Goals:

- G1. A run registers the timer tools that its agent definition lists.
- G2. The run commit writes the timer changes of the run, as the commit contract of the agent-host
  README states.
- G3. A timer status `paused` (m0015), with a manual rollback block in the README and a test that
  runs it.
- G4. Four operator RPCs: `ListTimers`, `PauseTimer`, `ResumeTimer`, `CancelTimer`, with the
  capability `agents.timers` and the error reason `timer-not-active`.
- G5. A Timers tab on the inbox page of `ts/apps/agents-console`.

Non-goals:

- N1. An operator action on a `failed` timer. A `failed` timer is final and read only. The owner
  reads its failure text. The agent can make a new timer. **[S]**
- N2. An operator creates or edits a timer. The issue asks for list, pause, resume and cancel. **[C]**
- N3. System timers (the expiry of an approval) in the list or the actions. **[799]**
- N4. A list of the timers of all inboxes of an org. The list is per inbox, as the other tabs. **[C]**
- N5. A change to the creation budget, or to how the scheduler fires a row. **[C]**
- N6. A retention job for `done`, `cancelled` or `failed` rows. **[C]**

Anti-goals:

- A1. An existing agent starts to wake itself only because the host was deployed (§4.1).
- A2. A paused timer fires.
- A3. A resume or a pause lets an inbox go above `max_active_per_inbox`.
- A4. An admin reads a timer note or a failure text of another person, also through an error
  message, a log line or a page payload. **[799]**
- A5. An agent uses the operator API to resume its own timer. **[799]**
- A6. An archived agent keeps an active or paused timer.

## 3. Approaches and delivery

- **A. One PR.** All of it in one PR, as the Memory PR (#671). The done-when flow is in one place.
  The PR is very large: both the host and the console, and one long review loop.
- **B. Two PRs in a stack (chosen by Sven [S]).** PR 1 is the backend. PR 2 is the console.
- **C. The wiring first, then the controls.** Rejected: one release would let agents make timers
  with no operator control. SMA-799 §5.4 names this risk.

| PR | Content | Done-when test |
|---|---|---|
| 1 | §4 and §5: tool registration, the commit step, m0015, the paused rules, the four RPCs, `timer-not-active`, `agents.timers`, metrics, docs | Rust, Postgres, scripted model (§8.1) |
| 2 | §6: the Timers tab, the fake host, the Playwright test | Playwright with fakes (§8.2) |

PR 2 starts from `main` after PR 1 merged. PR 1 does not name SMA-963 in its title, body or
commits in a way that closes the issue. Only PR 2 closes it.

**The window between the two releases.** release-plz can release the host before PR 2 merges.
Until the console ships, the four RPCs are the only operator control. Sven accepts this window.
**[S]** No agent gets the tools unless its definition lists them. The PR 1 changelog and the runbook
say: do not list timer tools before the console with the Timers tab is deployed. The host release
is not held.

## 4. The run (PR 1)

### 4.1 Which runs get the tools

A run gets a timer tool only if the agent definition lists the tool name. **[C]** This is the rule
of the other tools. No existing definition lists a timer tool, so no agent starts to wake itself
after the deployment (A1). The runbook gets a SQL query that lists the definitions with a timer
tool name, to check A1 before and after the upgrade.

- `KNOWN_TOOLS` (`adapters/helikon/capabilities.rs`) gets the four names. Else a definition with
  them is refused as `unknown-tool`.
- **The tools come as a set.** A definition that lists `schedule_follow_up` or `create_schedule`
  must also list `list_timers` and `cancel_timer`. Else the registry refuses the definition with the
  existing reason for an invalid definition field. **[C]** Reason: an agent that cannot list its
  timers cannot see that an operator paused one, and it makes the same schedule again (the reason
  of the [799] rule). A definition with only `list_timers`, or with `list_timers` and
  `cancel_timer`, is valid.
- `build_agent` (`adapters/helikon/mod.rs`) gets four match arms and a timer workspace parameter.
  Its doc comment "timers are out of scope" goes.
- **The summary and the flush keep the tool array of the run.** The summary request and the flush
  request must carry the same tool array as the run, so that they read the cache entry of the run
  (spec D10 of SMA-790, `summarizer.rs`, `refuse_all_but_memory`). So both build the timer tools
  of the definition, in the order of the definition, over a closed `TimerWorkspace` that refuses
  every call. The summarizer runs no tool. The flush turn already replaces every tool except
  `memory` by a refusal stub, and its tier map holds only `memory`. The existing wire test that
  pins the summary request against the run request gets a definition with the four timer tools.
- The tool tiers stay as SMA-788 set them: `list_timers` is read only, the other three are internal
  writes.

Every run that the worker claims gets the tools: a first run, a run after an approval decision or
expiry, and a run of a replayed event. They all take the same path in `application/worker/run.rs`.

### 4.2 The workspace of a run

The application layer names no adapter. So:

- `TimerDeps` (`PgTimerStore`, `BundledTzResolver`, the id source, the run clock) goes into
  `WorkerPorts`. `main.rs` wires the production pieces.
- `TimerCaps` goes into `WorkerSettings`. The thread TTL is already in `ClaimConfig`.
- The workspace and `PgRunCommitter` take `TimerCaps` from the same config value. Two different
  values would make `CapExceeded` permanent at the commit.

`run.rs` makes one `TimerWorkspace` per run, as it makes the outbox workspace, and puts it in
`RunSpec`. After the run, the host seals the workspace and puts the `TimerChanges` in `RunRecord`
(new field `timers`). Every constructor of `RunRecord` gets the field.

### 4.3 The commit step

The commit gets a new step **5c, after 5b** (the defer step) and before the events (6). The module
doc of `run_commit/commit.rs` names this slot. The step calls `PgTimerStore::apply_in` with the
transaction, the inbox and the caps. Step 1 already holds the `inbox_lease` row lock and has
compared the lease token, so `apply_in` runs under the lease fence.

- The step runs only for a run outcome that finishes its claimed events: `completed`, `deferred`
  or `stopped`. A `failed` run commits no timer change (README contract: a retry makes new ids).
- Empty changes skip the step.
- **The archive.** Today step 1a locks the agent row (`FOR SHARE`) only for a deferred commit. It
  now also runs for every commit whose `TimerChanges` is not empty. If the agent is archived, the
  step writes no timer change, as step 5b does. Else a completed run that started before an archive
  would write active timers after the archive cancelled the old ones (A6). The lock order lease,
  then agent, is the order that the deferred commit already uses. The archive never locks a lease
  row, so no cycle comes from this.
- **Cancel order.** `apply_in` sorts its cancels by timer id before it updates them.
  `CANCEL_TIMERS_SQL` of the archive locks the rows in id order (a subquery with `ORDER BY id FOR
  UPDATE`) before it updates them. Else a commit with two cancels and an archive can deadlock.
- Result mapping:

| Result of `apply_in` | `CommitError` | Effect |
|---|---|---|
| `Ok(report)` | none | Go on. A cancel of a timer that is no longer live is reported, not refused. |
| `CapExceeded`, `BudgetExceeded` | `Store` (transient) | The commit retries, then the run backs off as transient, as the README contract says. The tool checks both limits first, so only a race gets here. The events can die after `claim.max_attempts`. |
| `InboxMismatch`, `InvalidInsert` | `Refused` | Log at `error`. A deterministic failure commit. These are bugs. |
| `LeaseMissing`, a database error | `Store` | As the other steps. |

`PgRunCommitter` gets the timer store and the caps with a builder method, as `with_approvals`.

### 4.4 The README and the module docs

- "Nothing registers them for a run before SMA-790" and the top doc of `timer_tools.rs` change to
  say how a definition enables the tools, and that they come as a set.
- The commit contract section gets one line that names step 5c.
- The status table, the config row of `max_active_per_inbox`, and the refusal list say that
  `paused` counts with `active`.
- The `CountCap` refusal text (`core/timer/text.rs`) says that paused timers count.
  `LIST_TIMERS_DESCRIPTION` stops saying "active".

## 5. Paused, and the operator API (PR 1)

### 5.1 Migration m0015

`m0015_add_timer_paused`:

- Drop the CHECK of m0004 by its generated name `timer_status_check`, and add a named CHECK
  `timer_status_words` with `active`, `paused`, `done`, `cancelled`, `failed`. A test proves the
  generated name on a fresh m0004 schema.
- Replace the partial index `timer_inbox_active` (`WHERE status = 'active'`) with
  `timer_inbox_live` on `status IN ('active', 'paused')`, because the cap count reads both (§5.2).
  `timer_due` stays: the scheduler reads only `active` rows, so a paused timer does not fire (A2).
- Add the partial index `timer_inbox_agent_listed` on `(inbox_id, created_at DESC, id DESC) WHERE
  origin = 'agent' AND status IN ('active', 'paused', 'failed')` for the operator list. Done and
  cancelled rows stay, with no retention (N6).
- `down` moves `paused` rows to `cancelled`, drops the two new indexes, restores
  `timer_inbox_active`, and restores the old CHECK **with the name `timer_status_check`**, so that a
  second `up` finds it. An older binary cannot read `paused`. **[799]**

**The sidecar.** The test `the_sidecar_waits_for_the_last_migration` requires that
`REQUIRED_MIGRATION` of the egress sidecar is the last migration. m0015 bumps it to
`m0015_add_timer_paused` (`paigasus-egress-core/src/control.rs`, its test, and the egress-proxy
README). **[C]** The sidecar does not read `timer`, so the cost is only the start order on upgrade.

**The README block.** `#### m0015: the paused timer status` goes above the m0014 block, in the same
form. The ```sql block:

1. `BEGIN;`
2. `LOCK TABLE timer IN ACCESS EXCLUSIVE MODE;` (a pause between the update and the ALTER would
   make the ALTER fail).
3. Move `paused` to `cancelled`. Restore the indexes and the CHECK as `down` does.
4. Delete the migration row. `COMMIT;`

A second, optional statement follows in the README, with the text that says when to run it:
`UPDATE timer SET status = 'cancelled', updated_at = now() WHERE origin = 'agent' AND status =
'active';`. Reason: the old binary still fires agent timers, but it has no tool and no RPC to
control them. Without the statement, only an archive stops them. **[C]**

`tests/schema_pg.rs` gets a test that seeds a paused and an active agent row, runs the block,
asserts that the paused row is `cancelled` and that the old CHECK refuses `paused`, runs the optional
statement and asserts that the active row is `cancelled`, and runs `Migrator::up` again. The runbook
gets an upgrade note for m0015, as for m0014.

Existing tests that change: every `Migrator::down` count, the `timer_checks_hold` assertion that
`paused` is refused (it is now accepted), the stand-in name `m0015_unknown` (now `m0016_unknown`),
and the sidecar test.

### 5.2 The paused rules in the host

The rules of SMA-799 §5.4 **[799]**, with the places that change:

| Rule | Place |
|---|---|
| `TimerStatus` gets `Paused`, with `as_str` and `parse` | `core/timer/mod.rs`; else a paused row fails to decode and a list drops it |
| Cancel by the agent: `active` or `paused` | `TimerWorkspace::cancel` and the cancel SQL of `apply_in` |
| The agent cannot resume | no change: no resume tool exists |
| The agent sees a paused timer as paused | `list_active` becomes a list of live timers (`active` or `paused`); `list_line` adds ` (paused by an operator: it does not fire. Do not cancel it to make it again.)` |
| Paused timers count against `max_active_per_inbox` | `active_agent_count`, `active_agent_ids` and the tool check count `active` and `paused` |
| The archive cancels paused timers | `CANCEL_TIMERS_SQL` in `agent_registry.rs` |
| Only `origin = 'agent'` rows are listed or changed | every new query binds the origin |

The empty list text "There are no active timers." becomes "There are no timers." **[C]**

**The operator changes.** Each change is one transaction, in this order (agent, then timer, as the
archive locks):

1. Read the agent of the inbox with `FOR SHARE`. An archived agent gives `agent-archived`, for
   pause, resume and cancel. **[C]** for pause and cancel, **[799]** for resume. A paused timer of an
   archived agent would else stay forever, because nothing cancels it later.
2. Lock the timer row with `SELECT ... FOR UPDATE`, bound to the inbox and `origin = 'agent'`. No
   row gives `NotFound`. This read tells `NotFound` from `timer-not-active`, which one conditional
   update cannot do.
3. Check the status: pause needs `active`, resume needs `paused`, cancel needs `active` or `paused`.
   Else `timer-not-active`.
4. Write: pause sets `paused`. Cancel sets `cancelled`. Resume is below. Each sets `updated_at`.

**Resume.** A new core function next to `plan_fire`, for example `plan_resume(&Timer, now,
walk_bound) -> Result<ResumePlan, ResumeError>`, with unit tests on fixed times:

- `now` is the database `clock_timestamp()`, read after the agent lock and the timer lock, because
  the database clock decides what is due (README). It is not `now()`, the start of the
  transaction: a slot that passes while the resume waits for a lock would then look future and
  fire, but a missed slot must not fire. The host clock is not used.
- A follow-up keeps `scheduled_at` and sets `next_fire_at = scheduled_at`. A past time fires at the
  next scheduler tick. **[799]**
- A schedule keeps its stored `next_slot` when the instant of that slot is after `now`: that slot
  has not fired, so it is not missed. Else it walks with `next_after` from the stored slot, as the
  scheduler does, to the first slot after `now`. It sets `next_slot`,
  `next_slot_second`, `scheduled_at` and `next_fire_at` from the result. Missed slots do not fire.
  **[799]** No horizon check, because `plan_fire` has none.
- The write sets `status = 'active'` and `fire_attempts = 0`. **[799]**
- **A schedule that cannot be computed** (a walk error, or a zone that tzdata no longer knows) can
  never fire. The resume then sets the row to `failed` with the failure category that the scheduler
  writes for the same error, and answers with the `failed` timer. **[C]** The page then shows it as
  failed. The log line holds the category only, never the cron or zone text.

**The archive and an operator change at the same time.** Both lock the agent row, the archive
exclusively and the change with `FOR SHARE`. So one of them runs first as a whole. An archive that
committed first gives `agent-archived`.

**A fire and a pause at the same time.** The scheduler takes due rows with `FOR UPDATE SKIP
LOCKED`. If the fire wins, the pause reads the new row: a fired follow-up is `done` and the pause
gives `timer-not-active`. A fired schedule stays `active` with its next slot, and the pause
succeeds. If the pause wins, the scheduler skips the row or no longer selects it.

**Known effects, documented and not changed** (N5):

- A follow-up that failed a fire, and then gets a pause and a resume before the back-off of the
  scheduler writes, can match the back-off guard again. The fire then waits one back-off step. The
  impact is low. The tests do not race this.
- A resumed past follow-up keeps `scheduled_at`, so `agent_host_timer_fire_lag_seconds` records the
  pause length. The runbook metric table says this.

A resume does not change the count against the cap, because a paused timer already counts (A3).
A resume does not count against the creation budget, because it creates no row.

### 5.3 The RPCs

Four RPCs join `OperatorService` in `contracts/proto/paigasus/agents/v1/agents.proto`. They reuse
the enums `TimerKind` and `TimerOrigin`, and add a `TimerStatus` enum. A timer id is a UUID string.
An id that does not parse gives `invalid-argument`.

| RPC | Input | Answer |
|---|---|---|
| `ListTimers` | inbox PRN, `status` filter (`live` or `failed`), `page_size`, `page_token` | the access level, the timers, the next token |
| `PauseTimer` | inbox PRN, timer id | the access level, the timer after the change |
| `ResumeTimer` | inbox PRN, timer id | the access level, the timer after the change |
| `CancelTimer` | inbox PRN, timer id | the access level, the timer after the change |

`live` is `active` and `paused`. It is the default. `failed` is `failed`. **[C]** Failed rows have no
retention (N6), so a separate filter keeps them from pushing live timers off the first page. The
order is newest first by `(created_at, id)`, with the cursor of `application/operator/cursor.rs`,
scoped to the inbox and the filter.

**The timer in an answer** is one view for the list and the three writes: id, kind, status,
`created_at`, `scheduled_at`, `next_fire_at`, `last_fired_at`, `fire_count`, `fire_attempts`, the
cron text and the zone of a schedule, and the private fields note and failure text.

The operator view has its own row type. It reads the cron and the zone as text, with no parse, and
it carries `failure`. Reason: `list_views` drops a row that does not decode, and the scheduler
writes exactly such rows as `failed` with an unknown zone or an invalid cron. The owner must see
them (N1).

**Access [799]:**

- Owner, and admin of a service-account inbox: every field.
- Admin (`ManageAgents`): every field except the note and the failure text. The server leaves them
  out of every answer, the writes included, and states the access level.
- Pause, resume and cancel: owner and admin.
- An API key is refused. A request with `paigasus-agent-egress` is refused (the slot already does
  this for every RPC that is not in the read allow-list, `ListTimers` included). Any other caller
  gets `Forbidden`. An unknown inbox gives the same answer as a refused one.
- After the access check, a timer id of another inbox, or a `system` timer, gives `NotFound`.

**Errors:**

- `timer-not-active` (new, 936, HTTP 409, gRPC `FAILED_PRECONDITION`): the timer is not in a status
  that allows this change. One reason covers the three RPCs, because the page does the same thing
  for each: it reloads and shows the current state. **[C]** The answer holds no note and no failure
  text.
- `agent-archived` (exists): any change on a timer of an archived agent.
- The new reason goes in `error.proto`, the generated code of the three languages, the registry
  test, `AdminError`, the HTTP and gRPC mappings and their tests, the TS presentation table, the
  README error table, the changelog and the runbook table. Commit 7fe8ed3c (#671) is the model.

**Logs and metrics [799]:** each write makes one `info` line with the action, the caller PRN, the
inbox PRN and the timer id. It has no note, no failure text, no cron and no zone text. A new counter
`agent_host_timer_operator_changes_total{action, result}` counts the writes, with `action` in
`pause`, `resume`, `cancel`, and `result` in `changed`, `not_active`, `not_found`, `archived`,
`forbidden`, `error`. A resume that ends as `failed` counts as `changed`. The host describes the
counter and primes it at zero at boot. **[C]** The builder may change the label words.

### 5.4 The capability

`CAPABILITY_AGENTS_TIMERS = 14` in `service_info.proto`, with the wire key `agents.timers`. The
host reports it when it serves gRPC, with the other operator capabilities. **[C]** The list and the
changes use Postgres only, so they work on a replica that does not run the scheduler.

## 6. The console (PR 2)

The Timers tab follows the Memory tab of PR #671 in its structure: the capability check in
`loadInbox`, a list call only for the active tab, server actions that the page passes as props,
copy in one file, and the views that drop private fields for an admin.

The tab order is Events | Runs | Approvals | Timers | Memory. **[C]** The tab is hidden when the host
does not report `agents.timers`, and `?tab=timers` then falls back to Events.

```
Support triage · inbox of ana@example.com                          You are the owner
 Events   Runs   Approvals   [ Timers ]   Memory

 Show: ( Live )  Failed

 ┌───────────────────────────────────────────────────────────────────────────────────┐
 │ Schedule  "0 9 * * 1-5" Europe/Berlin    Active   Next 22 Dec 09:00 CET  Fired 14× │
 │ Note: Send the daily digest of new tickets.               [ Pause ]  [ Cancel ]   │
 ├───────────────────────────────────────────────────────────────────────────────────┤
 │ Follow-up                                Paused   Due 23 Dec 15:00 UTC            │
 │ Note: Check if the refund arrived.                        [ Resume ]  [ Cancel ]  │
 └───────────────────────────────────────────────────────────────────────────────────┘

 Failed:
 │ Follow-up                                Failed   Due 20 Dec 10:00 UTC  Tried 10× │
 │ Failure: the inbox thread was closed.                                            │
```

- **Times.** A schedule shows its times in its own zone, with the zone name. A follow-up shows UTC.
  A server render does not know the zone of the browser. **[C]**
  - Active, not in back-off: the next fire.
  - Active, in back-off (`next_fire_at` after `scheduled_at`): the slot, and "retry at" the next
    fire.
  - Paused follow-up: its due time, and "fires at once when resumed" if that time is past.
  - Paused schedule: "Paused. It fires at the first slot after a resume."
  - Failed: its due time and the number of tries.
- **Actions.** Pause and Resume have no dialog. Cancel has a confirm dialog that says the change is
  final. A `failed` row has no action (N1). When the inbox header says that the agent is archived,
  the page shows no action. After a `timer-not-active` answer the page reloads the list and says
  that the timer could not change and the list shows its current state.
- **What a pause does.** The page and the runbook say that an agent can cancel a paused timer and
  make a new one. An archive stops the existing timers, and the agent cannot undo it. A definition
  edit that removes the timer tools stops only new timer calls: the existing timers keep their
  status and fire until an operator pauses or cancels them, or until an archive.
- **Admin.** The note and the failure text show "Only the owner can see this".
- **Untrusted text.** The note, the failure text and the cron text are plain text, with no HTML or
  Markdown rendering. **[799]**
- Dynamic pages send `no-store`. Failure results hold no host message.
- The fake agent host in `ts/packages/paigasus-console-core/testing` gets a stateful timer fake and
  the four RPCs. The fake returns fixed next slots. It does not compute cron in TypeScript (ADR-0005).
  The e2e leak scan registers the note and the failure text as secrets.

## 7. Release and upgrade

- PR 1 changes the agent host, the egress sidecar requirement and the contracts. release-plz
  versions them. The runbook says: run m0015 before a definition lists a timer tool; check A1 with
  the SQL of §4.1; how to roll back, with the optional statement of §5.1.
- **A rolling deploy.** An old replica next to a new one ignores a paused row in its scheduler and
  its tools (both select `active`). An archive on an old replica does not cancel a paused timer.
  The runbook says to replace all replicas before an operator pauses a timer.
- PR 2 changes agents-console. A new console works with an older host, because the tab needs
  `agents.timers`.

## 8. Tests

### 8.1 PR 1 (Rust, Postgres through testcontainers, scripted model)

Tests that need a slot in the past move the rows with SQL, as other `*_pg.rs` tests do, and do not
wait for a real minute.

- **Done-when, backend:** an agent definition lists the four timer tools. A scripted run makes a
  schedule, and the run commits. `ListTimers` shows it as `active`. `PauseTimer` makes it `paused`,
  and a scheduler tick with the row due does not fire it. `ResumeTimer` makes it `active` with the
  next slot after the database time, and a scheduler tick at that slot fires it once.
- **The commit step:** a `completed` run writes its inserts and cancels. A `failed` run writes none.
  A cap that a concurrent change filled rolls back the run as transient. A completed run that
  commits after an archive writes no timer. A deferred run of an archived agent writes none.
- **Registration:** a definition with a timer tool passes the registry. A definition with a create
  tool and without `list_timers` or `cancel_timer` is refused. A run without timer tools has none.
  The summary and the flush tool arrays equal the tool array of the run. A timer call in the flush
  turn gets the refusal.
- **Paused rules:** pause against a fire at the same time; resume after missed slots; a past
  follow-up fires at once after a resume; a resume of a schedule whose zone is unknown makes it
  `failed`; paused timers count against the cap; the agent sees a paused timer as paused and can
  cancel it; the archive cancels a paused timer; an archive and a resume at the same time; each
  change on an archived agent; `fire_attempts` is 0 after a resume; two cancels in a commit and an
  archive at the same time do not deadlock.
- **`plan_resume`:** unit tests with fixed times for both kinds, missed slots, and a DST change.
- **The operator list:** the `live` and `failed` filters, the cursor, and a row with an unknown zone
  that the list still shows.
- **Access matrix:** the four RPCs for an owner, an admin, an admin of a service-account inbox, an
  `org_admin`, another member, a user of another org, an API key and a marked request. It includes
  an unknown inbox, a timer of another inbox, a system timer and an id that does not parse. For the
  admin, a known secret text in the note and the failure text is in no answer and no log line.
- **m0015:** up and down, the CHECK names, the indexes, and the README blocks.
- **Capability:** `agents.timers` with gRPC, and none without.

### 8.2 PR 2 (vitest and Playwright with fakes)

- **Done-when, console:** the fake host has an active schedule. The owner pauses it, sees it
  paused, resumes it, and sees the next slot.
- The views drop the private fields for an admin. Cancel needs the confirm. A `timer-not-active`
  answer reloads the list. The `failed` filter. An archived agent shows no action. A host without
  `agents.timers` hides the tab.

## 9. Left to the builder

Field numbers and message names, the page size, the component structure, the metric label words
within §5.3, how the closed timer workspace of the summary and the flush is made, the text of the
pages within the rules above, and the time format on the page.

## 10. Risks

- **Agents can wake themselves.** The creation budget and the cap limit it. A definition must list
  the tools. The operator can pause and cancel.
- **An agent can undo a pause.** It can cancel a paused timer and make the same schedule again,
  within the cap and the budget. The list text asks it not to. An archive is the stop that it
  cannot undo: it cancels the existing timers. A definition edit that removes the timer tools stops
  only new timer calls. The existing timers fire until an operator pauses or cancels them, or until
  an archive. This follows from the [799] rule that the agent can cancel a paused timer.
- **A paused timer holds a slot of the cap.** An agent whose paused timers fill the cap cannot make a
  new timer until a timer is cancelled, by the agent or by the operator. Only a cancel frees a slot:
  a resume does not, because a paused timer counts against the cap (§5.2). The refusal text says
  why.
- **A resume of a past follow-up fires at once.** The page says this before the operator resumes.

## 11. Review record

Two reviews read the first draft: a builder check and the adversarial spec challenge (verdict:
approve with changes).

Folded in: the summary and flush tool arrays (the one blocker), the agent lock in the commit for
an archive race, the sidecar requirement, the optional rollback statement, the tool set rule, the
resume computation (`plan_resume`, the database clock, `next_after`, no horizon check, `failed` on a
walk error), the operator row type that does not drop rows, the `CommitError` mapping, the cancel
order against deadlocks, the slot name 5c, the write answers and privacy, `NotFound` against
`timer-not-active`, the lock in the rollback block and the CHECK name, the docs list, the
dependency injection, the agent lock on every change, the list index and filter, the A1 check, the
log categories, the console time display, and the rolling deploy.

Documented and not changed: the back-off guard after a pause and a resume, and the fire-lag
histogram (§5.2).

Decided by Sven: the window between the PR 1 and PR 2 releases is accepted, with a changelog and
runbook note (§3).
