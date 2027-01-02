# Agent route change feed and event (SMA-1175) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The gateway learns of a change of an external agent from a change feed (one call each 30 s) and a NATS hint, not from a poll of each org.

**Architecture:** The agent host gives each registry write a number from one counter in its transaction and serves the orgs that changed after a cursor. The gateway cache pulls that feed, loads again only the named orgs through one reload queue, and holds one liveness fact for all entries. A core NATS message after each commit is a hint that makes the change fast.

**Tech Stack:** Rust 2024 (tokio, tonic, sea-orm raw SQL, async-nats), Postgres, protobuf + buf, NATS.

**Spec:** `docs/superpowers/specs/2027-01-01-sma-1175-agent-route-events-design.md`. Read it before each task: the plan names sections of it and does not repeat them. ADR-0040.

Short names: `AGH` = `rs/crates/services/paigasus-agent-host`, `GW` = `rs/crates/services/paigasus-gateway`, `CORE` = `rs/crates/libs/paigasus-agent-host-core/src`.

## Global Constraints

- Each source file starts with `// SPDX-License-Identifier: Apache-2.0` (`#` for shell and Python).
- Commits: conventional, with a workspace scope (`feat(rs): …`, `feat(contracts): …`, `docs(repo): …`), and the trailer `Co-Authored-By: Claude Fable 5.2 <noreply@anthropic.com>`. Never `--no-verify`.
- Prefix each shell command with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- Rust test runner: `cargo nextest run --locked` from `rs/`. Postgres and NATS tests need Docker; a filtered run needs `PAIGASUS_REQUIRE_DOCKER=1`.
- The constants of the spec, verbatim: `refresh` 30 s, `max_stale` 300 s, `idle_evict` 3600 s, `load_timeout` 3000 ms, `failure_pause` 5 s, `MAX_ORGS` 10 000, `FIRST_LOAD_PLACES` 4, `REFRESH_CONCURRENCY` 4, repair period 2 s, pull on request not sooner than 1 s after the last start, changes page 5000 rows, head lock timeout 5 s.
- Subject `agents.route.changed`. CloudEvents type `agents.route.changed`, source `urn:paigasus:agents:routes`.
- A log line or an error text never holds a URL, a credential, a payload or a text of the peer.
- The pull task never waits for a load. A lookup never starts a load for an org that has an entry. No signal of normal operation marks all entries.
- Do not add `ListAgentRouteChanges` to `AGENT_EGRESS_ALLOWED_METHODS`.
- A new metric name goes to `rs/crates/libs/paigasus-observability/src/names.rs` (const, doc comment, and the list near line 1145) and to `docs/ops/RUNBOOK-observability.md` in the same task (`repo:observability-drift`).
- The prose of comments and documents follows the style of the files around it: short sentences, simple words.

## Review Focus

1. A changes answer with a bad `org_prn`, or a `next_seq` below the cursor without `reset`: the whole answer is a decode error and the cursor does not move. (Task 5 and Task 6)
2. The cache is full and drops an entry that is frozen or waits in the reload queue: the queue skips it, and its stream takes the "no entry" path. (Task 6)
3. Thousands of streams reach their deadline in the same instant: they share one changes call. (Task 6)
4. A shutdown while the reload queue has work, or while a pull hangs: `run_refresh` returns at once. (Task 6)
5. An event with a valid envelope and a `data` that is not an object, or with an org that is not a UUID: counted as `invalid`, nothing else changes, and no log line holds the payload. (Task 8)

---

### Task 1: Agent host: the change numbers in the database

**Files:**
- Create: `AGH/src/adapters/persistence/migration/m0019_create_agent_route_feed.rs`
- Modify: `AGH/src/adapters/persistence/migration/mod.rs`, `AGH/src/adapters/persistence/external_agents.rs`, `CORE/external_agent.rs`, `CORE/ports.rs`, `rs/crates/libs/paigasus-egress-core/src/control.rs` (`REQUIRED_MIGRATION` and its test), `AGH/README.md` (section `#### m0019: the change numbers of the external agent routes`, above the m0018 section, with the rollback block and the upgrade order with the sidecar, in the form of the m0018 section)
- Modify: each in-memory or fake `ExternalAgentRegistry` (`grep -rn "impl ExternalAgentRegistry" rs/crates`), and the callers of `routes` and `reseal_credential` so that the workspace compiles (`AGH/src/application/external_agents/mod.rs`, `reseal.rs`)
- Test: `AGH/tests/external_agents_pg.rs`, `AGH/tests/schema_pg.rs`

