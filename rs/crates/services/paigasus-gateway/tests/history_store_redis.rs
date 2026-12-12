// SPDX-License-Identifier: Apache-2.0

//! `RedisSessionStore` against a real Redis (SMA-753). The whole contract suite runs once on
//! `redis:6.2-alpine` (the stated minimum) and once on `redis:7.4-alpine` (the version kind runs).
//! Each contract case also runs alone on its own 7.4 container, so a failure names its case.
//! Raw reads exec `redis-cli` in the container: `repo:redis-connect-single-site` bans a second
//! Rust Redis client.

mod support;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use paigasus_gateway::adapters::history::redis::{
    EvictionCheck, HISTORY_PREFIX, LINK_PREFIX, RedisSessionStore, call_link_key, decision_link_key, decode_event, event_key, history_key, mark_key, session_key, tools_key, tools_mark_key,
};
use paigasus_gateway::application::tool_history::ToolHistory;
use paigasus_gateway::domain::decision_log::OsEntropy;
use paigasus_gateway::domain::limits::{SystemClock, UnavailableKind};
use paigasus_gateway::domain::tool_history::{
    AppendCall, AppendReply, AppendRequest, CallEvent, EventVerdict, Histories, HistoryStoreError, LookupReply, LookupRequest, MAX_INDEXED_TOOLS, RETENTION_MS, ReadRequest, ReserveRequest,
    ResultEvent, Scope, SessionStore, SettleItem, SettleReply, SettleRequest, StoredEvent, WriteRequest,
};
use paigasus_gateway_core::{Basis, DecidedCall, Decision, DecisionContext, Format, ToolTurn, TurnFacts, parse_body};
use paigasus_kernel::tool_policy::history::{Fields, SetTool};
use support::history_contract::{self as contract, Harness};
use testcontainers_modules::redis::Redis;
use testcontainers_modules::testcontainers::ContainerAsync;
use testcontainers_modules::testcontainers::core::ExecCommand;
use uuid::Uuid;

struct RedisHarness {
    node: ContainerAsync<Redis>,
    url: String,
}

/// Reads the `e:` hash of every id in one call (a case can hold 10,000 events): per id the body `b`
/// and the verdict `v`, or `GONE` for a field that is absent. ARGV[1] is the `e:` key prefix, the
/// rest are the ids.
const EVENT_FIELDS_LUA: &str = "local out = {} for i = 2, #ARGV do local f = redis.call('HMGET', ARGV[1] .. ARGV[i], 'b', 'v') \
out[#out + 1] = f[1] or 'GONE' out[#out + 1] = f[2] or 'GONE' end return out";

const PTTL_LUA: &str = "local o = {} for i, k in ipairs(KEYS) do o[i] = redis.call('PTTL', k) end return o";

/// Replaces the body of one event in every `h:` set that holds it, at the same score. KEYS are the
/// `h:` keys, ARGV[1] is the `e:` key, ARGV[2] the new body.
const PUT_BODY_LUA: &str = "local old = redis.call('HGET', ARGV[1], 'b') if not old then return 0 end local n = 0 \
for _, key in ipairs(KEYS) do local score = redis.call('ZSCORE', key, old) \
if score then redis.call('ZREM', key, old) redis.call('ZADD', key, score, ARGV[2]) n = n + 1 end end return n";

/// True for a key of the two prefix forms: `v2` for `h:`, `t:`, `x:`, `e:`; `v1` for `l:`, `s:`.
fn key_form_ok(key: &str) -> bool {
    let on = |prefix: &str, kinds: &[&str]| key.strip_prefix(prefix).is_some_and(|rest| kinds.iter().any(|k| rest.starts_with(k)));
    on(HISTORY_PREFIX, &["h:", "t:", "x:", "e:"]) || on(LINK_PREFIX, &["l:", "s:"])
}

/// The event id in the body of a member.
fn member_id(member: &str) -> Uuid {
    let v: serde_json::Value = serde_json::from_str(member).expect("a member is a JSON body");
    v["id"].as_str().and_then(|id| Uuid::try_parse(id).ok()).expect("a body holds an id")
}

#[async_trait::async_trait]
impl Harness for RedisHarness {
    async fn store(&self) -> Arc<dyn SessionStore> {
        // A new store per call: one more replica on the same Redis.
        Arc::new(RedisSessionStore::connect(&self.url).await.expect("connect to the test Redis"))
    }

    /// The sorted set decides presence. Its member is the body: it must equal `e:b` (I1), and its
    /// score must equal the body `ts`. A member whose `e:` key is gone is skipped, as the memory
    /// harness does.
    async fn events(&self, org: Uuid, scope: Scope, scope_id: &str, tool: &str) -> Vec<StoredEvent> {
        let key = history_key(org, scope, scope_id, tool);
        let out = redis_cli(&self.node, &["ZRANGE", &key, "0", "-1", "WITHSCORES"]).await;
        let lines: Vec<&str> = if out.is_empty() { Vec::new() } else { out.lines().collect() };
        assert_eq!(lines.len() % 2, 0, "a member and a score per entry");
        let members: Vec<(&str, u64)> = lines.chunks(2).map(|p| (p[0], p[1].parse().expect("an integer score"))).collect();
        if members.is_empty() {
            return Vec::new();
        }
        let ids: Vec<String> = members.iter().map(|(m, _)| member_id(m).to_string()).collect();
        let prefix = event_key(org, Uuid::nil()).trim_end_matches(&Uuid::nil().to_string()).to_string();
        let mut args = vec!["EVAL", EVENT_FIELDS_LUA, "0", prefix.as_str()];
        args.extend(ids.iter().map(String::as_str));
        let fields = redis_cli(&self.node, &args).await;
        let fields: Vec<&str> = fields.lines().collect();
        assert_eq!(fields.len(), 2 * members.len(), "a body and a verdict per member");
        let mut events = Vec::new();
        for (n, (member, score)) in members.iter().enumerate() {
            let (b, v) = (fields[2 * n], fields[2 * n + 1]);
            if b == "GONE" {
                continue;
            }
            assert_eq!(*member, b, "the member is the body of its e: key (I1)");
            let event = decode_event(&[("b".to_string(), b.to_string()), ("v".to_string(), v.to_string())]).expect("a stored body decodes");
            assert_eq!(event.ts_ms, *score, "the score is the event time");
            events.push(event);
        }
        events
    }

    async fn ttls_ms(&self, org: Uuid, _now_ms: u64) -> Vec<Option<u64>> {
        let pattern = format!("paigasus:gateway:history:*{org}*");
        let out = redis_cli(&self.node, &["--scan", "--pattern", &pattern]).await;
        let keys: Vec<&str> = out.lines().filter(|l| !l.is_empty()).collect();
        // A line that is not a key (an error text, a banner) would make the PTTL read test nothing.
        for k in &keys {
            assert!(key_form_ok(k), "a scanned line is not a history key of a known form: {k:?}");
        }
        if keys.is_empty() {
            return Vec::new();
        }
        let count = keys.len().to_string();
        let mut args = vec!["EVAL", PTTL_LUA, &count];
        args.extend(keys.iter().copied());
        let out = redis_cli(&self.node, &args).await;
        out.lines()
            .filter_map(|l| match l.parse::<i64>().expect("an integer PTTL") {
                -2 => None,
                -1 => Some(None),
                ms => Some(Some(u64::try_from(ms).expect("a positive PTTL"))),
            })
            .collect()
    }

    /// Writes the body into `e:b` and into the member of every set that holds the event, at the same
    /// score, so the two stay equal (I1).
    async fn put_raw_body(&self, org: Uuid, id: Uuid, body: &str) {
        let pattern = format!("{HISTORY_PREFIX}h:{org}:*");
        let found = redis_cli(&self.node, &["--scan", "--pattern", &pattern]).await;
        let hkeys: Vec<&str> = found.lines().filter(|l| !l.is_empty()).collect();
        let ekey = event_key(org, id);
        let count = hkeys.len().to_string();
        let mut args = vec!["EVAL", PUT_BODY_LUA, count.as_str()];
        args.extend(hkeys.iter().copied());
        args.push(ekey.as_str());
        args.push(body);
        let rewritten: u64 = redis_cli(&self.node, &args).await.parse().expect("the script returns a count");
        assert!(rewritten >= 1, "PUT_BODY_LUA rewrote no member of the event");
        // `HSET` answers 0 when it replaces a field: the event exists.
        assert_eq!(redis_cli(&self.node, &["HSET", &ekey, "b", body]).await, "0", "the event exists");
    }

    async fn drop_body(&self, org: Uuid, id: Uuid) {
        assert_eq!(redis_cli(&self.node, &["DEL", &event_key(org, id)]).await, "1", "the event exists");
    }
}

/// The last line that `redis_cli` adds: the exit status of `redis-cli`.
const RC_MARK: &str = "redis-cli-rc=";

