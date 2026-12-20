# Agents console, PR 2: inboxes, events, replay, runs and approvals — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** An operator finds a dead event, replays it, and approves the deferred call that it produced, all from the console.

**Architecture:** The agent host gets a gRPC `OperatorService` (inboxes, events, replay, runs) and two new RPCs in `ApprovalService`. One access check for each inbox gives owner, admin or refused, and the server removes the private fields. `ts/apps/agents-console` gets an inbox page, an approvals page and the first Server Actions of the zone. The approval view moves to `@paigasus/ui`, so that both zones use one implementation.

**Tech Stack:** Rust (tonic, SeaORM, Postgres), buf, Next.js 16, React 19, Connect-ES, vitest, Playwright, Moon.

**Spec:** `docs/superpowers/specs/2026-12-18-sma-799-agents-console-design.md`. This plan covers PR 2 of §4: §3, §5.1 to §5.3 (PR 2 rows), §5.6 (two keys), §6 (all pages except memory) and the PR 2 tests of §8. PR 3 (memory) gets its own plan.

## Global Constraints

- `H` = `rs/crates/services/paigasus-agent-host`. `AC` = `ts/apps/agents-console`. `GC` = `ts/apps/gateway-console`. `CC` = `ts/packages/paigasus-console-core`.
- Privacy (spec A2): the server removes private fields. An admin gets no event body, subject or `last_error`, no run `final_output` or `error`, and no approval tool, prompt or arguments. This holds for answers, error messages, log lines and page payloads.
- Approval (spec A1): only the inbox owner decides. An admin gets `approval-forbidden`, also for a service-account inbox.
- Callers: only an OIDC user. An API key and a request with the header `paigasus-agent-egress` are refused before any store read.
- An unknown inbox and a refused one give the same answer (`Forbidden`). An IAM outage gives `Unavailable`, never a shorter list.
- Every query for a row by id also binds the inbox.
- Every write makes one log line with the action, the caller PRN, the inbox and the row id, and no content.
- The principal kind comes from the port `PrincipalCheck`. A host without it, and a failed kind lookup, treat the principal as a person.
- Untrusted text (event body, prompt, arguments, output) renders as plain text only. No HTML, no Markdown, no link.
- The browser never gets a token or the address of the agent host. Agent host calls log through `callAgents`, with no path.
- Additive proto changes only. After a proto edit: `buf format -w` in `contracts/`, then `moon run contracts:generate`. Commit the Rust, Python and TypeScript output.
- Every source file opens with `SPDX-License-Identifier: Apache-2.0`. Relative TypeScript imports have no extension. `proxy.ts` imports only `@paigasus/auth/middleware`.
- Text in pages, comments, docs and commits uses Simplified Technical English.
- Commits: conventional, with scope, body lines of 100 characters or fewer, no line with `#NNN`, and the trailer `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Never `--no-verify`. Never `git commit --amend`, `git reset` or a bare `git stash`. No text that closes SMA-799.
- Shell: `export PROTO_REPORTER=text PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`. Install nothing on the host. Do not read `.env*` files, `*.pem` files or `secrets/` folders.
- Postgres tests need Docker. A test that skips because Docker is absent is not a pass: say so in the report.

## Review Focus

1. An event with a very large or non-JSON `data`: expect a cut body with a note, and no failed RPC. Test in Task 4.
2. An inbox principal who left the organization: expect a refusal, not the owner view. Test in Task 3.
3. A page that was open before the event was replayed by another person: expect the current state and a clear text, not an error page. Test in Task 11.
4. A host with `[iam]` and gRPC but no `[approvals]`: expect "Approvals are not configured on this host" in the tab, and every other section works. Test in Tasks 7 and 10.
5. Two events with the same `received_at` at a page border: expect each event exactly once. Test in Task 4.

---

### Task 1: The contract

**Files:**
- Modify: `contracts/proto/paigasus/agents/v1/agents.proto`, `contracts/proto/paigasus/common/v1/service_info.proto`, `contracts/proto/paigasus/common/v1/error.proto`
- Modify: `rs/crates/libs/paigasus-proto/src/{capability.rs,error.rs}`; `ts/packages/paigasus-proto/src/{capability,error}.test.ts`; `ts/packages/paigasus-discovery/src/types.ts`, `tests/vocabulary.test.ts`; `ts/packages/paigasus-sdk/src/errors/presentation.ts`, `tests/presentation.test.ts`; `ts/packages/paigasus-sdk/src/agents.ts`
- Modify: the `ApprovalService` impl in `H/src/adapters/grpc/approval_service.rs` (two methods that answer `Status::unimplemented`, until Task 6)
- Regenerate: the Rust, Python and TypeScript output

**Interfaces (produces):**

```proto
enum InboxAccess {
  INBOX_ACCESS_UNSPECIFIED = 0;
  INBOX_ACCESS_OWNER = 1;
  // Private fields are absent.
  INBOX_ACCESS_ADMIN = 2;
  // The principal is a service account, so the private fields are present. No decision is allowed.
  INBOX_ACCESS_ADMIN_SERVICE_ACCOUNT = 3;
}
enum InboxEventStatus { INBOX_EVENT_STATUS_UNSPECIFIED = 0; INBOX_EVENT_STATUS_PENDING = 1; INBOX_EVENT_STATUS_DONE = 2; INBOX_EVENT_STATUS_DEAD = 3; }
// UNSPECIFIED on a dead event means "unknown".
enum EventDeadReason { EVENT_DEAD_REASON_UNSPECIFIED = 0; EVENT_DEAD_REASON_MAX_ATTEMPTS = 1; EVENT_DEAD_REASON_SCREENED = 2; }

