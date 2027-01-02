# SMA-490 `PublishError::Permanent` Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** An IAM outbox row that can never be published parks on its first attempt, and a full batch of such rows does not delay the never-attempted rows behind it.

**Architecture:** The port `PublishError` gets a `Permanent` variant. `NatsEventPublisher` classifies its own errors with an allowlist (everything unknown stays transient) and keeps permanent failures away from its circuit breaker. `OutboxRelay::tick_with` parks a permanent failure at once and reports it in a new `TickReport::parked_permanent`; the run loop's continuation predicate counts those rows as progress.

**Tech Stack:** Rust 2024 (rust-version 1.95), async-nats 0.53, SeaORM, cargo nextest, testcontainers (Postgres, NATS).

**Spec:** `docs/superpowers/specs/2027-01-02-sma-490-publish-error-permanent-design.md` (approved 2027-01-02). Read it first; it is the authority.

## Global Constraints

- Every shell command starts with
  `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH" PROTO_TRUSTED_PATHS=/home/agent/dev/paigasus-core`.
  Docker-backed tests on this host also need
  `DOCKER_HOST=unix:///run/user/1001/podman/podman.sock PAIGASUS_REQUIRE_DOCKER=1`.
- Run cargo from `rs/`. Always `--locked`. Test with `cargo nextest run`, never `cargo test`.
- Anti-goal (spec section 2): no transient error may be classified as permanent. When a case is not on the list in spec 4.2, it is transient.
- An unknown `event_type` stays transient. A park at `max_attempts` is NOT progress for the continuation.
- No new metric family, label or alert rule. No change to retry cadence or `max_attempts`.
- Tests that assert on a log line use `paigasus_logging::test_support::capture_logs()`.
- Conventional commits, scope `rs` (docs: `docs(rs)`), each message ends with
  `Co-Authored-By: Claude Fable 5.2 <noreply@anthropic.com>`. Never `--no-verify`.
- Do not add comments that narrate the change or name this plan's tasks. Match the comment style of the file.

Paths below are relative to `rs/crates/`. `IAM` = `services/paigasus-iam`.

## Review Focus

1. A `TimedOut` or `Other` publish error that carries PubAck code 10054 in an unexpected shape: only kind `Other` with a `jetstream::Error` source and code 10054 is permanent (Task 2 tests pin `TimedOut` + 10054 as transient).
2. `max_attempts = 1` with a transient outage: one nudge must attempt one batch only (Task 4).
3. An open breaker whose probe is an oversized event: the probe must be given back, or the breaker never closes while oversized rows head the queue (Task 2).
4. A permanent error whose cause chain is longer than 1024 bytes: `last_error` keeps the `permanent: ` prefix and is truncated after it (Task 3).
5. Two relays on one database: no row parks twice or publishes twice (Task 4).

---

### Task 1: The port variant

**Files:**
- Modify: `libs/paigasus-iam-core/src/ports.rs` (`PublishError`, near line 727)

**Interfaces:**
- Produces: `PublishError::Permanent(#[source] Box<dyn std::error::Error + Send + Sync>)`, display text `"permanent publish error"`. `From<Box<dyn Error + Send + Sync>>` stays on `Backend` only.

- [ ] **Step 1: Write the failing tests** in the existing test module of `ports.rs` (add a `#[cfg(test)] mod publish_error_tests` if the file has none that fits):
  - `permanent_keeps_its_source`: `PublishError::Permanent(Box::new(std::io::Error::other("too big")))` has `source().unwrap().to_string() == "too big"` and `to_string() == "permanent publish error"`.
  - `a_boxed_error_converts_to_backend`: `PublishError::from(Box::new(std::io::Error::other("x")) as Box<dyn std::error::Error + Send + Sync>)` matches `PublishError::Backend(_)`.
- [ ] **Step 2: Run** `cargo nextest run -p paigasus-iam-core --locked -E 'test(publish_error)'`. Expected: compile error, no variant `Permanent`.
- [ ] **Step 3: Add the variant** with the doc line from spec 4.1 and extend the enum's doc to say which class a publisher may return.
- [ ] **Step 4: Run** the same command. Expected: 2 passed. Then `cargo check --workspace --locked --all-targets`: no exhaustive match breaks.
- [ ] **Step 5: Commit** `feat(rs): PublishError::Permanent on the IAM event port (SMA-490)`.

### Task 2: The NATS classifier and the breaker

**Files:**
- Modify: `IAM/src/adapters/events/nats_publisher.rs`
- Test: the unit test module of the same file; `IAM/tests/nats_publisher.rs`