/// Runs `redis-cli <args>` INSIDE the container and returns its trimmed stdout. The exit status
/// comes from a last line that `sh` prints, not from `ExecResult::exit_code`: that future holds a
/// `&ExecResult`, which is not `Sync`, so it cannot run inside the `Send` futures of `Harness`.
async fn redis_cli(node: &ContainerAsync<Redis>, args: &[&str]) -> String {
    let script = format!("redis-cli \"$@\"; echo \"{RC_MARK}$?\"");
    let mut argv = vec!["sh", "-c", script.as_str(), "sh"];
    argv.extend_from_slice(args);
    let mut result = node.exec(ExecCommand::new(argv)).await.expect("exec redis-cli in the test container");
    let out = String::from_utf8(result.stdout_to_vec().await.expect("redis-cli stdout")).expect("redis-cli output is utf-8");
    let out = out.trim_end();
    let (body, rc) = out.rsplit_once(RC_MARK).expect("the exit status line");
    assert_eq!(rc, "0", "redis-cli failed (exit {rc})");
    body.trim().to_string()
}

async fn harness(tag: &str, what: &str) -> Option<RedisHarness> {
    let (node, url) = paigasus_test_docker::start_redis_image_or_skip(tag, what).await?;
    Some(RedisHarness { node, url })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_contract_suite_passes_on_redis_6_2() {
    let Some(h) = harness("6.2-alpine", "history_store_redis contract 6.2").await else {
        return;
    };
    contract::run_all(&h).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_contract_suite_passes_on_redis_7_4() {
    let Some(h) = harness("7.4-alpine", "history_store_redis contract 7.4").await else {
        return;
    };
    contract::run_all(&h).await;
}

/// One test per contract case, each on its own 7.4 container.
macro_rules! contract_cases {
    ($($case:ident),* $(,)?) => {
        $(
            #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
            async fn $case() {
                let Some(h) = harness("7.4-alpine", concat!("history_store_redis ", stringify!($case))).await else {
                    return;
                };
                contract::$case(&h).await;
            }
        )*
    };
}

contract_cases!(
    an_observed_result_is_linked_by_event_id_without_a_call_id,
    an_old_body_without_o_reads_as_not_observed,
    a_reserve_appends_one_pending_event_per_history,
    a_caller_without_a_key_writes_the_principal_history_once,
    the_split_by_tool_keeps_other_tools,
    retention_trims_only_events_older_than_25_hours,
    the_cap_keeps_the_newest_10_000_events_per_tool,
    the_truncated_flag_needs_a_lost_event_inside_the_window,
    settle_sets_the_verdict_and_writes_the_call_link,
    settle_twice_is_idempotent,
    a_settle_of_an_event_whose_body_is_gone_counts_it_missing,
    a_settle_counts_a_gone_event_once_not_once_per_link,
    a_deny_settle_writes_no_call_link,
    a_lost_settle_leaves_the_event_pending_and_no_call_link,
    a_settle_for_an_unknown_event_writes_nothing,
    the_reserve_writes_decision_links,
    links_are_isolated_per_principal_and_org,
    a_result_event_is_written_once_per_call_id,
    a_write_without_results_and_without_turn_writes_nothing,
    touch_keeps_the_latest_activity_and_the_highest_turn,
    a_future_event_survives_a_reserve_with_an_older_clock,
    every_written_key_expires_after_the_retention,
    append_writes_an_allowed_event_and_its_call_link,
    a_local_shell_settle_links_the_item_id_too,
    concurrent_reserves_all_land,
    a_cap_trim_in_the_principal_history_keeps_the_event_in_its_session_history,
    a_cut_of_two_flagged_events_gives_one_truncated_entry_per_scope_and_tool,
    a_reserve_on_a_new_session_writes_its_state,
    a_reserve_with_a_lower_turn_does_not_lower_the_turn,
    an_append_on_a_new_session_writes_its_state,
    a_second_allow_settle_of_a_call_id_relinks_it_to_the_new_event,
    the_first_settle_wins,
    a_repeated_settle_of_the_same_event_keeps_result_written,
    a_result_for_a_call_event_that_is_gone_writes_nothing,
    a_result_for_a_denied_call_event_writes_nothing,
    a_later_allow_settle_of_a_denied_event_writes_no_call_link,
    a_local_shell_result_under_both_aliases_is_written_once,
    a_relink_between_lookup_and_write_marks_the_original_event,
    a_reserved_event_keeps_its_fields_and_key_id,
    an_unparsed_call_is_stored_as_unparsed,
    a_pr1_body_reads_as_no_fields,
    a_result_event_copies_the_fields_of_its_call,
    the_reserve_writes_the_call_links_of_each_call,
    the_reserve_keeps_a_link_of_another_event,
    a_deny_settle_deletes_only_its_own_link,
    an_allow_settle_relinks_a_reused_call_id,
    an_appended_denied_call_counts_and_writes_no_link,
    an_append_under_a_reserved_id_keeps_one_event,
    a_denied_append_under_a_reserved_id_deletes_its_own_link,
    a_result_copies_the_exact_fields_of_an_adversarial_call,
    an_append_under_a_reserved_id_rewrites_its_one_member,
    an_append_under_a_reserved_id_after_a_cap_trim_adds_no_member,
    a_late_reserve_after_a_deny_append_keeps_one_member_and_writes_no_call_link,
    a_late_reserve_after_an_allow_append_keeps_its_verdict_and_link,
    a_rewrite_finds_the_member_of_an_adversarial_tool_name,
    a_repeated_id_in_one_batch_leaves_one_member,
    the_window_returns_the_events_of_each_requested_set_in_order,
    the_window_includes_future_events_and_the_pending_events_of_this_hold,
    an_every_tool_read_returns_the_events_of_every_indexed_tool,
    a_cap_trim_writes_a_mark_that_a_later_read_of_that_set_returns,
    the_mark_keeps_the_larger_value,
    a_read_over_64_sets_truncates_every_set,
    a_read_over_20_000_events_truncates_every_set,
    an_early_stop_still_writes_the_events_of_the_hold,
    a_tool_past_256_in_the_index_marks_every_tool,
    a_window_read_returns_an_event_whose_body_is_gone,
);

/// A3: a member that does not decode, a member whose time is before the window, or two members of
/// one id in one set fail the read closed (a decode error). Each case runs on a fresh set.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_member_that_does_not_decode_or_repeats_an_id_fails_the_window_read_on_redis() {
    let Some(h) = harness("7.4-alpine", "history_store_redis a bad member fails the read").await else {
        return;
    };
    const NOW: u64 = 1_700_000_000_000;
    let store = h.store().await;
    let (org, session) = (Uuid::from_u128(0x0190_a1e5_0000_7000_8000_0000_0019_0b01), Uuid::from_u128(0x0190_a1e5_0000_7000_8000_0000_0019_0b02));
    let histories = Histories {
        org,
        principal: "prn:pgs:iam:::principal/t19b".into(),
        key: None,
        session,
    };
    let call = |n: u128| CallEvent {
        id: Uuid::from_u128(0x0190_a1e5_0000_7000_8000_0000_0019_0c00 + n),
        tool: "send".into(),
        call_id: None,
        item_id: None,
        fields: Fields::Unparsed,
        key: None,
    };
    let reserve = |calls: Vec<CallEvent>, read: Option<ReadRequest>| ReserveRequest {
        histories: histories.clone(),
        turn: 1,
        calls,
        now_ms: NOW,
        read,
    };
    let read = || ReadRequest {
        from_ms: NOW - 100,
        sets: vec![(Scope::Session, SetTool::Tool("send".into()))],
    };
    let (a, b) = (call(1), call(2));
    store.reserve(&reserve(vec![a.clone(), b.clone()], None)).await.expect("the seed reserve");
    let clean = || async {
        let reply = store.reserve(&reserve(Vec::new(), Some(read()))).await.expect("a clean read");
        reply.window[0].events.iter().map(|e| (e.id, e.ts_ms)).collect::<Vec<_>>()
    };
    assert_eq!(clean().await, vec![(a.id, NOW), (b.id, NOW)]);

    let decode = |r: Result<AppendReply, HistoryStoreError>| matches!(r, Err(HistoryStoreError::Unavailable { kind: UnavailableKind::Decode, .. }));
    let set_key = history_key(org, Scope::Session, &session.to_string(), "send");
    let (aid, cid) = (a.id, call(3).id);
    let cases = [
        ("a member that is not json", "not json".to_string()),
        (
            "a member with a time before the window",
            format!(r#"{{"v":1,"id":"{cid}","ts":{},"k":"request","t":"send","b":1}}"#, NOW - 1_000),
        ),
        ("a second member of the id of a", format!(r#"{{"v":1,"id":"{aid}","ts":{NOW},"k":"response","t":"send","b":1}}"#)),
    ];
    for (case, member) in cases {
        assert_eq!(redis_cli(&h.node, &["ZADD", &set_key, &NOW.to_string(), &member]).await, "1", "{case}: the raw member is new");
        assert!(decode(store.reserve(&reserve(Vec::new(), Some(read()))).await), "{case}");
        assert_eq!(redis_cli(&h.node, &["ZREM", &set_key, &member]).await, "1", "{case}: the raw member is removed");
        assert_eq!(clean().await.len(), 2, "{case}: the read is clean again");
    }
}

/// The histories of one completion case: three sets (session, principal, key) of the tool `send`.
fn completion_histories(n: u128) -> Histories {
    Histories {
        org: Uuid::from_u128(0x0190_a1e5_0000_7000_8000_0000_0020_0000 + n),
        principal: format!("prn:pgs:iam:::principal/t20-{n}"),
        key: Some(format!("key-t20-{n}")),
        session: Uuid::from_u128(0x0190_a1e5_0000_7000_8000_0000_0020_1000 + n),
    }
}

/// The `h:` keys of the tool `send` in the three histories.
fn completion_sets(hs: &Histories) -> Vec<String> {
    vec![
        history_key(hs.org, Scope::Session, &hs.session.to_string(), "send"),
        history_key(hs.org, Scope::Principal, &hs.principal, "send"),
        history_key(hs.org, Scope::Key, hs.key.as_deref().expect("a key"), "send"),
    ]
}

/// Every member of a set with its score, in order.
async fn members_of(node: &ContainerAsync<Redis>, key: &str) -> Vec<(String, String)> {
    let out = redis_cli(node, &["ZRANGE", key, "0", "-1", "WITHSCORES"]).await;
    let lines: Vec<&str> = if out.is_empty() { Vec::new() } else { out.lines().collect() };
    lines.chunks(2).map(|p| (p[0].to_string(), p[1].to_string())).collect()
}

/// An unparsed call body of the tool `send`, in the form of `encode_body`.
fn send_body(id: Uuid, ts_ms: u64) -> String {
    format!(r#"{{"v":1,"id":"{id}","ts":{ts_ms},"k":"request","t":"send","b":1}}"#)
}

fn send_call(id: Uuid) -> CallEvent {
    CallEvent {
        id,
        tool: "send".into(),
        call_id: None,
        item_id: None,
        fields: Fields::Unparsed,
        key: None,
    }
}

fn send_append(hs: &Histories, id: Uuid, verdict: EventVerdict, now_ms: u64) -> AppendRequest {
    AppendRequest {
        histories: hs.clone(),
        turn: 1,
        calls: vec![AppendCall {
            id,
            tool: "send".into(),
            verdict,
            call_id: None,
            item_id: None,
            fields: Fields::Unparsed,
            key: None,
        }],
        now_ms,
    }
}

fn send_reserve(hs: &Histories, id: Uuid, now_ms: u64) -> ReserveRequest {
    ReserveRequest {
        histories: hs.clone(),
        turn: 1,
        calls: vec![send_call(id)],
        now_ms,
        read: None,
    }
}

/// Writes an `e:` hash with `b` and `v` and no `w`, and no member: the state that a script leaves
/// when it stops after the `HSET` of the event and before its `ZADD`.
async fn put_partial_event(node: &ContainerAsync<Redis>, org: Uuid, id: Uuid, body: &str) {
    assert_eq!(redis_cli(node, &["HSET", &event_key(org, id), "b", body, "v", "pending"]).await, "2");
}

/// Fix 1 (a): a reserve of an event that an earlier script left without members adds the stored
/// body to each set, at the time of that body, counts no missing copy, and writes `w`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reserve_completes_an_event_that_an_earlier_script_left_without_members() {
    let Some(h) = harness("7.4-alpine", "history_store_redis a reserve completes a partial event").await else {
        return;
    };
    const NOW: u64 = 1_700_000_000_000;
    let store = h.store().await;
    let hs = completion_histories(1);
    let id = Uuid::from_u128(0x0190_a1e5_0000_7000_8000_0000_0020_2001);
    let stored = send_body(id, NOW - 10);
    put_partial_event(&h.node, hs.org, id, &stored).await;
    let reply = store.reserve(&send_reserve(&hs, id, NOW)).await.expect("the retry reserve");
    assert_eq!(reply.missing_bodies, 0, "a completion counts no missing copy");
    for key in completion_sets(&hs) {
        assert_eq!(members_of(&h.node, &key).await, vec![(stored.clone(), (NOW - 10).to_string())], "{key}");
    }
    let ekey = event_key(hs.org, id);
    assert_eq!(redis_cli(&h.node, &["HGET", &ekey, "b"]).await, stored, "the body stays");
    assert_eq!(redis_cli(&h.node, &["HGET", &ekey, "w"]).await, "1", "the event is complete");
}

/// Fix 1 (b): an append under the id of such an event writes one member per set with the new body
/// and the new score, and counts no missing copy.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_append_completes_an_event_that_an_earlier_script_left_without_members() {
    let Some(h) = harness("7.4-alpine", "history_store_redis an append completes a partial event").await else {
        return;
    };
    const NOW: u64 = 1_700_000_000_000;
    let store = h.store().await;
    let hs = completion_histories(2);
    let id = Uuid::from_u128(0x0190_a1e5_0000_7000_8000_0000_0020_2002);
    put_partial_event(&h.node, hs.org, id, &send_body(id, NOW - 10)).await;
    let reply = store.append(&send_append(&hs, id, EventVerdict::Allow, NOW)).await.expect("the append");
    assert_eq!(reply.missing_bodies, 0, "a completion counts no missing copy");
    let ekey = event_key(hs.org, id);
    let body = redis_cli(&h.node, &["HGET", &ekey, "b"]).await;
    assert_eq!(member_id(&body), id);
    assert!(body.contains(&format!(r#""ts":{NOW}"#)), "the body has the new time: {body}");
    for key in completion_sets(&hs) {
        assert_eq!(members_of(&h.node, &key).await, vec![(body.clone(), NOW.to_string())], "{key}");
    }
    assert_eq!(redis_cli(&h.node, &["HGET", &ekey, "w"]).await, "1", "the event is complete");
}

/// Fix 1, with the key type guard. A WRONGTYPE session set used to stop a real script after the
/// `HSET` of the event and before its `ZADD`. Now the guard stops the script before its first
/// write: the reserve and the append fail, and no key changes (no `e:` key, no member, no link,
/// no session). After the bad key is deleted, a retry writes the full event with `w`, for a reserve
/// and for an append. The raw `e:` tests above cover the completion logic only. They do not cover the write order of
/// the script. The unit test `the_completion_field_is_written_after_every_other_event_write` in
/// `redis.rs` covers that order.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_wrong_type_set_stops_the_script_with_no_write_and_a_retry_writes_the_event() {
    let Some(h) = harness("7.4-alpine", "history_store_redis a wrong-type set writes nothing").await else {
        return;
    };
    const NOW: u64 = 1_700_000_000_000;
    let store = h.store().await;
    let hs = completion_histories(3);
    let sets = completion_sets(&hs);
    let (rid, aid) = (Uuid::from_u128(0x0190_a1e5_0000_7000_8000_0000_0020_2003), Uuid::from_u128(0x0190_a1e5_0000_7000_8000_0000_0020_2004));
    assert_eq!(redis_cli(&h.node, &["SET", &sets[0], "not a sorted set"]).await, "OK");
    let before = snapshot(&h.node, hs.org).await;
    assert_eq!(before.len(), 1, "only the bad key exists: {before:?}");
    assert_type_error("the reserve", store.reserve(&send_reserve(&hs, rid, NOW - 20)).await, &sets[0], "string", "zset");
    assert_type_error("the append", store.append(&send_append(&hs, aid, EventVerdict::Allow, NOW - 5)).await, &sets[0], "string", "zset");
    assert_unchanged("the stopped scripts", &before, &snapshot(&h.node, hs.org).await);
    for id in [rid, aid] {
        assert_eq!(redis_cli(&h.node, &["EXISTS", &event_key(hs.org, id)]).await, "0", "the guard ran before the HSET");
    }
    assert_eq!(redis_cli(&h.node, &["DEL", &sets[0]]).await, "1");

    assert_eq!(store.reserve(&send_reserve(&hs, rid, NOW - 10)).await.expect("the retry reserve").missing_bodies, 0);
    assert_eq!(store.append(&send_append(&hs, aid, EventVerdict::Allow, NOW)).await.expect("the retry append").missing_bodies, 0);
    let abody = redis_cli(&h.node, &["HGET", &event_key(hs.org, aid), "b"]).await;
    for key in &sets {
        let got = members_of(&h.node, key).await;
        let ids: Vec<Uuid> = got.iter().map(|(m, _)| member_id(m)).collect();
        assert_eq!(ids, vec![rid, aid], "{key}: one member per event");
        assert_eq!(got[0], (send_body(rid, NOW - 10), (NOW - 10).to_string()), "{key}: the reserve body of the retry");
        assert_eq!(got[1], (abody.clone(), NOW.to_string()), "{key}: the new append body");
    }
    for id in [rid, aid] {
        assert_eq!(redis_cli(&h.node, &["HGET", &event_key(hs.org, id), "w"]).await, "1");
    }
}

/// Fix 1 (c): a complete reserve writes `w`, so the A2 rule still holds: an append after a trim
/// of one copy counts it missing and adds no member there.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_complete_event_keeps_the_a2_rule_after_a_trim() {
    let Some(h) = harness("7.4-alpine", "history_store_redis a complete event keeps A2").await else {
        return;
    };
    const NOW: u64 = 1_700_000_000_000;
    let store = h.store().await;
    let hs = completion_histories(4);
    let sets = completion_sets(&hs);
    let id = Uuid::from_u128(0x0190_a1e5_0000_7000_8000_0000_0020_2005);
    store.reserve(&send_reserve(&hs, id, NOW - 10)).await.expect("the reserve");
    let ekey = event_key(hs.org, id);
    assert_eq!(redis_cli(&h.node, &["HGET", &ekey, "w"]).await, "1", "a complete reserve writes w");
    let body = redis_cli(&h.node, &["HGET", &ekey, "b"]).await;
    assert_eq!(redis_cli(&h.node, &["ZREM", &sets[1], &body]).await, "1", "a trim of the principal copy");
    let reply = store.append(&send_append(&hs, id, EventVerdict::Deny, NOW)).await.expect("the append");
    assert_eq!(reply.missing_bodies, 1, "A2: the trimmed copy counts");
    assert!(members_of(&h.node, &sets[1]).await.is_empty(), "A2: no member comes back");
    for key in [&sets[0], &sets[2]] {
        let got = members_of(&h.node, key).await;
        assert_eq!(got.len(), 1, "{key}");
        assert_eq!((member_id(&got[0].0), got[0].1.clone()), (id, NOW.to_string()), "{key}");
    }
}

/// A mark that is a string and not a number is a corrupt mark. The script replaces it with the
/// time of the script plus the retention, because the corrupt mark lost its boundary. It goes on.
/// It must not stop after the trim and the `ZADD`, before `w`: that would leave a
/// partial event. Here the `t:` index of the principal is full, so the append of a new tool raises
/// the every-tool mark, and that mark holds text.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_mark_that_is_not_a_number_is_replaced_by_a_mark_past_the_retention_and_the_event_is_complete() {
    let Some(h) = harness("7.4-alpine", "history_store_redis a non-numeric mark is replaced").await else {
        return;
    };
    const NOW: u64 = 1_700_000_000_000;
    let store = h.store().await;
    let hs = completion_histories(5);
    let sets = completion_sets(&hs);
    let id = Uuid::from_u128(0x0190_a1e5_0000_7000_8000_0000_0020_2006);
    let tkey = tools_key(hs.org, Scope::Principal, &hs.principal);
    let xkey = tools_mark_key(hs.org, Scope::Principal, &hs.principal);
    let digests: Vec<String> = (0..MAX_INDEXED_TOOLS).map(|n| format!("filler-{n}")).collect();
    let mut args: Vec<&str> = vec!["SADD", &tkey];
    args.extend(digests.iter().map(String::as_str));
    assert_eq!(redis_cli(&h.node, &args).await, MAX_INDEXED_TOOLS.to_string());
    assert_eq!(redis_cli(&h.node, &["SET", &xkey, "not a number"]).await, "OK");
    store.append(&send_append(&hs, id, EventVerdict::Allow, NOW)).await.expect("the append replaces the bad mark");
    let mark = redis_cli(&h.node, &["GET", &xkey]).await;
    assert_eq!(mark.parse::<u64>().ok(), Some(NOW + RETENTION_MS), "the mark is past the retention: {mark}");
    let ekey = event_key(hs.org, id);
    assert_eq!(redis_cli(&h.node, &["HGET", &ekey, "w"]).await, "1", "the event is complete");
    let body = redis_cli(&h.node, &["HGET", &ekey, "b"]).await;
    for key in &sets {
        assert_eq!(members_of(&h.node, key).await, vec![(body.clone(), NOW.to_string())], "{key}");
    }
}

/// The cap trim raises the mark of its tool (`ZPOPMIN`, then `raise_mark`). A stored mark that is
/// not a number is replaced there, and the script goes on to `w`. The principal set is over its cap
/// by one, so the append pops the lowest member.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_mark_that_is_not_a_number_is_replaced_by_a_mark_past_the_retention_at_a_cap_trim_and_the_event_is_complete() {
    let Some(h) = harness("7.4-alpine", "history_store_redis a cap trim replaces a non-numeric mark").await else {
        return;
    };
    const NOW: u64 = 1_700_000_000_000;
    let store = h.store().await;
    let hs = completion_histories(8);
    let sets = completion_sets(&hs);
    let id = Uuid::from_u128(0x0190_a1e5_0000_7000_8000_0000_0020_2008);
    let cap = paigasus_gateway::domain::tool_history::MAX_EVENTS_PER_TOOL;
    let mark_key = mark_key(hs.org, Scope::Principal, &hs.principal, "send");
    // Scores NOW-100000+1 ..= NOW-100000+cap: inside the retention, below the new event.
    let base = (NOW - 100_000).to_string();
    let fill = "for i = 1, tonumber(ARGV[2]) do redis.call('ZADD', KEYS[1], tonumber(ARGV[1]) + i, 'filler-' .. i) end return 1";
    assert_eq!(redis_cli(&h.node, &["EVAL", fill, "1", &sets[1], &base, &cap.to_string()]).await, "1");
    assert_eq!(redis_cli(&h.node, &["SET", &mark_key, "not a number"]).await, "OK");
    store.append(&send_append(&hs, id, EventVerdict::Allow, NOW)).await.expect("the append replaces the bad mark");
    // The popped score is NOW - 100_000 + 1. The time past the retention is larger, so it is the mark.
    let mark = redis_cli(&h.node, &["GET", &mark_key]).await;
    assert_eq!(mark.parse::<u64>().ok(), Some(NOW + RETENTION_MS), "the mark is past the retention, not the popped score: {mark}");
    let ekey = event_key(hs.org, id);
    assert_eq!(redis_cli(&h.node, &["HGET", &ekey, "w"]).await, "1", "the event is complete");
    let principal = members_of(&h.node, &sets[1]).await;
    assert_eq!(principal.len(), cap, "the set is at its cap");
    assert!(principal.iter().all(|(m, _)| m != "filler-1"), "the popped member does not come back");
    let body = redis_cli(&h.node, &["HGET", &ekey, "b"]).await;
    for key in &sets {
        assert!(members_of(&h.node, key).await.contains(&(body.clone(), NOW.to_string())), "{key}");
    }
}

/// A corrupt mark lost its truncation boundary. The cap trim must not write the popped score
/// then: a trim at a lower score would LOWER the boundary under an earlier, higher trim. Here a
/// trim at S1 sets the mark. The mark is then corrupted. A later trim pops a lower score S2. The
/// mark must be the script time plus the retention, and a window read that starts between S2 and S1 must read as
/// truncated (`mark_ms >= from`), because events above S2 were removed by the first trim.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_corrupt_mark_never_lowers_the_boundary_of_an_earlier_trim() {
    let Some(h) = harness("7.4-alpine", "history_store_redis a corrupt mark keeps the boundary").await else {
        return;
    };
    const NOW: u64 = 1_700_000_000_000;
    let store = h.store().await;
    let hs = completion_histories(10);
    let sets = completion_sets(&hs);
    let cap = paigasus_gateway::domain::tool_history::MAX_EVENTS_PER_TOOL;
    let mark_key = mark_key(hs.org, Scope::Principal, &hs.principal, "send");
    let (first, second) = (Uuid::from_u128(0x0190_a1e5_0000_7000_8000_0000_0020_2011), Uuid::from_u128(0x0190_a1e5_0000_7000_8000_0000_0020_2012));
    // Trim 1: the set holds `cap` members at NOW-50000+1 ..= NOW-50000+cap. The append pops S1.
    let s1 = NOW - 50_000 + 1;
    let fill = "for i = 1, tonumber(ARGV[2]) do redis.call('ZADD', KEYS[1], tonumber(ARGV[1]) + i, 'filler-' .. i) end return 1";
    let base = (NOW - 50_000).to_string();
    assert_eq!(redis_cli(&h.node, &["EVAL", fill, "1", &sets[1], &base, &cap.to_string()]).await, "1");
    store.append(&send_append(&hs, first, EventVerdict::Allow, NOW)).await.expect("the first trim");
    let mark: u64 = redis_cli(&h.node, &["GET", &mark_key]).await.parse().expect("a number");
    assert_eq!(mark, s1, "the first trim sets the mark to S1");
    // An outside write corrupts the mark. The set gets a member below S1 and room for it.
    assert_eq!(redis_cli(&h.node, &["SET", &mark_key, "not a number"]).await, "OK");
    let s2 = NOW - 90_000;
    assert_eq!(redis_cli(&h.node, &["ZREM", &sets[1], "filler-2"]).await, "1");
    assert_eq!(redis_cli(&h.node, &["ZADD", &sets[1], &s2.to_string(), "old"]).await, "1");
    // Trim 2: the append pops `old` (S2 < S1).
    let later = NOW + 1_000;
    store.append(&send_append(&hs, second, EventVerdict::Allow, later)).await.expect("the second trim");
    assert!(!members_of(&h.node, &sets[1]).await.iter().any(|(m, _)| m == "old"), "the trim popped S2");
    let mark: u64 = redis_cli(&h.node, &["GET", &mark_key]).await.parse().expect("a number");
    assert!(mark >= s1, "the mark {mark} is not below S1 {s1}");
    assert_eq!(mark, later + RETENTION_MS, "the mark is the script time plus the retention");
    // The fillers are not event bodies: remove them so that the read can decode the set.
    let (lo, hi) = ((NOW - 60_000).to_string(), (NOW - 1).to_string());
    redis_cli(&h.node, &["ZREMRANGEBYSCORE", &sets[1], &lo, &hi]).await;
    // A window that starts between S2 and S1 must read as truncated.
    let read = ReserveRequest {
        read: Some(ReadRequest {
            from_ms: NOW - 70_000,
            sets: vec![(Scope::Principal, SetTool::Tool("send".into()))],
        }),
        ..send_reserve(&hs, Uuid::from_u128(0x0190_a1e5_0000_7000_8000_0000_0020_2013), later + 1_000)
    };
    let reply = store.reserve(&read).await.expect("the window read");
    // The evaluator reads a set as truncated when its mark is at or above the window start.
    let from = NOW - 70_000;
    assert_eq!(reply.window.len(), 1);
    assert!(reply.window[0].mark_ms.is_some_and(|m| m >= from), "truncated: {:?}", reply.window[0].mark_ms);
}

/// A replica with a slow clock must not set a corrupt mark too low. A trim at S1 sets the mark. The
/// mark is then corrupted. An append whose request time is BELOW S1 pops a lower score S2. The mark
/// must be at least S1: it is the request time plus the retention. A window read that starts
/// between S2 and S1 must read as truncated (`mark_ms >= from`).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_corrupt_mark_under_a_lagging_clock_still_covers_an_earlier_trim() {
    let Some(h) = harness("7.4-alpine", "history_store_redis a corrupt mark under a lagging clock").await else {
        return;
    };
    const NOW: u64 = 1_700_000_000_000;
    let store = h.store().await;
    let hs = completion_histories(10);
    let sets = completion_sets(&hs);
    let cap = paigasus_gateway::domain::tool_history::MAX_EVENTS_PER_TOOL;
    let mark_key = mark_key(hs.org, Scope::Principal, &hs.principal, "send");
    let (first, second) = (Uuid::from_u128(0x0190_a1e5_0000_7000_8000_0000_0020_2021), Uuid::from_u128(0x0190_a1e5_0000_7000_8000_0000_0020_2022));
    // Trim 1: the set holds `cap` members at NOW-50000+1 ..= NOW-50000+cap. The append pops S1.
    let s1 = NOW - 50_000 + 1;
    let fill = "for i = 1, tonumber(ARGV[2]) do redis.call('ZADD', KEYS[1], tonumber(ARGV[1]) + i, 'filler-' .. i) end return 1";
    let base = (NOW - 50_000).to_string();
    assert_eq!(redis_cli(&h.node, &["EVAL", fill, "1", &sets[1], &base, &cap.to_string()]).await, "1");
    store.append(&send_append(&hs, first, EventVerdict::Allow, NOW)).await.expect("the first trim");
    let mark: u64 = redis_cli(&h.node, &["GET", &mark_key]).await.parse().expect("a number");
    assert_eq!(mark, s1, "the first trim sets the mark to S1");
    // An outside write corrupts the mark. The set gets a member below S1 and room for it.
    assert_eq!(redis_cli(&h.node, &["SET", &mark_key, "not a number"]).await, "OK");
    let s2 = NOW - 90_000;
    assert_eq!(redis_cli(&h.node, &["ZREM", &sets[1], "filler-2"]).await, "1");
    assert_eq!(redis_cli(&h.node, &["ZADD", &sets[1], &s2.to_string(), "old"]).await, "1");
    // Trim 2: the append pops `old` (S2 < S1).
    // The request time is below S1 (NOW - 49_999): a lagging clock.
    let later = NOW - 60_000;
    assert!(later < s1, "the clock lags");
    store.append(&send_append(&hs, second, EventVerdict::Allow, later)).await.expect("the second trim");
    assert!(!members_of(&h.node, &sets[1]).await.iter().any(|(m, _)| m == "old"), "the trim popped S2");
    let mark: u64 = redis_cli(&h.node, &["GET", &mark_key]).await.parse().expect("a number");
    assert!(mark >= s1, "the mark {mark} is not below S1 {s1}");
    assert_eq!(mark, later + RETENTION_MS, "the mark is the request time plus the retention");
    // The fillers are not event bodies: remove them so that the read can decode the set.
    let (lo, hi) = ((NOW - 50_000).to_string(), (NOW - 1).to_string());
    redis_cli(&h.node, &["ZREMRANGEBYSCORE", &sets[1], &lo, &hi]).await;
    // A window that starts between S2 and S1 must read as truncated.
    let read = ReserveRequest {
        read: Some(ReadRequest {
            from_ms: NOW - 70_000,
            sets: vec![(Scope::Principal, SetTool::Tool("send".into()))],
        }),
        ..send_reserve(&hs, Uuid::from_u128(0x0190_a1e5_0000_7000_8000_0000_0020_2023), later + 1_000)
    };
    let reply = store.reserve(&read).await.expect("the window read");
    // The evaluator reads a set as truncated when its mark is at or above the window start.
    let from = NOW - 70_000;
    assert_eq!(reply.window.len(), 1);
    assert!(reply.window[0].mark_ms.is_some_and(|m| m >= from), "truncated: {:?}", reply.window[0].mark_ms);
}

