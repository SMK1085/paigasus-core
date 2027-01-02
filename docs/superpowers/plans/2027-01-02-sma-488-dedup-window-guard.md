# SMA-488 dedup-window divergence warning Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `paigasus-iam` writes one WARN line at NATS connect when the live stream's duplicate
window diverges from `ASSUMED_DEDUP_WINDOW_SECS`.

**Architecture:** A pure predicate next to the constant in `application/dead_letters.rs` returns
the warning text. `NatsEventPublisher::connect` calls it with the live window and logs the text.

**Tech Stack:** Rust (edition 2024), `tracing`, `cargo nextest`, testcontainers NATS.

**Spec:** `docs/superpowers/specs/2027-01-02-sma-488-dedup-window-guard-design.md`

## Global Constraints

- The constant stays `u32` and private; compare with `u64::from(ASSUMED_DEDUP_WINDOW_SECS)`.
- No log line from the predicate and none from `IamConfig::validate`.
- No migration, no new metric, no config passed into `DeadLetterService`.
- Narrower: any `live < 3600` warns. Wider: only `live > 2 × 3600` warns (strict).
- Paths below are relative to `rs/crates/services/paigasus-iam/` unless they start at the root.
- Commits: conventional, scope `rs`. Do not use `--no-verify`.

## Review Focus

- A live window of exactly 3600 or exactly 7200 must give no warning (both edges).
- A stream that exists at 3600 with the config set lower must give no warning (live, not config).
  Covered since the slop review: the Task 2 test was replaced by
  `a_live_duplicate_window_wider_than_the_config_warns_at_connect`, which makes the stream with an
  86400s window and connects with the default config. Step 1 below shows the first version.
- A changed default of `duplicate_window_secs` must fail a test (Task 1, last test).
- The warning text must not promise a safe range for a narrow window.
- `u64` input far above `u32::MAX` must not panic or wrap (`u64::MAX` test in Task 1).

---

### Task 1: The predicate and its documentation

**Files:**
- Modify: `src/application/dead_letters.rs`
- Modify: `src/config.rs` (doc comment of `duplicate_window_secs`, line ~833)
- Modify: `/rs/crates/libs/paigasus-observability/src/names.rs` (doc of `IAM_OUTBOX_DEAD_LETTERS_REPLAYED_TOTAL`)
- Modify: `/docs/ops/RUNBOOK-observability.md` (row `iam_outbox_dead_letters_replayed_total`)

**Interfaces:**
- Produces: `pub fn dedup_window_divergence_warning(live_window_secs: u64) -> Option<String>` in
  `paigasus_iam::application::dead_letters`.

- [ ] **Step 1: Write the failing tests** in the existing `mod tests` of `dead_letters.rs`:

```rust
#[test]
fn dedup_window_warning_is_silent_inside_the_tolerated_band() {
    for secs in [3_600, 3_601, 7_200] {
        assert_eq!(dedup_window_divergence_warning(secs), None, "{secs}");
    }
}

#[test]
fn dedup_window_warning_fires_on_any_narrower_window() {
    let just_under = dedup_window_divergence_warning(3_599).expect("3599 is narrower");
    for needle in ["3599", "3600", "beyond_dedup_window"] {
        assert!(just_under.contains(needle), "{needle}: {just_under}");
    }
    let issue_example = dedup_window_divergence_warning(400).expect("400 is narrower");
    assert!(issue_example.contains("\"false\""), "{issue_example}");
}

#[test]
fn dedup_window_warning_fires_above_twice_the_assumed_window() {
    let wider = dedup_window_divergence_warning(7_201).expect("7201 is wider");
    assert!(wider.contains("\"true\""), "{wider}");
    assert!(dedup_window_divergence_warning(u64::MAX).is_some());
}

#[test]
fn assumed_dedup_window_mirrors_the_shipped_default() {
    assert_eq!(u64::from(ASSUMED_DEDUP_WINDOW_SECS), crate::config::PublisherConfig::default().duplicate_window_secs);
}
```