**Interfaces:**
- Produces, in `CORE/external_agent.rs`:
  ```rust
  /// The change numbers of an org after a write (spec 5.2).
  pub struct RouteStamp { pub org: Uuid, pub epoch: Uuid, pub seq: i64, pub route_seq: i64 }
  pub struct RouteSnapshot { pub routes: Vec<ExternalAgentRecord>, pub epoch: Uuid, pub as_of_seq: i64 }
  pub struct RouteCursor { pub epoch: Uuid, pub after_seq: i64 }
  pub struct OrgRouteChange { pub org: Uuid, pub seq: i64, pub route_seq: i64 }
  pub struct RouteChanges { pub epoch: Uuid, pub next_seq: i64, pub changes: Vec<OrgRouteChange>, pub complete: bool, pub reset: bool }
  pub const ROUTE_CHANGES_PAGE: u32 = 5000;
  ```
  `ExternalAgentRecord` gets `pub route_stamp: Option<RouteStamp>`: `Some` only in the answer of a write that wrote a change row.
- Produces, in `ExternalAgentRegistry` (`CORE/ports.rs`):
  ```rust
  async fn routes(&self, org: Uuid) -> Result<RouteSnapshot, RegistryError>;
  async fn route_changes(&self, cursor: Option<RouteCursor>, limit: u32) -> Result<RouteChanges, RegistryError>;
  async fn reseal_credential(&self, write: &ResealWrite, author: &ChangeAuthor) -> Result<(i64, RouteStamp), RegistryError>;
  ```

- [ ] **Step 1: Write the failing Postgres tests** in `AGH/tests/external_agents_pg.rs` (use the helpers of that file):
  - `each_write_action_moves_the_numbers_and_a_reseal_moves_only_seq`: register, update of the description, disable, enable, set credential, clear credential, archive: after each one `route_stamp.seq` is the head `seq`, one more than before, and `route_seq == seq`. After `reseal_credential`: `seq` is one more and `route_seq` did not change. A probe claim, a health report and a credential report that leaves the stored credential result unchanged do not move the head. A credential report that changes the stored result moves `seq` and the head, not `route_seq` (changed 2027-01-02, spec 5.2).
  - `the_numbers_follow_the_commit_order`: writer A runs its update in an open transaction (use a second connection and `pg_sleep` or a test hook that the file already has for lock tests), writer B starts after it. B commits after A, and `B.seq == A.seq + 1`. A `route_changes` call that runs while A is open returns the head from before A.
  - `a_writer_that_waits_for_the_head_row_fails_after_the_lock_timeout`: hold `SELECT … FROM agent_route_head FOR UPDATE` on a second connection; a write returns `RegistryError::Store` after about 5 s. This test measures time: it starts its own server (`own_migrated_postgres`).
  - `routes_returns_the_head_of_its_snapshot`: `routes(org).as_of_seq` is the head `seq` and `epoch` is the head epoch, also for an org with no row in `agent_route_org`.
  - `route_changes_pages_and_resets`: with 3 orgs changed: `None` cursor gives `reset`, no changes, `next_seq` = head, `complete`. A cursor of another epoch and a cursor above the head give the same. A valid cursor with `limit` 2 gives 2 rows in `seq` order, `complete == false`, `next_seq` = the `seq` of row 2; the next call gives 1 row, `complete`, `next_seq` = head. An org that changed two times appears one time with its last numbers.
- [ ] **Step 2: Write the failing schema test** `the_manual_rollback_of_m0019_in_the_readme_works` in `AGH/tests/schema_pg.rs`, in the form of the m0018 test: after the README block the two tables and the migration row are gone; `Migrator::up` makes them again, and the new epoch is not the old one.
- [ ] **Step 3: Run them.** `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-agent-host --test external_agents_pg --test schema_pg`. Expected: they do not compile (`route_stamp`, `route_changes`).
- [ ] **Step 4: Implement.** The migration with the SQL of spec 5.1 (`down` drops both tables). In `external_agents.rs`: one function `bump_route_numbers(tx, id, action) -> Result<RouteStamp, RegistryError>` that runs `SET LOCAL lock_timeout = '5s'`, the head update and the upsert of spec 5.2; call it from `record_change`, so that no write can write a change row without it, and make it the last statement before each commit. `ROUTES_SQL` reads the head row in the same statement (a cross join or a scalar subquery). `route_changes` is one statement too. Set `REQUIRED_MIGRATION` to `m0019_create_agent_route_feed`.
- [ ] **Step 5: Run the tests of step 3, then the crates that changed.** `cargo nextest run --locked -p paigasus-agent-host -p paigasus-agent-host-core -p paigasus-egress-core -p paigasus-egress-proxy`. Expected: pass.
- [ ] **Step 6: Commit** `feat(rs): change numbers for the routes of the external agents (SMA-1175)`.

### Task 2: The contract and the gRPC calls of the agent host