/// A truncation mark that is not a number makes the window read fail closed. It does not read as
/// no mark: that would make a read after a trim look complete. The error names the key only.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_mark_that_is_not_a_number_fails_the_window_read_closed() {
    let Some(h) = harness("7.4-alpine", "history_store_redis a non-numeric mark fails the read").await else {
        return;
    };
    const NOW: u64 = 1_700_000_000_000;
    let store = h.store().await;
    let hs = completion_histories(9);
    let id = Uuid::from_u128(0x0190_a1e5_0000_7000_8000_0000_0020_2009);
    store.append(&send_append(&hs, id, EventVerdict::Allow, NOW - 10)).await.expect("the first append");
    let read = |tool: SetTool| ReserveRequest {
        read: Some(ReadRequest {
            from_ms: NOW - 100,
            sets: vec![(Scope::Principal, tool)],
        }),
        ..send_reserve(&hs, Uuid::from_u128(0x0190_a1e5_0000_7000_8000_0000_0020_2010), NOW)
    };
    store.reserve(&read(SetTool::Every)).await.expect("the control read passes");
    for (case, key, tool) in [
        ("the every-tool mark", tools_mark_key(hs.org, Scope::Principal, &hs.principal), SetTool::Every),
        (
            "a per-tool mark that the every-tool read uses",
            mark_key(hs.org, Scope::Principal, &hs.principal, "send"),
            SetTool::Every,
        ),
        ("the mark of a one-tool read", mark_key(hs.org, Scope::Principal, &hs.principal, "send"), SetTool::Tool("send".into())),
    ] {
        assert_eq!(redis_cli(&h.node, &["SET", &key, "not a number"]).await, "OK", "{case}");
        match store.reserve(&read(tool)).await {
            Err(HistoryStoreError::Unavailable {
                kind: UnavailableKind::Server,
                detail,
            }) => {
                assert!(detail.contains("PGSKEYMARK") && detail.contains(&key), "{case}: {detail}");
                assert!(!detail.contains("send\""), "{case}: no body in the detail: {detail}");
            }
            other => panic!("{case}: expected the fail-closed error, got {other:?}"),
        }
        assert_eq!(redis_cli(&h.node, &["DEL", &key]).await, "1", "{case}");
    }
}

