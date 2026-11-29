# SMA-867 History Body in the Sorted-Set Member Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Each `h:` sorted-set member holds the event body text, so the window read gets each event
from its `ZRANGEBYSCORE` reply with no `HMGET`, and the p99 of
`p99_policy_overhead_with_history_conditions` falls below 15 ms.

**Architecture:** Approach A′ of the spec. The member is the exact `e:b` text; the verdict stays
only in `e:v`. The keys whose format changes (`h:`, `t:`, `x:`, `e:`) move to the prefix
`paigasus:gateway:history:v2:`. The `l:` and `s:` keys stay on `v1:`. The script returns the raw
`ZRANGEBYSCORE` arrays and Rust decodes them. The write paths keep invariant I1 (one member per
event per set, equal to `e:b`). A count pass stops the whole read early. A kernel rule keeps a read
plan at or below 64 sets.

**Tech Stack:** Rust edition 2024 (rust-version 1.95), Redis 6.2 Lua scripts through `redis-rs`,
`cargo nextest`, testcontainers Redis (`redis:6.2-alpine`, `redis:7.4-alpine`).

**Spec:** `docs/superpowers/specs/2026-11-28-sma-867-history-member-body-design.md` (approved;
A′, the `v1:` `l:`/`s:` keys and the § 6.5 order are confirmed; Q1 and Q2 are option a).

## Global Constraints

- Every operation stays ONE Lua script call (spec 1 D8). Redis 6.2 commands only.
- Every instant comes from the gateway clock. No script calls `TIME`.
- Every key that a script writes gets `EXPIRE KEY_TTL_SECS` (25 hours) in the same script.
- Scripts write only keys in `KEYS`. This design adds no exception.
- The result guards stay LAST in `APPEND_SCRIPT` (spec 2).
- `maxmemory-policy noeviction` and its boot check do not change.
- No change to `body.rs` encoding (`v: 1`), nor to the `c:`, `d:` and `s:` keys (N2).
- No migration and no dual read of `v1:` history keys (N1). The new build never reads or writes
  `v1:h:`, `v1:t:`, `v1:x:` or `v1:e:`.
- The memory adapter keeps the observable behaviour of the Redis adapter (N4).
- G3: only the tests of spec § 7.2 change, plus the compile-only edits that this plan names.
- Every new source file starts with `// SPDX-License-Identifier: Apache-2.0`. No new file is needed.
- Every shell step starts with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"` and runs
  from `rs/` in the worktree `/Users/smaschek/dev/paigasus/paigasus-core/.claude/worktrees/sma-867-history-member-body`.
- A filtered run of a Docker-backed gateway test sets `PAIGASUS_REQUIRE_DOCKER=1`, so a skip is a panic.
- Commits are conventional with the scope `rs` and end with the line
  `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. No `#NNN` line in a commit body.
- Q2 stop rule: if a perf run gives p99 >= 15 ms, the implementer STOPS and reports the numbers to
  the coordinator. No further task starts.

## Review Focus

1. A tool name that holds JSON text (`x","f":{"amount":1}`) and a member over 64 bytes: the
   `ZSCORE` gate must find the exact member text. Expected: one member after a rewrite.
   Pinned by `a_rewrite_finds_the_member_of_an_adversarial_tool_name` (Task 4).
2. A late reserve after an ALLOW append: the stored verdict stays `allow`, the member stays, and the
   `c:` link still names the event. Pinned by `a_late_reserve_after_an_allow_append_keeps_its_verdict_and_link` (Task 4).
3. A local shell call has two `c:` links. A settle of such an event with no `e:` key counts one
   missing event, not one per link. Pinned by `a_settle_counts_a_gone_event_once_not_once_per_link` (Task 5).
4. An early stop must not skip the writes of the same reserve: the pending events of the hold land.
   Pinned by `an_early_stop_still_writes_the_events_of_the_hold` (Task 6).
5. The floor-only history policy (`floor_history`, built per request) also falls back over 64
   sets, with no warning. Pinned by `the_floor_history_read_plan_falls_back_too` (Task 8).

---

## File Structure

| File | Responsibility | Tasks |
|---|---|---|
| `rs/crates/services/paigasus-gateway/src/domain/tool_history.rs` | Port: `WindowEvent`, `SetWindow`, `SettleReply`, `settle` signature, docs of `missing_bodies` | 1, 5, 10 |
| `rs/crates/services/paigasus-gateway/src/adapters/history/body.rs` | `From<DecodedBody> for WindowEvent`; remove `id_offset` | 1, 2 |
| `rs/crates/services/paigasus-gateway/src/adapters/history/memory.rs` | Members carry the body; write paths; count pass | 1, 4, 5, 6 |
| `rs/crates/services/paigasus-gateway/src/adapters/history/redis.rs` | Two prefixes; scripts; `window_reply`; `append_reply`; module comment | 2, 4, 5, 6, 10 |
| `rs/crates/services/paigasus-gateway/src/application/tool_history.rs` | `kernel_event`; missing counter on settle and append replies | 1, 5 |
| `rs/crates/libs/paigasus-kernel/src/tool_policy/history/types.rs` | `ReadSets` (the § 6.5 rule) next to `ToolSet::requires_every` | 7 |
| `rs/crates/libs/paigasus-kernel/src/tool_policy/history/evaluate.rs` | The evaluator reads the sets of `ReadSets` | 7 |
| `rs/crates/libs/paigasus-gateway-core/src/policy/history/plan.rs` | `ReadPlan::of` uses `ReadSets`; `fell_back` flag | 8 |
| `rs/crates/services/paigasus-gateway/src/application/tool_policy/cache.rs` | One warning per tenant compile that fell back | 8 |
| `rs/crates/libs/paigasus-observability/src/names.rs` | Help text of the missing counter | 10 |
| `rs/crates/services/paigasus-gateway/tests/support/history_contract.rs` | Contract cases | 1, 4, 5, 6 |
| `rs/crates/services/paigasus-gateway/tests/history_store_memory.rs` | Memory harness and case list | 1, 4, 5, 6 |
| `rs/crates/services/paigasus-gateway/tests/history_store_redis.rs` | Redis harness (I1), Redis-only tests, case list | 2, 4, 5, 6 |
| `rs/crates/services/paigasus-gateway/tests/perf.rs` | `settle` signature; memory measurement | 5, 10 |
| `rs/crates/libs/paigasus-kernel/tests/history_evaluate.rs` | Fallback rule and evaluator tests | 7 |
| `docs/ops/RUNBOOK-tool-policies.md`, `docs/ops/RUNBOOK-observability.md` | § 10 and the metric row | 10 |
| `docs/superpowers/specs/2026-11-25-sma-753-pr2-history-conditions-design.md` | Notes on P4, P7, P10 | 10 |

Compile-only edits for the `settle` trait change (Task 5): the `Fake` store in
`application/tool_history.rs:705`, `Down` in `application/tool_policy/decider.rs:1234`,
`FailReserve` in `tests/history_store_redis.rs:331`, `TimedStore` in `tests/perf.rs:818`.

---

### Task 1: The window event without a verdict, and memory members that carry the body