**Files:**
- Modify: `contracts/proto/paigasus/agents/v1/agents.proto` (spec section 6, verbatim, and the two comments that say "at most 30 s": say "see the limits of SMA-1175" with the times of spec section 4)
- Regenerate: the Rust, TypeScript and Python bindings (read `contracts/CLAUDE.md` for the command and the drift gate)
- Modify: `AGH/src/adapters/grpc/external_agent_service.rs`, `AGH/src/application/external_agents/mod.rs` (`impl AgentRoutes`)
- Test: `AGH/tests/external_agents_grpc.rs`

**Interfaces:**
- Consumes: Task 1 (`RouteSnapshot`, `RouteChanges`, `RouteCursor`, `ROUTE_CHANGES_PAGE`).
- Produces: in `AgentRoutes`: `pub async fn list(&self, caller, org, accepts_sealed) -> Result<RouteSnapshot, AdminError>` (the filter for `accepts_sealed` stays) and `pub async fn changes(&self, caller: &Caller, cursor: Option<RouteCursor>) -> Result<RouteChanges, AdminError>`, which calls `authorize_root(…, READ_AGENT_ROUTES_ACTION)` first. Wire: `pb::ListAgentRoutesResponse { routes, epoch, as_of_seq }`, and `ListAgentRouteChanges` as in the spec. A request `epoch` that is empty with `after_seq` 0 is "no cursor". A request `epoch` that is not empty and not a UUID is `INVALID_ARGUMENT`.

- [ ] **Step 1: Write the failing gRPC tests:** `list_agent_routes_returns_the_epoch_and_the_head`; `list_agent_route_changes_needs_the_grant_at_root` (a caller with the grant at one org only is refused, as the test of the Root check for the reseal calls does it); `list_agent_route_changes_returns_the_changed_orgs_after_the_cursor` (two writes in two orgs, then a call with the cursor of before: two rows with the org PRNs, `complete`); `a_cursor_that_is_no_uuid_is_invalid`; `the_changes_call_is_refused_for_a_caller_with_the_egress_marker`.
- [ ] **Step 2: Run** `cargo nextest run --locked -p paigasus-agent-host --test external_agents_grpc`. Expected: compile error.
- [ ] **Step 3: Change the proto, regenerate, implement the handler and `AgentRoutes::changes`.**
- [ ] **Step 4: Run** the test of step 2, then `moon run :breaking` and the codegen drift check that `contracts/CLAUDE.md` names. Expected: pass; `buf breaking` reports nothing.
- [ ] **Step 5: Commit** `feat(contracts): ListAgentRouteChanges and the snapshot number of ListAgentRoutes (SMA-1175)`.

### Task 3: Agent host: the event after a commit

**Files:**
- Create: `AGH/src/adapters/nats/route_events.rs`
- Modify: `CORE/ports.rs` (the port), `AGH/src/adapters/nats/mod.rs`, `AGH/src/application/external_agents/mod.rs` and `reseal.rs` (call the port after each write), `AGH/src/main.rs` (wiring), `names.rs`, `docs/ops/RUNBOOK-observability.md`
- Test: unit tests in `route_events.rs` and in the application modules; `AGH/tests/nats_source.rs` or a new `AGH/tests/route_events_nats.rs` for the real NATS row

**Interfaces:**
- Consumes: `RouteStamp` (Task 1).
- Produces: `pub trait RouteEventSink: Send + Sync { fn route_changed(&self, stamp: &RouteStamp); }` in `CORE/ports.rs`. It is not async and never fails. `NatsRouteEvents::spawn(client: async_nats::Client, shutdown) -> Arc<dyn RouteEventSink>` with a bounded queue of 1024 and one task that publishes. `NoRouteEvents` for a host with no `[nats]`. `pub const ROUTE_CHANGED_SUBJECT: &str = "agents.route.changed"`. `pub fn route_changed_event(stamp: &RouteStamp) -> CloudEvent`: the `id` is `"{epoch}:{seq}"`, `data` is `{"org_id","epoch","seq","route_seq"}` with the UUIDs as hyphenated text. Metric `agent_host_agent_route_events_total{result}` with `published`, `dropped`, `off`.