/// Every key of one org: its type, its content and its PTTL, as one JSON object. A hash and a set
/// are sorted, so two snapshots of the same state are equal. ARGV[1] is the `SCAN` pattern.
const SNAPSHOT_LUA: &str = "local out, cursor = {}, '0' repeat local r = redis.call('SCAN', cursor, 'MATCH', ARGV[1], 'COUNT', 1000) cursor = r[1] \
for _, key in ipairs(r[2]) do local t = redis.call('TYPE', key)['ok'] local c = {} \
if t == 'string' then c = {redis.call('GET', key)} \
elseif t == 'hash' then local f = redis.call('HGETALL', key) for i = 1, #f, 2 do c[#c + 1] = f[i] .. '=' .. f[i + 1] end table.sort(c) \
elseif t == 'set' then c = redis.call('SMEMBERS', key) table.sort(c) \
elseif t == 'zset' then c = redis.call('ZRANGE', key, 0, -1, 'WITHSCORES') \
else c = {'unknown type'} end \
out[key] = {t, c, redis.call('PTTL', key)} end until cursor == '0' return cjson.encode(out)";

/// Per key: (type, content, PTTL).
type Snapshot = BTreeMap<String, (String, serde_json::Value, i64)>;

async fn snapshot(node: &ContainerAsync<Redis>, org: Uuid) -> Snapshot {
    let out = redis_cli(node, &["EVAL", SNAPSHOT_LUA, "0", &format!("*{org}*")]).await;
    let v: serde_json::Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("the snapshot is JSON ({e}): {out}"));
    // cjson encodes an empty table as `{}`, so an empty snapshot is an object too.
    let keys = v.as_object().unwrap_or_else(|| panic!("the snapshot is not an object: {out}"));
    keys.iter()
        .map(|(k, e)| {
            let t = e[0].as_str().expect("a type").to_string();
            (k.clone(), (t, e[1].clone(), e[2].as_i64().expect("an integer PTTL")))
        })
        .collect()
}

