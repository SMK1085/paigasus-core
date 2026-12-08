# SMA-729: rate-limit the unscoped-request warn line

Follow-up of SMA-677 (final review, Minor 5). Linear: SMA-729.

## Intent

`Limits::admit_for` (`rs/crates/services/paigasus-gateway/src/application/limits.rs`) writes one
`warn` line for each request whose scope names no org (SMA-677 D2). The line holds the principal
PRN, the scope PRN and the endpoint. It has no limiter.

A scope with no org is a parse mismatch or an IAM defect (D2). When it occurs, it usually occurs on
every request. Example: a deployment has only a principal rate, and an IAM change makes every scope
fail to parse. Then every request writes one `warn` line, and the log volume follows the request
rate. The store-unavailable lines have a 10 s limiter for this reason (D10). This change gives the
unscoped line the same policy.

## Goals

- G1. At most one unscoped `warn` line per endpoint per 10 s, in each gateway process.
- G2. The line that is written carries a `suppressed` field: the number of lines that the limiter
  held back for that endpoint since the last written line. This is the D10 contract. As in D10,
  that count can include lines from an earlier incident, because the last written line can be any
  time ago.
- G3. `gateway_limit_unscoped_requests_total` still increments once for every unscoped request,
  also for a request whose line is held back.
- G4. The refusal behaviour does not change: refuse with `LimitRefusal::Unscoped` when the policy
  has an org dimension, else admit under the principal rate.
- G5. Tests prove the 10 s boundary, both on a test limiter and through `Limits::admit` with the
  production window.

## Non-goals

- No change to the log message text, the level (`warn`) or the other fields.
- No new metric and no new alert rule. The counter already gives the exact rate. An alert on the
  counter is a separate decision.
- No cross-replica limit. The limiter is per process, like D10.
- No merge of `StoreLogLimiter` and `WarnLimiter` into one type. That is a separate clean-up.

## Anti-goals

- The limiter must not hold back the counter. After this change the counter is the only exact
  per-request signal for this defect.
- The limiter key must not include the principal or the scope. Those values are unbounded, so the
  map would grow without limit, and a defect that affects many principals would still write one
  line per principal.

## Approaches

| | Approach | Trade-off |
|---|---|---|
| **A (chosen)** | Reuse the generic `WarnLimiter<K>`, keyed on the endpoint name (`&'static str`), held as a field of `Limits`. | No new limiter type. The key set is bounded: the endpoint names are `'static` literals. Same boundary as `StoreLogLimiter` (held back while `elapsed < window`). A field (not a static) follows the DI style of the other two `WarnLimiter` users (`judge.rs`, `webhook.rs`), and gives each test its own state. `Limits` is built once per process, so the policy stays per process. |
| B | Make `StoreLogLimiter` generic over its key and use a second instance. | Duplicates `WarnLimiter`, which already is the generic form. |
| C | One global key (no endpoint). | Simpler, but a defect on one endpoint hides the line of another endpoint for 10 s. The endpoint is already a field of the line (SMA-769), so the per-endpoint key costs nothing. |

`report_store_unavailable` keeps its static, because a caller with no `Limits` (the Redis charge
task) uses it. The unscoped line has one caller, `admit_for`, which has `&self`.

## Design

1. **Move `WarnLimiter`** from `application/detectors/warn_limit.rs` to
   `application/warn_limit.rs` (`pub(crate) mod warn_limit;` in `application/mod.rs`). Update the
   three imports (`detectors/mod.rs`, `judge.rs`, `webhook.rs`) and the module doc, which then
   names three users: the webhook adapter, the judge and the limits service. In the same move,
   change `*suppressed += 1` to `saturating_add(1)`, for parity with `StoreLogLimiter`.
2. **Add a constant** `pub const UNSCOPED_LOG_INTERVAL: Duration = Duration::from_secs(10);` in
   `limits.rs`, with a doc comment that it uses the D10 interval. It is a separate constant, so a
   change of `STORE_LOG_INTERVAL` does not silently change this line.