message OperatedInbox {
  string inbox_prn = 1; string agent_prn = 2; string agent_name = 3; string principal_prn = 4;
  InboxAccess access = 5; uint64 dead_events = 6; uint64 open_approvals = 7; bool agent_archived = 8;
}
message InboxEventSummary {
  string event_id = 1; string type = 2; string source = 3; google.protobuf.Timestamp received_at = 4;
  InboxEventStatus status = 5; uint32 attempts = 6; EventDeadReason dead_reason = 7;
  // The event waits for an approval in its thread.
  bool waiting_on_approval = 8;
  uint32 replay_count = 9; google.protobuf.Timestamp replayed_at = 10; string replayed_by = 11;
}
message OperatorRun {
  string run_id = 1; string inbox_prn = 2; string status = 3; string report = 4; string error_class = 5;
  google.protobuf.Timestamp started_at = 6; google.protobuf.Timestamp finished_at = 7;
  optional uint64 input_tokens = 8; optional uint64 output_tokens = 9;
  InboxAccess access = 10;
  // Private. Absent for INBOX_ACCESS_ADMIN.
  optional string final_output = 11; optional string error = 12;
}
// Private. Absent for INBOX_ACCESS_ADMIN.
message InboxEventContent { string subject = 1; string data_json = 2; bool data_truncated = 3; string last_error = 4; }

message ListOperatedInboxesRequest { string org_prn = 1; optional string agent_prn = 2; bool needs_attention = 3; uint32 page_size = 4; string page_token = 5; }
message ListOperatedInboxesResponse { repeated OperatedInbox inboxes = 1; string next_page_token = 2; }
message GetOperatedInboxRequest { string inbox_prn = 1; }
message GetOperatedInboxResponse { OperatedInbox inbox = 1; }
message ListInboxEventsRequest { string inbox_prn = 1; InboxEventStatus status = 2; uint32 page_size = 3; string page_token = 4; }
message ListInboxEventsResponse { repeated InboxEventSummary events = 1; string next_page_token = 2; InboxAccess access = 3; }
message GetInboxEventRequest { string inbox_prn = 1; string event_id = 2; }
message GetInboxEventResponse { InboxEventSummary event = 1; InboxAccess access = 2; InboxEventContent content = 3; repeated OperatorRun runs = 4; }
message ReplayInboxEventRequest { string inbox_prn = 1; string event_id = 2; bool confirm_end_approval = 3; }
message ReplayInboxEventResponse { InboxEventSummary event = 1; bool waiting_on_approval = 2; }
message ListRunsRequest { oneof scope { string inbox_prn = 1; string agent_prn = 2; } uint32 page_size = 3; string page_token = 4; }
message ListRunsResponse { repeated OperatorRun runs = 1; string next_page_token = 2; }

service OperatorService {
  rpc ListOperatedInboxes(...); rpc GetOperatedInbox(...); rpc ListInboxEvents(...);
  rpc GetInboxEvent(...); rpc ReplayInboxEvent(...); rpc ListRuns(...);
}

enum PendingApprovalHidden { PENDING_APPROVAL_HIDDEN_UNSPECIFIED = 0; PENDING_APPROVAL_HIDDEN_NOT_OWNER = 1; PENDING_APPROVAL_HIDDEN_APPROVER_CLIENT_REQUIRED = 2; }
message PendingApproval {
  string approval_id = 1; string inbox_prn = 2; string agent_name = 3;
  google.protobuf.Timestamp created_at = 4; google.protobuf.Timestamp expires_at = 5;
  InboxAccess access = 6;
  // Set when `approval` is absent.
  PendingApprovalHidden hidden = 7;
  // Present only for the owner with an approver client.
  Approval approval = 8;
}
message ListPendingApprovalsRequest { string org_prn = 1; optional string inbox_prn = 2; uint32 page_size = 3; string page_token = 4; }
message ListPendingApprovalsResponse { repeated PendingApproval approvals = 1; string next_page_token = 2; }
message DecidePendingApprovalRequest { string inbox_prn = 1; string approval_id = 2; ApprovalDecisionKind decision = 3; }
message DecidePendingApprovalResponse { Approval approval = 1; }
```

`GetOperatedInbox` is not in the table of spec §5.1. The inbox page needs the name, the access level and the counts of one inbox, so this plan adds it.

- `CAPABILITY_AGENTS_OPERATIONS = 11` (`agents.operations`), `CAPABILITY_AGENTS_APPROVALS = 12` (`agents.approvals`). The number 10 is `iam.invitations`.
- `ERROR_REASON_EVENT_NOT_DEAD = 931` (`event-not-dead`), `ERROR_REASON_REPLAY_ENDS_APPROVAL = 932` (`replay-ends-approval`). Both are not retryable. Before you use 931 and 932, check that `main` did not take them.
- SDK: `createOperatorServiceClient(options, auth): OperatorServiceClient`, and the re-export of the new enums and message types.

- [ ] **Step 1: Change the tests first.** `capability.rs`: `ALL` has 12 nonzero entries, the two literals, unknown value 13 (12 is `agents.approvals`). `error.rs`: count 138. The TypeScript twins, `vocabulary.test.ts`, and `presentation.test.ts` (138; both new reasons have the presentation of `agent-archived`).
- [ ] **Step 2: Run them**, expected FAIL: `(cd rs && cargo nextest run --locked -p paigasus-proto)` and `moon run paigasus-proto-ts:test paigasus-discovery-ts:test paigasus-sdk-ts:test`.
- [ ] **Step 3: Edit the protos**, with a comment on each message and RPC that states who may call it and which fields are private. Generate, then edit the hand-written files.
- [ ] **Step 4: Run Step 2 again** and `moon run contracts:fmt contracts:lint :breaking paigasus-agent-host-rs:lint ts:fmt` and the TypeScript typechecks. Expected: PASS.
- [ ] **Step 5: Commit** `feat(contracts): add the operator service and the approval queue`.

### Task 2: Migration m0014

**Files:**
- Create: `H/src/adapters/persistence/migration/m0014_add_replay.rs`
- Modify: `migration/mod.rs`; `rs/crates/libs/paigasus-egress-core/src/control.rs` (`REQUIRED_MIGRATION` and its test); `rs/crates/services/paigasus-egress-proxy/README.md`; `docs/ops/RUNBOOK-agent-host.md` (migration name, upgrade order); `H/README.md` (rollback block `#### m0014`)
- Modify: `H/src/adapters/persistence/lease_store/claim.rs` (`DEAD_SQL`), `H/src/adapters/persistence/run_commit/screen.rs` (`SCREEN_EVENT_SQL`)
- Test: `H/tests/schema_pg.rs`, `H/tests/memory_pg.rs`, `H/tests/claim_pg.rs`, `H/tests/screen_wiring_pg.rs`