/// The type and the content of each key, with no PTTL.
fn content(s: &Snapshot) -> BTreeMap<String, (String, serde_json::Value)> {
    s.iter().map(|(k, (t, c, _))| (k.clone(), (t.clone(), c.clone()))).collect()
}

/// No key is added, removed or changed, and no TTL is set or refreshed (a PTTL only goes down).
fn assert_unchanged(case: &str, before: &Snapshot, after: &Snapshot) {
    assert_eq!(content(after), content(before), "{case}: a key changed");
    for (key, (_, _, ttl)) in after {
        let old = before[key].2;
        let same = if old < 0 { *ttl == old } else { (0..=old).contains(ttl) };
        assert!(same, "{case}: the TTL of {key} changed from {old} to {ttl}");
    }
}

/// The call failed with the error of the key type guard. It is a server error, as every other
/// Redis command error, and its detail names the key and the two types.
fn assert_type_error<T: std::fmt::Debug>(case: &str, got: Result<T, HistoryStoreError>, key: &str, found: &str, want: &str) {
    match got {
        Err(HistoryStoreError::Unavailable {
            kind: UnavailableKind::Server,
            detail,
        }) => {
            assert!(detail.contains("PGSKEYTYPE"), "{case}: not the guard error: {detail}");
            assert!(detail.contains(key), "{case}: the detail does not name {key}: {detail}");
            assert!(detail.contains(&format!("is a {found}, not a {want}")), "{case}: the detail does not name the types: {detail}");
        }
        other => panic!("{case}: expected the key type error, got {other:?}"),
    }
}