**Files:**
- Modify: `rs/crates/services/paigasus-gateway/src/domain/tool_history.rs:212-225` (`SetWindow`), add `WindowEvent`
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/history/body.rs` (add the `From` impl)
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/history/memory.rs:69-70, 168-270, 309-367, 384-444`
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/history/redis.rs:818-860` (compile only)
- Modify: `rs/crates/services/paigasus-gateway/src/application/tool_history.rs:113-119`
- Test: `rs/crates/services/paigasus-gateway/tests/support/history_contract.rs:1034, 1053, 1149-1158, 1161-1217`
- Test: `rs/crates/services/paigasus-gateway/tests/history_store_memory.rs`, `tests/history_store_redis.rs:160-216`

**Interfaces:**
- Consumes: none.
- Produces:
  - `pub struct WindowEvent { pub id: Uuid, pub ts_ms: u64, pub kind: EventKind, pub tool: String, pub fields: Fields, pub key: Option<KeyId> }` (derive `Debug, Clone, PartialEq, Eq`), in `domain/tool_history.rs`.
  - `SetWindow::events: Vec<WindowEvent>` (was `Vec<StoredEvent>`). `StoredEvent` stays for the harness `events()`.
  - `impl From<DecodedBody> for WindowEvent` in `body.rs`.
  - memory: `type EventList = Vec<WindowEvent>`, ascending by `(ts_ms, id)`.
  - memory: `fn read_window(&self, h: &Histories, read: &ReadRequest) -> Vec<SetWindow>` (no missing count).
  - application: `fn kernel_event(e: &WindowEvent) -> Event`.

- [ ] **Step 1: Change the tests first**

In `history_contract.rs`:
- line 1034: assert `(a.ts_ms, a.kind, a.tool.as_str())` equals `(NOW - 10, EventKind::Call, "a")` (the verdict part goes, § 7.2).
- line 1053: assert `w.events[0].ts_ms == NOW` (the verdict part goes).
- Remove `a_missing_body_is_skipped_and_counted` (lines 1149-1158) and its `run_all` line. Task 5
  adds its replacements (§ 7.2). Remove its entry from both case lists
  (`history_store_memory.rs:318-321`, `history_store_redis.rs:215`).
- In `memory.rs` tests, remove `a_replay_with_a_missing_body_counts_once` (lines 741-753, § 7.2).

Add one memory unit test in `memory.rs` `mod tests`:

```rust
/// The member carries the body: a window read returns an event whose `e:` body is gone (§ 6.1).
#[tokio::test]
async fn a_window_member_is_read_without_its_body() {
    let store = MemorySessionStore::new();
    store.reserve(&reserve_at(1_000, 10)).await.unwrap();
    assert!(store.drop_body(Uuid::from_u128(1), Uuid::from_u128(10)));
    let mut req = reserve_at(2_000, 11);
    req.read = Some(ReadRequest { from_ms: 0, sets: vec![(Scope::Session, SetTool::Tool("send".into()))] });
    let reply = store.reserve(&req).await.unwrap();
    let ids: Vec<Uuid> = reply.window[0].events.iter().map(|e| e.id).collect();
    assert_eq!(ids, vec![Uuid::from_u128(10), Uuid::from_u128(11)]);
    assert_eq!(reply.missing_bodies, 0);
}
```

- [ ] **Step 2: Run the memory tests to see them fail**

Run: `cargo nextest run -p paigasus-gateway --lib -E 'test(a_window_member_is_read_without_its_body)'`
Expected: FAIL (the old read skips the member and counts it missing). The contract edits fail to
compile until Step 3 (`verdict` is not a field of `WindowEvent`).

- [ ] **Step 3: Implement the port type and the memory members**

- `domain/tool_history.rs`: add `WindowEvent`; change `SetWindow::events`. Doc of `events`: "Sorted
  by (`ts_ms`, id). The member carries the body, so the read needs no `e:` key."
- `body.rs`: `impl From<DecodedBody> for WindowEvent`.
- `memory.rs`: a list entry is the `WindowEvent` of its body. `add_events` builds it from the
  `NewEvent` and `now_ms`. The replay keeps `retain(|m| m.id != e.id)` before the insert, so a list
  holds one entry per id. `read_window` takes events from the list entries and never reads `bodies`.
  `events()` builds each `StoredEvent` from the list entry and the verdict of the live body, and
  panics when the entry `kind`, `tool`, `fields` or `key` differ from the body (I1, harness only).
  `put_raw_body` also replaces the list entries of that id in every list of the org.
- `redis.rs:832`: build the window event with `WindowEvent::from(decode_body(&e[0])?)`. No other
  Redis change in this task.
- `application/tool_history.rs:113`: `kernel_event(e: &WindowEvent) -> Event`.

- [ ] **Step 4: Run the tests to see them pass**

Run: `cargo nextest run -p paigasus-gateway --lib --test history_store_memory`
Expected: PASS.
Run: `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-gateway --test history_store_redis`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
cargo fmt --all
git add -A rs/crates/services/paigasus-gateway
git commit -m "feat(rs): give the history window event no verdict and keep the body in the memory member (SMA-867)" \
  -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 2: The v2 layout and the member read in Redis

**Files:**
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/history/redis.rs:68-76, 102-403, 480-518, 706-893, 1064-1171`
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/history/body.rs:67-76, 196-205` (remove `id_offset`)
- Test: `rs/crates/services/paigasus-gateway/tests/history_store_redis.rs:14, 35-104, 218-278`

**Interfaces:**
- Consumes: `WindowEvent`, `From<DecodedBody> for WindowEvent` (Task 1).
- Produces:
  - `pub const HISTORY_PREFIX: &str = "paigasus:gateway:history:v2:";` for `h:`, `t:`, `x:`, `x:t:`, `e:`.
  - `pub const LINK_PREFIX: &str = "paigasus:gateway:history:v1:";` for `l:` and `s:`. `KEY_PREFIX` goes.
  - `type WindowEntry = (String, String, String, Vec<Vec<String>>);` (index, truncated, mark, one
    `ZRANGEBYSCORE` reply per `h:` key that the set read).
  - `fn window_reply(req: &ReadRequest, raw: &[WindowEntry]) -> Result<Vec<SetWindow>, HistoryStoreError>`.
  - `fn append_reply(reply: &[String], scopes: &[(Scope, String)], tools: &[&str]) -> Result<AppendReply, HistoryStoreError>`:
    four counts (written, retention, cap, missing), then the flag pairs. The corrupt count goes.

- [ ] **Step 1: Change the Redis harness and the Redis tests first**

In `history_store_redis.rs`:
- `events()`: one exec reads `ZRANGE key 0 -1 WITHSCORES`. Rust decodes each member with
  `decode_body`. A second exec reads `HMGET e:<id> b v` for every id. For each member: assert the
  member text equals `e:b` and the score equals the body `ts` (I1). Skip a member whose `e:` key is
  gone (the memory harness hides it too). Build the `StoredEvent` with `decode_event`.
- `put_raw_body(org, id, body)`: one `EVAL` over the `h:` keys of the org (found by
  `--scan --pattern '{HISTORY_PREFIX}h:{org}:*'`) reads the old `e:b`, and in each key where
  `ZSCORE key old` is not nil runs `ZREM key old` and `ZADD key <score> body`. Then `HSET e:<id> b body`.
- `ttls_ms`: scan `paigasus:gateway:history:*{org}*`, and assert each key with `key_form_ok`.
- Add `fn key_form_ok(key: &str) -> bool`: true only for `HISTORY_PREFIX` + one of `h:`, `t:`,
  `x:`, `e:`, or `LINK_PREFIX` + one of `l:`, `s:`.

Replace `a_body_that_disagrees_with_its_member_or_score_fails_the_window_read_on_redis` with:

```rust
/// A3: a member that does not decode, a member whose time is before the window, or two members of
/// one id in one set fail the read closed (a decode error). Each case runs on a fresh set.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_member_that_does_not_decode_or_repeats_an_id_fails_the_window_read_on_redis() {
    // Set-up as before: one seed reserve of `a` and `b`, then a clean read gives [(a, NOW), (b, NOW)].
    // Case 1: raw `ZADD <session h: key> NOW "not json"`            -> decode error.
    // Case 2: raw `ZADD ... NOW <body of a NEW id c with ts NOW - 1_000>` -> decode error (time before the window).
    // Case 3: raw `ZADD ... NOW <body of a with "k":"response">`     -> decode error (two members of id a).
    // After `ZREM` of the raw member, the clean read gives 2 events again.
    assert!(decode(store.reserve(&reserve(Vec::new(), Some(read()))).await), "{case}");
}

