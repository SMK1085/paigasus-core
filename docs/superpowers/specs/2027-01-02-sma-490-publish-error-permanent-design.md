# SMA-490: `PublishError::Permanent`, so a poison row parks at once

- **Date:** 2027-01-02
- **Issue:** SMA-490
- **Follows:** SMA-471 (D9, §5, §7), SMA-469
- **Pattern:** the publish classifier of the gateway decision log
  (`paigasus-gateway/src/adapters/decision_log/jetstream.rs`)
- **State of the code:** read at `origin/main` of 2027-01-02
- **Size:** a small project. One pull request.
- **Challenged:** by the spec challenger on 2027-01-02, two times. Section 8 has the results.
- **Owner decisions (2027-01-02):** more than one IAM replica is planned. A full batch of poison
  rows must not delay the rows behind it (section 4.5).

Marks: **[Issue]** is decided in SMA-490. **[Read]** is a fact read in the source; nobody ran the
code. **[Call]** is a decision of this document, open for correction.

## 1. Problem and intent

`relay.rs` in this document is
`rs/crates/services/paigasus-iam/src/adapters/events/relay.rs`.

`PublishError` (`paigasus-iam-core/src/ports.rs:727`) has one variant, `Backend` **[Read]**. The
relay treats each publish failure the same way: `attempts += 1`, retry on the next poll tick, park
at `max_attempts` (`relay.rs:194-212`) **[Read]**. SMA-471 raised `max_attempts` from 5 to 60. A
row that can never be published now uses 60 attempts in about 5 minutes. The relay drains in id
order, so `batch_size` such rows block every healthy event behind them for that time **[Issue]**.

The intent: a failure that is certain to repeat parks the row on the first attempt. A failure
that can be transient keeps today's behaviour exactly.

## 2. Goals, non-goals, anti-goals

**Goals**

- `PublishError::Permanent` carries its cause.
- `NatsEventPublisher` returns it for a small, fixed list of deterministic rejections.
- `OutboxRelay::tick_with` parks such a row at once, with `parked_at` and `last_error`.
- A permanent failure does not open the publisher's circuit breaker and does not waste its probe.
- A full batch of rows that park at once does not stop the backlog continuation: the
  never-attempted rows behind it are drained in the same run, not one poll interval later
  **[Owner]**.

**Non-goals**

- No change to the retry cadence, `max_attempts`, or the tick transaction (that is SMA-491).
- No new metric family, no new label and no alert rule change **[Call]** (section 4.6).
- No shared classifier crate for IAM and the gateway **[Call]** (section 3).

**Anti-goals**

- A transient error classified as permanent. During a broker outage or a rollout this would
  dead-letter healthy traffic, which is worse than today **[Issue]**.

## 3. Approaches

1. **Reuse the gateway classifier.** It treats a list of 16 server codes as transient and every
   other PubAck error as permanent, and an `Other` with no API error as permanent **[Read]**.
   That is the right default for the gateway, which must drop a record that a consumer can never
   take. It is the wrong default here: the issue says to default to transient on anything
   ambiguous, and an unknown future server code would park IAM events. Moving the code to a
   shared crate with two policies is more surface than the two short lists. Rejected.
2. **An allowlist of permanent cases in IAM. Chosen [Call].** Only the listed errors are
   permanent. Everything else, and everything unknown, is transient.
3. **Classify in the relay by matching the error text.** Fragile, and the port would not carry the
   decision. Rejected.

## 4. Design

### 4.1 The port (`paigasus-iam-core`)

```rust
pub enum PublishError {
    #[error("backend error")]
    Backend(#[from] Box<dyn std::error::Error + Send + Sync>),
    /// The sink cannot accept THIS event as it is: a retry gives the same result.
    #[error("permanent publish error")]
    Permanent(#[source] Box<dyn std::error::Error + Send + Sync>),
}
```

`From<Box<dyn Error>>` stays on `Backend` only, so existing code and every unclassified error
stay transient. An `EventPublisher` that never returns `Permanent` (the tracing publisher, the
test fakes) needs no change. The crate is `publish = false`, and no code matches the enum
exhaustively **[Read]**.

### 4.2 The classification (`NatsEventPublisher`)

A private, pure function in `nats_publisher.rs` decides from a `NatsPublisherError`:

| Error | Class | Reason |
|---|---|---|
| `Serialize` | permanent | The same row serializes the same way each time. |
| `Publish`, kind `MaxPayloadExceeded` | permanent | The client refuses it before the wire: the message is larger than the server's `max_payload`. |
| `Publish`, kind `Other`, PubAck API error code 10054 | permanent | `JSStreamMessageExceedsMaximumErr`: larger than the stream's `max_msg_size`. |
| `Disconnected` | transient | Connection state. |
| Every other `Publish` (`TimedOut`, `BrokenPipe`, `StreamNotFound`, `MaxAckPending`, `Other` with another code or with no API error, the two `WrongLast*` kinds) | transient | Not on the list. |

The two size rows depend on a broker limit as well as on the row. The limit can change
(`max_payload` arrives with each server INFO; `max_msg_size` is stream config) **[Read]**. They
are permanent because the issue asks for it and because a retry against the same limit cannot
pass. Section 6 has the consequence and the recovery.

Two cases depart from the examples in the issue, on purpose **[Call]**:

- **"No stream for subject" is transient.** `async-nats` maps a NO_RESPONDERS reply to
  `StreamNotFound`, and the gateway source states that a JetStream that is restarting answers
  that way (its rule R9) **[Read]**. Permanent here would park the whole backlog on a restart.
- **"Malformed subject" is transient.** IAM subjects come only from `EventType::as_wire`, a
  closed set, so the case cannot occur for one row. It gets no code path.

Code 10097 (header too large) is not on the list: each publish sends two small fixed headers, so
IAM cannot reach it.

The API error is read like the gateway does: the `source()` of the publish error, downcast to
`async_nats::jetstream::Error`, then `error_code()`.

`impl EventPublisher for NatsEventPublisher` maps a permanent class to `PublishError::Permanent`
and everything else to `PublishError::Backend`, as today.

### 4.3 The circuit breaker

Today `publish_ack` calls `breaker.on_failure()` for every error **[Read]**. The IAM `Breaker`
(`nats_publisher.rs:81`) has no half-open state: an open breaker admits one probe per window by
restamping `opened_at` in `admit()` **[Read]**. New rules:

- A transient error: `on_failure()`, as today.
- Code 10054: `on_success()`. The broker answered.
- `Serialize`: the event is serialized **before** `admit()` and before the connection-state
  check. A failure returns without touching the breaker.
- `MaxPayloadExceeded`: the breaker gets a small new method that gives the probe back (it undoes
  the restamp of `admit()`, so the next `admit()` is true again; on a closed breaker it does
  nothing). `publish_ack` calls it for this error. It does not call `on_failure()` or
  `on_success()`: the error says nothing about the broker.

### 4.4 The relay (`OutboxRelay::tick_with`)

The loop keeps the publish result typed long enough to see the class. `row_to_domain_event`
returns a typed error in place of a `String`.

- **Permanent** (from the publisher): `parked = true`, `parked_at = now`,
  `attempts = attempts + 1` (one attempt was made; the budget is not set to `max_attempts`),
  `last_error = truncate_error("permanent: " + chain of the CAUSE)`. The chain starts at the
  source of `PublishError::Permanent`, so the text does not say "permanent" twice.
  `report.failures += 1`, `report.parked += 1`. Log at ERROR: "outbox event parked at once
  (permanent publish error)", with `id`, `event_type`, `attempts` and the same `reason` text.
- **A row that does not decode**, two of the three cases: `schema_version` out of the `u16`
  range and invalid payload JSON are permanent in the same way **[Call]**. Neither depends on
  the version of the binary.
- **An unknown `event_type` stays transient**, exactly as today. `EventType::parse` is a closed
  match in the binary, so in a rollout or a rollback an old replica can lock a row that a new
  replica wrote. With 60 attempts a new replica gets it; parking at once would dead-letter a
  healthy event. More than one replica is planned **[Owner]**, so this case is expected in each
  rollout that adds an event type, not a corner case.
- **Transient:** today's branch, with no change. It applies in `TickMode::Fresh` and
  `TickMode::All` alike; so does the permanent branch.

The `"permanent: "` prefix is how an operator sees the class on the dead-letter surface, which
reads `last_error`. Replay resets `attempts` and keeps `last_error` **[Read]**, so a replayed
poison row parks again on its first attempt, with the same text.

### 4.5 The backlog continuation (`OutboxRelay::run`)

Today the run loop starts another tick at once only when the batch was full and
`drained > failures` (`relay.rs:336`) **[Read]**. A parked row counts as a failure, so a full
batch of poison rows ends the run, and the rows behind it wait one poll interval.