/// Writes `key` with the type `kind`.
async fn plant(node: &ContainerAsync<Redis>, key: &str, kind: &str) {
    let args: Vec<&str> = match kind {
        "string" => vec!["SET", key, "planted"],
        "hash" => vec!["HSET", key, "planted", "1"],
        "set" => vec!["SADD", key, "planted"],
        "zset" => vec!["ZADD", key, "1", "planted"],
        _ => panic!("no such type {kind}"),
    };
    let out = redis_cli(node, &args).await;
    assert!(out == "OK" || out == "1", "plant {key} as a {kind}: {out}");
}

/// One script call of a guard case.
enum GuardOp {
    Reserve(ReserveRequest),
    Append(AppendRequest),
    Write(WriteRequest),
    Settle(SettleRequest),
}

async fn run_op(store: &dyn SessionStore, op: &GuardOp) -> Result<(), HistoryStoreError> {
    match op {
        GuardOp::Reserve(r) => store.reserve(r).await.map(|_| ()),
        GuardOp::Append(r) => store.append(r).await.map(|_| ()),
        GuardOp::Write(r) => store.write(r).await.map(|_| ()),
        GuardOp::Settle(r) => store.settle(r).await.map(|_| ()),
    }
}

/// One guard case: `seed` runs first (it must pass), then `key` gets the type `found`, and `op`
/// must fail with the guard error and change no key. After the key is deleted, `op` must pass and
/// write. So the case fails when the guard does not check this key kind.
struct GuardCase {
    name: &'static str,
    org: Uuid,
    seed: Option<GuardOp>,
    key: String,
    found: &'static str,
    want: &'static str,
    op: GuardOp,
}

const GUARD_NOW: u64 = 1_700_000_000_000;

fn guard_histories(n: u128) -> Histories {
    completion_histories(0x100 + n)
}

fn guard_id(n: u128, j: u128) -> Uuid {
    Uuid::from_u128(0x0190_a1e5_0000_7000_8000_0000_0030_0000 + n * 16 + j)
}

/// A call of the tool `send` with an optional call id.
fn guard_call(n: u128, j: u128, call_id: Option<&str>) -> CallEvent {
    CallEvent {
        call_id: call_id.map(str::to_string),
        ..send_call(guard_id(n, j))
    }
}

fn guard_reserve(n: u128, calls: Vec<CallEvent>) -> GuardOp {
    GuardOp::Reserve(ReserveRequest {
        histories: guard_histories(n),
        turn: 1,
        calls,
        now_ms: GUARD_NOW,
        read: None,
    })
}

/// A reserve of two calls with the call ids `c-1` and `c-2`.
fn guard_reserve_two(n: u128) -> GuardOp {
    guard_reserve(n, vec![guard_call(n, 1, Some("c-1")), guard_call(n, 2, Some("c-2"))])
}

fn guard_append(n: u128, calls: &[(u128, EventVerdict, Option<&str>)]) -> GuardOp {
    GuardOp::Append(AppendRequest {
        histories: guard_histories(n),
        turn: 1,
        calls: calls
            .iter()
            .map(|(j, verdict, call_id)| AppendCall {
                id: guard_id(n, *j),
                tool: "send".into(),
                verdict: *verdict,
                call_id: call_id.map(str::to_string),
                item_id: None,
                fields: Fields::Unparsed,
                key: None,
            })
            .collect(),
        now_ms: GUARD_NOW,
    })
}

/// Two results: of the call event 1 (id 3) and of the call event 2 (id 4).
fn guard_write(n: u128) -> GuardOp {
    let result = |id: u128, call: u128, call_id: &str| ResultEvent {
        id: guard_id(n, id),
        call_id: call_id.into(),
        tool: "send".into(),
        event_id: guard_id(n, call),
        observed: false,
    };
    GuardOp::Write(WriteRequest {
        histories: guard_histories(n),
        turn: Some(2),
        results: vec![result(3, 1, "c-1"), result(4, 2, "c-2")],
        now_ms: GUARD_NOW + 1,
    })
}

/// An allow settle of the events 1 and 2 with the given call ids.
fn guard_settle(n: u128, call_ids: [Option<&str>; 2]) -> GuardOp {
    let hs = guard_histories(n);
    GuardOp::Settle(SettleRequest {
        org: hs.org,
        principal: hs.principal.clone(),
        session: hs.session,
        items: call_ids
            .iter()
            .enumerate()
            .map(|(j, call_id)| SettleItem {
                event_id: guard_id(n, j as u128 + 1),
                verdict: EventVerdict::Allow,
                tool: "send".into(),
                call_id: call_id.map(str::to_string),
                item_id: None,
            })
            .collect(),
        now_ms: GUARD_NOW,
    })
}