/// After the whole contract suite, every key has one of the two prefix forms (§ 7.1).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_key_of_the_contract_suite_has_one_of_the_two_prefix_forms_on_redis() {
    // harness("7.4-alpine", ...); contract::run_all(&h).await; then `redis-cli --scan --pattern '*'`
    let bad: Vec<&str> = keys.iter().copied().filter(|k| !key_form_ok(k)).collect();
    assert!(bad.is_empty(), "{bad:?}");
    assert!(keys.iter().any(|k| k.starts_with(&format!("{LINK_PREFIX}l:"))), "links stay on v1");
    assert!(keys.iter().any(|k| k.starts_with(&format!("{HISTORY_PREFIX}e:"))), "events are on v2");
}
```

In `redis.rs` `mod tests`, change the four format tests (compile-only, the reply format changes):
- `a_window_reply_with_a_missing_entry_is_a_decode_error`: entries are `WindowEntry` values
  `(i.to_string(), "0".into(), String::new(), vec![])`. Same assertions, plus a truncated entry
  with a member is a decode error.
- `a_window_event_takes_its_id_and_time_from_its_body`: the entry holds the three bodies in one
  array; assert `(id, ts_ms)` pairs `[(3, 10), (1, 20), (2, 20)]` (no verdict).
- `a_window_body_from_before_the_window_is_a_decode_error`: same, with the new entry shape.
- `the_append_reply_returns_the_corrupt_body_count` becomes `the_append_reply_returns_the_missing_count`:
  `["1","0","0","2","1","1"]` gives `missing_bodies == 2` and one flag; three counts are an error.
- Add `a_window_reply_with_two_members_of_one_id_is_a_decode_error`: one entry with two bodies of
  id 1 (ts 20 and ts 21) gives `Unavailable { kind: Decode, .. }`.
- `a_mark_key_is_the_history_key_under_x`, `key_names_hold_no_client_string`: use
  `HISTORY_PREFIX` for `h:`, `t:`, `x:`, `e:` and `LINK_PREFIX` for `l:`, `s:`.
- Remove `body.rs` test `the_id_is_at_the_id_offset_of_every_body` with `id_offset` (spec § 6.4:
  the argument goes, and nothing else uses the function).

- [ ] **Step 2: Run the tests to see them fail**

Run: `cargo nextest run -p paigasus-gateway --lib -E 'test(window_reply) | test(append_reply)'`
Expected: FAIL to compile (`WindowEntry`, `HISTORY_PREFIX` do not exist).

- [ ] **Step 3: Implement the v2 layout and the member read**

- Key builders: `history_key`, `tools_key`, `mark_key`, `tools_mark_key`, `set_prefixes`,
  `event_key` use `HISTORY_PREFIX`; `call_link_key`, `decision_link_key`, `session_key` and the
  `s:` prefix of `LOOKUP_SCRIPT` use `LINK_PREFIX`. The `e:` prefix in `LOOKUP_SCRIPT` and in
  `APPEND_SCRIPT` uses `HISTORY_PREFIX`.
- `APPEND_SCRIPT` write loop: `members[t]` holds the BODY text (after `copy_fields`), not the id.
  For an event whose `e:` key exists, read `old = HGET ekey b` first and `ZREM` `old` from each
  `h:` set of its tool before the batch `ZADD` (keeps A1 until Task 4 adds the gate).
- Remove the ARGV `id_offset` and the `HMGET` read. The window part returns, per set,
  `{index, truncated, mark, {zrangebyscore reply, ...}}`, one inner array per `h:` key, with no
  per-member Lua work. Keep the per-set truncation in this task (Task 6 changes it).
- The reply counts: `written, trimmed_retention, trimmed_cap, missing` (missing stays 0 here).
- `window_reply`: for each entry check the index, the flag and the mark as before. A truncated
  entry with any member is a decode error. Decode each member with `decode_body` into a
  `WindowEvent`; a member with `ts_ms < from_ms` is a decode error; a second member with an id
  already seen in this set is a decode error. Sort by `(ts_ms, id)`.
- `run_append` decodes `(Vec<String>, Vec<WindowEntry>)`.

- [ ] **Step 4: Run the tests to see them pass**

Run: `cargo nextest run -p paigasus-gateway --lib`
Expected: PASS.
Run: `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-gateway --test history_store_redis --test history_cap_redis`
Expected: PASS. Every contract case now checks I1 through `events()`.

- [ ] **Step 5: Commit**

```bash
cargo fmt --all
git add -A rs/crates/services/paigasus-gateway
git commit -m "feat(rs): put the history body in the sorted-set member under the v2 prefix (SMA-867)" \
  -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 3: Early perf checkpoint (spec § 7.3, Q2)

**Files:** none changed.

**Interfaces:**
- Consumes: the build of Task 2.
- Produces: the p99 line of one run, for the coordinator.

- [ ] **Step 1: Run the history perf tests in release mode**

Docker Desktop must run. No other heavy job may run on the host.

Run: `cd rs && cargo nextest run -p paigasus-gateway --release --test perf --run-ignored only -E 'test(history)' --no-capture`
Expected: `p99_policy_overhead_with_history_conditions` PASS, and its printed line
`history conditions, 1,000 events: p50 = … ms, p99 = … ms …` shows p99 < 15 ms.

- [ ] **Step 2: Record the result**

Write the full printed line of `p99_policy_overhead_with_history_conditions` and of
`history_read_at_the_read_limits` into the task report.

- [ ] **Step 3: Apply the Q2 stop rule**

If p99 >= 15 ms (the test fails on `assert!(p99 < 0.015)`), STOP HERE. Do not start Task 4.
Report the p50, the p99, the max and the mean Redis time per hold to the coordinator, and wait.
If p99 < 15 ms, continue with Task 4. There is no commit in this task.

---

### Task 4: The write paths: late reserve, gated rewrite, touched rule

**Files:**
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/history/redis.rs` (`APPEND_SCRIPT` write loop and trim loop)
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/history/memory.rs:168-270, 525-564, 604-642`
- Modify: `rs/crates/services/paigasus-gateway/src/domain/tool_history.rs:270-272` (doc of `missing_bodies`)
- Test: `rs/crates/services/paigasus-gateway/tests/support/history_contract.rs`, both case lists

**Interfaces:**
- Consumes: `HISTORY_PREFIX`, `append_reply` with the `missing` count (Task 2).
- Produces: `AppendReply::missing_bodies` counts the sets where a rewrite found no old member
  (one per set). Doc: "The sets where an append under a reserved id found no old member of the
  event (spec SMA-867 § 6.3). A settle reports its own count."
  memory: `fn add_events(&mut self, h: &Histories, events: &[NewEvent], now_ms: u64, window_from_ms: Option<u64>, mode: WriteMode) -> AppendReply`
  with `enum WriteMode { Reserve, Replace }` (reserve: `Reserve`; append and write: `Replace`).

- [ ] **Step 1: Write the failing contract tests**

Add to `history_contract.rs`, to `run_all`, and to both case lists:

```rust
/// A1: an append under a reserved id rewrites the one member of each set: the new body at the new
/// score. Every key keeps a TTL. A rewrite-only tool still runs the retention trim (the touched rule).
pub async fn an_append_under_a_reserved_id_rewrites_its_one_member(h: &impl Harness) {
    let (ctx, store) = (Ctx::new(true), h.store().await);
    let old = call("send");
    store.reserve(&ctx.reserve(vec![old.clone()], NOW - RETENTION_MS, None)).await.unwrap();
    let c = call_as("send", "call-1");
    store.reserve(&ctx.reserve(vec![c.clone()], NOW, None)).await.unwrap();
    let (fields, key) = sample_fields();
    let late = AppendCall { fields: fields.clone(), key, ..append_call(c.id, "send", EventVerdict::Allow, Some("call-1"), None) };
    let reply = store.append(&append_req(&ctx, vec![late], NOW + 1)).await.unwrap();
    assert_eq!((reply.trimmed_retention, reply.missing_bodies), (1, 0), "the touched tool is trimmed");
    for (scope, id) in [(Scope::Session, ctx.session.to_string()), (Scope::Principal, ctx.principal.clone()), (Scope::Key, ctx.key.clone().unwrap())] {
        let events = h.events(ctx.org, scope, &id, "send").await;
        assert_eq!(events.iter().map(|e| (e.id, e.ts_ms)).collect::<Vec<_>>(), vec![(c.id, NOW + 1)], "{scope:?}");
        assert_eq!((&events[0].fields, events[0].key), (&fields, key), "{scope:?}");
    }
    assert!(h.ttls_ms(ctx.org, NOW + 1).await.iter().all(Option::is_some), "every key has a TTL");
}

/// A2: a cap trim removed the principal copy. The append rewrites the session copy and adds no
/// principal member. The missing count is 1.
pub async fn an_append_under_a_reserved_id_after_a_cap_trim_adds_no_member(h: &impl Harness) {
    let (ctx, store) = (Ctx::new(false), h.store().await);
    let c = call("send");
    store.reserve(&ctx.reserve(vec![c.clone()], NOW - 100, None)).await.unwrap();
    let other = ctx.other_session();
    fill(&store, &other, &calls("send", MAX_EVENTS_PER_TOOL), NOW - 50).await;
    let late = append_call(c.id, "send", EventVerdict::Deny, None, None);
    let reply = store.append(&append_req(&ctx, vec![late], NOW)).await.unwrap();
    assert_eq!(reply.missing_bodies, 1);
    assert!(principal_events(h, &ctx, "send").await.iter().all(|e| e.id != c.id), "A2: no member comes back");
    let session = h.events(ctx.org, Scope::Session, &ctx.session.to_string(), "send").await;
    assert_eq!(session.iter().map(|e| (e.id, e.ts_ms, e.verdict)).collect::<Vec<_>>(), vec![(c.id, NOW, EventVerdict::Deny)]);
}

/// § 6.2: a deny append, then a late reserve of the same id: one member, the verdict `deny`, no `c:` link.
pub async fn a_late_reserve_after_a_deny_append_keeps_one_member_and_writes_no_call_link(h: &impl Harness) {
    let (ctx, store) = (Ctx::new(true), h.store().await);
    let id = fresh_id();
    store.append(&append_req(&ctx, vec![append_call(id, "send", EventVerdict::Deny, Some("call-1"), None)], NOW)).await.unwrap();
    let late = CallEvent { id, ..call_as("send", "call-1") };
    store.reserve(&ctx.reserve(vec![late], NOW + 1, None)).await.unwrap();
    let events = principal_events(h, &ctx, "send").await;
    assert_eq!(events.iter().map(|e| (e.id, e.ts_ms, e.verdict)).collect::<Vec<_>>(), vec![(id, NOW, EventVerdict::Deny)]);
    let reply = store.lookup(&ctx.lookup(&["call-1"], &[], &[id])).await.unwrap();
    assert_eq!((reply.calls, reply.refs), (vec![None], vec![Some(ctx.session)]), "no c: link, the d: link is written");
}

/// Review Focus 2: a late reserve after an allow append keeps the verdict and the link.
pub async fn a_late_reserve_after_an_allow_append_keeps_its_verdict_and_link(h: &impl Harness) {
    // As above with `EventVerdict::Allow`: one member at NOW, verdict Allow, and
    // `reply.calls == vec![Some(link(&ctx, "send", id, false))]`.
}

/// Review Focus 1: the gate finds the exact member text of an adversarial tool name.
pub async fn a_rewrite_finds_the_member_of_an_adversarial_tool_name(h: &impl Harness) {
    // tool = r#"x","f":{"amount":1}"#, with `sample_fields()` (a member over 64 bytes).
    // reserve at NOW, append the same id at NOW + 1: `reply.missing_bodies == 0`, and
    // `principal_events(h, &ctx, tool)` holds exactly `[(id, NOW + 1)]`.
}
```

- [ ] **Step 2: Run the new tests to see them fail**

Run: `cargo nextest run -p paigasus-gateway --test history_store_memory -E 'test(rewrite) | test(late_reserve) | test(adds_no_member)'`
Expected: FAIL (`missing_bodies` is 0 after the cap trim, the member comes back, the late reserve
writes a pending body and a link).
Run: `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-gateway --test history_store_redis -E 'test(rewrite) | test(late_reserve) | test(adds_no_member)'`
Expected: FAIL for the same reasons.

- [ ] **Step 3: Implement the write paths in `APPEND_SCRIPT`**

Per event, after the guard checks (the guard stays read-only and set LAST):

```lua
local exists = redis.call('EXISTS', ekey) == 1
if exists and cmode == 'keep' then
  -- A late reserve or a retry: no body, no member. The d: link as today.
  -- No c: link when the stored verdict is deny; else the keep rule.
elseif exists then
  -- An append (or a write) under an existing id: rewrite under the ZSCORE gate.
  local old = redis.call('HGET', ekey, 'b')          -- nil on a corrupt hash: every set counts missing
  for i = 1, H do
    local key = hkey(t, i)
    if old and redis.call('ZSCORE', key, old) then
      redis.call('ZREM', key, old)
      redis.call('ZADD', key, ARGV[1], body)
    else
      missing = missing + 1                           -- never add it (A2)
    end
  end
  touched[t] = true
  redis.call('HSET', ekey, 'b', body, 'v', verdict)
  redis.call('EXPIRE', ekey, ttl)
  -- the d: and c: links as today, then written = written + 1
else
  -- A new event: HSET b v, EXPIRE, members[t] gets the body, links as today, written + 1.
end
```

The trim loop runs for a tool when `#members[t] > 0 or touched[t]`; the batch `ZADD` runs only
for `members[t]`. `tools_touched` (the `t:` EXPIRE) follows the same rule. Remove the Task 2
unconditional `ZREM`.

- [ ] **Step 4: Implement the same rules in the memory adapter**

`add_events(.., mode)`: an event whose live body exists and `mode == Reserve` changes nothing.
With `Replace`, for each history: a live list with an entry of the id gets that entry replaced
by the new `WindowEvent` at `now_ms`; else count one missing and add nothing (an expired list
counts as absent and is not created). The body keeps `result_written`. The trim runs for every
tool that a new event or a rewrite touched. `reserve()` writes the `d:` link for every call, and
writes no `c:` link when the call's body existed before with the verdict `Deny`.

- [ ] **Step 5: Run the tests to see them pass**

Run: `cargo nextest run -p paigasus-gateway --lib --test history_store_memory`
Expected: PASS.
Run: `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-gateway --test history_store_redis --test history_cap_redis`
Expected: PASS, including `an_append_under_a_reserved_id_keeps_one_event` and
`a_denied_append_under_a_reserved_id_deletes_its_own_link`.

- [ ] **Step 6: Commit**

```bash
cargo fmt --all
git add -A rs/crates/services/paigasus-gateway
git commit -m "feat(rs): rewrite a history member only under its ZSCORE gate and skip a late reserve (SMA-867)" \
  -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 5: The settle missing count and the application counter

**Files:**
- Modify: `rs/crates/services/paigasus-gateway/src/domain/tool_history.rs:301-337`
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/history/redis.rs:442-478, 1016-1032`
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/history/memory.rs:566-602`
- Modify: `rs/crates/services/paigasus-gateway/src/application/tool_history.rs:510-516, 550-581, 640-719`
- Modify (compile only): `src/application/tool_policy/decider.rs:1234`, `tests/history_store_redis.rs:331`, `tests/perf.rs:818`
- Test: `tests/support/history_contract.rs`, both case lists, `src/application/tool_history.rs` tests

**Interfaces:**
- Consumes: `AppendReply::missing_bodies` from the append path (Task 4).
- Produces:
  - `#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)] pub struct SettleReply { pub missing_bodies: u64 }`:
    the items whose `e:` key was gone.
  - `async fn settle(&self, req: &SettleRequest) -> Result<SettleReply, HistoryStoreError>;` on `SessionStore`.
  - application: `fn count_missing(n: u64)` (increments `GATEWAY_TOOL_HISTORY_EVENTS_MISSING_TOTAL` when `n > 0`).
  - `SETTLE_SCRIPT` returns the missing count as an integer.

- [ ] **Step 1: Write the failing tests**

Contract (add to `run_all` and both case lists; these replace `a_missing_body_is_skipped_and_counted`, § 7.2):