**Interfaces (produces):** on `inbox_event`: `dead_reason text CHECK (dead_reason IN ('max_attempts','screened'))`, `replay_count integer NOT NULL DEFAULT 0`, `replayed_at timestamptz`, `replayed_by text`, and `CHECK (dead_reason IS NULL OR status = 'dead')`. Indexes: `inbox_event_by_status (inbox_id, status, received_at DESC, id DESC)`, `inbox_event_by_time (inbox_id, received_at DESC, id DESC)`, `inbox_event_dead (inbox_id) WHERE status = 'dead'`, `run_by_time (inbox_id, started_at DESC, id DESC)`, `run_event_by_event (event_id)`.

- [ ] **Step 1: Write the failing tests.** A schema test inserts five rows before m0014 and asserts the backfill: `last_error = 'screened: x: y'` gives `screened`; `last_error = 'boom'` gives `max_attempts`; `last_error` NULL gives NULL; `last_error = 'rolled back'` gives NULL; a `pending` row gives NULL. A rollback test runs the README block (model: the m0013 test in `schema_pg.rs`) and then `up` again. In `claim_pg.rs` a dead event has `dead_reason = 'max_attempts'`. In the screen test a flagged event has `dead_reason = 'screened'`.
- [ ] **Step 2: Run them.** Expected: FAIL, the column does not exist.
- [ ] **Step 3: Write the migration and both writers.** The other fixed numbers move: every `down(Some(N))` count in `schema_pg.rs` and `memory_pg.rs` goes up by one, and `m0014_unknown` becomes `m0015_unknown`. The rollback block states that an older binary reads the table with no change.
- [ ] **Step 4: Run** `(cd rs && cargo nextest run --locked -p paigasus-agent-host --test schema_pg --test memory_pg --test claim_pg --test screen_wiring_pg --test migration_isolation_pg)` and `(cd rs && cargo nextest run --locked -p paigasus-egress-core -p paigasus-egress-proxy)`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): store the dead reason and the replay facts of an event`.

### Task 3: The access rule

**Files:**
- Create: `H/src/application/operator/{mod.rs,access.rs}`; `H/src/adapters/persistence/operator_store.rs`
- Modify: `H/src/application/mod.rs`, `H/src/adapters/persistence/mod.rs`
- Test: unit tests in `access.rs` with `StubIam` and a fake store

**Interfaces (produces):**

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access { Owner, Admin, AdminServiceAccount }
impl Access { pub fn sees_private(self) -> bool }  // Owner and AdminServiceAccount

pub struct InboxFacts { pub inbox: InboxId, pub agent: AgentId, pub agent_name: String, pub agent_archived: bool, pub principal: PrincipalId }

pub struct AccessRule { /* iam, kinds: Option<Arc<dyn PrincipalCheck>>, cache */ }
impl AccessRule {
    pub fn new(iam: Arc<dyn Iam>, kinds: Option<Arc<dyn PrincipalCheck>>) -> Self;
    /// The org scope: is the caller an admin of `org`? `admin = false` only for a denied action.
    pub async fn standing(&self, caller: &Caller, org: Uuid) -> Result<OrgStanding, AdminError>;
    /// The access to one inbox. `facts` is the row, or `None` when it does not exist or is of another org.
    pub async fn inbox(&self, caller: &Caller, facts: Option<&InboxFacts>) -> Result<Access, AdminError>;
    /// The access to an inbox with a known standing. `None` = not visible, and always `None` when
    /// the inbox is of another org than the standing.
    pub async fn known(&self, caller: &Caller, standing: &OrgStanding, facts: &InboxFacts) -> Option<Access>;
}
/// The fields are private. Only `AccessRule::standing` makes one, so a flag of one org cannot serve another.
pub struct OrgStanding { org: Uuid, admin: bool }
pub fn refuse_api_key(caller: &Caller) -> Result<(), AdminError>;

#[async_trait]
pub trait OperatorStore: Send + Sync { async fn inbox_facts(&self, inbox: &InboxId) -> Result<Option<InboxFacts>, RepositoryError>; /* Task 4 and 5 add methods */ }
```

Rules: `refuse_api_key` runs first in every method and gives `AdminError::Forbidden`. No row gives `deny_unknown(MANAGE_AGENTS_ACTION)`. `inbox_facts` binds the org of the PRN in the SQL, so a wrong org is no row. The owner is the inbox principal with the org in `member_orgs`. Any other caller needs `authorize_org(MANAGE_AGENTS_ACTION)`. An admin of an inbox whose principal has the kind `ServiceAccount` gets `AdminServiceAccount`. The kind never changes, so the cache keeps `User` and `ServiceAccount` (at most 10 000 entries, then it clears) and never an error or `Unspecified`. The kind lookup has a limit of 8 at the same time for one list.