**Interfaces:**
- Consumes: `PublishError::Permanent` (Task 1).
- Produces: `impl EventPublisher for NatsEventPublisher` returns `PublishError::Permanent(Box::new(e))` for a permanent class and `PublishError::Backend` otherwise. `publish_ack` keeps its signature.

Private names are the builder's choice; this plan calls them `PublishClass { Permanent, Transient }`, `fn classify(err: &NatsPublisherError) -> PublishClass` and `Breaker::release_probe(&self)`.

- [ ] **Step 1: Write the failing unit tests** (build errors as the gateway tests do, `services/paigasus-gateway/src/adapters/decision_log/jetstream.rs:602-616`: `jetstream::context::PublishError::new(kind)` / `with_source(kind, source)`, and a `jetstream::Error` from `serde_json::from_str(r#"{"code":400,"err_code":10054,"description":"message size exceeds maximum allowed"}"#)`):
  - `serialize_is_permanent`; `max_payload_exceeded_is_permanent`; `puback_10054_is_permanent` (kind `Other`, source code 10054).
  - Transient, one test each: `Disconnected`; kinds `TimedOut`, `BrokenPipe`, `StreamNotFound`, `MaxAckPending`, `WrongLastMessageId`, `WrongLastSequence`; `Other` with code 10077; `Other` with no source; `Other` with an `io::Error` source; `TimedOut` with a 10054 source.
  - `every_wire_subject_is_a_valid_nats_subject`: for each `EventType` in the crate's full list, `as_wire()` is non-empty, has no whitespace, `*` or `>`, and no empty token between dots.
  - `a_closed_breaker_stays_closed_after_released_probes`: three `admit()` + `release_probe()` pairs, then `admit()` is true and (after two `on_failure()`) still true.
  - `a_released_probe_is_admitted_again`: open the breaker (3 failures, 20 ms window), sleep 40 ms, `admit()` true, `release_probe()`, `admit()` true again at once; without the release the second `admit()` is false (assert that too, on a second breaker).
- [ ] **Step 2: Run** `cargo nextest run -p paigasus-iam --lib --locked -E 'test(nats_publisher)'`. Expected: compile errors for `classify`, `release_probe`.
- [ ] **Step 3: Implement.**
  - `classify`: the table of spec 4.2. Read the API code from `std::error::Error::source(publish_err)` downcast to `async_nats::jetstream::Error`, then `error_code().0 == 10054`, only when the kind is `Other`.
  - `Breaker::release_probe`: undoes the restamp of `admit()` so the next `admit()` is true; nothing on a closed breaker. Store what is needed in `BreakerInner` to do that (for example the pre-probe `opened_at`).
  - `publish_ack`: serialize the body FIRST (before `admit()` and the connection-state check); a `Serialize` error returns without touching the breaker. Then today's flow. After the send: `Ok` → `on_success()`; permanent 10054 → `on_success()`; `MaxPayloadExceeded` → `release_probe()` only; any transient → `on_failure()`. `send_and_await_ack` takes the ready body.
  - `impl EventPublisher`: map by `classify`.
  - Update the module doc with the classification table and the doc of `publish_ack` (`# Errors`).
- [ ] **Step 4: Run** the Step 2 command. Expected: all pass. Run `cargo nextest run -p paigasus-iam --lib --locked`. Expected: no failures.
- [ ] **Step 5: Write the failing integration tests** in `tests/nats_publisher.rs`, in the style of its neighbours (`start_nats`, `cfg`, `event`, `describe_chain`):
  - `an_event_above_max_payload_is_permanent_and_does_not_open_the_breaker`: an event whose payload JSON holds a string of 2 MiB; `EventPublisher::publish` three times → each `Err(PublishError::Permanent(_))` whose chain names the payload size limit; then a normal event publishes `Ok`.
  - `an_event_above_the_stream_max_msg_size_is_permanent_and_does_not_open_the_breaker`: pre-create the stream as `a_live_duplicate_window_wider_than_the_config_warns_at_connect` does, with the config `connect` expects plus `max_message_size: 1024`; an event with a 4 KiB payload three times → `Permanent` each; then a small event publishes `Ok`.
- [ ] **Step 6: Run** `cargo nextest run -p paigasus-iam --test nats_publisher --locked`. Expected: all pass, including the two new tests. If a new test passes before Step 3 exists you cannot see RED here; instead prove it by temporarily mapping everything to `Backend` in `impl EventPublisher`, see both fail, and restore.
- [ ] **Step 7: Commit** `feat(rs): the IAM NATS publisher classifies permanent publish failures (SMA-490)`.

### Task 3: The relay parks a permanent failure at once

**Files:**
- Modify: `IAM/src/adapters/events/relay.rs`
- Test: unit module of `relay.rs`; `IAM/tests/relay_pg.rs`