```rust
/// § 6.3: a settle of an event whose `e:` key is gone (an expiry race, an eviction) counts it once.
pub async fn a_settle_of_an_event_whose_body_is_gone_counts_it_missing(h: &impl Harness) {
    let (ctx, store) = (Ctx::new(false), h.store().await);
    let (gone, stays) = (call("a"), call("a"));
    store.reserve(&ctx.reserve(vec![gone.clone(), stays.clone()], NOW, None)).await.unwrap();
    h.drop_body(ctx.org, gone.id).await;
    let items = vec![item(gone.id, EventVerdict::Allow, "a", None), item(stays.id, EventVerdict::Allow, "a", None)];
    assert_eq!(store.settle(&ctx.settle(items, NOW)).await.unwrap().missing_bodies, 1);
}

/// Review Focus 3: two `c:` links of one gone event count one missing event.
pub async fn a_settle_counts_a_gone_event_once_not_once_per_link(h: &impl Harness) {
    // reserve one call with call_id "call-1" and item_id "item-1"; drop_body; settle one item
    // with both ids: `missing_bodies == 1`; lookup of both ids gives `[None, None]`.
}
```

`drop_body` doc in the `Harness` trait: "Delete the `e:` hash of one event, as an expiry race or
an eviction does (§ 6.3). The members stay."

Application (`src/application/tool_history.rs` tests). Give `Fake` an
`append_reply: Mutex<VecDeque<AppendReply>>` queue that `append` pops first, as `reserve_reply`.

```rust
#[tokio::test]
async fn the_missing_counter_counts_the_settle_and_append_replies() {
    let (rec, snap) = metrics();
    let _local = metrics::set_default_local_recorder(&rec);
    prime_tool_history_metrics();
    let (store, h) = setup();
    store.append_reply.lock().unwrap().push_back(AppendReply { missing_bodies: 2, ..AppendReply::empty() });
    let session = link(&h, &turn(&[], &[])).await.expect("a session").session;
    let items = [("c-1", "a"), ("c-2", "a")];
    h.reserve(&ctx(), &session, &calls(&items[..1]), &[u(1)], None).await;
    assert!(store.inner.drop_body(session.org, u(1)));
    // u(1) is reserved: a settle. u(2) is not: an append.
    let reported = reported_of(&items, &[(Decision::Allow, Some(u(1))), (Decision::Allow, Some(u(2)))]);
    h.settle(&ctx().with_session(session.clone()), &reported);
    h.tasks().close();
    h.tasks().wait().await;
    assert_eq!(counter(&snap, names::GATEWAY_TOOL_HISTORY_EVENTS_MISSING_TOTAL, &[]), Some(3));
}
```

- [ ] **Step 2: Run the tests to see them fail**

Run: `cargo nextest run -p paigasus-gateway --lib -E 'test(the_missing_counter_counts_the_settle_and_append_replies)'`
Expected: FAIL to compile (`missing_bodies` is not a field of `()`, no `append_reply` queue).

- [ ] **Step 3: Implement the trait change and the counts**

- Domain: `SettleReply` and the trait signature. Doc of `settle`: "… Idempotent. The reply counts
  the items whose event is gone."
- `SETTLE_SCRIPT`: a `missing` counter; an item whose `EXISTS ekey` is 0 adds 1; `return missing`.
  Rust reads `invoke_async::<u64>` into `SettleReply`. An empty request gives `SettleReply::default()`.
- Memory `settle`: count each item with no live body.
- Application: `count_missing(reply.missing_bodies)` after the reserve (replaces lines 513-515),
  after the settle (`if let Some(reply) = self.off_path("settle", …)`), and after the append.
- The four other `SessionStore` impls return `Result<SettleReply, HistoryStoreError>` and forward.

- [ ] **Step 4: Run the tests to see them pass**

Run: `cargo nextest run -p paigasus-gateway --lib --test history_store_memory`
Expected: PASS, including `the_missing_body_metric_is_primed_and_counts`.
Run: `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-gateway --test history_store_redis -E 'test(settle)'`
Expected: PASS.
Run: `cargo build -p paigasus-gateway --tests --release`
Expected: PASS (`tests/perf.rs` compiles).

- [ ] **Step 5: Commit**

