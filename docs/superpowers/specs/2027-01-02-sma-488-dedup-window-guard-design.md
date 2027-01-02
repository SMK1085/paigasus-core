# SMA-488: a loud startup warning when the stream's dedup window diverges from the replay label's constant

- **Date:** 2027-01-02
- **Issue:** SMA-488
- **Follows:** SMA-471 (D4, §8) and SMA-469
- **State of the code:** read at `b4d250b33`
- **Size:** a small change. One pull request.
- **Challenged:** by the spec challenger on 2027-01-02. Verdict: approve with changes. Section 8
  has the result.

Marks: **[Issue]** is decided in SMA-488. **[Read]** is a fact read in the source; nobody ran the
code. **[Call]** is a decision of this document, open for correction.

## 1. Problem and intent

`DeadLetterService::replay` labels each single replay `beyond_dedup_window` = `true` or `false`.
It compares the age of the parked row with the constant `ASSUMED_DEDUP_WINDOW_SECS` = 3600
(`application/dead_letters.rs:60`) **[Read]**. The constant mirrors the default of
`[outbox.publisher].duplicate_window_secs`. Nothing keeps the two equal. With `backend = "nats"`,
`IamConfig::validate` bounds the window only from below (`> max_attempts × poll_interval_secs`,
300 at defaults) and against `max_age_secs` (`config.rs:1834-1846`) **[Read]**.

An operator who narrows the window to 400 gets a label that reads `false` for almost every replay,
while almost every replay makes a duplicate that consumers see. The metric looks healthy and the
guarantee is broken **[Issue]**.

The intent: the divergence must be loud at startup. The design of the label does not change.

## 2. Goals, non-goals, anti-goals

**Goals**

- When the NATS publisher connects, a **live** stream window that diverges from the constant
  writes one WARN line. The line names both values, the direction, the effect on the label, and
  what the operator can do.
- A test ties the constant to the shipped default of `duplicate_window_secs`.
- The runbook and the doc comments say that the divergence is now diagnosed.

**Non-goals**

- No `first_attempt_at` column, no migration, and no effective window passed into
  `DeadLetterService` **[Issue]** (deferred separately).
- No new metric and no alert rule **[Call]**. Section 6 has the limit that follows.

**Anti-goals**

- A check that makes a legal tuning of `duplicate_window_secs` need a code change.
- A warning that is false. Section 3 has the case.
- A log side effect in `IamConfig::validate`. It runs before `paigasus_logging::init`, so a
  `warn!` from it is lost (`config.rs:1853-1858`) **[Read]**.

## 3. Approaches

1. **Hard error in `IamConfig::validate`.** Consistent with the other `[outbox.publisher]` checks.
   But the operator who narrows the window to save JetStream memory must then change the constant
   in code and ship a release. The label is for observation only; a broken boot is too high a
   price. Rejected.
2. **Startup warning on the configured value, in `main.rs`.** The first draft. Rejected after the
   challenge: JetStream removes duplicates with the window of the **live stream**, not with the
   config. `NatsEventPublisher::connect` uses `get_or_create_stream`, which does not change a
   stream that exists, and `verify_stream` rejects only a live window that is *narrower* than the
   config (`nats_publisher.rs:293-309`) **[Read]**. So a stream made at 3600 with the config later
   set to 400 still removes duplicates for 3600 seconds: the warning would be false. And a live
   stream widened by hand with a default config would give no warning.
3. **Startup warning on the live value, in `NatsEventPublisher::connect`. Chosen [Call].** The
   live value is there already (`info.config.duplicate_window`), and it is the value that the
   label must agree with. A warning for a config consequence already sits at that place
   (`max_age_secs == 0`, `nats_publisher.rs:324`) **[Read]**. The code runs only for
   `backend = "nats"`, so no backend condition is necessary. The logger exists at that time.

## 4. Design

### 4.1 A pure predicate next to the constant [Call]

In `application/dead_letters.rs`:

```rust
/// `None` when the label's assumption holds well enough for a stream whose live
/// duplicate window is `live_window_secs`.
pub fn dedup_window_divergence_warning(live_window_secs: u64) -> Option<String>
```

It compares with `u64::from(ASSUMED_DEDUP_WINDOW_SECS)`. The constant stays `u32` and private.