**Interfaces:**
- Consumes: `PublishError::Permanent`.
- Produces: `TickReport::parked_permanent: u64` (subset of `parked`; doc it). A private pure `fn should_continue(report: &TickReport, batch_size: u64) -> bool` = `report.drained == batch_size && report.drained > report.failures - report.parked_permanent`, used by `run`.

- [ ] **Step 1: Write the failing unit tests** in `relay.rs`:
  - Replace the body of `continuation_predicate_requires_a_full_batch_that_made_progress` so it calls `should_continue` with batch 100 and (drained, failures, parked_permanent): (100,0,0) true; (100,99,0) true; (100,100,0) false; (100,100,100) true; (100,100,1) true; (99,0,0) false; (99,99,99) false. Include one case with `parked = 100, parked_permanent = 0` → false.
  - Adapt the three `rejects_*` tests to the typed decode error: unknown `event_type` is NOT permanent; invalid payload JSON and out-of-range `schema_version` ARE permanent. Keep the message assertions.
- [ ] **Step 2: Run** `cargo nextest run -p paigasus-iam --lib --locked -E 'test(relay)'`. Expected: compile errors.
- [ ] **Step 3: Write the failing Docker tests** in `tests/relay_pg.rs` with a new fake `SelectivePublisher { permanent: HashSet<Uuid>, backend: HashSet<Uuid>, published: Mutex<Vec<Uuid>> }` (returns `PublishError::Permanent(Box::new(io::Error::other("payload too large")))` for ids in `permanent`, a `Backend` error for ids in `backend`, else records and returns `Ok`):
  - `a_permanent_failure_parks_the_row_on_the_first_tick`: `max_attempts = 60`; after ONE `tick`: `parked`, `parked_at.is_some()`, `attempts == 1`, `last_error` starts with `"permanent: "` and contains `"permanent"` exactly once and contains `"payload too large"`; report `failures == 1, parked == 1, parked_permanent == 1`.
  - `a_permanent_failure_parks_under_fresh_mode_too` (`tick_with(.., TickMode::Fresh)`).
  - `a_poison_row_does_not_block_the_healthy_row_behind_it`: two rows, first permanent; one tick → first parked, second published.
  - `a_row_with_invalid_payload_json_parks_on_the_first_tick` (write the bad payload with an `UPDATE`).
  - `a_row_with_an_unknown_event_type_is_retried_not_parked`: after one tick `attempts == 1`, `parked == false`, `parked_permanent == 0`.
  - `a_backend_failure_is_still_retried_not_parked`: same assertions.
  - `a_long_permanent_cause_keeps_its_prefix`: cause text of 3000 bytes → `last_error` starts with `"permanent: "` and is at most 1024 bytes plus the elision mark.