- [ ] **Step 1: Write the failing table test** with these rows: owner; owner who is also admin (Owner); principal who left the org (Forbidden); admin of a person (Admin); admin of a service account (AdminServiceAccount); admin with no `PrincipalCheck` (Admin); admin with a failed lookup (Admin); `org_admin` without `ManageAgents` (Forbidden); member (Forbidden); API key of the owner (Forbidden, no IAM call); unknown inbox as admin of another org (Forbidden); IAM outage for a known inbox and for an unknown one (both `IamUnavailable`). Assert that the unknown and the refused answers are equal.
- [ ] **Step 2: Run** `(cd rs && cargo nextest run --locked -p paigasus-agent-host operator::access)`. Expected: FAIL to compile.
- [ ] **Step 3: Implement.** The workspace denies dead code, so `PgOperatorStore::inbox_facts` and the module are `pub`.
- [ ] **Step 4: Run Step 2 again** and clippy for the crate. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): add the access rule of the operator API`.

### Task 4: The lists

**Files:**
- Create: `H/src/application/operator/{cursor.rs,lists.rs}`; `H/tests/operator_lists_pg.rs`
- Modify: `H/src/application/operator/mod.rs`, `H/src/adapters/persistence/operator_store.rs`

**Interfaces (produces):**

```rust
/// `v2.<scope>.<micros>.<uuid>`. `scope` is 32 hex characters of SHA-256 over the list name, its ids and its filter.
pub struct Cursor { pub micros: i64, pub id: Uuid }
pub fn scope(list: &'static str, parts: &[&str]) -> String;
pub fn encode(scope: &str, c: &Cursor) -> String;
pub fn decode(token: &str, scope: &str) -> Result<Option<Cursor>, AdminError>;  // InvalidPageToken

pub struct OperatorAdmin { /* store, AccessRule */ }
impl OperatorAdmin {
    pub async fn list_inboxes(&self, caller: &Caller, org: Uuid, agent: Option<AgentId>, needs_attention: bool, page_size: u32, page_token: &str) -> Result<(Vec<OperatedInboxView>, Option<String>), AdminError>;
    pub async fn get_inbox(&self, caller: &Caller, inbox: &InboxId) -> Result<OperatedInboxView, AdminError>;
    pub async fn list_events(&self, caller: &Caller, inbox: &InboxId, status: Option<InboxEventStatus>, page_size: u32, page_token: &str) -> Result<EventPage, AdminError>;
    pub async fn get_event(&self, caller: &Caller, inbox: &InboxId, event: Uuid) -> Result<EventDetail, AdminError>;
    pub async fn list_runs(&self, caller: &Caller, scope: RunScope, page_size: u32, page_token: &str) -> Result<(Vec<RunView>, Option<String>), AdminError>;
}
pub enum RunScope { Inbox(InboxId), Agent(AgentId) }
```

Rules:
- The SQL selects the private columns only when the access level sees them (`CASE WHEN $n THEN … END`), so a private text never leaves Postgres for an admin. `Debug` of each view hides the private fields.
- `list_inboxes`: a caller who is neither an admin nor an owner gets an empty list, and so does a caller who is not a member. The list is in order of inbox id. `needs_attention` keeps inboxes with one or more dead events or open approvals. An open approval is `state = 'open' AND decision IS NULL AND expires_at > now()`.
- Events and runs: newest first by (time, id), and the page condition is `(time, id) < ($a, $b)`.
- `get_event` reads the last 20 runs that claimed the event. `data_json` is cut at 262 144 bytes on a character border, with `data_truncated = true`. An event id of another inbox gives `AdminError::NotFound`.
- `list_runs` by agent: an admin of the org sees every inbox. Another caller sees only their own inboxes of this agent. With none, the answer is `Forbidden`, the same as for an unknown agent.

- [ ] **Step 1: Write the failing tests.** Cursor: round trip, another scope, another filter, another spelling, garbage. Postgres: three events with the same `received_at` and page size 2 give each event once; the status filter; the counts of an inbox with 2 dead events, 1 open, 1 expired and 1 decided approval are 2 and 1; `needs_attention`; a body of 300 000 bytes; an event with no `data`; an event of another inbox; runs by agent for an admin, an owner and a stranger. One secret text in each private column: it is in no `Debug` text and no field for `Access::Admin`, and it is present for the owner.
- [ ] **Step 2: Run** `(cd rs && cargo nextest run --locked -p paigasus-agent-host operator --test operator_lists_pg)`. Expected: FAIL.
- [ ] **Step 3: Implement.** Use `EXPLAIN` in one test to prove that the events query uses `inbox_event_by_status` when `enable_seqscan` is off.
- [ ] **Step 4: Run Step 2 again** and clippy. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): list inboxes, events and runs for an operator`.

### Task 5: Replay

**Files:**
- Create: `H/src/adapters/persistence/thread_facts.rs` (moved from `claim.rs`: `RESOLVE_SQL` with `resolve`, `LOCK_DEFERRED_SQL`, `DEFERRED_FACTS_SQL`, and the build of `EventFacts`), `H/src/application/operator/replay.rs`, `H/tests/operator_replay_pg.rs`
- Modify: `claim.rs` (uses the moved code), `operator_store.rs`, `application/agents/error.rs` (`AdminError::{EventNotDead, ReplayEndsApproval}`), `adapters/http/agents/error.rs`, `adapters/grpc/status.rs` (both `FailedPrecondition`), `rs/crates/libs/paigasus-observability/src/names.rs`

**Interfaces (produces):**

```rust
pub struct ReplayCommand { pub inbox: InboxId, pub event: Uuid, pub by: String, pub may_end_approval: bool }
pub enum ReplayResult { Replayed { event: EventRow, waiting_on_approval: bool }, NotFound, NotDead, Archived, EndsApproval }
// OperatorStore
async fn replay(&self, cmd: &ReplayCommand) -> Result<ReplayResult, RepositoryError>;
// OperatorAdmin
pub async fn replay(&self, caller: &Caller, inbox: &InboxId, event: Uuid, confirm_end_approval: bool) -> Result<ReplayedView, AdminError>;
```

`may_end_approval` is `access == Access::Owner && confirm_end_approval`. Counter `paigasus_agent_host_event_replays_total{result}` with `replayed`, `not_dead`, `archived`, `ends_approval`, `not_found` and `error`, primed at zero.

The transaction (READ COMMITTED), in this order. Threads come before events, as in the claim:
1. Read the event by id and inbox with no lock. None gives `NotFound`.
2. Lock the agent row of the inbox `FOR SHARE`, and refuse an archived agent. `FOR KEY SHARE` is not enough: it does not wait for the update of `archived_at`. The order is the order of the commit and the archive: the agent, then the thread, then the event. A test runs a replay against an archive.
3. `resolve` the end of the thread chain. Lock that thread row `FOR NO KEY UPDATE`, also when it is not deferred. Run `resolve` again. When the end changed, roll back and start again, at most three times, then a store error.
4. Lock the event row `FOR UPDATE`. `status <> 'dead'` gives `NotDead`.
5. Build `EventFacts` with the shared code and call `classify_event`. `Superseding` with one or more rows of the thread in `state = 'open' AND expires_at > statement_timestamp()` gives `EndsApproval`, unless `may_end_approval`. A decided row does not count: `plan_resolution` supersedes only open rows.
6. Update the row: `status = 'pending'`, `attempts = 0`, `not_before = statement_timestamp()`, `claimed_run_id`, `parked_on`, `last_error` and `dead_reason` NULL, `replay_count + 1`, `replayed_at = statement_timestamp()`, `replayed_by`. Keep `thread_id`.
7. `waiting_on_approval` is `parks_at_claim(&facts)`. The claim does the parking, not the replay.

- [ ] **Step 1: Write the failing Postgres tests**, one for each line:
  - A dead event goes back to `pending` with the fields of step 6, and the next claim takes it with `attempts = 1`.
  - Two replays at the same time: one `Replayed`, one `NotDead`, `replay_count = 1`.
  - `pending` and `done` events give `NotDead`. An event of another inbox gives `NotFound`. An archived agent gives `Archived`.
  - An event that names a thread with an open call: an admin gets `EndsApproval` and nothing changes. The owner without the flag gets `EndsApproval`. The owner with the flag gets `Replayed`.
  - The same thread with only a decided call, or only an overdue call: an admin gets `Replayed`.
  - An event of a predecessor thread of a deferred thread: `Replayed` with `waiting_on_approval = true`, and the next claim parks it.
  - The death closed the deferred thread (C28): the replay runs on a successor thread, and the old thread stays closed.
  - A dead decision event of a resolved call, alone in its batch: its run ends as `skipped`, and no tool runs. In a batch with a user event: it goes `done`, and the tool runs zero times more.
  - A replayed event with newer events of its thread: one batch, in order of `received_at`.
  - A screened event: the replay gives `pending`, and a screen that still flags it gives `dead` with `screened`.
  - A replay against a claim that holds the lease: no deadlock in 50 rounds.
- [ ] **Step 2: Run** `(cd rs && cargo nextest run --locked -p paigasus-agent-host --test operator_replay_pg)`. Expected: FAIL.
- [ ] **Step 3: Move the shared code first**, with no change of behavior, and run `claim_pg`, `approvals_parking_pg`, `approvals_close_pg`. Then implement.
- [ ] **Step 4: Run Step 2 again**, the three suites of Step 3, `lease_property_pg` and clippy. Expected: PASS.
- [ ] **Step 5: Commit** twice: `refactor(rs): share the thread facts of the claim`, then `feat(rs): replay a dead inbox event`.

### Task 6: Approvals by id

**Files:**
- Modify: `H/src/application/approvals.rs`, `H/src/adapters/persistence/approval_store.rs`, `H/src/adapters/grpc/approval_service.rs`, `H/tests/support/approvals.rs` (`MemoryApprovals`)
- Test: `H/tests/approvals_grpc.rs`, `H/tests/approvals_reply_pg.rs`, new `H/tests/approvals_queue_pg.rs`

**Interfaces (produces):**

```rust
impl ApprovalDesk {
    async fn admit(&self, bearer: Option<&str>, marked: bool) -> Result<Admitted, ReplyError>;     // steps 0 to 2a
    fn entitle(admitted: &Admitted, inbox: &InboxId, principal: &PrincipalId) -> Result<(), ReplyError>;  // step 4
    async fn record(&self, auth: Authorized, decision: Option<Decision>) -> Result<(ApprovalView, ReplyResult), ReplyError>;  // steps 5 and 6
    pub async fn decide_pending(&self, bearer: Option<&str>, inbox: &InboxId, id: PendingCallId, decision: Option<Decision>, marked: bool) -> Result<ApprovalView, ReplyError>;
    pub async fn list_pending(&self, caller: &Caller, org: Uuid, inbox: Option<&InboxId>, page_size: u32, page_token: &str) -> Result<(Vec<PendingView>, Option<String>), AdminError>;
}
// ApprovalStore
async fn inbox_principal(&self, inbox: &InboxId) -> Result<Option<PrincipalId>, StoreError>;
async fn load_in(&self, inbox: &InboxId, id: PendingCallId) -> Result<Option<StoredApproval>, StoreError>;
async fn decide(&self, inbox: &InboxId, id: PendingCallId, decision: Decision, approver_prn: &str) -> Result<DecideResult, StoreError>;  // now binds the inbox
async fn list_pending(&self, q: &PendingQuery) -> Result<Vec<PendingRow>, StoreError>;
```

Rules:
- The order of `decide_pending`: 0, 1, 2, 2a, 4 (`inbox_principal`; unknown gives `Forbidden`), 3 (`load_in`; none gives `NotFound`), 4a, 5, 6. The order of the email path does not change. Both use `admit`, `entitle` and `record`, and both count through one function.
- `list_pending` uses `AccessRule` and the cursor of Task 4, the earliest expiry first. It leaves out archived agents. The owner with an approver client gets the `Approval`. The owner with another client gets `APPROVER_CLIENT_REQUIRED`. Each admin, also of a service account, gets `NOT_OWNER`: do not use `Access::sees_private` here. (The spec gives an admin of a service account the prompt. No call defers for a service account, so such a row does not exist, and the stricter rule is safe.) For a row without the approval, the SQL does not read the private columns. With an inbox in the request, the access rule of one inbox applies. Without one, a caller with no access gets an empty list.
- No answer, log line or `Debug` text holds a token or a nonce.

- [ ] **Step 1: Write the failing tests.** By id: the owner approves and the row is `decided` with one event; a repeat is a success; the other decision is `Closed`; an expired row is `Expired`; an admin, a stranger and an unknown inbox all get the same `Forbidden` before any read of the approval row (the fake counts its reads); the id of another inbox is `NotFound`; a wrong client, an API key and a marked request are `Forbidden`; an archived agent is `Closed`. List: each access level, each `hidden` value, the order, the page border, and an expired row that is absent. The existing email tests pass with no edit of their assertions.
- [ ] **Step 2: Run** `(cd rs && cargo nextest run --locked -p paigasus-agent-host approvals --test approvals_grpc --test approvals_reply_pg --test approvals_queue_pg --test approvals_http)`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run Step 2 again** and clippy. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): list pending approvals and decide one by its id`.

### Task 7: Wiring and the access matrix

**Files:**
- Create: `H/src/adapters/grpc/operator_service.rs`, `H/tests/operator_grpc.rs`
- Modify: `H/src/adapters/grpc/mod.rs`, `H/src/main.rs` (slot, mount, install), `H/src/adapters/http/service_info.rs`, `H/tests/{ingress_http.rs,boot_pg.rs}`, `H/tests/support/fake_iam.rs` (a grant for each caller)

**Interfaces (produces):** `OperatorGrpcSlot = GrpcSlot<OperatorAdmin>` with `SERVICE = "OperatorService"`; `pub fn enabled(served: Served) -> Vec<Capability>` with `pub struct Served { pub grpc: bool, pub approvals: bool }`.

- `OperatorService` is mounted with the gRPC listener. The report: `agents.registry` and `agents.operations` with gRPC; `agents.approvals` also needs the desk (`[iam]` and `[approvals]`). `main` uses one value for the mount and the report.
- The `PrincipalCheck` for `AccessRule` is the one that `tool_call_policy` makes, so it exists only with the worker pool. Without it, the boot writes one info line.
- The new methods are not in `AGENT_EGRESS_ALLOWED_METHODS`, so a marked request is refused before the authentication.
- No error text holds a caller value.

- [ ] **Step 1: Write the failing matrix test** in `operator_grpc.rs`: one table over the six `OperatorService` RPCs and the two approval RPCs, with these callers: owner, admin, admin of a service-account inbox, `org_admin`, member, user of another org, API key, wrong client (approval RPCs), marked request, unknown inbox, unknown event or approval, and an IAM outage. It states the expected code and reason of each cell. Each private column of the seed holds its own secret text. For the admin, the test encodes each answer to bytes and captures each log line, and no secret text is in them. The same scan finds each text for the owner, which proves that the scan works.
- [ ] **Step 2: Write the capability tests:** all four combinations of `Served`, and the service-info body.
- [ ] **Step 3: Run** `(cd rs && cargo nextest run --locked -p paigasus-agent-host service_info --test operator_grpc --test ingress_http --test boot_pg)`. Expected: FAIL.
- [ ] **Step 4: Implement, then run Step 3 again**, the full crate (`cargo nextest run --locked -p paigasus-agent-host`) and clippy with `--all-targets` and with each feature that CI uses. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): serve the operator API of the agent host`.