New rule: a row that parked **for a permanent failure** is progress, because it left the set of
eligible rows for good and says nothing about the health of the broker. `TickReport` gets one
field, `parked_permanent` (a subset of `parked`). The loop continues when

```text
drained == batch_size  &&  drained > failures - parked_permanent
```

A park at `max_attempts` is **not** progress. `max_attempts = 1` is a legal config
(`config.rs:1725` rejects only 0) **[Read]**; with it, each transient failure parks at once, and
counting those parks would let one outage dead-letter the whole never-attempted backlog in one
run. That is the anti-goal of section 2. Today the run stops after one batch, and it still does.

It cannot loop without end: continuation ticks are `TickMode::Fresh`, and each `Fresh` tick takes
all its rows out of the `attempts = 0` set (published, parked, or `attempts = 1`). Only new
commits and replays refill that set. A full batch of transient failures ends the run, as today.
The shutdown check between ticks and the debounce after the run stay as they are. A long run
delays the next poll tick, as a long healthy backlog does today.

Continuations stay `Fresh`. Rows behind the poison batch that already failed once are not in a
continuation; they are retried one batch per poll tick, as today.

The predicate moves into a small pure function, so the existing unit test
(`continuation_predicate_requires_a_full_batch_that_made_progress`) tests the shipped code and not
a copy of the expression.

### 4.6 Metrics and alerts

No family, label or rule changes: `iam_outbox_relay_parked_total` and
`..._publish_failures_total` count the row as they do at `max_attempts`. A `reason` label would
change a registered family that an alert reads.

One addition: `main.rs` primes `IAM_OUTBOX_RELAY_PARKED_TOTAL` at zero next to the existing prime
of the failures counter (`main.rs:123-128`) **[Read]**. `IamOutboxEventsParked` is
`increase(...[15m]) > 0`; a series that first appears at 1 gives no increase, and a row can now
park on the first tick after boot.

The early signal for a permanent failure moves from `IamOutboxPublishFailures` (which needs a
failure spell of about 90 s) to `IamOutboxEventsParked`.

### 4.7 Documentation

Each of these describes parking as "after `max_attempts`" or names `Permanent` as a follow-up:

- `config.rs`, doc of `outbox.max_attempts`; `iam.toml.example` near line 241 (it also shows
  `max_attempts = 5` as the default; the default is 60 **[Read]**).
- `relay.rs` module doc and the comments near lines 12-15, 49, 75-76, 334-335 and 482-486.
- `nats_publisher.rs` module doc: the classification table.
- `main.rs`, the `describe_counter!` text of the parked counter.
- `docs/ops/RUNBOOK-observability.md`: the rows and sections near lines 116, 475, 488-517,
  673-675 and 739-743. The mass-parking text gets the new case: many rows with `permanent:` in
  seconds means a broker size limit, not an outage. Also: near 588-590 (a replay into a broken
  publisher parks again on the next attempt only for a permanent failure; replay resets
  `attempts`), near 591-605 (the time estimate for a large replay: replayed rows have
  `attempts = 0`, so the continuation drains them in one run), and near 707-717 (an oversized
  payload now shows on `IamOutboxEventsParked`, not on `IamOutboxPublishFailures`). The
  recovery steps of section 6 go in as a numbered procedure.
- `ops/observability/prometheus/rules/iam.rules.yml`, the comment near lines 20-22.
- `dead_letters.rs`, doc of `ASSUMED_DEDUP_WINDOW_SECS`, point 2 (a row can park without the
  `max_attempts` delay) and point 3 (for a permanent park, `parked_at` is close to the first
  attempt, so the over-warning is the usual case). One exception is stated there: an earlier
  attempt can time out after the broker stored the message, and a later attempt can then park
  as permanent when a limit dropped in between. So `permanent:` does not prove "never
  delivered". PR 864 (SMA-488) is merged; this branch is rebased on it.
- ADR-0016 is in Notion. The PR body names the sentence to update; this change does not edit it.

## 5. Tests

Written first.

- **Port:** `Permanent` keeps its `source()`; `From<Box<dyn Error>>` still gives `Backend`.
- **Classifier (unit):** one test per row of the table in 4.2, and one per named transient kind.
  Every `PublishErrorKind` can be built with the public `PublishError::new` / `with_source`, and
  a `jetstream::Error` from JSON, as the gateway tests do
  (`decision_log/jetstream.rs:602-616`) **[Read]**. A test over `EventType::ALL` (or the crate's
  equivalent list) pins that every wire subject is a valid NATS subject.