- [ ] **Step 4: Implement** in `tick_with`: `row_to_domain_event` returns a typed error (permanent or not, with today's message text); keep the publish result typed; add the permanent branch exactly as spec 4.4 (`attempts + 1`, `parked`, `parked_at`, `last_error = truncate_error(&format!("permanent: {chain of the cause}"))`, ERROR log `"outbox event parked at once (permanent publish error)"` with `id`, `event_type`, `attempts`, `reason`; `report.failures`, `report.parked`, `report.parked_permanent` each +1). The transient branch does not change. Add `parked_permanent` to the tick log line. Replace the condition at the old line 336 with `!should_continue(&report, self.batch_size)` and rewrite the comment above it. Update the module doc and the comments the spec lists (4.7) in this file.
- [ ] **Step 5: Run** `cargo nextest run -p paigasus-iam --lib --test relay_pg --locked`. Expected: all pass.
- [ ] **Step 6: Commit** `feat(rs): the outbox relay parks a permanent publish failure at once (SMA-490)`.

### Task 4: Run-loop and two-relay tests

**Files:**
- Test: `IAM/tests/relay_nudge_pg.rs`

**Interfaces:**
- Consumes: Task 3's behaviour. This task adds tests only; if one fails, the defect is in Task 3's code and is fixed there.

Use the shape of `one_wakeup_drains_a_backlog_larger_than_the_batch` and `a_totally_failing_publisher_stops_the_backlog_continuation` (600 s poll interval, one `notify_one`, that file's `seed_row`, `wait_until`, and a fixed wait for the negative cases). Add the same `SelectivePublisher` fake to this file. `batch_size = 2`. Seed ids in ascending UUID order so "first two" is well defined.

- [ ] **Step 1: Write the tests.**
  - `a_full_batch_of_poison_rows_does_not_stop_the_continuation`: four rows, first two permanent. One nudge → within the budget both healthy rows are published and both poison rows are parked.
  - `a_full_batch_of_transient_failures_still_stops_the_continuation`: first two `Backend`. One nudge, fixed wait → the healthy rows are not published, and have `attempts == 0`.
  - `max_attempts_of_one_does_not_let_an_outage_park_the_backlog`: relay with `max_attempts = 1`, four rows, all `Backend`. One nudge, fixed wait → exactly two rows parked; the other two have `attempts == 0, parked == false`.
  - `two_relays_park_and_publish_each_row_once`: two `OutboxRelay` on one database, ten rows of which four are permanent; both call `tick_with(.., TickMode::All)` concurrently (`tokio::join!`) in a loop until a round drains nothing. Every poison row: `parked`, `attempts == 1`. Every healthy row: published, and the fake recorded its id exactly once across both relays (share the fake).
- [ ] **Step 2: Prove each test can fail.** Temporarily change `should_continue` to `drained > failures - parked` (all parks): `max_attempts_of_one...` must fail. Temporarily change it to `drained > failures`: `a_full_batch_of_poison_rows...` must fail. Restore. Record both results in the report.
- [ ] **Step 3: Run** `cargo nextest run -p paigasus-iam --test relay_nudge_pg --locked`. Expected: all pass.
- [ ] **Step 4: Commit** `test(rs): the backlog continuation passes a poison batch and stops on an outage (SMA-490)`.

### Task 5: Prime the parked counter, and the documentation

**Files:**
- Modify: `IAM/src/main.rs` (prime near lines 123-128; `describe_counter!` text of the parked counter)
- Test: `IAM/tests/boot_lifecycle_pg.rs` (T1 near 282-286, T2 near 412-416)
- Modify (docs, spec 4.7): `IAM/src/config.rs` (doc of `outbox.max_attempts`), `IAM/iam.toml.example` (near 241, also the wrong default `5` → `60`), `IAM/src/application/dead_letters.rs` (doc of `ASSUMED_DEDUP_WINDOW_SECS`, points 2 and 3), `docs/ops/RUNBOOK-observability.md`, `ops/observability/prometheus/rules/iam.rules.yml` (comment near 20-22 only)

- [ ] **Step 1: Write the failing assertions**: next to each existing `iam_outbox_relay_publish_failures_total` zero check in T1 and T2, the same check for `iam_outbox_relay_parked_total`.
- [ ] **Step 2: Run** `cargo nextest run -p paigasus-iam --test boot_lifecycle_pg --locked`. Expected: the two tests fail on the new assertion.
- [ ] **Step 3: Prime** `IAM_OUTBOX_RELAY_PARKED_TOTAL` at zero inside the existing `relay_enabled` block, and extend its comment.
- [ ] **Step 4: Run** the Step 2 command. Expected: pass.
- [ ] **Step 5: Write the documentation** exactly as spec 4.7 and section 6 list it. Required content:
  - Parking happens at `max_attempts` OR at once for a permanent failure; the `permanent: ` prefix of `last_error` marks the second.
  - The retry budget is about `max_attempts × poll_interval / replicas`; no text promises "about 5 minutes" without that.
  - Runbook: the five-step recovery from a wrong size limit (spec section 6) as a numbered procedure; "many rows with `permanent:` in seconds means a broker size limit, not an outage"; the corrections near 588-590, 591-605 and 707-717; the oversized-payload guard test sentence now names `an_event_above_max_payload_is_permanent_and_does_not_open_the_breaker`.
  - `dead_letters.rs` points 2 and 3, with the exception of spec 4.7 (`permanent:` does not prove "never delivered").
  - Read each place before editing; the line numbers in the spec are approximate.
- [ ] **Step 6: Run the gates the changed files select:**
  - `cargo nextest run -p paigasus-observability --test drift --locked` → pass.
  - `bash ops/nats/check-subjects.sh` (from the repo root) → ok.
  - `promtool check rules ops/observability/prometheus/rules/iam.rules.yml` if `promtool` resolves; else state that it was not run.
- [ ] **Step 7: Commit** `feat(rs): prime the parked counter and document permanent parking (SMA-490)`.

## Final verification (after the last task)

Run from `rs/`:

- `cargo fmt --check` → no output.
- `cargo clippy --workspace --all-targets --locked -- -D warnings` → clean.
- `cargo nextest run -p paigasus-iam -p paigasus-iam-core --locked --no-tests=pass` (Docker env set) → no failures; name any FLAKY test.
- `cargo nextest run --locked --no-tests=pass -p paigasus-iam --test nats_permissions --test docker_preflight --profile iam-nats` → pass.

The PR body must name the ADR-0016 sentence in Notion that needs an update (spec 4.7); this change does not edit Notion.