- **Narrower:** `live_window_secs < 3600` → `Some`. **Any** narrower value warns. This departs
  from the "small factor" of the issue, on purpose: narrower is the direction that under-reports,
  and a tolerance is one more number to explain. The text says: `beyond_dedup_window="false"` on
  `scope="one"` replays is not reliable and a replay can make a duplicate that consumers see. It
  gives no lower bound for the unreliable range, because `parked_at` is already about
  `max_attempts × poll_interval_secs` later than the first publish. It names the action: widen
  the stream's window to 3600 seconds or more, or do not rely on `"false"`.
- **Wider:** `live_window_secs > 2 × 3600` → `Some`. The text says that the label over-reports
  `"true"`: JetStream still removes those duplicates. No action is necessary. The factor 2 is
  the "small factor" of the issue; it is a named constant.
- Otherwise `None`. 3600 gives `None`.

The function returns the text and makes no log line, like `response_size_warning()` in
`config.rs`. A unit test can read the text.

### 4.2 The call in `NatsEventPublisher::connect`

After `verify_stream`, next to the `max_age_secs == 0` warning:

```rust
if let Some(warning) = dedup_window_divergence_warning(info.config.duplicate_window.as_secs()) {
    tracing::warn!(stream = %cfg.stream, "{warning}");
}
```

### 4.3 Documentation

- Doc comment of `ASSUMED_DEDUP_WINDOW_SECS`, approximation 1: the divergence now gives a WARN at
  connect; name the function; say that the comparison uses the live stream.
- `paigasus-observability/src/names.rs`, doc of `IAM_OUTBOX_DEAD_LETTERS_REPLAYED_TOTAL`: the
  sentence "`false` means … dedup almost certainly still covers it" gets the condition "when the
  stream's window is at least 3600 seconds; a narrower stream warns at startup".
- `docs/ops/RUNBOOK-observability.md`, row `iam_outbox_dead_letters_replayed_total`: one sentence
  with the same content.
- Doc comment of `duplicate_window_secs` in `config.rs`: one sentence that points to the warning.

## 5. Tests

Unit tests in `dead_letters.rs`, written first:

- 3600 → `None`. 3601 and 7200 → `None` (the upper edge is strict `>`).
- 3599 → `Some`. The text contains `3599`, `3600` and `beyond_dedup_window`.
- 400 (the example of the issue) → `Some`, and the text contains `"false"`.
- 7201 → `Some`, and the text contains `"true"`.
- The constant equals the default:
  `assert_eq!(u64::from(ASSUMED_DEDUP_WINDOW_SECS), PublisherConfig::default().duplicate_window_secs)`
  (the builder uses the real type name). A changed default then fails a test, not every
  deployment.

The tests pin the numbers and the label value in the text, not the whole wording.

The call in `connect` is three lines with no condition of its own. An integration test for it is
a builder decision **[Call]**: add one with `paigasus_logging::test_support::capture_logs` if an
existing Docker-backed `connect` test can take a non-default window with a few lines; otherwise
leave it out and say so in the PR.

Verification before the PR, in a shell that ran
`export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"` first (the pinned tools):
`cargo nextest run -p paigasus-iam --no-tests=pass`,
`cargo clippy --workspace -- -D warnings`, `cargo fmt --check`, and the gates that the changed
files select: `repo:observability-drift` (runbook and `names.rs`) and `repo:nats-permissions`
(`adapters/events/**`, needs Docker).

## 6. Known limits

- A WARN line at connect is seen only by someone who reads the startup log. No metric makes the
  divergence visible on a dashboard. This is accepted: the exact fix (the effective window in the
  service) makes the warning unnecessary, and a metric for a temporary guard is more surface than
  the guard itself **[Call]**.
- The line appears after the migrations, and only if the connect succeeds.
- An operator who changes the stream with `nats stream edit` while IAM runs gets no warning until
  the next start.
- Approximations 2 and 3 of the constant's doc comment (the `parked_at` clock, rows that were
  never stored) do not change.

## 7. Left to the builder

The exact text of the two warnings, the name of the factor constant, and the integration test
decision of section 5.

## 8. Result of the challenge

**Folded in**

- MAJOR: compare the live stream window, not the config (sections 3 and 4). Verified in
  `nats_publisher.rs`.
- The text gives no lower bound for the unreliable range, names an action, and names
  `scope="one"`.
- `u64::from` of the `u32` constant is stated.
- A test ties the constant to the default.
- "Any narrower value warns" is marked as a departure from the issue.
- `names.rs` is in the documentation list.
- Section 1 states the validation rules correctly.
- The two selected gates are in the verification list.
- The untested backend condition in `main.rs` is gone with the move to `connect`.

**Not acted on**

- `docs/dev-setup.md:127` ("a wider window is fine"): still true for boot. No change.