### Task 8: The done-when test of the backend

**Files:**
- Create: `H/tests/operator_done_when_pg.rs` (feature `test-model`; base: `approvals_done_when_pg.rs`)
- Modify: `H/Cargo.toml` (`[[test]]` entry, if the base has one) and each inventory that lists test binaries (`docker_inventory.rs`)

- [ ] **Step 1: Write the test** `a_replayed_event_defers_a_call_and_the_owner_approves_it_by_id`: the scripted model fails until the event is dead; an admin finds it with `list_inboxes(needs_attention)` and `list_events(dead)`; the admin replays it; the run defers one call; `list_pending` gives the admin a row with no private field and the owner the full row; the admin cannot decide; the owner approves by id; the tool ran exactly once; the event is `done`.
- [ ] **Step 2: Prove that it can fail.** Remove the status change of the replay update, run the test, and see FAIL. Put it back.
- [ ] **Step 3: Run** the test with the features of the base. Expected: PASS.
- [ ] **Step 4: Commit** `test(rs): prove the replay and approve flow of an operator`.

### Task 9: One approval view for both zones

**Files:**
- Create: `ts/packages/paigasus-ui/src/approval/{state.ts,approval-details.tsx,decision-form.tsx}`, tests in `ts/packages/paigasus-ui/tests/`; `CC/src/approval-view.ts` with its test
- Modify: `ts/packages/paigasus-ui/src/index.ts`, `CC/src/index.ts`, the files in `GC/app/(approval)/approvals/[token]/`, `GC/tests/unit/{approval-structure,approval-view,approval-details,decision-form}.test.*`