- **Breaker (unit):** a closed breaker stays closed after 3 `MaxPayloadExceeded` results; an
  open breaker whose window has elapsed admits a probe, the probe is given back, and the next
  `admit()` is true.
- **Relay (`tests/relay_pg.rs`, Docker):**
  - A fake publisher that returns `Permanent` for one row: after ONE tick the row has
    `parked = true`, `parked_at` set, `attempts = 1`, `last_error` starting with `permanent: `
    and containing "permanent" once; the report has `failures = 1`, `parked = 1`.
  - The same under `TickMode::Fresh`.
  - A poison row before a healthy row in one batch: one tick parks the first and publishes the
    second.
  - A row with invalid payload JSON parks on the first tick.
  - A row with an unknown `event_type` has `attempts = 1`, `parked = false` after one tick.
  - Regression: a `Backend` error still gives `attempts = 1`, `parked = false`.
- **Continuation (unit, `relay.rs`):** the pure predicate with batch 100, as (drained, failures,
  parked_permanent): (100, 0, 0) continues; (100, 99, 0) continues; (100, 100, 0) stops, which
  includes a full batch parked at `max_attempts`; (100, 100, 100) continues; (100, 100, 1)
  continues; (99, 0, 0) stops; (99, 99, 99) stops.
- **Continuation (run loop, `tests/relay_nudge_pg.rs`, Docker):** in the shape of that file's
  tests (a 600 s poll interval, one `notify_one`, rows seeded with its `seed_row`), with a new
  fake publisher that fails by event id. `batch_size = 2`.
  - Four rows, the first two poison (`Permanent`), the last two healthy. One nudge: both healthy
    rows are published and both poison rows are parked.
  - The same seed with `Backend` errors for the first two: after a fixed wait the healthy rows
    are not published (the run stops, as today).
  - `max_attempts = 1`, four rows, `Backend` errors for all: one nudge parks exactly two rows;
    the other two keep `attempts = 0`.
- **Two relays (Docker):** two relays on one database, a mix of poison and healthy rows, each
  relay ticks until the set is empty: each poison row is parked with `attempts = 1`, and each
  healthy row is published exactly once.
- **Prime (`tests/boot_lifecycle_pg.rs`):** T1 and T2 also expect `iam_outbox_relay_parked_total`
  at zero after boot.
- **NATS (`tests/nats_publisher.rs`, Docker):**
  - An event above the server's `max_payload` (above 1 MiB), published 3 times (the breaker's
    failure threshold): each gives `PublishError::Permanent` with the size in the chain; then a
    healthy event publishes.
  - A stream made with a small `max_msg_size` and an event above it, 3 times: each gives
    `PublishError::Permanent`; then a healthy event publishes.

SMA-471's spec and the runbook name an "oversized-payload guard test". No such test exists
**[Read]**; the first NATS test above is that test, and the runbook sentence is corrected.

Verification before the PR: `cargo nextest run -p paigasus-iam -p paigasus-iam-core
--no-tests=pass`, `cargo clippy --workspace -- -D warnings`, `cargo fmt --check`, and the gates
that the changed files select (`repo:observability-drift` for the runbook and the rules file,
`repo:promtool`, `repo:nats-permissions` for `adapters/events/**`).

## 6. Known limits

- **A wrong broker limit now parks fast.** If an operator sets `max_payload` or the stream's
  `max_msg_size` below the size of ordinary events, the relay parks the whole backlog of
  never-attempted rows in one continuation run (seconds; today it is one batch per 5 minutes),
  with one ERROR log line per row, and the breaker does not open. Each later event parks on its
  own tick. This is the price of section 4.5 **[Owner]**. `IamOutboxEventsParked` fires. No cap
  on the run **[Call]**: the next nudge or poll would continue it, so a cap only delays the same
  result. Recovery, also in the runbook:
  1. Raise the limit.
  2. For `max_payload`: restart every IAM replica. The client checks the size against a value it
     caches per connection and updates on connect or on a server INFO **[Read]**. Whether a
     server config reload sends that INFO is not verified, so the procedure does not rely on it.
     `max_msg_size` is checked by the server and needs no restart.
  3. Replay ONE row and confirm that it publishes. If it parks again, `last_error` names the
     limit still in use.
  4. Bulk replay with the parked window set to the incident. One call replays at most 10,000
     rows **[Read]**, so repeat until it returns 0. Bulk replay cannot select by cause; without
     the window it also re-queues unrelated dead letters.
  5. Keep `outbox.retention.parked_days = 0` (the default) until this is done. With a value
     above 0 the sweep deletes parked rows, so "nothing is lost" holds only inside that period.
