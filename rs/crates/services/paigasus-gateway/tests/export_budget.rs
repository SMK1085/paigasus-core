// SPDX-License-Identifier: Apache-2.0

//! SMA-802 Task 11: the memory budget of one export, measured. A counting global allocator (this test binary
//! only) tracks the live bytes. Three scenarios run `export()` on the raw events that the reader would hold,
//! then build the response body the way the console route does: the lines joined with `\n`, put into a JSON
//! string (the serializer escapes the trace). The lines, the joined trace and the body are live together. The peak of each scenario must
//! stay under 90 % of `EXPORT_BUDGET_BYTES`.
//!
//! - A: `MAX_ROUTE_MAX_EVENTS` copies of the smallest valid event.
//! - B: maximum-size events (the stream limit is 64 KiB) up to `MAX_READ_BYTES` of raw bytes. Two shapes: the
//!   longest line (distinct finding kinds) and the largest decoded record (every finding field full).
//! - C: as B, but every capped field is full of `\u{1}`, which grows 5 times in the line and once more in JSON.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use paigasus_gateway::adapters::decision_log::jetstream::MAX_MESSAGE_SIZE;
use paigasus_gateway::adapters::decision_log::proto::to_event;
use paigasus_gateway::application::decision_export::{EXPORT_BUDGET_BYTES, Exported, MAX_READ_BYTES, MAX_ROUTE_MAX_EVENTS, TraceQuery, export};
use paigasus_gateway_core::decision_log::{CedarDetail, DecisionRecord, FindingRecord, MAX_FIELD_BYTES, RecordHeader, ReportedCall, build_response};
use paigasus_gateway_core::{Basis, BlockCode, DecisionContext, ReportDecision, ReportEntry};
use paigasus_kernel::CedarUid;
use paigasus_kernel::detect::Severity;
use paigasus_kernel::tool_policy::{ActionGroup, Declared, Effect, PolicyOrigin, PolicyRef, SessionInfo};
use prost::Message;
use uuid::Uuid;

struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call forwards to `System` with the same arguments. The counters only add bookkeeping.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller keeps the contract of `GlobalAlloc::alloc`.
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            let now = LIVE.fetch_add(layout.size(), Ordering::SeqCst) + layout.size();
            PEAK.fetch_max(now, Ordering::SeqCst);
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::SeqCst);
        // SAFETY: the caller keeps the contract of `GlobalAlloc::dealloc`.
        unsafe { System.dealloc(ptr, layout) };
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

const ORG: &str = "0190a100-0000-7000-8000-0000000000a1";
const T0: u64 = 1_700_000_000;

fn at(secs: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(secs)
}

fn base_record(id: u128) -> DecisionRecord {
    let entry = ReportEntry {
        choice: 0,
        position: 0,
        name: "Get_Weather".into(),
        decision: ReportDecision::Block,
        basis: Some(Basis::Decider),
        code: Some(BlockCode::Policy),
        enforced: Some(true),
        reason: None,
    };
    let ctx = DecisionContext::new("prn:pgs:iam:::user/u", format!("prn:pgs:iam:::organization/{ORG}"), Some("req-1".into()));
    let header = RecordHeader::new(Uuid::from_u128(id), at(T0 + 1), Uuid::from_u128(1), 1, Some(Uuid::try_parse(ORG).unwrap()));
    let mut r = build_response(header, &ctx, &ReportedCall::new(entry, None, None));
    r.principal = Some(CedarUid {
        entity_type: "Pgs::Iam::User".into(),
        entity_id: "u".into(),
    });
    r
}

/// The smallest valid record: every optional field empty.
fn smallest_record() -> DecisionRecord {
    let mut r = base_record(1);
    r.request_id = None;
    r.scope_prn = String::new();
    r.ingress = String::new();
    r.model = String::new();
    r.principal_prn = String::new();
    r.tool.name = "a".into();
    r.tool.action_id = "a".into();
    r
}

/// A record with every capped field at `MAX_FIELD_BYTES`, built from `fill`.
fn full_record(fill: &str) -> DecisionRecord {
    let cap = fill.repeat(MAX_FIELD_BYTES / fill.len());
    let mut r = base_record(1);
    r.principal = Some(CedarUid {
        entity_type: "Pgs::Iam::User".into(),
        entity_id: cap.clone(),
    });
    r.scope_prn = cap.clone();
    r.request_id = Some(cap.clone());
    r.api_key_id = Some(cap.clone());
    r.session = SessionInfo::new(cap.clone(), 7);
    r.ingress = cap.clone();
    r.model = cap.clone();
    r.tool.name = cap.clone();
    r.tool.namespace = cap.clone();
    r.tool.action_id = "x".repeat(MAX_FIELD_BYTES);
    r.tool.kind = cap.clone();
    r.tool.call_id = cap;
    r
}

fn empty_cedar() -> CedarDetail {
    CedarDetail::new(Effect::Deny, vec![], vec![], false, Vec::new(), None, Declared::Unknown, ActionGroup::Unregistered, Duration::ZERO)
}