**Interfaces (produces):**

```ts
// @paigasus/ui: ApprovalView, ApprovalStateName, Phase, FailureKind, DecideState, APPROVAL_COPY, phaseOf, failureCopy, storedDecisionText
export function ApprovalDetails(props: { readonly approval: ApprovalView; readonly headingLevel?: 1 | 2 | 3 }): ReactElement; // default 1
export function DecisionForm(props: {
  readonly fields: Readonly<Record<string, string>>; // hidden inputs
  readonly action: (previous: DecideState, form: FormData) => Promise<DecideState>;
  readonly failureTail?: (state: Extract<DecideState, { kind: 'failure' }>) => ReactNode;
}): ReactElement;
// @paigasus/console-core (server only)
export function toApprovalView(approval: Approval): ApprovalViewData;   // assignable to ApprovalView of @paigasus/ui
export function approvalFailureOf(error: PaigasusError): ApprovalFailure;
```

`@paigasus/ui` imports no `next/*`, no SDK and no `server-only`. `GC` keeps a small client wrapper that passes the token field and the failure tail. Its texts, test ids and checks do not change.

- [ ] **Step 1: Move the unit tests** of the details, the form and the view to the packages, and add: two hidden fields, a heading of level 2, arguments with HTML that show as literal text.
- [ ] **Step 2: Run them.** Expected: FAIL.
- [ ] **Step 3: Move the code.** Use `git mv`. Change `approval-structure.test.ts` only where a path moved, and keep each ban.
- [ ] **Step 4: Run** `moon run paigasus-ui-ts:test paigasus-console-core-ts:test gateway-console-ts:test`, their typechecks and `moon run gateway-console-ts:build`. Check the Moon ids with `moon query projects`. Expected: PASS.
- [ ] **Step 5: Commit** `refactor(ts): share the approval view between the consoles`.