- [ ] **Step 1: Write the failing unit tests:** `each_write_of_the_admin_service_hands_one_stamp_to_the_sink` (a recording sink; register, update, set_enabled, archive, set and clear credential, and one reseal: one call each, with the stamp of the record); `a_failed_write_hands_nothing_to_the_sink`; `the_event_has_the_type_the_source_and_the_four_fields`; `a_full_queue_drops_and_counts_and_does_not_block` (fill the queue with a publisher that never reads; `route_changed` returns at once and the metric `dropped` is 1).
- [ ] **Step 2: Run** `cargo nextest run --locked -p paigasus-agent-host route_` . Expected: compile error.
- [ ] **Step 3: Implement** the port, the adapter and the wiring. In `main.rs` the sink uses `NatsTask.source.client()` when `[nats]` is set, else `NoRouteEvents`.
- [ ] **Step 4: Write and run the NATS test** `a_write_publishes_one_event_that_a_core_subscriber_reads`, with the NATS container helper that `nats_source.rs` uses. Expected: pass.
- [ ] **Step 5: Run** `cargo nextest run --locked -p paigasus-agent-host -p paigasus-observability` and `moon run repo:observability-drift`. Expected: pass.
- [ ] **Step 6: Commit** `feat(rs): the agent host publishes a hint for each route change (SMA-1175)`.

### Task 4: The NATS grants

**Files:**
- Modify: `ops/nats/subjects.env` (`AGENT_HOST_CONSUMER_PUB`, `CONSUMER_SUB`, a comment block in the style of the file), `ops/nats/test/accounts.conf.tmpl` and what `check-subjects.sh` compares, `ops/nats/provision.sh` line 89 (add `edit`), `ops/nats/permissions.md` (a section 3.2 for the new subject, and the agent host publish grant), `ops/nats/README.md`, `docs/ops/RUNBOOK-nats.md` (the step for an existing `gateway-consumer` and the order "grants and credentials, the agent host, the gateway")
- Test: `rs/crates/services/paigasus-iam/tests/nats_permissions.rs`

- [ ] **Step 1: Write the failing tests** in `nats_permissions.rs`, after the pattern of the `iam.policy.>` tests there: `the_gateway_consumer_receives_a_route_changed_event_of_the_agent_host`; `the_agent_host_consumer_cannot_publish_another_agents_subject` (`agents.route.other` and `agents.>` give a permissions violation); `the_gateway_consumer_cannot_publish_a_route_changed_event`.
- [ ] **Step 2: Run** `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked --no-tests=pass -p paigasus-iam --test nats_permissions --profile iam-nats`. Expected: the first test fails with "no delivery".
- [ ] **Step 3: Change the grants, the fixture, `provision.sh` and the documents.**
- [ ] **Step 4: Run** the command of step 2 and `bash ops/nats/check-subjects.sh` (bash 4.3 or later). Expected: pass.
- [ ] **Step 5: Commit** `feat(repo): NATS grants for the route change event (SMA-1175)`.

### Task 5: Gateway: the source port and its gRPC adapter

**Files:**
- Modify: `GW/src/domain/agent_routes.rs`, `GW/src/adapters/agent_host/source.rs`, `GW/src/application/agent_routes.rs` and `agent_run.rs` (only so that they compile: the cache of today reads `.routes` of the new load type), `GW/tests/support/agent_host.rs` (the fake serves the new call and the new fields, and counts each call by kind)
- Test: `GW/tests/agent_routes.rs`, unit tests in `source.rs`

**Interfaces:**
- Produces, in `GW/src/domain/agent_routes.rs`:
  ```rust
  /// An empty `epoch`: the agent host has no change numbers.
  pub struct OrgRouteLoad { pub routes: OrgAgentRoutes, pub epoch: String, pub as_of_seq: i64 }
  #[derive(Clone, PartialEq, Eq)] pub struct RouteCursor { pub epoch: String, pub seq: i64 }
  pub struct OrgRouteChange { pub org: Uuid, pub seq: i64, pub route_seq: i64 }
  pub struct RouteChanges { pub epoch: String, pub next_seq: i64, pub changes: Vec<OrgRouteChange>, pub complete: bool, pub reset: bool }
  #[async_trait] pub trait AgentRouteSource: Send + Sync {
      async fn routes(&self, org: Uuid) -> Result<OrgRouteLoad, AgentSourceError>;
      async fn changes(&self, cursor: Option<&RouteCursor>) -> Result<RouteChanges, AgentSourceError>;
  }
  ```
- `GrpcAgentRouteSource::changes` uses the credential, the call timeout and the error mapping of `routes` (`UNIMPLEMENTED` gives `Unsupported`).

- [ ] **Step 1: Write the failing tests:** `the_changes_call_sends_the_cursor_and_the_credential_of_the_link`; `an_agent_host_without_the_changes_call_gives_unsupported`; `a_change_with_a_bad_org_prn_makes_the_answer_a_decode_error`; `an_answer_with_an_empty_epoch_is_a_decode_error`; `a_next_seq_below_the_cursor_without_reset_is_a_decode_error`; `a_reset_answer_with_changes_is_a_decode_error`; `the_routes_answer_carries_the_epoch_and_the_number`.
- [ ] **Step 2: Run** `cargo nextest run --locked -p paigasus-gateway --test agent_routes`. Expected: compile error.
- [ ] **Step 3: Implement.** The cache of today keeps its behaviour in this task.
- [ ] **Step 4: Run** `cargo nextest run --locked -p paigasus-gateway agent_`. Expected: pass, with all tests of today.
- [ ] **Step 5: Commit** `feat(rs): the gateway reads the route change feed of the agent host (SMA-1175)`.