/// One case per key kind that a script writes. Each case puts the bad key where the script, with
/// no guard, writes a key before the command that fails on it, or where no command fails at all.
fn guard_cases() -> Vec<GuardCase> {
    let case = |n: u128, name: &'static str, seed: Option<GuardOp>, key: &dyn Fn(&Histories) -> String, found: &'static str, want: &'static str, op: GuardOp| {
        let hs = guard_histories(n);
        GuardCase {
            name,
            org: hs.org,
            seed,
            key: key(&hs),
            found,
            want,
            op,
        }
    };
    let session = |hs: &Histories| hs.session.to_string();
    let api_key = |hs: &Histories| hs.key.clone().expect("a key");
    vec![
        case(
            1,
            "reserve: the session h: set",
            None,
            &|hs| history_key(hs.org, Scope::Session, &session(hs), "send"),
            "string",
            "zset",
            guard_reserve_two(1),
        ),
        case(
            2,
            "reserve: the session t: index",
            None,
            &|hs| tools_key(hs.org, Scope::Session, &session(hs)),
            "string",
            "set",
            guard_reserve_two(2),
        ),
        case(
            3,
            "reserve: the principal x:t mark",
            None,
            &|hs| tools_mark_key(hs.org, Scope::Principal, &hs.principal),
            "hash",
            "string",
            guard_reserve_two(3),
        ),
        case(
            4,
            "reserve: the key x: mark",
            None,
            &|hs| mark_key(hs.org, Scope::Key, &api_key(hs), "send"),
            "set",
            "string",
            guard_reserve_two(4),
        ),
        case(
            5,
            "reserve: the e: key of the second event",
            None,
            &|hs| event_key(hs.org, guard_id(5, 2)),
            "string",
            "hash",
            guard_reserve_two(5),
        ),
        case(
            6,
            "reserve: the c: link of the second event",
            None,
            &|hs| call_link_key(hs.org, &hs.principal, "c-2"),
            "string",
            "hash",
            guard_reserve_two(6),
        ),
        case(7, "reserve: the s: session", None, &|hs| session_key(hs.org, hs.session), "zset", "hash", guard_reserve_two(7)),
        case(
            8,
            "append: the principal h: set",
            None,
            &|hs| history_key(hs.org, Scope::Principal, &hs.principal, "send"),
            "set",
            "zset",
            guard_append(8, &[(1, EventVerdict::Allow, None)]),
        ),
        case(
            9,
            "append: the c: link of a denied second call",
            None,
            &|hs| call_link_key(hs.org, &hs.principal, "c-2"),
            "string",
            "hash",
            guard_append(9, &[(1, EventVerdict::Allow, Some("c-1")), (2, EventVerdict::Deny, Some("c-2"))]),
        ),
        case(
            10,
            "append: the e: key of the second call",
            None,
            &|hs| event_key(hs.org, guard_id(10, 2)),
            "zset",
            "hash",
            guard_append(10, &[(1, EventVerdict::Allow, None), (2, EventVerdict::Allow, None)]),
        ),
        case(
            11,
            "write: the guard e: key of the second call",
            Some(guard_reserve(11, vec![guard_call(11, 1, None)])),
            &|hs| event_key(hs.org, guard_id(11, 2)),
            "string",
            "hash",
            guard_write(11),
        ),
        case(
            12,
            "write: the e: key of the second result",
            Some(guard_reserve(12, vec![guard_call(12, 1, None), guard_call(12, 2, None)])),
            &|hs| event_key(hs.org, guard_id(12, 4)),
            "string",
            "hash",
            guard_write(12),
        ),
        case(
            13,
            "settle: the e: key of the second item",
            Some(guard_reserve(13, vec![guard_call(13, 1, None)])),
            &|hs| event_key(hs.org, guard_id(13, 2)),
            "string",
            "hash",
            guard_settle(13, [Some("c-1"), None]),
        ),
        case(
            14,
            "settle: the c: link of the second item",
            Some(guard_reserve(14, vec![guard_call(14, 1, None), guard_call(14, 2, None)])),
            &|hs| call_link_key(hs.org, &hs.principal, "c-2"),
            "string",
            "hash",
            guard_settle(14, [Some("c-1"), Some("c-2")]),
        ),
    ]
}

/// The key type guard (SMA-867): before its first write, each script checks the type of every key
/// that it can write. A key of the wrong type stops the script with an error, and no key changes.
async fn the_key_type_guard_stops_each_script_before_its_first_write(tag: &str) {
    let Some(h) = harness(tag, "history_store_redis the key type guard").await else {
        return;
    };
    let store = h.store().await;
    for case in guard_cases() {
        let name = format!("{tag}: {}", case.name);
        if let Some(seed) = &case.seed {
            run_op(store.as_ref(), seed).await.unwrap_or_else(|e| panic!("{name}: the seed: {e:?}"));
        }
        plant(&h.node, &case.key, case.found).await;
        let before = snapshot(&h.node, case.org).await;
        assert!(before.contains_key(&case.key), "{name}: the snapshot holds the planted key");
        assert_type_error(&name, run_op(store.as_ref(), &case.op).await, &case.key, case.found, case.want);
        assert_unchanged(&name, &before, &snapshot(&h.node, case.org).await);
        assert_eq!(redis_cli(&h.node, &["DEL", &case.key]).await, "1", "{name}");
        let mut clean = content(&before);
        clean.remove(&case.key);
        run_op(store.as_ref(), &case.op).await.unwrap_or_else(|e| panic!("{name}: the call fails with no bad key: {e:?}"));
        assert_ne!(content(&snapshot(&h.node, case.org).await), clean, "{name}: the call with no bad key writes");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_key_type_guard_stops_each_script_before_its_first_write_on_redis_6_2() {
    the_key_type_guard_stops_each_script_before_its_first_write("6.2-alpine").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_key_type_guard_stops_each_script_before_its_first_write_on_redis_7_4() {
    the_key_type_guard_stops_each_script_before_its_first_write("7.4-alpine").await;
}

/// A `d:` link is written with `SET ... EX`, which replaces a key of any type. So the guard does
/// not check it: a reserve replaces a `d:` key of another type with the session.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reserve_replaces_a_decision_link_of_another_type() {
    let Some(h) = harness("7.4-alpine", "history_store_redis a d: link of another type").await else {
        return;
    };
    let store = h.store().await;
    let hs = guard_histories(15);
    let id = guard_id(15, 1);
    let dkey = decision_link_key(hs.org, &hs.principal, id);
    plant(&h.node, &dkey, "hash").await;
    store.reserve(&send_reserve(&hs, id, GUARD_NOW)).await.expect("the reserve");
    assert_eq!(redis_cli(&h.node, &["TYPE", &dkey]).await, "string");
    assert_eq!(redis_cli(&h.node, &["GET", &dkey]).await, hs.session.to_string());
}

/// The `calls=` value of `cmdstat_zrangebyscore` in `INFO commandstats` (0 when absent).
async fn zrangebyscore_calls(node: &ContainerAsync<Redis>) -> u64 {
    let out = redis_cli(node, &["INFO", "commandstats"]).await;
    out.lines()
        .find_map(|l| l.trim().strip_prefix("cmdstat_zrangebyscore:"))
        .and_then(|rest| rest.split(',').find_map(|f| f.strip_prefix("calls=")))
        .map_or(0, |n| n.parse().expect("an integer call count"))
}

/// 7.1: the early stop sends no body. `cmdstat_zrangebyscore` grows on a normal read (the
/// control) and does not grow on a read past the set limit. The reserves write no event.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_early_stop_reads_no_member_on_redis() {
    let Some(h) = harness("7.4-alpine", "history_store_redis the early stop reads no member").await else {
        return;
    };
    const NOW: u64 = 1_700_000_000_000;
    let store = h.store().await;
    let histories = Histories {
        org: Uuid::from_u128(0x0190_a1e5_0000_7000_8000_0000_0019_0d01),
        principal: "prn:pgs:iam:::principal/t19d".into(),
        key: None,
        session: Uuid::from_u128(0x0190_a1e5_0000_7000_8000_0000_0019_0d02),
    };
    let reserve = |sets: Vec<(Scope, SetTool)>| ReserveRequest {
        histories: histories.clone(),
        turn: 1,
        calls: Vec::new(),
        now_ms: NOW,
        read: Some(ReadRequest { from_ms: NOW - 100, sets }),
    };
    let before = zrangebyscore_calls(&h.node).await;
    let control = store.reserve(&reserve(vec![(Scope::Session, SetTool::Tool("send".into()))])).await.expect("the control read");
    assert!(control.window.iter().all(|w| !w.truncated));
    let after_control = zrangebyscore_calls(&h.node).await;
    assert!(after_control > before, "the probe sees a read");
    let many: Vec<(Scope, SetTool)> = (0..=paigasus_gateway::domain::tool_history::MAX_READ_SETS)
        .map(|i| (Scope::Session, SetTool::Tool(format!("t{i}"))))
        .collect();
    let stopped = store.reserve(&reserve(many)).await.expect("the stopped read");
    assert!(stopped.window.iter().all(|w| w.truncated), "every set is truncated");
    let after_stop = zrangebyscore_calls(&h.node).await;
    assert_eq!(after_stop, after_control, "the early stop runs no ZRANGEBYSCORE");

    // The event-limit stop: 20,001 events in the window of the every-tool set. The count pass
    // stops it, so the reply is truncated and no ZRANGEBYSCORE runs.
    let seed = |tool: &'static str, from: usize, to: usize| {
        (from..to)
            .map(|n| CallEvent {
                id: Uuid::from_u128(0x0190_a1e5_0000_7000_8000_0001_0000_0000 + n as u128),
                tool: tool.into(),
                call_id: None,
                item_id: None,
                fields: Fields::Unparsed,
                key: None,
            })
            .collect::<Vec<_>>()
    };
    let per_tool = paigasus_gateway::domain::tool_history::MAX_EVENTS_PER_TOOL;
    let mut all = seed("a", 0, per_tool);
    all.extend(seed("b", per_tool, 2 * per_tool));
    all.extend(seed("c", 2 * per_tool, 2 * per_tool + 1));
    assert!(all.len() > paigasus_gateway::domain::tool_history::MAX_READ_EVENTS);
    for chunk in all.chunks(1_000) {
        let request = ReserveRequest {
            histories: histories.clone(),
            turn: 1,
            calls: chunk.to_vec(),
            now_ms: NOW - 10,
            read: None,
        };
        store.reserve(&request).await.expect("the seed reserve");
    }
    let before_limit = zrangebyscore_calls(&h.node).await;
    let by_events = store
        .reserve(&reserve(vec![(Scope::Session, SetTool::Every), (Scope::Session, SetTool::Tool("c".into()))]))
        .await
        .expect("the event-limit read");
    assert!(by_events.window.iter().all(|w| w.truncated && w.events.is_empty()), "every set is truncated by the event limit");
    assert_eq!(zrangebyscore_calls(&h.node).await, before_limit, "the event-limit stop runs no ZRANGEBYSCORE");
}