### Task 10: The pages

**Files:**
- Create: `AC/lib/{capabilities.ts,inbox-prn.ts,principals.ts}`; `AC/app/(console)/orgs/[org]/inboxes/[inbox]/{page.tsx,load.ts}`; `AC/app/(console)/orgs/[org]/inboxes/[inbox]/events/[event]/{page.tsx,load.ts}`; `AC/app/(console)/orgs/[org]/approvals/{page.tsx,load.ts}`; `AC/app/_components/{inbox-tabs,attention-table,event-table,run-table,pending-approvals,private-field}.tsx`
- Modify: the org page and the agent page with their loaders, `AC/lib/{agents.ts,console.ts,nav.ts}`, `inbox-table.tsx` (links), `CC/testing/{fake-agents.ts,dev-world.ts}`, the dev stack and its tests
- Test: `AC/tests/integration/{inbox-page,event-page,approvals-page}.test.tsx`, the two existing page tests, unit tests for each `lib` file

**Interfaces (produces):**

```ts
export type AgentsCapabilities = { readonly registry: boolean; readonly operations: boolean; readonly approvals: boolean; readonly reachable: boolean };
export async function agentsCapabilities(): Promise<AgentsCapabilities>;
export async function operatorClient(): Promise<OperatorServiceClient>;   // page renders only
export async function approvalClient(): Promise<ApprovalClient>;          // page renders only
export function inboxPrn(orgId: string, inboxId: string): string; export function parseInboxPrn(prn: string): { orgId: string; inboxId: string } | null;
export async function principalLabels(prns: readonly string[]): Promise<ReadonlyMap<string, string>>; // email, else the PRN
```

Rules:
- **Org page:** the sections "Needs attention" (`ListOperatedInboxes` with `needs_attention`) and "Agents". Each section has its own capability and its own error. A user with no `ReadAgents` sees their own inboxes and no agent section: a `forbidden` answer of `ListAgents` hides the section. The page is a 403 only when both answers are `forbidden`, or when `agents.operations` is absent and `ListAgents` is `forbidden`.
- **Inbox page:** the tab is the query `?tab=events|runs|approvals`, as links with `aria-current`. An unknown tab shows Events. The events filter is `?status=dead|pending|done`, default `dead`. The tab loads only its own data. The header shows the agent, the principal and the access level. The inbox org must equal the org of the URL, else not found.
- **Approvals tab and page:** without `agents.approvals`, "Approvals are not configured on this host". `NOT_OWNER` shows "Only the owner can see this". `APPROVER_CLIENT_REQUIRED` shows "This console is not an approver client of the agent host. Ask your administrator."
- **Event page:** the facts, the body in a `<pre>`, the runs. An admin sees "Only the owner can see this" for each private field.
- A dead event with no reason shows "unknown".
- The email comes from `BatchGetUsers`. Each failure gives the PRN, and the page still shows.
- The dev world has one dead event, one open approval and all three capabilities.