### Task 6: Gateway: the cache on the feed

This task replaces the body of `GW/src/application/agent_routes.rs`. Read spec section 8 completely first. The public API keeps its names, so `agent_run.rs` and `runtime.rs` do not change.

**Files:**
- Modify: `GW/src/application/agent_routes.rs` (split it if it passes about 700 lines without tests: `agent_routes/mod.rs` for the state and the rules, `agent_routes/queue.rs` for the reload queue and the pull task, `agent_routes/tests.rs`), `names.rs`, `docs/ops/RUNBOOK-observability.md`
- Test: the `tests` module of the cache

**Interfaces:**
- Consumes: Task 5.
- Produces:
  ```rust
  pub struct RouteNotice { pub org: Uuid, pub epoch: String, pub seq: i64, pub route_seq: i64 }
  impl AgentRouteCache {
      pub fn new(source: Arc<dyn AgentRouteSource>, settings: AgentRouteSettings) -> Arc<Self>;   // as today
      pub async fn org(&self, org: Uuid) -> Result<Arc<OrgAgentRoutes>, AgentRegistryUnavailable>;  // as today
      pub async fn route(&self, org: Uuid, label: &str) -> Result<Option<Arc<AgentRoute>>, AgentRegistryUnavailable>;
      pub async fn ended(&self, org: Uuid, route: &AgentRoute) -> RouteEnd;
      pub async fn run_refresh(&self, shutdown: watch::Receiver<()>);   // the pull task and the reload queue
      pub fn notice(&self, notice: &RouteNotice);   // spec 8.3, for the subscriber
      pub fn request_pull(&self);                    // spec 8.8, does not wait
  }
  ```
  `AgentRouteSettings` gets `repair_period: Duration` (2 s) and `pull_gap: Duration` (1 s). Metrics: `gateway_agent_route_pulls_total{result}` (`ok`, `reset`, `stale`, `unavailable`, `unresolved`, `unsupported`, `decode`, `timeout`), `gateway_agent_routes_verified_age_seconds`, `gateway_agent_routes_behind{kind}` (`route`, `polled`, `reseal`); `gateway_agent_routes_oldest_entry_age_seconds` is the largest `now - current_at`.
- In this task the reload queue has the classes 1 and 3 and the first loads. Task 7 adds the classes 2 and 4 and the reset. Until then a reset answer and an `Unsupported` answer are failed pulls, and an entry with an empty epoch lives 300 s from its load and is then a first load again. Say so in a comment that Task 7 removes.

The fake source of the tests gets: an answer time, a head number and an epoch, a per-org route state with a `seq` and a `route_seq`, a gate that holds one `routes` answer until the test opens it, a switch "down", and counters for `routes` calls (by org) and `changes` calls.

