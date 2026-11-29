# SMA-867: the event body in the sorted-set member (design)

Linear: SMA-867. Parent work: SMA-753 (spec 1 `2026-11-22-sma-753-session-history-design.md`,
spec 2 `2026-11-25-sma-753-pr2-history-conditions-design.md`).

Status: approved by Sven at Gate 1 (2026-11-29), after the adversarial challenge. The three items
marked **[CONFIRM]** are confirmed: A′, the `l:` and `s:` keys on `v1:`, and the fallback order.

## 1. Intent

SMA-753 PR 2 added history conditions to the gateway tool policy. Spec 2 P15 sets a limit: the p99
of `gateway_tool_policy_overhead_seconds` must be less than 15 ms with history conditions on Redis.
PR 2 does not meet it. With a history of 1,000 events and 8 holds in flight, the p99 was 17.5 to
19.0 ms in 5 of 5 runs (development Mac, Redis in Docker Desktop). Sven decided on 2026-11-26 to
ship PR 2 and to fix the limit in this issue.

The cause: the window read in `APPEND_SCRIPT` does one `HMGET e:<id> b v` for each event. That costs
about 1.25 µs of Redis time for each event. Redis runs one hold read at a time, so the holds wait in
a queue.

The fix: each sorted-set member holds the event body. The window read then gets each event from its
`ZRANGEBYSCORE` reply, with no second lookup. A micro-benchmark with 2,500 events showed 73 % less
Redis time.

## 2. Goals, non-goals, anti-goals

Goals:

- G1. `p99_policy_overhead_with_history_conditions` in `tests/perf.rs` passes (`p99 < 15 ms`) at
  concurrency 8 on the development Mac, on the FINAL build. Record the numbers of 5 runs in the PR.
- G2. The four related items of the issue: the early stop of a truncated read (§ 6.4), read plans
  over 64 sets (§ 6.5), the rolling upgrade (§ 5), and the runbook (§ 8).
- G3. The verdict, link, guard, trim and mark rules of spec 1 and spec 2 do not change, except where
  this spec says so. The tests that change are listed in § 7.2. No other test changes.

Non-goals:

- N1. No migration of the history keys and no dual read (Sven, 2026-11-28, option 3). See § 5.
- N2. No change to the body encoding (`body.rs`, `v: 1`), or to the `c:`, `d:` and `s:` keys.
- N3. No Redis Cluster support (spec 1 N4 still holds).
- N4. No redesign of the memory adapter's storage. It must keep the same observable behaviour as the
  Redis adapter. Small internal changes are allowed (Claude's call).

Anti-goals (a failure even if the p99 test passes):

- A1. Two members of one event in one `h:` set at the same time. The evaluator removes duplicate ids
  (`evaluate.rs:100-101`), but the trim counts, the cap, the 20,000-event count and the choice of
  copy (possibly a stale one) are then wrong.
- A2. An append that adds an event back to a set that a trim removed it from.
- A3. A read that accepts a member it cannot decode, or one set that holds two events with the same
  id. The read must fail closed (decode error).

## 3. Constraints

- Every operation stays ONE Lua script call (spec 1 D8). Redis 6.2 commands only.
- Every instant comes from the gateway clock. No script calls `TIME`.
- Every key that a script writes gets `EXPIRE KEY_TTL_SECS` (25 hours) in the same script.
- Scripts write only keys in `KEYS` (the module rule of `redis.rs:9-14`). This design adds no
  exception.
- `maxmemory-policy noeviction` and its boot check stay (spec 1 D11). At `maxmemory`, every write
  script fails with OOM, so every reserve fails. Memory is therefore a deploy risk (§ 5, § 8).

## 4. Approaches

- **A′. The body in the member, no verdict (recommended after the challenge) [CONFIRM 1].** Each
  `h:` member is the body text, exactly as the `b` field of the `e:` hash. The verdict stays only in
  `e:v`. The evaluator never reads the verdict of a window event: the kernel `Event` has no verdict
  field (`paigasus-kernel/src/tool_policy/history/types.rs:177-187`), `kernel_event` drops it
  (`application/tool_history.rs:113-119`), and spec 2 says "a pending, allowed or denied event
  counts the same (C1)". So a settle does not touch the `h:` sets. Only an append under a reserved
  id rewrites a member, because it replaces the body and the score.
- A. The body and the verdict in the member, `<verdict>|<body>` (Sven's choice of 2026-11-28, before
  the challenge). Same read gain. Each settle must also rewrite the member in each set, so it needs
  the `h:` keys (a new `e:h` field of 400 to 600 B per event, or the histories in
  `SettleRequest`), a missing-copy count, and new A1 and A2 risks on the settle path. The verdict in
  the member serves only diagnostics. Not recommended now.
- B. A per-history hash `b:<history>` from id to body, read with one `HMGET` for each 1,000 ids. 41 %
  less. Rejected: less gain, and the same append work.
- C. Keep the layout and make the read smaller. Rejected: the time is in the per-event `HMGET`.

The rest of this spec describes A′ (confirmed by Sven, 2026-11-29).

## 5. The upgrade (Sven, 2026-11-28: a cold switch)

- A second prefix `paigasus:gateway:history:v2:` holds the keys whose format changes: `h:`, `t:`,
  `x:` and `e:` [CONFIRM 2]. They form one unit: an `h:` member and its `e:` hash must come from
  the same writer. The new build never reads or writes the `v1:` form of these four.
- The `l:` (call and decision links) and `s:` (session state) keys keep the `v1:` prefix. Their
  format does not change. If they moved too, `link_session` would count each result whose call a
  `v1:` replica linked as forged (`domain/tool_history.rs:392`). The request would then get the
  `forged_history` finding at severity High (`application/tool_history.rs:394-399`), which a tenant
  policy can block on. That would happen on each switch between an old and a new replica during the
  rollout, and once for each live conversation after it. Sessions would also restart at turn 1.
  With the links kept, a result whose call a `v1:` replica reserved finds its link (so it is not
  forged), and the write guard finds no `v2:` `e:` key, so it writes no result event (F5,
  `redis.rs:199-200`). That works in both directions.
- Accepted cost (Sven chose this with the cost stated):
  - After the deploy, history conditions see no events from before the deploy, for up to 24 hours
    (the longest window). A rule such as "deny X after Y" can allow a call that it must deny in that
    time.
  - During the rollout, old and new replicas do not see the events of each other.
  - A rollback to PR 2 within 25 hours reads the `v1:` events from before the deploy. Its history
    moves back in time to the deploy, and the events of the new build are absent. After 25 hours a
    rollback starts empty.
- Gain: an old replica never reads a `v2:` key, so the issue's item about corrupt bodies during a
  rolling upgrade does not occur.
- Memory: the `v1:` history keys stay until their TTL, beside the growing `v2:` keys. Before the
  deploy, the operator checks that `used_memory` plus the `v2:` estimate for 25 hours fits under
  `maxmemory` (§ 8). An optional cleanup after the rollout: `SCAN` with `MATCH` on each of
  `paigasus:gateway:history:v1:h:*`, `…:v1:t:*`, `…:v1:x:*` and `…:v1:e:*`, and `UNLINK` in
  batches. Never match `l:` or `s:`. The cleanup removes the data that a rollback within 25 hours
  would read.

## 6. The design

### 6.1 Key layout

- `v2:h:<org>:<s|p|k>:<sha256(scope id)>:<sha256(tool)>`: a sorted set, score `ts_ms`, member the
  body text. Invariant I1: a set holds at most one member of an event, and that member is the
  current `e:b` of the event. A trim can remove it, so the set can also hold none.
- `v2:e:<org>:<event id>`: a hash, `b`, `v`, `r` as today, and the completion field `w` = `1`,
  which the script writes last, after the members of the event (§ 6.2).
- `v2:t:` and `v2:x:`, `v2:x:t:`: as today, under the new prefix.
- `v1:l:` and `v1:s:`: unchanged.

### 6.2 The write paths

- **A new event (a reserve, an append, a result write) whose `e:` key does not exist.** Write `e:`
  with `b` and `v`, then `ZADD` the body to each `h:` set of its tool. A result body is the body after
  `copy_fields`, and the member uses that same text.
- **A reserve whose `e:` key exists (a deny append that ran before a late reserve, or a retry).**
  Write no body and no member. Write the `d:` link as today. When the stored verdict is `deny`, write
  no `c:` link. This closes the known limit "A deny append that runs before a late reserve"
  (`docs/ops/RUNBOOK-tool-policies.md:741-742`). Else apply the `keep` link rule as today. Memory
  does the same.
- **An append whose `e:` key exists (an append under a reserved id, plan decision D-E).** The old
  member is the stored `e:b`. For each `h:` set of the tool in the request: if `ZSCORE set old` is
  not nil, `ZREM` the old member and `ZADD` the new body at the new score. If it is nil, skip the set
  and count a missing copy (§ 6.3); never add it (A2). Then `HSET b, v`. The event leaves the batch
  `ZADD` loop. A set of the request that the reserve did not write is skipped and counted the same
  way. This does not occur in practice: the append names the same tool and histories as the reserve.
- **An `e:` key with no `w` (an earlier script stopped after `e:` and before the members).** A
  reserve or an append completes it: it adds the member to each set of the tool that does not hold
  it, counts no missing copy, and then writes `w` last. An `e:` key with `w` follows the rules above.
  Limit: this repairs only an event with no `w`. A rewrite of an event that has `w` can stop between
  its `ZREM` and its `ZADD`. A later append then counts the member as missing and does not restore
  it, so the event is lost from that set until its TTL ends. Both cases need an ACL configuration
  that the runbook does not support.
- **The key type guard (added after review).** Before its first write, each write script runs
  `TYPE` once on each distinct key that it can write. A `d:` link is not checked: `SET ... EX`
  replaces a key of any type. A key of the wrong type stops the script with
  a `PGSKEYTYPE` error and no write, so it leaves no partial event. The `w` field stays for the other
  causes. Examples are an ACL rule that denies a command that the script uses (for example
  `-zpopmin`), and a denial on a key that the window read builds itself. Redis checks the declared
  `KEYS` against the ACL key patterns before the script starts. The runbook requires full ACL access
  to both prefixes and to every command that the scripts use.
- **The trim, index and TTL step.** A tool counts as touched when any of its events took either path
  above. For each touched tool and history: the `t:` index, the retention trim, the cap trim, the
  marks and the `EXPIRE` of the `h:` and `t:` keys run as today (`redis.rs:255-314`).
- **The trims** work on members as today. The distinct counts use the member text. Two copies of one
  event in two histories have the same text by I1, so the count stays per event.
- **A settle** does not change, except the count of § 6.3.
- The result guard, `copy_fields` and `LOOKUP_SCRIPT` read only `e:`, so they do not change except
  for the prefix of `e:`.
- At equal scores, Redis pops the lowest member text first, and memory pops the lowest id
  (`memory.rs:250`). The two adapters can then pop different events in a cap trim. The mark keeps the
  result correct (it covers the popped score). Note it in the module comment.

### 6.3 The missing counter (spec 2 P10, revised)

With the body in the member, the read cannot find a member with no body. The counter
`gateway_tool_history_events_missing_total` now counts two write-side cases:

- an append under a reserved id finds no old member in a set (§ 6.2);
- a settle finds no `e:` key for its event. Only reserved events are settled
  (`application/tool_history.rs:179`), so a missing `e:` key means an expiry race or an eviction.
  This keeps the eviction signal of the runbook (`RUNBOOK-tool-policies.md:552-554, 615-616`,
  `RUNBOOK-observability.md:156`) for the case where the boot check cannot read the policy.

`settle` returns its count to the application (the trait change is the builder's). The application
increments the counter from the reserve, append and settle replies; today it counts only the
reserve reply (`application/tool_history.rs:513-515, 575-577`). Update the help text
(`names.rs:99-100`), the `missing_bodies` doc (`domain/tool_history.rs:270-272`), both runbooks, and
spec 2 P10 by a note that points here.

### 6.4 The window read

- One `ZRANGEBYSCORE key window_from +inf` for each set, as today. No `HMGET`.
- The script returns each `ZRANGEBYSCORE` reply as it is, one array for each set. It does not split
  or check members, so it makes no new Lua string for each event. Rust decodes each member with
  `decode_body` and checks `ts >= from_ms`. A member that does not decode fails the read (A3).
- A window event carries no verdict. The port type changes so that it holds no verdict (for example
  a window event type without the field). The builder picks the form. Two window verdict asserts
  change (§ 7.2).
- `window_reply` fails the read when one set holds two events with the same id (A3). This replaces
  the old id-against-member check, and it makes an A1 failure visible. The `id_offset` argument goes
  away if nothing else uses it.
- **The early stop (Sven, 2026-11-28, Q1 option a).** The script first does a count pass over all
  sets (the `SMEMBERS` of an every-tool set and each `ZCOUNT`), in a loop before the read loop. When
  any set is past a limit (the 64-set limit, an unknown set kind, or 20,000 events in total), EVERY
  set of the hold comes back truncated, with no bodies and no mark, and the read loop does not run.
  This changes spec 2 P4: there, only the set past the limit and the later sets were truncated. The
  cost: a history condition on a small set also fails closed for that hold, and a tenant condition
  follows its `OnUnavailable` rule. The `truncated` reason and the `history_truncated` finding stay.
  `ZCOUNT` is O(log n), so the count pass is small against the read.
- The memory adapter gets the same count pass and the same result.

### 6.5 Read plans over 64 sets

Today `ReadPlan::of` can make more than `MAX_READ_SETS` (64) sets in total, for example two
`any_catalog_tool` conditions in two scopes, or many named tools. Every set after the 64th comes back
truncated, on every hold, and nothing reports it at load. Under § 6.4 every set of the hold would
then be truncated.

The fix (Claude's call; Sven did not object; the order is [CONFIRM 3]): the plan keeps the total at or
below 64, in two steps.

1. For each scope in the order Session, Principal, Key: while the total is above 64, move every
   `catalog = true` condition of the scope to the `Every` set of the scope. Named-tool conditions keep
   their own sets.
2. If the total is still above 64, for each scope in the same order: move every condition of the
   scope to its `Every` set. There are 3 scopes, so this always ends at or below 64.

The rule lives once in `paigasus-kernel`, next to `ToolSet::requires_every`
(`types.rs:389-400`). `ReadPlan::of` and the evaluator both call it, so the plan and the evaluator
read the same sets. `ReadPlan::of` returns a flag when it fell back; the policy cache logs one warning
for each org and policy version.

`FieldPlan::of` does not change. A fallen-back condition matches only its own tools: a predicate
whose tool set leaves a tool out is False for that tool (spec 2 P3). So the per-tool paths are
enough, and no extra argument data is stored.

Costs (state them in the runbook and the P7 table of spec 2):

- An `Every` read reads every tool of the history, so it reads more events. A busy principal or key
  `Every` read can pass 20,000 events (10,000 for each tool). By § 6.4, every set of the hold is then
  truncated, in all scopes.
- The mark of an `Every` set is the largest mark of all indexed tools, plus `x:t`. So a cap trim of
  any tool in that scope, or a 257th tool, fails every fallen-back condition of the scope.
- Floor and tenant conditions share one plan (`plan.rs:150-155`). A tenant rule can make floor slots
  fall back, and through § 6.4 make them missing.

## 7. Tests

### 7.1 New tests

- Both adapters (contract):
  - An append under a reserved id: one member in each set, with the new body and the new score (A1).
    The `h:` and `t:` keys have a TTL after it.
  - An append under a reserved id after a cap trim removed one copy: no member comes back (A2), and
    the missing count is 1.
  - A deny append, then a late reserve of the same id: one member, verdict `deny`, and no `c:` link.
  - A settle of an id whose `e:` key is gone: the missing count is 1.
  - The early stop: a hold of two sets where the second passes 20,000 events gives both sets
    truncated with no events. The same for a set past the 64-set limit and for an unknown set kind.
- Redis only:
  - A member that does not decode, put in place with a raw `ZADD`: the read fails (A3). Two members
    of one id in one set: the read fails (A3).
  - The early stop sends no body: read `INFO commandstats` around a reserve with a read and no calls;
    `cmdstat_zrangebyscore` does not grow.
  - After a test run, no key outside the two expected prefix forms is written: `v2:` for `h:`, `t:`,
    `x:`, `e:`, and `v1:` for `l:`, `s:`.
- `ReadPlan::of` and the evaluator: 2 scopes, each with one `any_catalog_tool` condition over a
  catalog of 40 tools and one named-tool condition. The plan falls back the Session catalog
  condition first and stays at or below 64. The evaluator gives the same result as the per-tool
  sets. A case that needs step 2. A test that `paths_for("other")` stays empty after a fallback.
- Mutation checks (repo rule: a mutation must compile, and the battery runs whole after each fix):
  remove the append `ZREM`; remove the append `ZSCORE` gate; remove the `e:` existence check of the
  reserve; remove the "touched" rule for a rewrite-only tool; restore the per-set truncation; remove
  each early-stop trigger (events, sets, unknown kind); let the evaluator ignore the fallback; accept
  a duplicate id in `window_reply`. Each must red a named test. The spec 2 P15 mutation "fail the
  read on a missing body" is retired; the settle missing count mutation replaces it.

### 7.2 Tests that change (G3)

- `a_missing_body_is_skipped_and_counted` (`history_contract.rs:1149-1158`) and its harness helper
  `drop_body` (`history_store_redis.rs:101-103`): redefine as the settle and append missing cases of
  § 6.3. The memory read-side missing path (`memory.rs:349-360`) and
  `a_replay_with_a_missing_body_counts_once` (`memory.rs:742-753`) go or change to match.
- The 64-set and 20,000-event tests (`history_contract.rs:1101-1132`): assert that every set is
  truncated (§ 6.4).
- The Redis harness `events()` (`history_store_redis.rs:36-40, 64`): read the members, and assert I1
  against `e:b`, so every contract case checks the member.
- `a_body_that_disagrees_with_its_member_or_score...` (`history_store_redis.rs:223-278`) and
  `put_raw_body`: rewrite to edit the member, and test the new A3 rules.
- The two window verdict asserts (`history_contract.rs:1034, 1053`): remove the verdict part.
- Added at plan time (2026-11-29, Claude's call): the unit tests of the reply format in
  `redis.rs:1084-1160` and `body.rs:197` (`the_id_is_at_the_id_offset_of_every_body`, which goes with
  `id_offset`). Also the compile-only edits that the `settle` trait change forces, at
  `application/tool_history.rs:705`, `decider.rs:1234`, `tests/history_store_redis.rs:331` and
  `tests/perf.rs:818`. No assertion changes in these four.
- The fallback warning of § 6.5 (Claude's call at plan time): `compile_tenant` logs it. The
  floor-only policy (`floor_history`, `cache.rs:427-439`) is built on each request, so it falls back
  with no log. A log there would repeat on each request.
- The unknown set kind of § 6.4 has no test: no caller can build a third `SetTool` variant
  (`types.rs:168-174`), so the arm cannot be reached.
- `tests/perf.rs`: the `Keep` cleanup (`perf.rs:1003-1015, 1079-1082`) deletes members while settle
  tasks run, and the test asserts that the missing counter stays zero (`perf.rs:1205-1213`). Under
  A′ a settle reads only `e:`, so a member delete does not count. Keep the assertion.

### 7.3 The perf runs

- Order of work (Claude's call): build the new read first and run the perf test early, so G1 is
  known early.
- The five G1 runs use the final build. The Q2 stop rule applies to the early run and to the final
  runs.

## 8. Runbook and docs

`docs/ops/RUNBOOK-tool-policies.md`, section 10:

- New subsection "Before you deploy SMA-867": the cold switch and its costs (§ 5), the rollback
  behaviour, the memory headroom check, and the optional cleanup with its exact patterns.
- "Sizing": the memory line. Measure it: write N events with a real field plan, and read
  `MEMORY USAGE` of the `h:` and `e:` keys. Each sorted-set entry now holds the body. A member over
  64 B moves a sorted set from listpack to skiplist encoding (`zset-max-listpack-value`, default 64),
  which costs most on small session sets. Give the measured numbers.
- "Sizing": the new read cost and the p99 result. Remove the "does not meet it" text.
- "Sizing": the text about plans over 64 entries changes to the fallback of § 6.5, with its costs.
- "Sizing": a read past a limit now makes every history slot of the hold missing (§ 6.4).
- "Known limits": the 256-tool bullet also names `any_catalog_tool` rules over 64 tools, and every
  condition of a fallen-back scope (§ 6.5). Remove the "deny append before a late reserve" sentence
  (§ 6.2).
- "Metrics" and `docs/ops/RUNBOOK-observability.md`: the new meaning of the missing counter (§ 6.3).
- The module comment of `redis.rs` describes the new layout, the two prefixes and the pop order.

## 9. Checked facts

- No ACL, chart or ops file names the key prefix. `paigasus:gateway:history:v1:` occurs only in
  `redis.rs:76` (grep of the repository, 2026-11-28).
- A reserve or an append whose `e:` key is gone writes a new event. Under v2 a surviving member of
  the same id would then be a duplicate. A member CAN outlive its `e:` key: each write to a set
  refreshes the TTL of the `h:` key, and the retention trim removes a member only at the next write
  after `ts + 25 h`. But the `e:` key lives at least 25 hours after the event time, and the window
  is at most 24 hours. So a member whose `e:` key is gone is outside every window, and a same-id
  write after 25 hours does not occur (the ids are new UUIDs; an append under a reserved id comes
  within the hold). The builder adds no code for this case.
  An operator can change `maxmemory-policy` to an evicting policy at runtime, after the boot check.
  If eviction then removes an `e:` key but not its member, an append under that id adds a second
  member. The duplicate-id check of § 6.4 then fails the read of that set closed until the old
  member leaves the window. This is a fail-closed result, not a fail-open one. The runbook already
  requires `noeviction` (added at Stage 5, 2026-11-29).
- An `e:` key with no `b` field (a corrupt hash) on the append path: treat it as a missing old
  member in every set, count each, and fail nothing.

## 10. Decisions

- Q1 (Sven, 2026-11-28): option a, every set truncated. See § 6.4.
- Q2 (Sven, 2026-11-28): option a. If G1 fails with the new layout, the implementation stops after
  the perf run and reports the numbers to Sven before any further work.
- CONFIRM 1, 2, 3 (Sven, 2026-11-29): confirmed at Gate 1. A′ replaces A, the `l:` and `s:` keys
  stay on `v1:`, and the fallback order of § 6.5 holds.

## 11. Left to the builder

- The order of the Lua steps inside a script, as long as the result guards stay LAST (spec 2).
- The trait change for the settle missing count.
- The window event type without a verdict.
- How `ReadPlan::of` and the evaluator share the fallback rule, as long as the rule exists once.