3. **Add a field** `unscoped_log: WarnLimiter<&'static str>` to `Limits`. `Limits::new` sets it to
   `WarnLimiter::new(UNSCOPED_LOG_INTERVAL)`. The public signature of `new` does not change.
4. **Add a private method** `fn report_unscoped(&self, caller: &CallerContext, endpoint: &'static str, now: tokio::time::Instant)`.
   It increments the counter first, then asks `self.unscoped_log.admit(endpoint, now)`, then (if
   admitted) writes the existing line with the extra field `suppressed`. The message, the level
   and the fields `principal`, `scope` and `endpoint` do not change.
   `limits.rs` already imports `std::time::Instant`. Name the tokio type with its full path (or
   an alias such as `TokioInstant`), so the two types do not mix.
5. **`admit_for`** calls `self.report_unscoped(caller, endpoint, tokio::time::Instant::now())` in
   place of the two current lines. The refusal logic after it does not change.
6. **Runbook.** In `docs/ops/RUNBOOK-observability.md`, extend the
   `gateway_limit_unscoped_requests_total` row: the `warn` line is limited to one per endpoint per
   10 s per replica, it carries a `suppressed` count (which can include an earlier incident), and
   it shows the principal and scope of the first request in each window only. Use the counter, not
   the log, to measure the rate.

## Tests

All in the `tests` module of `limits.rs`.

- **T1 (boundary on the method, G1/G2).** Build a `Limits` with `principal_requests_per_minute`
  only. Capture logs at `WARN`. Call `report_unscoped` at `t0`, `t0 + 1 s`,
  `t0 + 10 s - 1 ns`, then `t0 + 10 s`, with literal steps (not the constant), so a change of the
  constant fails the test. Expect exactly two lines for the endpoint. The first has
  `suppressed=0`, the second `suppressed=2`. Also assert that each line is at `WARN`, has the
  message `chat request scope names no organization`, and has the `principal=`, `scope=` and
  `endpoint=` fields.
- **T2 (counter, G3).** Under a local `DebuggingRecorder`, the same four calls give the counter
  value 4.
- **T3 (per-endpoint key).** A call for a second endpoint at `t0 + 1 s` is written with
  `suppressed=0`. Match the quoted field (`endpoint="<name>"`), never a bare substring:
  `messages` is a substring of `messages_count_tokens`.
- **T4 (wiring and production window, G1/G5).** `#[tokio::test(start_paused = true)]`, logs at
  `WARN`. Send unscoped requests through `Limits::admit` with `budget_rules()` (the request returns
  `Unscoped` before the store, so no timer moves the paused clock). Two requests give one line.
  `tokio::time::advance(10 s - 1 ns)`, one request, no new line. `advance(1 ns)`, one request, a
  line with `suppressed=2`. This test fails if `admit_for` keeps the old unlimited lines or if the
  production window changes.
- The existing tests `an_unscoped_request_is_refused_when_a_budget_applies` and
  `an_unscoped_request_keeps_the_principal_rate` stay unchanged and prove G4.
- The existing `warn_limit` test moves with the module and still passes.

## Left to the builder

- The exact test names, and whether T1-T3 are one test or three.
- Whether to use the full path or an alias for `tokio::time::Instant`.

## Spec challenge (2026-12-08)

Verdict: approve with changes. Folded in: the wiring test T4 (MAJOR); a field on `Limits` in place
of a static; a separate constant; content assertions in T1; the substring trap in T3; the explicit
tokio `Instant`; the corrected anti-goal (no alert exists on the counter); the runbook update; the
module move; `saturating_add`; a private method in place of a `pub(crate)` helper.

Not folded in:
- A key of `(endpoint, parse_failed | no_org_segment)`: no evidence that two defects occur at once,
  and the counter stays exact. One sample per window is enough to start a diagnosis.
- An alert on the counter: outside the issue scope (see non-goals).