- **Each replica spends the retry budget.** Every replica's poll tick selects every unparked row
  and adds 1 to the shared `attempts` **[Read]**. So a transient failure parks after about
  `max_attempts × poll_interval / replicas`: 5 minutes with one replica, 2.5 with two. This
  exists today and the cadence is a non-goal here, but the sentences this change rewrites
  (`config.rs`, the runbook, the rules comment) state it in that form and stop promising "about
  5 minutes". It must be settled before the chart allows more than one replica; SMA-491 changes
  the tick transaction and is the place for it.
- One row parked for a permanent failure is enough to continue a full batch, even when every
  other row of it failed transiently. With `max_attempts = 1`, an outage, and a poison row in
  each full batch, the run therefore keeps parking healthy rows. One published row per batch
  has the same effect today, so this widens an existing case; `max_attempts = 1` is not a
  setting for production.
- With more than one replica, each has its own cached `max_payload`. One replica with an old
  value can park a row that another could publish. Replay recovers it (step 2 above).
- With more than one replica, two relays can run a continuation at the same time. `SKIP LOCKED`
  keeps their batches apart **[Read]**; a replica whose batch is short because the other holds
  the rows ends its run, which is today's behaviour.
- The list is short on purpose. A deterministic rejection that is not on it (for example a sealed
  stream, code 10109) still takes `max_attempts`. Adding a code later is one line and one test.
- A defect that makes every event of one type fail to serialize parks all of them at once, where
  today it parks them after 5 minutes.
- An operator who replays a poison row gets it back in the dead-letter list on the next tick.

## 7. Left to the builder

The name and shape of the private class type and of the typed decode error, the name of the new
breaker method, and the exact log texts.

## 8. Result of the challenge

**Folded in**

- BLOCKER: an unknown `event_type` stays transient (mixed-version replicas, rollback).
- The breaker rule is concrete: serialize before `admit()`, and a give-back method for
  `MaxPayloadExceeded`. The first draft described a probe slot that the breaker does not have.
- The size rejections depend on broker config: reason text, section 6, runbook.
- `IAM_OUTBOX_RELAY_PARKED_TOTAL` is primed at zero.
- The "existing oversized-payload guard test" does not exist: the test is added, the claim is
  removed.
- `last_error` is truncated after the prefix and says "permanent" once.
- The reason for "malformed subject" is corrected; code 10097 is dropped as unreachable.
- The documentation list is complete; every classifier row has a unit test; a `Fresh` test.
- "measured" is now "states" for the gateway's R9.

**Changed by the owner after the first challenge**

- The first challenge proposed to take parked rows out of the "no progress" rule of the backlog
  continuation. The first revision kept that as a known limit. The owner asked for the fix:
  section 4.5.
- More than one IAM replica is planned. The unknown-`event_type` rule (4.4) is therefore a
  requirement, not a precaution.

**Second challenge (verdict: approve with changes, no blocker)**

Folded in:

- MAJOR: only a permanent park counts as progress. Counting a park at `max_attempts` broke the
  anti-goal with `max_attempts = 1` (4.5, new field `parked_permanent`, one more run-loop test).
- MAJOR: the recovery from a wrong size limit was incomplete (section 6, five steps).
- MAJOR: N replicas divide the retry budget. Stated as a known limit and in the rewritten
  documentation; the fix is referred to SMA-491.
- The goal says "never-attempted rows"; the run-loop tests name their file, seed helper and
  fake; tests for two relays and for the prime; four more runbook places and the wrong default
  in `iam.toml.example`; point 3 of the `dead_letters.rs` doc; the full path of `relay.rs`.

Not acted on:

- A WARN at connect when the live stream has a `max_msg_size`: a useful guard, but a new
  behaviour outside SMA-490. A candidate for the next sweep.

**Open question for the owner**

- Rows that already failed once and sit behind a poison batch are still retried one batch per
  poll tick, because continuations select never-attempted rows only. Removing that needs a
  continuation that selects all rows with a cursor, a larger change. This design leaves it.