/// Add one item at a time until the event passes `MAX_MESSAGE_SIZE`, then remove the last item.
fn filled(mut r: DecisionRecord, add: impl Fn(&mut CedarDetail, usize), remove: impl Fn(&mut CedarDetail)) -> DecisionRecord {
    r.cedar = Some(empty_cedar());
    for i in 0.. {
        add(r.cedar.as_mut().unwrap(), i);
        if to_event(&r).encode_to_vec().len() > MAX_MESSAGE_SIZE as usize {
            remove(r.cedar.as_mut().unwrap());
            break;
        }
    }
    r
}

/// A kind that is `w` bytes long, distinct for each `i`, padded with `pad`.
fn kind(pad: char, i: usize, w: usize) -> String {
    let tail = format!("{i:06x}");
    let mut s: String = std::iter::repeat_n(pad, w - tail.len()).collect();
    s.push_str(&tail);
    s
}

/// The longest line per event byte: findings that differ in their kind only.
fn long_line_template(pad: char) -> DecisionRecord {
    let fill = pad.to_string();
    filled(
        full_record(&fill),
        |c, i| c.findings.push(FindingRecord::new(kind(pad, i, MAX_FIELD_BYTES), Some(Severity::Low), "", "")),
        |c| {
            c.findings.pop();
        },
    )
}

/// The largest decoded record: findings with every field full, and policies.
fn wide_template() -> DecisionRecord {
    let wide = "k".repeat(MAX_FIELD_BYTES);
    filled(
        full_record("x"),
        |c, i| {
            c.findings.push(FindingRecord::new(kind('x', i, MAX_FIELD_BYTES), Some(Severity::High), wide.clone(), wide.clone()));
            c.determining.push(PolicyRef::new(PolicyOrigin::Tenant, kind('p', i, MAX_FIELD_BYTES)));
        },
        |c| {
            c.determining.pop();
            c.findings.pop();
        },
    )
}

/// `count` events of one template. Each has its own decision id and sequence number, so none is a duplicate.
fn events_of(template: &DecisionRecord, count: usize) -> Vec<Exported> {
    (0..count)
        .map(|i| {
            let mut r = template.clone();
            r.decision_id = Uuid::from_u128(i as u128 + 1);
            r.sequence = i as u64 + 1;
            Exported {
                stored_at: at(T0 + 2),
                bytes: Bytes::from(to_event(&r).encode_to_vec()),
            }
        })
        .collect()
}

fn query() -> TraceQuery {
    TraceQuery {
        org: Uuid::try_parse(ORG).unwrap(),
        since: at(T0),
        until: at(T0 + 10),
        principal: None,
        api_key: None,
        max_lag: Duration::from_secs(3600),
        max_events: MAX_ROUTE_MAX_EVENTS,
    }
}

/// Run one scenario and return the peak of the live bytes, counted from the start (the raw events are live).
fn peak_of(events: Vec<Exported>) -> (usize, usize, usize) {
    let raw: usize = events.iter().map(|e| e.bytes.len()).sum();
    let n = events.len();
    PEAK.store(LIVE.load(Ordering::SeqCst), Ordering::SeqCst);
    let out = export(&query(), events).expect("export");
    assert_eq!(out.lines.len(), n, "every event gives one line");
    let joined = out.lines.join("\n");
    let trace_bytes = joined.len();
    // The lines stay alive, as in a handler that keeps the `Export`. The joined string moves into the JSON value.
    let mut object = serde_json::Map::new();
    object.insert("trace".to_owned(), serde_json::Value::String(joined));
    object.insert("summary".to_owned(), serde_json::Value::String(out.summary.to_string()));
    let body = serde_json::to_string(&object).expect("json");
    let peak = PEAK.load(Ordering::SeqCst);
    assert!(!body.is_empty() && !out.lines.is_empty());
    (peak, raw, trace_bytes)
}

#[test]
fn the_read_budget_keeps_one_export_under_the_budget() {
    let limit = EXPORT_BUDGET_BYTES / 10 * 9;
    let max_event = MAX_MESSAGE_SIZE as usize;
    let mut peaks = Vec::new();

    let a = events_of(&smallest_record(), MAX_ROUTE_MAX_EVENTS);
    peaks.push(("A small events", peak_of(a)));

    for (name, template) in [
        ("B long lines", long_line_template('k')),
        ("B wide records", wide_template()),
        ("C escape heavy", long_line_template('\u{1}')),
    ] {
        let one = events_of(&template, 1)[0].bytes.len();
        assert!(one <= max_event && one > max_event - 2_000, "{name}: the event is {one} bytes and must fill the 64 KiB limit");
        let events = events_of(&template, MAX_READ_BYTES / one);
        peaks.push((name, peak_of(events)));
    }
    for (name, (peak, raw, trace)) in &peaks {
        eprintln!("PEAK {name}: peak={peak} raw={raw} trace_bytes={trace} limit={limit}");
    }
    for (name, (peak, ..)) in &peaks {
        assert!(*peak <= limit, "{name}: peak {peak} is above 90 % of the budget ({limit})");
    }
}
