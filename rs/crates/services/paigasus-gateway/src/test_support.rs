// SPDX-License-Identifier: Apache-2.0

//! Unit-test helpers shared by `application` and `adapters::limits` (cfg(test) only).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use metrics_util::debugging::{DebugValue, Snapshotter};
use uuid::Uuid;

use crate::application::request_meter::{RequestMeter, UsageCapture};
use crate::domain::agent_call::{AgentCallLog, AgentCallRecord};
use crate::domain::decision_log::OsEntropy;
use crate::domain::limits::{Clock, LimitDecision, LimitPolicy, LimitStore, LimitStoreError, LimitTicket, PeriodKey};
use crate::domain::usage::{TokenCounts, UsageKind, UsageOutcome, UsageRecord, UsageSink, UsageSource};
use crate::domain::usage_cost::CostStatus;
use crate::domain::usage_read::{UsageScope, UsageView};
use crate::domain::{CallerContext, Credential};

pub(crate) const ORG_A: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000a1);
pub(crate) const ORG_A_PRN: &str = "prn:pgs:iam:::organization/0190a100-0000-7000-8000-0000000000a1";
pub(crate) const TEAM_IN_A: &str = "prn:pgs:iam::0190a100-0000-7000-8000-0000000000a1:team/0190a1b2-0000-7000-8000-0000000000c3";

fn value(snapshotter: &Snapshotter, name: &str, labels: &[(&str, &str)]) -> Option<DebugValue> {
    snapshotter.snapshot().into_vec().into_iter().find_map(|(key, _, _, value)| {
        let key = key.key();
        let have: Vec<(String, String)> = key.labels().map(|l| (l.key().to_owned(), l.value().to_owned())).collect();
        let same = key.name() == name && have.len() == labels.len() && labels.iter().all(|(k, v)| have.iter().any(|(hk, hv)| hk == k && hv == v));
        same.then_some(value)
    })
}

/// The value of the counter `name` with exactly `labels`, or `None` when it was never emitted.
pub(crate) fn counter(snapshotter: &Snapshotter, name: &str, labels: &[(&str, &str)]) -> Option<u64> {
    match value(snapshotter, name, labels)? {
        DebugValue::Counter(n) => Some(n),
        _ => None,
    }
}

/// Every `gateway_cache_tokens_total` series, keyed by (`route`, `kind`), from ONE snapshot. A
/// `DebuggingRecorder` snapshot drains its counters, so a second `counter()` call in the same
/// test reads 0 for a series that the first call has already read.
pub(crate) fn cache_series(snapshotter: &Snapshotter) -> std::collections::BTreeMap<(String, String), u64> {
    let mut out = std::collections::BTreeMap::new();
    for (key, _, _, value) in snapshotter.snapshot().into_vec() {
        let key = key.key();
        if key.name() != paigasus_observability::names::GATEWAY_CACHE_TOKENS_TOTAL {
            continue;
        }
        let label = |name: &str| key.labels().find(|l| l.key() == name).map(|l| l.value().to_owned()).unwrap_or_default();
        if let DebugValue::Counter(n) = value {
            out.insert((label("route"), label("kind")), n);
        }
    }
    out
}

pub(crate) fn gauge(snapshotter: &Snapshotter, name: &str, labels: &[(&str, &str)]) -> Option<f64> {
    match value(snapshotter, name, labels)? {
        DebugValue::Gauge(v) => Some(v.into_inner()),
        _ => None,
    }
}

pub(crate) fn at(rfc3339: &str) -> SystemTime {
    SystemTime::from(chrono::DateTime::parse_from_rfc3339(rfc3339).expect("a fixture instant"))
}

pub(crate) struct FixedClock(pub(crate) SystemTime);

impl Clock for FixedClock {
    fn now(&self) -> SystemTime {
        self.0
    }
}

/// A store that answers every check with `reply()` and records what it was asked.
pub(crate) struct ScriptedStore {
    reply: fn() -> Result<LimitDecision, LimitStoreError>,
    pub(crate) checks: AtomicUsize,
    pub(crate) orgs: Mutex<Vec<Option<Uuid>>>,
    /// The org, the period and the tokens of each charge, in order. One ledger gives both views
    /// the same order.
    charged: Mutex<Vec<(Uuid, PeriodKey, u64)>>,
}

impl ScriptedStore {
    pub(crate) fn new(reply: fn() -> Result<LimitDecision, LimitStoreError>) -> Arc<Self> {
        Arc::new(ScriptedStore {
            reply,
            checks: AtomicUsize::new(0),
            orgs: Mutex::new(Vec::new()),
            charged: Mutex::new(Vec::new()),
        })
    }