/// After the whole contract suite, every key has one of the two prefix forms (spec 7.1).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_key_of_the_contract_suite_has_one_of_the_two_prefix_forms_on_redis() {
    let Some(h) = harness("7.4-alpine", "history_store_redis key prefix forms").await else {
        return;
    };
    contract::run_all(&h).await;
    let out = redis_cli(&h.node, &["--scan", "--pattern", "*"]).await;
    let keys: Vec<&str> = out.lines().filter(|l| !l.is_empty()).collect();
    let bad: Vec<&str> = keys.iter().copied().filter(|k| !key_form_ok(k)).collect();
    assert!(bad.is_empty(), "{bad:?}");
    assert!(keys.iter().any(|k| k.starts_with(&format!("{LINK_PREFIX}l:"))), "links stay on v1");
    assert!(keys.iter().any(|k| k.starts_with(&format!("{HISTORY_PREFIX}e:"))), "events are on v2");
}

#[tokio::test]
async fn an_evicting_policy_is_reported() {
    let Some(h) = harness("7.4-alpine", "history_store_redis evicting policy").await else {
        return;
    };
    assert_eq!(redis_cli(&h.node, &["CONFIG", "SET", "maxmemory-policy", "allkeys-lru"]).await, "OK");
    let store = RedisSessionStore::connect(&h.url).await.expect("connect");
    assert_eq!(store.read_eviction_policy().await, EvictionCheck::Evicts("allkeys-lru".to_string()));
}

/// Under RESP3 `CONFIG GET` answers with a map. The check must still read the real policy, so an
/// evicting policy cannot pass the boot as `Unknown`.
#[tokio::test]
async fn an_evicting_policy_is_reported_over_resp3() {
    let Some(h) = harness("7.4-alpine", "history_store_redis evicting policy resp3").await else {
        return;
    };
    assert_eq!(redis_cli(&h.node, &["CONFIG", "SET", "maxmemory-policy", "allkeys-lru"]).await, "OK");
    let store = RedisSessionStore::connect(&format!("{}/?protocol=resp3", h.url)).await.expect("connect");
    assert_eq!(store.read_eviction_policy().await, EvictionCheck::Evicts("allkeys-lru".to_string()));
    assert_eq!(redis_cli(&h.node, &["CONFIG", "SET", "maxmemory-policy", "noeviction"]).await, "OK");
    assert_eq!(store.read_eviction_policy().await, EvictionCheck::Safe);
}

#[tokio::test]
async fn noeviction_is_safe() {
    let Some(h) = harness("7.4-alpine", "history_store_redis noeviction").await else {
        return;
    };
    assert_eq!(redis_cli(&h.node, &["CONFIG", "SET", "maxmemory-policy", "noeviction"]).await, "OK");
    let store = RedisSessionStore::connect(&h.url).await.expect("connect");
    assert_eq!(store.read_eviction_policy().await, EvictionCheck::Safe);
}

/// A Redis store whose `reserve` fails. Every other call goes to Redis.
struct FailReserve(Arc<dyn SessionStore>);

#[async_trait::async_trait]
impl SessionStore for FailReserve {
    async fn lookup(&self, req: &LookupRequest) -> Result<LookupReply, HistoryStoreError> {
        self.0.lookup(req).await
    }
    async fn write(&self, req: &WriteRequest) -> Result<AppendReply, HistoryStoreError> {
        self.0.write(req).await
    }
    async fn reserve(&self, _req: &ReserveRequest) -> Result<AppendReply, HistoryStoreError> {
        Err(HistoryStoreError::Unavailable {
            kind: UnavailableKind::Io,
            detail: "down".into(),
        })
    }
    async fn settle(&self, req: &SettleRequest) -> Result<SettleReply, HistoryStoreError> {
        self.0.settle(req).await
    }
    async fn append(&self, req: &AppendRequest) -> Result<AppendReply, HistoryStoreError> {
        self.0.append(req).await
    }
}

const SVC_PRINCIPAL: &str = "prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-000000000004";
const SVC_ORG: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000a1);
const SVC_ORG_PRN: &str = "prn:pgs:iam:::organization/0190a100-0000-7000-8000-0000000000a1";

fn results_turn(results: &[&str]) -> ToolTurn {
    let mut f = TurnFacts::default();
    f.latest.result_call_ids = results.iter().map(|s| (*s).to_owned()).collect();
    ToolTurn::Parsed(f)
}

/// Final review finding 1, on Redis: an allowed call whose reserve wrote no event (a failed reserve,
/// or a reserve that the budget skipped) is appended under its decision id. Its result on the next
/// request links: same session, turn 2, no `forged_history`.
async fn an_unreserved_allowed_call_links_on_redis(fail_reserve: bool) {
    let what = if fail_reserve {
        "history_store_redis failed reserve links"
    } else {
        "history_store_redis skipped reserve links"
    };
    let Some(h) = harness("7.4-alpine", what).await else {
        return;
    };
    let redis: Arc<dyn SessionStore> = h.store().await;
    let store: Arc<dyn SessionStore> = if fail_reserve { Arc::new(FailReserve(Arc::clone(&redis))) } else { Arc::clone(&redis) };
    let history = ToolHistory::new(
        store,
        Arc::new(SystemClock),
        Arc::new(OsEntropy),
        Duration::from_secs(2),
        Arc::new(paigasus_gateway::adapters::history::HmacHistoryDigester::keyless()),
    );
    let first = history.link(SVC_PRINCIPAL, SVC_ORG, None, &results_turn(&[])).await.expect("a session").session;
    if !fail_reserve {
        first.budget.fail();
    }
    let body = serde_json::json!({"object": "chat.completion", "choices": [{"index": 0, "message": {"role": "assistant", "tool_calls": [
        {"id": "c-1", "type": "function", "function": {"name": "send", "arguments": "{}"}}
    ]}, "finish_reason": "tool_calls"}]});
    let parsed = parse_body(Format::OpenAiChat, body.to_string().as_bytes(), 1 << 20).expect("body");
    let decision_id = Uuid::from_u128(0x0190_a1e5_0000_7000_8000_0000_0000_00d1);
    let ctx = DecisionContext::new(SVC_PRINCIPAL, SVC_ORG_PRN, None).with_request(None, "chat", "m");
    history.reserve(&ctx, &first, &parsed.calls, &[decision_id], None).await;
    assert!(!first.is_reserved(decision_id));
    let reported = parsed.reported(&[DecidedCall::new(Decision::Allow, None).with_decision_id(decision_id)], Basis::Decider, None);
    history.settle(&ctx.clone().with_session(first.clone()), &reported);
    history.tasks().close();
    history.tasks().wait().await;

    let events = h.events(SVC_ORG, Scope::Session, &first.session_id.to_string(), "send").await;
    assert_eq!(events.len(), 1, "the allowed call is appended");
    assert_eq!((events[0].id, events[0].verdict), (decision_id, EventVerdict::Allow));

    let second = history.link(SVC_PRINCIPAL, SVC_ORG, None, &results_turn(&["c-1"])).await.expect("a session");
    assert!(!second.session.findings.contains("forged_history"), "c-1 has a call link");
    assert_eq!((second.session.session_id, second.session.info.turn), (first.session_id, 2));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_reserve_still_links_the_allowed_call_on_redis() {
    an_unreserved_allowed_call_links_on_redis(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_budget_skipped_reserve_still_links_the_allowed_call_on_redis() {
    an_unreserved_allowed_call_links_on_redis(false).await;
}