```bash
cargo fmt --all
git add -A rs/crates/services/paigasus-gateway
git commit -m "feat(rs): count a settle of a gone history event and every write-side missing copy (SMA-867)" \
  -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 6: The early stop (count pass, every set truncated)

**Files:**
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/history/redis.rs` (window part of `APPEND_SCRIPT`)
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/history/memory.rs` (`read_window`)
- Modify: `rs/crates/services/paigasus-gateway/src/domain/tool_history.rs:223-224, 325-330` (docs)
- Test: `tests/support/history_contract.rs:1101-1132`, both case lists, `tests/history_store_redis.rs`

**Interfaces:**
- Consumes: `WindowEntry`, `window_reply` (Task 2).
- Produces: when any set is past a limit, every `SetWindow` of the reply has `truncated == true`,
  no events and `mark_ms == None`. Doc of `SetWindow::truncated`: "The read stopped at a read limit:
  every set of the hold is truncated (SMA-867 § 6.4)."

- [ ] **Step 1: Change and add the tests**

In `history_contract.rs` (§ 7.2), rename and change, and update `run_all` and both lists:
- `a_read_over_64_sets_returns_the_rest_as_truncated` becomes `a_read_over_64_sets_truncates_every_set`:
  `assert!(reply.window.iter().all(|w| w.truncated && w.events.is_empty() && w.mark_ms.is_none()))`.
- `a_read_over_20_000_events_returns_the_rest_as_truncated` becomes
  `a_read_over_20_000_events_truncates_every_set`: `assert_eq!(truncated, [true, true, true])` and
  `reply.window[0].events.is_empty()` (the small first set is truncated too, Q1).

Add (Review Focus 4):

```rust
pub async fn an_early_stop_still_writes_the_events_of_the_hold(h: &impl Harness) {
    let (ctx, store) = (Ctx::new(false), h.store().await);
    let sets: Vec<(Scope, SetTool)> = (0..=MAX_READ_SETS).map(|i| (Scope::Session, tool(&format!("t{i}")))).collect();
    let hold = call("t0");
    let reply = store.reserve(&ctx.reserve_reading(vec![hold.clone()], NOW, NOW - 100, sets)).await.unwrap();
    assert!(reply.window.iter().all(|w| w.truncated));
    assert_eq!(reply.written, 1);
    assert_eq!(principal_events(h, &ctx, "t0").await.iter().map(|e| e.id).collect::<Vec<_>>(), vec![hold.id]);
}
```

Redis only, in `history_store_redis.rs`:

```rust
/// § 7.1: the early stop sends no body. `cmdstat_zrangebyscore` grows on a normal read (the
/// control) and does not grow on a read past the set limit. The reserves write no event.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_early_stop_reads_no_member_on_redis() {
    // calls_of(&h.node) = the `calls=` value of `cmdstat_zrangebyscore` in `INFO commandstats` (0 when absent).
    // control: a reserve with no calls and one set   -> calls grow by 1.
    // stop:    a reserve with no calls and 65 sets   -> calls do not grow, every set truncated.
    assert!(after_control > before, "the probe sees a read");
    assert_eq!(after_stop, after_control, "the early stop runs no ZRANGEBYSCORE");
}
```

- [ ] **Step 2: Run the tests to see them fail**

Run: `cargo nextest run -p paigasus-gateway --test history_store_memory -E 'test(truncates_every_set)'`
Expected: FAIL (the first sets are read).
Run: `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-gateway --test history_store_redis -E 'test(truncates_every_set) | test(the_early_stop_reads_no_member_on_redis)'`
Expected: FAIL.

- [ ] **Step 3: Implement the count pass in `APPEND_SCRIPT`**

The window part replaces the Task 2 loop. Only this structure is fixed; names are free:

```lua
local window = {}
if window_from ~= '' then
  local R = tonumber(ARGV[a + 1])
  local stopped, total, plan = R > max_sets, 0, {}
  for r = 1, R do                                   -- the count pass
    if stopped then break end
    local kind, hprefix, xprefix = ARGV[a + 3 * r - 1], ARGV[a + 3 * r], ARGV[a + 3 * r + 1]
    local k1, k2 = KEYS[k + 2 * r - 1], KEYS[k + 2 * r]
    if kind ~= 't' and kind ~= 'e' then stopped = true break end
    local hkeys, digests = {}, {}
    if kind == 't' then hkeys[1] = k1 else
      for _, d in ipairs(redis.call('SMEMBERS', k1)) do digests[#digests + 1] = d; hkeys[#hkeys + 1] = hprefix .. d end
    end
    for _, h in ipairs(hkeys) do total = total + redis.call('ZCOUNT', h, window_from, '+inf') end
    if total > max_events then stopped = true break end
    plan[r] = {hkeys, digests, k2, xprefix}
  end
  for r = 1, R do                                   -- the read loop runs only with no stop
    if stopped then window[r] = {tostring(r), '1', '', {}} else
      -- mark: GET k2, and for 'e' the largest of GET xprefix .. d over the digests
      -- reads: one ZRANGEBYSCORE h window_from +inf per h key, each reply as it is
      window[r] = {tostring(r), '0', mark_text, reads}
    end
  end
end
```

- [ ] **Step 4: Implement the same count pass in the memory adapter**

`read_window`: a first pass over all sets sets `stopped` when `read.sets.len() > MAX_READ_SETS`,
when a set kind is unknown, or when the sum of the window counts passes `MAX_READ_EVENTS`. With
`stopped`, every entry is truncated with no events and no mark; else each entry is read as today.

- [ ] **Step 5: Run the tests to see them pass**

Run: `cargo nextest run -p paigasus-gateway --lib --test history_store_memory`
Expected: PASS.
Run: `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-gateway --test history_store_redis --test history_cap_redis`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
cargo fmt --all
git add -A rs/crates/services/paigasus-gateway
git commit -m "feat(rs): stop the whole history window read when one set passes a read limit (SMA-867)" \
  -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 7: The 64-set fallback rule in the kernel, and the evaluator

**Files:**
- Modify: `rs/crates/libs/paigasus-kernel/src/tool_policy/history/types.rs:367-401` (add `ReadSets` after `ToolSet`)
- Modify: `rs/crates/libs/paigasus-kernel/src/tool_policy/history/evaluate.rs:47-98`
- Test: `rs/crates/libs/paigasus-kernel/tests/history_evaluate.rs`

**Interfaces:**
- Consumes: `ToolSet::requires_every`, `Condition::tools`, `MAX_READ_SETS`.
- Produces (in `types.rs`, exported through `pub use types::*`):

```rust
/// The sets that each condition reads (SMA-867 § 6.5). The one place of the fallback rule:
/// `ReadPlan::of` and `evaluate` both use it, so the plan and the evaluator read the same sets.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadSets { /* (scope, sets) per condition, in condition order; fell_back */ }

impl ReadSets {
    pub fn of(conditions: &[Condition], catalog: &Catalog) -> Self;
    /// The sets of the condition at `index`: `{Every}`, or its named (and catalog) tool sets.
    pub fn sets(&self, index: usize) -> &BTreeSet<SetTool>;
    /// At least one condition moved to the `Every` set of its scope.
    pub fn fell_back(&self) -> bool;
    /// The number of distinct (scope, set) pairs over all conditions.
    pub fn total(&self) -> usize;
}
```

The rule of `of`, in this order (spec § 6.5, confirmed):
1. Each condition starts with `{Every}` when `tools.requires_every(catalog)`, else with its named
   tools plus, when `catalog`, each catalog tool.
2. For each scope in the order Session, Principal, Key: while `total() > MAX_READ_SETS`, move every
   `catalog = true` condition of that scope to `{Every}`.
3. If still `total() > MAX_READ_SETS`, for each scope in the same order: move every condition of
   that scope to `{Every}`.

- [ ] **Step 1: Write the failing tests**

In `history_evaluate.rs`:

```rust
/// § 7.1: 2 scopes, each with one `any_catalog_tool` condition over 40 tools and one named tool.
fn two_scope_conditions() -> Vec<Condition> {
    // [Session count(any_catalog) >= 1 slot "s_cat", Session formerly(tool("send")) slot "s_send",
    //  Principal count(any_catalog) >= 1 slot "p_cat", Principal formerly(tool("x")) slot "p_x"]
}

#[test]
fn the_read_fallback_moves_the_session_catalog_condition_first() {
    let sets = ReadSets::of(&two_scope_conditions(), &catalog_of(40));
    assert!(sets.fell_back());
    assert_eq!(sets.sets(0), &BTreeSet::from([SetTool::Every]), "the Session catalog condition");
    assert_eq!(sets.sets(1), &BTreeSet::from([SetTool::Tool("send".into())]), "a named tool keeps its set");
    assert_eq!(sets.sets(2).len(), 40, "the Principal catalog condition keeps its 40 sets");
    assert_eq!(sets.total(), 1 + 1 + 40 + 1);
}

#[test]
fn the_read_fallback_moves_whole_scopes_when_the_catalog_step_is_not_enough() {
    // 70 Session named-tool conditions (n0..n69) and one Principal named-tool condition.
    // Every Session condition reads {Every}; the Principal condition keeps its set; total == 2.
}

#[test]
fn a_plan_at_the_limit_does_not_fall_back() {
    // One Session catalog condition over catalog_of(MAX_READ_SETS): fell_back() is false, total() == 64.
}

/// § 7.1: the evaluator reads the fallen-back sets and gives the result of the per-tool sets.
#[test]
fn a_fallen_back_condition_gives_the_same_result_as_its_tool_sets() {
    let conditions = two_scope_conditions();
    let catalog = catalog_of(40);
    let events = vec![req(1, 1, "t3", Fields::Values(BTreeMap::new())), req(2, 2, "other", Fields::Values(BTreeMap::new()))];
    // The window of the fallback plan: Session Every + Session send, Principal t0..t39 + Principal x.
    let fallen = Window::new(/* the sets of `ReadSets::of(&conditions, &catalog)`, the events in Session Every and Session t3 */);
    // The per-tool window of the Session catalog condition alone (no fallback): Session t0..t39.
    let per_tool = Window::new(/* Session t0..t39, t3 holds event 1 */);
    let together = evaluate(&conditions, &fallen, &[], 0, NOW, &catalog);
    let alone = evaluate(&conditions[..1], &per_tool, &[], 0, NOW, &catalog);
    assert_eq!(together.missing, vec![]);
    assert_eq!(together.slots.get("s_cat"), alone.slots.get("s_cat"));
    assert_eq!(together.slots.get("s_cat"), Some(true));
}
```

- [ ] **Step 2: Run the tests to see them fail**

Run: `cargo nextest run -p paigasus-kernel --features tool-policy --test history_evaluate -E 'test(fallback) | test(fall_back) | test(fallen_back)'`
Expected: FAIL to compile (`ReadSets` does not exist).

- [ ] **Step 3: Implement `ReadSets` and use it in the evaluator**

`evaluate` computes `ReadSets::of(conditions, catalog)` once per call and passes
`sets.sets(i)` to `evaluate_one`. In `evaluate_one`, `required` is that set: `{Every}` reads every
set of the scope, as the `requires_every` branch does today; else the named sets. The
`MissingReason::Catalog` check stays before it.

- [ ] **Step 4: Run the tests to see them pass**

Run: `cargo nextest run -p paigasus-kernel --features tool-policy`
Expected: PASS, with `a_large_catalog_condition_reads_the_every_set_and_counts_only_catalog_tools` unchanged.

- [ ] **Step 5: Commit**

```bash
cargo fmt --all
git add -A rs/crates/libs/paigasus-kernel
git commit -m "feat(rs): keep a history read at or below 64 sets with one kernel fallback rule (SMA-867)" \
  -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 8: The read plan flag and the cache warning

**Files:**
- Modify: `rs/crates/libs/paigasus-gateway-core/src/policy/history/plan.rs:101-131`
- Modify: `rs/crates/services/paigasus-gateway/src/application/tool_policy/cache.rs:388-399`
- Test: `plan.rs` tests, `cache.rs` tests

**Interfaces:**
- Consumes: `ReadSets::of`, `ReadSets::sets`, `ReadSets::fell_back` (Task 7).
- Produces:
  - `pub struct ReadPlan { pub w_max_ms: u64, pub sets: Vec<ReadSet>, pub fell_back: bool }`.
  - `ReadPlan::of` builds `sets` as the sorted union of `(conditions[i].scope, s)` for each `s` in
    `ReadSets::sets(i)`. `FieldPlan::of` and `set_tools` do not change.
  - `compile_tenant` logs, when `history.read().is_some_and(|r| r.fell_back)`:
    `tracing::warn!(org = %org, sets = MAX_READ_SETS, "the history read plan of the tool-policy set falls back to every-tool sets")`.

- [ ] **Step 1: Write the failing tests**

In `plan.rs` tests:

```rust
#[test]
fn a_plan_over_64_sets_falls_back_and_keeps_the_field_paths() {
    let catalog = Catalog::known((0..40).map(|i| format!("t{i}")));
    let conditions = [
        session("s_cat", all(any_catalog(), field("amount"))),
        session("s_send", tool("send")),
        formerly("p_cat", Part::Tenant, Scope::Principal, 5000, any_catalog()),
        formerly("p_x", Part::Tenant, Scope::Principal, 5000, tool("x")),
    ];
    let plan = ReadPlan::of(&conditions, &catalog).expect("conditions");
    assert!(plan.fell_back && plan.sets.len() <= MAX_READ_SETS);
    assert!(plan.sets.contains(&read(Scope::Session, SetTool::Every)));
    assert!(!plan.sets.contains(&read(Scope::Principal, SetTool::Every)), "the Session scope goes first");
    assert_eq!(FieldPlan::of(&conditions, &catalog).paths_for("other"), PathSet::new(), "§ 7.1");
}
```

`a_catalog_of_more_than_the_read_set_limit_reads_the_every_set_once_per_scope` gets
`assert!(!plan.fell_back)` (a `requires_every` set is not a fallback).

In `cache.rs` tests:

```rust
#[tokio::test(start_paused = true)]
async fn a_tenant_compile_that_falls_back_warns_once() {
    use paigasus_logging::test_support::capture_logs;
    let src = FakeSource::new();
    let conditions = (0..=MAX_READ_SETS).map(|i| formerly(&format!("t_{i}"), &format!("tool_{i}"), "amount")).collect();
    src.set_tenant_conditions(conditions, &[]);
    let cache = PolicyCache::new(src.clone(), settings(), keyless());
    let (logs, _guard) = capture_logs();
    let floor = ready_floor(&cache, OnUnavailable::Closed).await;
    ready_compiled(&cache, &floor, OnUnavailable::Closed).await;
    let warns = || logs.text().lines().filter(|l| l.contains("falls back to every-tool sets")).count();
    assert_eq!(warns(), 1);
    assert!(cache.refresh_entry(Key::Tenant(ORG), Some(floor.clone())).await);
    assert_eq!(warns(), 1, "the same version does not warn again");
}

/// Review Focus 5: the floor-only policy falls back too, and logs nothing.
#[tokio::test(start_paused = true)]
async fn the_floor_history_read_plan_falls_back_too() {
    // 65 floor conditions (`set_floor_conditions`), no good tenant load:
    // `cache.floor_history(ORG, &floor).unwrap().read().unwrap().fell_back` is true.
}
```

- [ ] **Step 2: Run the tests to see them fail**

Run: `cargo nextest run -p paigasus-gateway-core --lib -E 'test(falls_back)'`
Expected: FAIL to compile (`fell_back` is not a field).

- [ ] **Step 3: Implement the flag and the warning**

As in the Interfaces block. Update the `ReadPlan::of` doc: the plan never holds more than
`MAX_READ_SETS` sets; `fell_back` says that the § 6.5 rule moved a condition.

- [ ] **Step 4: Run the tests to see them pass**

Run: `cargo nextest run -p paigasus-gateway-core`
Expected: PASS, including `tests/history_parity.rs`.
Run: `cargo nextest run -p paigasus-gateway --lib -E 'test(falls_back) | test(floor_history)'`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
cargo fmt --all
git add -A rs/crates/libs/paigasus-gateway-core rs/crates/services/paigasus-gateway
git commit -m "feat(rs): flag a history read plan that falls back and warn once per tenant compile (SMA-867)" \
  -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 9: The mutation battery (spec § 7.1)

**Files:** none committed. Each mutation is a temporary edit.

**Interfaces:**
- Consumes: the tests of Tasks 1 to 8.
- Produces: a table (mutation, file, test, result) in the task report.

Rules: start from a clean tree (`git status` shows nothing). Apply one mutation. It must compile:
run the build first, and a mutation that fails at rustc does not count. Run the named test with
`--no-fail-fast`. Expected: the named test FAILS. Restore with `git checkout -- <file>` (every fix
is committed, so this restores only the mutation) and check that `git status` is clean. After ANY
fix to code or tests, run the whole battery again from row 1.

- [ ] **Step 1: Run each mutation and record the result**

| # | Mutation | File | Test that must red |
|---|---|---|---|
| 1 | Remove the `ZREM key old` of the rewrite | `redis.rs` | Redis `an_append_under_a_reserved_id_keeps_one_event`, `an_append_under_a_reserved_id_rewrites_its_one_member` |
| 1m | Insert the rewrite entry without removing the old one | `memory.rs` | memory `an_append_under_a_reserved_id_rewrites_its_one_member` |
| 2 | Remove the `ZSCORE` gate (always `ZREM` + `ZADD`) | `redis.rs` | Redis `an_append_under_a_reserved_id_after_a_cap_trim_adds_no_member` |
| 2m | Insert the entry when the list has no entry of the id | `memory.rs` | memory `an_append_under_a_reserved_id_after_a_cap_trim_adds_no_member` |
| 3 | Remove the `e:` existence check of the reserve | `redis.rs` | Redis `a_late_reserve_after_a_deny_append_keeps_one_member_and_writes_no_call_link` |
| 3m | Let a `Reserve` write over a live body | `memory.rs` | memory, same test |
| 4 | Run the trim loop only for `#members[t] > 0` (drop `touched`) | `redis.rs` | Redis `an_append_under_a_reserved_id_rewrites_its_one_member` (`trimmed_retention`) |
| 5 | Restore the per-set truncation (no count pass) | `redis.rs`, `memory.rs` | `a_read_over_20_000_events_truncates_every_set` on both |
| 6a | Remove the events trigger of the count pass | `redis.rs`, `memory.rs` | `a_read_over_20_000_events_truncates_every_set` on both |
| 6b | Remove the sets trigger (`R > max_sets`) | `redis.rs`, `memory.rs` | `a_read_over_64_sets_truncates_every_set` on both |
| 6c | Remove the unknown-kind trigger | `redis.rs`, `memory.rs` | none: no caller can build a third `SetTool` (see the report) |
| 6d | Run the read loop also on a stop, and drop its result | `redis.rs` | `the_early_stop_reads_no_member_on_redis` |
| 7 | Let `evaluate` use `requires_every` and ignore `ReadSets` | `evaluate.rs` | `a_fallen_back_condition_gives_the_same_result_as_its_tool_sets` |
| 8 | Accept a duplicate id in `window_reply` | `redis.rs` | `a_window_reply_with_two_members_of_one_id_is_a_decode_error`, `a_member_that_does_not_decode_or_repeats_an_id_fails_the_window_read_on_redis` |
| 9 | Return 0 from the settle missing count | `redis.rs`, `memory.rs` | `a_settle_of_an_event_whose_body_is_gone_counts_it_missing` on both |
| 9a | Drop `count_missing` after the settle | `application/tool_history.rs` | `the_missing_counter_counts_the_settle_and_append_replies` |

The spec 2 P15 mutation "fail the read on a missing body" is retired; rows 9 and 9a replace it.

Run per row (example for a Redis row):
`PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-gateway --no-fail-fast --test history_store_redis -E 'test(<name>)'`
Memory rows: `--test history_store_memory`. Row 7: `cargo nextest run -p paigasus-kernel --features tool-policy --no-fail-fast --test history_evaluate -E 'test(<name>)'`.
Row 8 unit and row 9a: `cargo nextest run -p paigasus-gateway --lib --no-fail-fast -E 'test(<name>)'`.
Expected per row: FAIL of the named test (row 6c: record "no test, by design").

- [ ] **Step 2: Confirm the clean state**

Run: `git status --short && git log -1 --format=%H`
Expected: no output from `git status`, and the HEAD of Task 8. If a row did not red, add or fix the
test in its owning task's files, commit as `test(rs): …`, and run Step 1 again from row 1.

---

### Task 10: Memory measurement, runbooks and docs

**Files:**
- Modify: `rs/crates/services/paigasus-gateway/tests/perf.rs` (add one ignored measurement)
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/history/redis.rs:1-59` (module comment)
- Modify: `rs/crates/libs/paigasus-observability/src/names.rs:99-101`
- Modify: `rs/crates/services/paigasus-gateway/src/domain/tool_history.rs:217-224, 268-272` (docs)
- Modify: `docs/ops/RUNBOOK-tool-policies.md:547-628, 721-771`
- Modify: `docs/ops/RUNBOOK-observability.md:156`
- Modify: `docs/superpowers/specs/2026-11-25-sma-753-pr2-history-conditions-design.md` (P4 at 243, P7 at 302, P10 at 353)

**Interfaces:**
- Consumes: the final layout (Tasks 2 to 8).
- Produces: `#[ignore] async fn history_memory_per_event()` in `tests/perf.rs`.

- [ ] **Step 1: Add the measurement and run it**

`history_memory_per_event`: seed one principal history with `history_rig::seed(store, "send", N, Some(10))`
for N = 10 and N = 1,000 (a real field plan: one `amount` Long), then read `MEMORY USAGE` of the
principal `h:` key and of one `e:` key through `paigasus_redis::connect`, and print bytes per
event for both N and the `OBJECT ENCODING` of the `h:` key. It asserts nothing.

Run: `cargo nextest run -p paigasus-gateway --release --test perf --run-ignored only -E 'test(history_memory_per_event)' --no-capture`
Expected: PASS, and two printed lines with the bytes per event and the encoding (`listpack` or `skiplist`).

- [ ] **Step 2: Write the docs**

- `RUNBOOK-tool-policies.md` § 10, new subsection "Before you deploy SMA-867": the cold switch to
  `v2:` for `h:`, `t:`, `x:`, `e:` and the `v1:` `l:`/`s:` keys; the three accepted costs of spec
  § 5 (no events from before the deploy for up to 24 hours, a rule "deny X after Y" can allow; old
  and new replicas do not see the events of each other; a rollback within 25 hours reads the old
  `v1:` events); the memory headroom check (`used_memory` plus the `v2:` estimate for 25 hours
  under `maxmemory`, or every reserve fails with OOM); the optional cleanup: `SCAN` with `MATCH`
  on `paigasus:gateway:history:v1:h:*`, `…:v1:t:*`, `…:v1:x:*`, `…:v1:e:*`, `UNLINK` in batches,
  never `l:` or `s:`, and the note that it removes the data a rollback within 25 hours reads.
- "Sizing": the measured memory numbers of Step 1 and the listpack/skiplist note
  (`zset-max-listpack-value`, default 64); the new read cost and the five p99 values of Task 11
  (fill them in Task 11); remove "This build does not meet it"; the § 6.5 fallback and its three
  costs; a read past a limit now makes every history slot of the hold missing (§ 6.4).
- "Known limits": the 256-tool bullet also names `any_catalog_tool` rules over 64 tools and every
  condition of a fallen-back scope; remove the sentence "A deny append that runs before a late
  reserve has the same effect …" and its two following sentences.
- "Metrics" and `RUNBOOK-observability.md:156`: the counter counts an append under a reserved id
  that finds no old member in a set, and a settle whose event has no `e:` key. A steady rise still
  means eviction.
- `names.rs:99-100`: "History event copies that a write could not find (SMA-867 § 6.3): an append
  under a reserved id with no old member in a set, or a settle of an event with no body. An expiry
  race or an eviction. No label. Primed at 0."
- `redis.rs` module comment: the two prefixes, the member is the body text (I1), the verdict only
  in `e:v`, the window read returns the raw arrays, the early stop, the key exceptions of the
  window read (no `e:` read any more), and the pop order: at equal scores Redis pops the lowest
  member text and memory the lowest id; the mark keeps the result correct.
- `domain/tool_history.rs`: the docs of `SetWindow::events` and `AppendReply::missing_bodies`.
- Spec 2: under P4, P7 and P10 one line each: "Changed by SMA-867 (`2026-11-28-sma-867-history-member-body-design.md` § 6.4 / § 6.5 / § 6.3)."

- [ ] **Step 3: Check the docs build and the names crate**

Run: `cargo nextest run -p paigasus-observability && cargo doc -p paigasus-gateway --no-deps`
Expected: PASS, no warning about a broken intra-doc link.

- [ ] **Step 4: Commit**

```bash
cargo fmt --all
git add -A rs docs
git commit -m "docs(rs): describe the v2 history layout, the early stop and the 64-set fallback (SMA-867)" \
  -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 11: The final perf runs (G1, Q2)

**Files:**
- Modify: `docs/ops/RUNBOOK-tool-policies.md` "Sizing" (the five numbers)

**Interfaces:**
- Consumes: the final build (Task 10 HEAD).
- Produces: five p99 values for the PR description.

- [ ] **Step 1: Run the perf test five times on the final build**

Docker Desktop must run. No other heavy job may run on the host.

Run five times: `cd rs && cargo nextest run -p paigasus-gateway --release --test perf --run-ignored only -E 'test(p99_policy_overhead_with_history_conditions)' --no-capture`
Expected: PASS in 5 of 5, each printed p99 < 15 ms.

- [ ] **Step 2: Apply the Q2 stop rule**

If any run gives p99 >= 15 ms, STOP. Report all five lines to the coordinator and wait. Do not
change code to pass the test.

- [ ] **Step 3: Record and commit**

Put the five p50/p99/max values, the host (development Mac, Redis in Docker Desktop) and the date
in "Sizing". Keep the same five lines for the PR description.

```bash
git add docs/ops/RUNBOOK-tool-policies.md
git commit -m "docs(rs): record the five SMA-867 history perf runs" \
  -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 12: Final verification

**Files:** none changed, unless a check fails.

- [ ] **Step 1: Format and lint**

Run: `cargo fmt --check && cargo clippy --workspace -- -D warnings`
Expected: no output from `fmt`, and clippy finishes with no warning.

- [ ] **Step 2: The gateway tests with Docker**

Run: `cargo nextest run -p paigasus-gateway`
Expected: PASS, and `docker_preflight` PASS (Docker is reachable, so no suite skipped).

- [ ] **Step 3: The libraries**

Run: `cargo nextest run -p paigasus-gateway-core && cargo nextest run -p paigasus-kernel --features tool-policy && cargo nextest run -p paigasus-observability`
Expected: PASS.

- [ ] **Step 4: Confirm the tree**

Run: `git status --short`
Expected: no output. If a check failed and you fixed it, commit the fix as `fix(rs): …` and run
Task 9 (the whole battery) and this task again.

---

## Self-review notes

- Spec coverage: § 5 (Task 2 prefixes, Task 10 runbook), § 6.1 (Tasks 1, 2), § 6.2 (Tasks 2, 4),
  § 6.3 (Tasks 4, 5, 10), § 6.4 (Tasks 2, 6), § 6.5 (Tasks 7, 8), § 7.1 (Tasks 2, 4, 5, 6, 7, 8, 9),
  § 7.2 (Tasks 1, 2, 5, 6; `perf.rs` keeps its assertion and changes only the `settle` signature),
  § 7.3 (Tasks 3, 11), § 8 (Task 10), § 9 corrupt hash (Task 4: `old` nil counts every set).
- Gaps that no task can close: the unknown set kind (row 6c) has no constructible input.
- Type names used across tasks: `WindowEvent`, `WindowEntry`, `SettleReply`, `ReadSets`,
  `ReadPlan::fell_back`, `HISTORY_PREFIX`, `LINK_PREFIX`, `count_missing`, `WriteMode`.