- [ ] **Step 1: Write the failing tests** (paused clock). Keep each existing test of the file whose rule still holds, and change the ones about the 30 s age of an entry to the new rule.
  - `a_quiet_cache_makes_one_changes_call_each_30_s_and_no_routes_call`: 50 orgs loaded; 300 s; the `routes` counter does not move, the `changes` counter is 10 or 11.
  - `the_first_load_sets_the_cursor` and `a_pull_with_no_cursor_sets_it_and_freezes_nothing`.
  - `a_disable_with_no_event_ends_the_stream_and_stops_a_new_call_after_the_next_pull`: the time from the change to `RouteEnd::Changed` is at most 30 s + 1 s + 1 s with an answer time of 1 s.
  - `a_notice_ends_the_stream_after_one_load`: `notice()` then `RouteEnd::Changed` in 1 s; exactly one `routes` call.
  - `a_notice_for_an_org_with_no_entry_does_nothing`, `a_notice_with_another_epoch_asks_for_a_pull_and_changes_nothing`.
  - `a_load_that_read_before_a_change_is_repaired_by_the_next_pull`: hold a first load at the gate, commit a change, run a pull that names it, open the gate: the cursor goes down to the `as_of_seq` of the load, the next pull names the org again, and the entry is loaded again.
  - `a_changes_answer_for_a_cursor_that_a_load_lowered_is_dropped`: metric `stale` is 1 and the cursor is the lowered one.
  - `a_reseal_notice_freezes_nothing`: `gateway_agent_routes_behind{kind="route"}` stays 0, the stream does not end, the entry is loaded one time.
  - `a_frozen_entry_serves_the_old_routes_for_300_s_and_then_fails_closed`: the `routes` call of that org fails; a lookup waits 3 s and gets the old routes; 300 s after the last good pull before the notice, the lookup gets `AgentRegistryUnavailable` and the stream gets `RouteEnd::Unavailable`.
  - `in_an_outage_the_entries_serve_for_300_s_and_no_org_is_loaded`: 200 orgs with streams; down; lookups work until 300 s after the last good pull and then fail; each stream ends between 300 s and 303 s; the `routes` counter did not move.
  - `all_streams_share_one_changes_call_at_the_deadline` (Review Focus 3): 2000 streams, down: the `changes` counter moves by at most 2 between 299 s and 304 s.
  - `after_an_outage_one_pull_makes_each_entry_usable_again`: down for 400 s, then up: after the next pull a lookup of each of 200 orgs works and the `routes` counter did not move.
  - `a_lookup_never_starts_a_load_for_an_org_with_an_entry`.
  - `first_loads_and_reloads_do_not_share_places`: 4 first loads hang; a notice for an org with an entry is loaded in 1 s. And the other way: 4 reloads hang; a new org is loaded in 1 s.
  - `the_queue_skips_an_entry_that_the_cache_dropped` (Review Focus 2): fill the cache to `MAX_ORGS` so that it drops a frozen entry; no panic, and its stream goes on through `org()`.
  - `the_shutdown_does_not_wait_for_a_pull_or_a_load` (Review Focus 4).
  - `a_decode_error_of_the_changes_call_does_not_move_the_cursor` (Review Focus 1).
  - `a_pull_on_request_runs_not_sooner_than_1_s_after_the_last_and_5_s_after_a_failed_one`.
  - `five_thousand_orgs_with_streams_and_no_change` (spec section 12, row 1): 5000 orgs with one stream each, answer time 1 s, loaded before 0 s in a setup phase that does not count; a new org each second from 301 s to 1000 s; no stream ends, no lookup fails, at most 35 `changes` calls, and no `routes` call for an org that was in memory. Run it a second time with 500 orgs and assert the same `changes` count.
  - `a_route_notice_for_5000_orgs_keeps_the_pull_and_the_new_orgs_alive` (spec section 12): answer time 1 s; the pull runs every 30 s; a new org each second is never refused; between 1100 and 1300 orgs are loaded in 300 s; the others end with `Unavailable` at 300 s to 303 s.
  - `a_reseal_notice_for_5000_orgs_ends_no_stream`: 1500 s, answer time 1 s.
- [ ] **Step 2: Run** `cargo nextest run --locked -p paigasus-gateway application::agent_routes`. Expected: fail.
- [ ] **Step 3: Implement** the state of spec 8.1 under one mutex, the pull task (8.2 without rule 5), the notice (8.3), the two kinds of loads and the five rules of the end of a load (8.4, rule 4 only for the epoch), the lookup (8.5), the stream (8.6), the pull on request (8.8) and the metrics. The reload queue is one task that picks the next org from the state when one of its 4 places is free; it wakes on a `Notify` that a notice, a freeze and the end of a load send. No task is started for an org that waits. Keep the log rules and the `unsupported` one-line rule of the file of today.
- [ ] **Step 4: Run** the command of step 2, then `cargo nextest run --locked -p paigasus-gateway`. Expected: pass.
- [ ] **Step 5: Commit** `feat(rs): the gateway route cache follows the change feed (SMA-1175)`.

### Task 7: Gateway: the reset, the polled mode and the repair read

**Files:**
- Modify: `GW/src/application/agent_routes.rs` (or its modules)
- Test: the `tests` module of the cache

**Interfaces:**
- Consumes: Task 6. It adds no public name.