    pub(crate) fn charges(&self) -> Vec<u64> {
        self.charged.lock().expect("not poisoned").iter().map(|(_, _, tokens)| *tokens).collect()
    }

    pub(crate) fn charged(&self) -> Vec<(Uuid, PeriodKey, u64)> {
        self.charged.lock().expect("not poisoned").clone()
    }
}

#[async_trait::async_trait]
impl LimitStore for ScriptedStore {
    async fn check_and_admit(&self, _principal: &str, org: Option<Uuid>, _policy: &LimitPolicy, _now: SystemTime) -> Result<LimitDecision, LimitStoreError> {
        self.checks.fetch_add(1, Ordering::SeqCst);
        self.orgs.lock().expect("not poisoned").push(org);
        (self.reply)()
    }

    fn charge(&self, ticket: LimitTicket, tokens: u64, _now: SystemTime) {
        self.charged.lock().expect("not poisoned").push((ticket.org, ticket.period, tokens));
    }
}

/// A usage record of `org` with no tokens and no route.
pub(crate) fn usage_record(org: Uuid) -> UsageRecord {
    UsageRecord {
        id: Uuid::from_u128(1),
        occurred_at: std::time::UNIX_EPOCH,
        kind: UsageKind::Model,
        parent_id: None,
        org_id: org,
        team_id: None,
        project_id: None,
        principal_prn: None,
        api_key_id: None,
        endpoint: "chat_completions",
        stream: false,
        model_name: "fast".to_owned(),
        model_id: None,
        model_credential_id: None,
        credential_generation: None,
        provider: None,
        vendor_model: None,
        outcome: UsageOutcome::Succeeded,
        http_status: Some(200),
        error_code: None,
        usage_source: UsageSource::None,
        usage_asked: false,
        tokens: TokenCounts::default(),
        prices: Default::default(),
        cost_usd: None,
        cost_status: CostStatus::NoTokens,
        duration_ms: 0,
        first_byte_ms: None,
        request_id: None,
        correlation_id: None,
        team_name: None,
        project_name: None,
        principal_name: None,
        key_prefix: None,
    }
}

/// A sink that keeps each record.
#[derive(Default)]
pub(crate) struct MemorySink(Mutex<Vec<UsageRecord>>);

impl UsageSink for MemorySink {
    fn record(&self, record: UsageRecord) {
        self.0.lock().expect("not poisoned").push(record);
    }
}

impl MemorySink {
    pub(crate) fn records(&self) -> Vec<UsageRecord> {
        self.0.lock().expect("not poisoned").clone()
    }

    pub(crate) fn only(&self) -> UsageRecord {
        let mut records = self.records();
        assert_eq!(records.len(), 1, "exactly one record");
        records.remove(0)
    }
}

/// An agent call log that keeps each record.
#[derive(Default)]
pub(crate) struct MemoryAgentCallLog(Mutex<Vec<AgentCallRecord>>);

impl AgentCallLog for MemoryAgentCallLog {
    fn record(&self, record: AgentCallRecord) {
        self.0.lock().expect("not poisoned").push(record);
    }
}

impl MemoryAgentCallLog {
    pub(crate) fn records(&self) -> Vec<AgentCallRecord> {
        self.0.lock().expect("not poisoned").clone()
    }
}

/// A meter with a sent draft and NO guard: usage on, `[limits]` off. The request estimate is 12.
pub(crate) fn usage_meter(sink: &Arc<MemorySink>) -> RequestMeter {
    let capture = UsageCapture {
        sink: sink.clone(),
        clock: Arc::new(FixedClock(at("2026-10-02T12:00:00Z"))),
        entropy: Arc::new(OsEntropy),
    };
    let mut draft = capture.draft(&caller(ORG_A_PRN), "chat_completions", "fast", true, 12, None).expect("an org scope");
    draft.mark_sent();
    RequestMeter { guard: None, usage: Some(draft) }
}

/// An API-key caller in `scope`.
pub(crate) fn caller(scope: &str) -> CallerContext {
    CallerContext {
        principal_prn: "prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e0".to_owned(),
        scope_prn: scope.to_owned(),
        credential: Credential::ApiKey { key_id: "key-1".to_owned() },
        labels: Default::default(),
    }
}

/// A view for the tests of the adapters, with no question to IAM. This file is in the test build
/// only, and `tests/usage_view_single_site.rs` checks that.
pub(crate) fn usage_view(scope: UsageScope) -> UsageView {
    UsageView::after_verified_read_usage(scope)
}

/// As [`usage_view`], for the own view.
pub(crate) fn own_usage_view(org: Uuid, principal_prn: &str) -> UsageView {
    UsageView::after_read_own_usage(org, principal_prn.to_owned())
}