- [ ] **Step 2: Run** `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; cargo nextest run -p paigasus-iam --lib dedup_window` from `rs/`.
  Expected: compile error, `dedup_window_divergence_warning` not found.

- [ ] **Step 3: Implement** the function directly below the constant, with a private
  `const DEDUP_WINDOW_WIDER_TOLERANCE: u64 = 2;`. Use `saturating_mul` for the upper bound.
  Text requirements (wording is yours; numbers are plain decimal, no separators):
  - Narrower: both values; `beyond_dedup_window="false"` on `scope="one"` replays is not
    reliable; a replay can make a duplicate that consumers see; action: widen the stream's
    duplicate window to 3600 seconds or more, or do not rely on `"false"`. No lower bound for the
    unreliable range.
  - Wider: both values; the label over-reports `"true"`; JetStream still removes those
    duplicates; no action is necessary.

- [ ] **Step 4: Run** the same command. Expected: 4 tests pass.

- [ ] **Step 5: Update the four doc places** (spec §4.3): approximation 1 in the constant's doc
  comment names the function and says the comparison uses the live stream; `names.rs` conditions
  the `false` sentence on a stream window of at least 3600 seconds; the runbook row gets one
  sentence with the same content; `duplicate_window_secs` in `config.rs` gets one sentence that
  points to the warning.

- [ ] **Step 6: Commit** `feat(rs): predicate for a dedup window that diverges from the replay label (SMA-488)`.

### Task 2: The call in `connect`

**Files:**
- Modify: `src/adapters/events/nats_publisher.rs` (after the `max_age_secs == 0` warning, ~line 324)
- Test: `tests/nats_publisher.rs`

**Interfaces:**
- Consumes: `dedup_window_divergence_warning(live_window_secs: u64) -> Option<String>` (Task 1).

- [ ] **Step 1: Write the failing test** in `tests/nats_publisher.rs`, in the style of its
  neighbours (`start_nats`, `cfg`, the Docker skip policy):

```rust
/// SMA-488: a live stream window narrower than the replay label's constant warns at connect.
#[tokio::test]
async fn a_narrow_live_duplicate_window_warns_at_connect() {
    let Some((_node, url)) = start_nats().await else { return };
    let (logs, _logs_guard) = paigasus_logging::test_support::capture_logs();
    let config = PublisherConfig { duplicate_window_secs: 400, ..cfg(&url) };
    NatsEventPublisher::connect(&config).await.expect("connect");
    assert!(logs.contents().contains("beyond_dedup_window"), "{}", logs.contents());
}
```

  Adapt the `connect` arguments and the log-buffer accessor to what the file and
  `test_support` really use. If `cfg` sets a `max_age_secs` that is not `0` and not above 400,
  the config is still legal for `connect` (only `validate` checks it); keep JetStream's own rule
  `duplicate_window <= max_age`.

- [ ] **Step 2: Run** `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test nats_publisher a_narrow_live` from `rs/`.
  Expected: FAIL on the assertion.

- [ ] **Step 3: Implement** the call:

```rust
if let Some(warning) = dedup_window_divergence_warning(info.config.duplicate_window.as_secs()) {
    tracing::warn!(stream = %cfg.stream, "{warning}");
}
```

- [ ] **Step 4: Run** the same command. Expected: PASS. Then the whole binary:
  `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test nats_publisher`. Expected: all pass.

- [ ] **Step 5: Verify the branch** from `rs/`: `cargo fmt --check`,
  `cargo clippy --workspace --locked -- -D warnings`,
  `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; cargo nextest run -p paigasus-iam --lib --locked`; from the root:
  `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"; moon run repo:observability-drift repo:nats-permissions`. Expected: all green.

- [ ] **Step 6: Commit** `feat(rs): warn at connect when the live dedup window diverges (SMA-488)`.