- [ ] **Step 1: Write the failing tests:**
  - `a_reset_freezes_each_entry_and_loads_it_again`: the fake gets a new epoch; after the next pull each of 20 entries is frozen at its old `current_at`, then loaded, then not frozen. Metric `reset` is 1.
  - `a_head_below_the_cursor_is_a_reset_and_a_lower_number_is_accepted`: the fake head goes from 50 to 10 with the same epoch; after the reloads nothing is frozen, and the `routes` counter of each org moved by exactly 1 in the 120 s after it (no loop).
  - `a_load_that_runs_across_a_reset_is_stored_frozen_and_loaded_again`: with the gate.
  - `a_load_with_another_epoch_than_the_cursor_is_stored_frozen_and_asks_for_a_pull`.
  - `a_reset_with_5000_orgs_keeps_the_pull_and_the_new_orgs_alive`: as the 5000-org notice test of Task 6.
  - `an_agent_host_without_the_feed_is_polled_as_before`: the fake answers `Unsupported` to `changes` and gives an empty epoch: each of 100 entries is loaded again each 30 s; a disable ends the stream in 30 s + 1 s; the log has one line for the state.
  - `the_polled_mode_holds_the_orgs_that_the_poll_of_today_holds`: 1000 orgs with streams, answer time 1 s, 1000 s: no stream ends and a new org each second is not refused (the first row of the SMA-1106 table).
  - `the_polled_mode_above_the_ceiling_is_not_worse_than_today`: 1500 orgs, answer time 1 s: the new org is refused at most 102 times of 700, and at most 700 streams end (the second row of the SMA-1106 table).
  - `when_the_feed_appears_the_polled_entries_get_numbers_one_by_one_and_nothing_is_frozen`.
  - `when_the_feed_goes_away_each_entry_is_polled`: a covered cache, then `Unsupported`: the entries are read again each 30 s.
  - `the_repair_read_loads_the_oldest_entry_each_2_s_and_finds_a_silent_change`: the fake changes the routes of one org with no number; with 10 orgs the stream ends within 20 s + 1 s. In a quiet cache of 10 orgs, 60 s give 30 `routes` calls, and with 100 orgs also 30.
  - `the_repair_read_waits_while_an_entry_of_class_1_to_3_waits`.
  - Change `five_thousand_orgs_with_streams_and_no_change` of Task 6: at most 500 `routes` calls for orgs in memory in the 1000 s, and each of them is a repair read (the fake counts by a flag of the test hook, or the test asserts the rate: at most 1 each 2 s).
- [ ] **Step 2: Run** `cargo nextest run --locked -p paigasus-gateway application::agent_routes`. Expected: the new tests fail.
- [ ] **Step 3: Implement** rule 5 of spec 8.2 with the `resets` counter, rule 4 of 8.4 in full, `polled`, the classes 2 and 4 of the reload queue, and the stream and lookup rows for an entry that is not covered. Remove the comment of Task 6.
- [ ] **Step 4: Run** `cargo nextest run --locked -p paigasus-gateway`. Expected: pass.
- [ ] **Step 5: Commit** `feat(rs): reset, polled mode and repair read of the gateway route cache (SMA-1175)`.

### Task 8: Gateway: the subscription on the event

**Files:**
- Modify: `GW/src/adapters/nats/policy_events.rs` and `mod.rs` (split into `client.rs` for the connection and the event callback, `policy_events.rs`, and a new `route_events.rs`, if that keeps each file clear), `GW/src/runtime.rs` and `main.rs` (wiring: the route subscription exists when `[iam_events.nats]` is set and `[agents] enabled = true`), `names.rs`, `docs/ops/RUNBOOK-observability.md`
- Test: unit tests in the NATS modules; the NATS integration test file that covers `policy_events` today (`grep -rln "policy_events\|PolicyEvents" GW/tests`)

**Interfaces:**
- Consumes: `AgentRouteCache::notice`, `request_pull` (Task 6).
- Produces: `pub const ROUTE_SUBJECT: &str = "agents.route.changed"`; `pub fn notice_of(payload: &[u8]) -> Option<RouteNotice>`; a trait `RouteEventTarget { fn notice(&self, n: &RouteNotice); fn request_pull(&self); }` that the cache implements, so that the adapter does not name the cache type. Metric `gateway_agent_route_events_total{result}` with `applied`, `ignored`, `invalid`. `notice()` of the cache returns `bool` (true when it changed an entry) for `applied` against `ignored`: add that return value in this task.

- [ ] **Step 1: Write the failing tests:**
  - `notice_of_reads_the_four_fields` and `a_bad_payload_gives_no_notice` (Review Focus 5): not JSON; a valid envelope with `data` a string; an `org_id` that is no UUID; a missing `seq`. Each one: `None`, metric `invalid`, a pull request, and the captured log (`paigasus_logging::test_support`) does not hold the payload.
  - `a_connect_a_reconnect_and_a_new_subscription_ask_for_one_pull_and_mark_nothing`: with a recording target.
  - `a_slow_consumer_event_of_the_route_subscription_asks_for_a_pull_and_does_not_clear_the_policy_caches`, and `a_slow_consumer_event_of_the_policy_subscription_clears_the_policy_caches_and_asks_for_no_pull`.
  - Integration, real NATS: `a_route_changed_event_reaches_the_cache`: publish the event of Task 3's shape; the recording target gets one notice.