- [ ] **Step 1: Write the failing integration tests** against the fake host: each rule above, with one test for each capability that is absent, an unreachable host, an `invalid-cursor`, a body with `<script>`, an inbox of another org, and an admin page whose HTML has no private text.
- [ ] **Step 2: Run** `moon run agents-console-ts:test`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run Step 2 again**, `moon run agents-console-ts:typecheck agents-console-ts:build`, the console-core tests, `moon run ts:lint ts:fmt`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(ts): show inboxes, events, runs and approvals in the agents console`.

### Task 11: The actions

**Files:**
- Create: `AC/app/(console)/orgs/[org]/inboxes/[inbox]/{actions.ts,commands.ts,state.ts}`, `AC/app/_components/{replay-button,replay-progress,approval-decision}.tsx`, `AC/lib/use-hydrated.ts`
- Modify: `AC/lib/{agents.ts,console.ts}`, `AC/tests/unit/{actions-structure,lib-console-composition}.test.ts`, the event and approval components
- Test: `AC/tests/integration/operator-commands.test.ts`, unit tests for the three components

**Interfaces (produces):**

```ts
export type AgentsClientsForAction = { readonly kind: 'ready'; readonly operator: OperatorServiceClient; readonly approval: ApprovalClient } | { readonly kind: 'relogin' };
export async function agentClientsForAction(): Promise<AgentsClientsForAction>; // never redirects
export type ReplayState = null | { kind: 'replayed'; waitingOnApproval: boolean } | { kind: 'confirm-end-approval' } | { kind: 'not-dead' } | { kind: 'failure'; failure: 'archived' | 'ends-approval' | 'forbidden' | 'relogin' | 'unavailable'; correlationId: string | null };
export async function replayEventAction(previous: ReplayState, form: FormData): Promise<ReplayState>;
export type EventProgress = { kind: 'pending' | 'done' | 'dead'; waitingOnApproval: boolean; runStatus: string | null; openApprovals: number } | { kind: 'failure'; relogin: boolean };
export async function eventProgressAction(inboxPrn: string, eventId: string): Promise<EventProgress>;
export async function decidePendingApprovalAction(previous: DecideState, form: FormData): Promise<DecideState>;
```

Rules:
- The confirm dialog says: "A tool call that already ran can run again." For a screened event it says: "The screen checks the event again. A tool call that already ran can run again." The owner gets a second dialog for `replay-ends-approval`: "This replay ends your open approval request." An admin gets a refusal text and no button.
- `event-not-dead` is not an error page: "The event is not dead any more. Reload to see its state." with a link that reloads.
- The progress component asks every 3 seconds, at most 40 times, with one request at a time. It stops on `done`, on `dead`, on a failure, and when the component unmounts. After the limit it shows a refresh link. A hidden browser tab does not ask.
- When the run ends with open approvals, it shows "1 call waits for your approval" with a link to the tab. An admin sees "1 call waits for the owner."
- Each action validates its input with zod: a PRN of an inbox, a UUID. An action never returns a message of the agent host.
- The buttons are disabled before hydration (the pattern of `GC/lib/use-hydrated.ts`).

- [ ] **Step 1: Write the failing tests.** `actions-structure.test.ts`: `EXPECTED` has the three exports, `ACTION_CLIENTS` has `agentClientsForAction`, and `agentClient`, `operatorClient` and `approvalClient` are banned in an action. Commands: each row of the error table, the flag only in the second submit, no call without a session. Progress with fake timers: the limit, the stop conditions, no overlap, the hidden tab.
- [ ] **Step 2: Run** `moon run agents-console-ts:test`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run Step 2 again**, typecheck, build, lint and fmt. Expected: PASS.
- [ ] **Step 5: Commit** `feat(ts): replay an event and decide an approval in the agents console`.

### Task 12: No-store and the browser tests

**Files:**
- Modify: `AC/proxy.ts`, `AC/tests/unit/proxy.test.ts`, `AC/tests/e2e/support/world.ts`, `AC/tests/e2e/forbidden.spec.ts`, `AC/tests/e2e/response-scan.spec.ts`, `AC/tests/unit/e2e-read-only.test.ts`
- Create: `AC/tests/e2e/{replay-approve.spec.ts,admin-privacy.spec.ts}`

- `proxy.ts` sets `Cache-Control: no-store` on every response except `/healthz` and `/readyz`: an allow response, a login redirect and a 403. The matcher already leaves out the static files. Prove the header in the browser test also, because Next can replace it for a dynamic page.
- The e2e world has state: a replay makes the event `pending`, the next two reads give `pending`, then `done` with one open approval, and a decision closes it.

- [ ] **Step 1: Write the failing proxy test and the two browser tests.** `replay-approve.spec.ts` is the done-when flow of spec §6 as the owner: org page, dead event, Replay, confirm, progress, "Go to approvals", Approve, the recorded text. It asserts that the fake got exactly one replay and one decision, with the bearer of the session. `admin-privacy.spec.ts` opens each new page as an admin, with a secret text in each private field of the world, and scans every response with `holding(seen, needle)`. The fake must strip the fields as the host does, and one control page with a planted text proves that the scan finds it.
- [ ] **Step 2: Run** `moon run agents-console-ts:test agents-console-ts:test-e2e`. Expected: FAIL.
- [ ] **Step 3: Implement.** `forbidden.spec.ts` now expects the page with the caller's own inboxes for a user with no role, and the 403 only for a host without `agents.operations`.
- [ ] **Step 4: Run Step 2 again.** Expected: PASS.
- [ ] **Step 5: Commit** `test(ts): prove the replay and approve flow in the browser`.

### Task 13: Documents and gates

**Files:**
- Modify: `H/README.md` (services, reasons, capabilities, the limit for service-account inboxes), `docs/ops/RUNBOOK-agent-host.md` (replay, the upgrade order with the sidecar, the new reasons and the counter), `AC/README.md`, `charts/paigasus/README.md` only if it lists the capabilities, the spec (the changes below)

Spec changes: `GetOperatedInbox` joins the table of §5.1; the old rows with `rolled back` or no error get NULL in §5.2; the limit of §3 for a host with no worker pool; the approval prompt of a service-account inbox stays hidden from an admin.

- [ ] **Step 1: Write the documents.**
- [ ] **Step 2: Run the gates.** `cargo fmt --check`, clippy and nextest for the workspace; `moon run ts:lint ts:fmt ts:typecheck`; each `repo:*` gate that `moon query tasks --affected` selects, with the bash that the root `CLAUDE.md` names. Record each result.
- [ ] **Step 3: Commit** `docs(repo): document the operator API and the agents console pages`.

After Task 13 the controller runs the final whole-branch review, the local CodeRabbit review (at most 2 passes), opens the PR, and runs the review loop (at most 5 rounds). The merge is the decision of the user.