- [ ] **Step 2: Run** `cargo nextest run --locked -p paigasus-gateway nats`. Expected: fail.
- [ ] **Step 3: Implement.** `handle_event` reads the subscription id of `Event::SlowConsumer`. The route subscription subscribes again after `RESUBSCRIBE_DELAY`, as the policy one does.
- [ ] **Step 4: Run** `cargo nextest run --locked -p paigasus-gateway` and `moon run repo:observability-drift`. Expected: pass.
- [ ] **Step 5: Commit** `feat(rs): the gateway reads the route change event (SMA-1175)`.

### Task 9: One test with the real parts

**Files:**
- Create: `AGH/tests/gateway_route_feed_pg.rs`
- Modify: `AGH/Cargo.toml` (`[dev-dependencies] paigasus-gateway = { path = "../paigasus-gateway" }`, in the form that the workspace uses for a path crate), `rs/Cargo.lock`, and the Moon inputs of `paigasus-agent-host-rs:test` if `moon run repo:affected-smoke` asks for it (read `ci/CLAUDE.md` and `ci/affected-graph/README.md` first)

If the gateway library does not export `AgentRouteCache`, `AgentRouteSettings` and `GrpcAgentRouteSource`, or if the dev-dependency gives a cycle or a red gate that has no small fix, stop and report it: the other place is a gateway test that starts the agent host service from its library.

**Interfaces:**
- Consumes: the gRPC server harness of `AGH/tests/external_agents_grpc.rs` (real Postgres, the real `AgentRouteService`, the stub IAM), `GrpcAgentRouteSource::new`, `AgentRouteCache`.

- [ ] **Step 1: Write the tests**, with the real clock and short settings (`refresh` 1 s, `max_stale` 6 s, `load_timeout` 1 s, `failure_pause` 1 s, `repair_period` 1 h):
  - `a_disable_reaches_the_cache_by_the_pull_alone`: register an agent, look it up through the cache, open `ended`, disable the agent through the admin service: `RouteEnd::Changed` within 4 s, and the next lookup has no route.
  - `a_disable_reaches_the_cache_by_the_event`: with a real NATS container, the publisher of Task 3 and the subscriber of Task 8, and `refresh` 1 h: `RouteEnd::Changed` within 3 s.
  - `a_reseal_does_not_end_the_stream_and_the_cache_gets_the_new_blob`.
  - `when_the_agent_host_stops_the_cache_fails_closed_and_recovers`: stop the gRPC server: lookups work, then fail after 6 s to 8 s, and the stream ends with `Unavailable`; start it again: a lookup works within 3 s.
- [ ] **Step 2: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-agent-host --test gateway_route_feed_pg`. Expected: pass (the code exists). If a test fails, the fault is in Task 1 to 8: fix it there, with a unit test for it.
- [ ] **Step 3: Run** `moon run repo:affected-smoke repo:machete repo:deny` (see the bash rule of the root `CLAUDE.md` for `affected-smoke`). Expected: pass.
- [ ] **Step 4: Commit** `test(rs): the route change feed with the real agent host and the real gateway cache (SMA-1175)`.

### Task 10: The documents, and the full gate run

**Files:**
- Modify: `docs/ops/RUNBOOK-external-agents.md` (section 6, by spec section 13: the times and the two limits of spec section 4; the rollout order; the step after a restore and after a failover with the SQL; what the event needs; remove the bullet about the 8 places and the **Known limit (SMA-1106)**), `docs/ops/RUNBOOK-model-credentials.md` (section 5, check 6), `docs/ops/RUNBOOK-agent-host.md` (the upgrade order for `m0019` with the sidecar, where the m0018 order is), `docs/superpowers/specs/2026-12-28-sma-1038-external-agents-design.md` (one note at the row of decision 14 and one at the head of section 7.3: "Revised by SMA-1175, see `2027-01-01-sma-1175-agent-route-events-design.md`"; change no other text), `GW/README.md` and `AGH/README.md` where they describe the route cache or the 30 s poll (`grep -n "30 s\|ListAgentRoutes\|agent-registry-unavailable" GW/README.md AGH/README.md`)

- [ ] **Step 1: Write the document changes.** Each number comes from spec section 4. Do not write a number that the spec does not have.
- [ ] **Step 2: Check the text against the code:** `grep -rn "SMA-1106\|MAX_LOADS\|8 places\|8 loads" docs/ops rs/crates/services/paigasus-gateway/src rs/crates/services/paigasus-gateway/README.md`. Expected: no line that describes the old behaviour as current.
- [ ] **Step 3: Run the full graph** with the command between the `ci-targets` markers of the root `CLAUDE.md`. Read the root `CLAUDE.md` rule about the bash version of each gate when a `repo:*` gate fails locally. Expected: each target passes, or a failure is shown to be a local bash or Docker limit by a direct run of that gate.
- [ ] **Step 4: Commit** `docs(repo): runbooks for the route change feed (SMA-1175)`.
