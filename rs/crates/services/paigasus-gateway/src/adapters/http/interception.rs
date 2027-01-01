// SPDX-License-Identifier: Apache-2.0
//! SMA-749: drives `paigasus-gateway-core` inside the chat relay (spec § 5.2).
//!
//! The interceptor is synchronous; this module owns the I/O around it: the upstream stream, one
//! pending decider future, and one timer. Nothing is spawned. Dropping the response body drops
//! the unfold state, and with it the upstream request (cancel-on-drop, D25) and any pending
//! decision.
//!
//! Like the plain relay, this runs with `current_ids() == None` (SMA-504 § 4.3): the request id
//! reaches the decider through `DecisionContext`, captured in the handler.
//!
//! The decider future and the timer are driven only while the client polls the body, so a client
//! that stalls long enough can see a hold end as `decider-error` (or `on_failure` in observe mode).
//!
//! On a client disconnect mid-hold, billing follows what the relay had read from the upstream so
//! far, read-ahead included, exactly as in the plain relay (SMA-730 D3).
//!
//! SMA-753: the report site settles the reserved events of the session (spec D8), because only it
//! knows what the gateway did. The settle runs on the tracker of `ToolHistory`, not in the relay.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Instant;

use axum::body::Bytes;
use futures::{Stream, StreamExt};
use metrics::{counter, histogram};
use paigasus_gateway_core::decision_log::ReportedCall;
use paigasus_gateway_core::{
    Action, Basis, BlockCode, DecideFuture, DecidedCall, DeciderError, Decision, DecisionContext, Format, HoldKey, Interceptor, Limits, Metric, OnFailure, RequestEntry, ToolCall, ToolCallDecider,
    ToolTurn, parse_body, report_header,
};
use paigasus_observability::names;

use crate::adapters::http::relay::{feed_scan, finish_scan};
use crate::adapters::http::usage::{StreamEnd, StreamUsage};
use crate::adapters::http::usage_filter::UsageRecordFilter;
use crate::adapters::upstream::{StreamReadError, UpstreamByteStream};
use crate::application::decision_log::DecisionRecorder;
use crate::application::request_meter::RequestMeter;
use crate::application::tool_history::ToolHistory;
use crate::domain::usage::UsageOutcome;

/// A response chunk. The alias keeps the body type `Bytes` out of a function parameter list: the
/// `repo:http-extractor-envelope` gate bans `Bytes` as a REQUEST extractor there, and this is a
/// response stream item, not an extractor.
type Chunk = Bytes;

/// What `[tool_interception]` builds at boot.
pub struct ToolInterception {
    pub limits: Limits,
    pub decider: Arc<dyn ToolCallDecider>,
    /// The shared decision recorder (SMA-755, P-8). `None` with the tool policy off: nothing is recorded.
    pub recorder: Option<Arc<DecisionRecorder>>,
    /// The tool history (SMA-753). `None`: the report site settles nothing.
    pub history: Option<Arc<ToolHistory>>,
}

impl ToolInterception {
    /// Settle the report entries of one batch (spec D8), when the request has a session. A store
    /// error is counted inside `ToolHistory` and changes nothing here (PR 1).
    fn settle(&self, ctx: &DecisionContext, reported: &[ReportedCall]) {
        if let Some(history) = &self.history
            && ctx.session.is_some()
            && !reported.is_empty()
        {
            history.settle(ctx, reported);
        }
    }
}

/// The `reason` values of `Metric::RecordDropped` (core `interceptor.rs`).
pub(crate) const RECORD_DROP_REASONS: [&str; 4] = ["after_done", "oversized", "malformed", "late_fragment"];

/// Register the record-dropped counter at zero for every reason, so that `increase()` sees the
/// first drop.
pub(crate) fn prime_interception_metrics() {
    for reason in RECORD_DROP_REASONS {
        counter!(names::GATEWAY_TOOL_INTERCEPTION_RECORDS_DROPPED_TOTAL, "reason" => reason).increment(0);
    }
}

/// Map one core metric to the registered names (P-9).
pub(crate) fn record(m: Metric) {
    match m {
        Metric::RecordDropped(reason) => counter!(names::GATEWAY_TOOL_INTERCEPTION_RECORDS_DROPPED_TOTAL, "reason" => reason).increment(1),
        Metric::Decision { decision, basis } => counter!(names::GATEWAY_TOOL_INTERCEPTION_DECISIONS_TOTAL, "decision" => decision, "basis" => basis).increment(1),
        Metric::OnFailure(code) => counter!(names::GATEWAY_TOOL_INTERCEPTION_ON_FAILURE_TOTAL, "code" => code).increment(1),
        Metric::HoldSeconds(s) => histogram!(names::GATEWAY_TOOL_INTERCEPTION_HOLD_SECONDS).record(s),
    }
}

/// What the non-stream path does with a body (spec § 5.2).
pub(crate) enum BodyOutcome {
    /// `rewritten` is `None` when the caller forwards the original body it still owns.
    Forward { rewritten: Option<Bytes>, report: Option<String> },
    /// D16 block on a body that cannot be checked: the 502 `tool-interception-malformed-response`.
    Refuse,
}

/// The `paigasus-tool-decisions` header of an answer with no call entries (SMA-752 § 6.5.3): the
/// request entries alone, or `None` when there are none (then the header is absent, as before).
pub(crate) fn request_report(requests: &[RequestEntry]) -> Option<String> {
    (!requests.is_empty()).then(|| report_header(&[], requests))
}

/// Keep `keep` alive until the stream `s` is dropped: at its end, or on a client disconnect. The
/// pipeline uses it to hold the request's overhead sample inside a stream body (preflight F14).
pub(crate) fn keep_until_end<S, K>(s: S, keep: K) -> impl Stream<Item = S::Item> + Send + 'static
where
    S: Stream + Send + 'static,
    K: Send + 'static,
{
    s.map(move |item| {
        // Load-bearing: a `move` closure captures only what it uses.
        let _keep = &keep;
        item
    })
}

/// Parse, decide and rewrite one complete 2xx body. The usage read happened on the ORIGINAL body
/// before this runs (D24), so nothing here changes the charge. `requests` are the request-side
/// entries of the tool policy (SMA-752); they go into the header after the call entries.
pub(crate) async fn intercept_body(ti: &ToolInterception, limits: Limits, format: Format, ctx: Arc<DecisionContext>, turn: Arc<ToolTurn>, body: &[u8], requests: &[RequestEntry]) -> BodyOutcome {
    // The body cap is `max_held_bytes` (spec § 5.2).
    let calls = match parse_body(format, body, limits.max_held_bytes) {
        Ok(c) => c,
        Err(e) => {
            log_rule(e.0, "malformed", None);
            record(Metric::OnFailure("malformed"));
            return match limits.on_failure {
                OnFailure::Block => BodyOutcome::Refuse,
                OnFailure::Allow => BodyOutcome::Forward {
                    rewritten: None,
                    report: request_report(requests),
                },
            };
        }
    };
    if calls.calls.is_empty() && calls.unenforceable.is_empty() {
        return BodyOutcome::Forward {
            rewritten: None,
            report: request_report(requests),
        };
    }
    // SMA-769 (ruling F7, R15): a Responses item that is not `"completed"` is a truncation. The
    // stream counts it and, under `on_failure = allow`, passes the hold through unchanged; the
    // body does the same. Under `block` the forced `Truncated` wins over the decision below.
    if calls.is_truncated() {
        record(Metric::OnFailure("truncated"));
        if limits.on_failure == OnFailure::Allow {
            return BodyOutcome::Forward {
                rewritten: None,
                report: request_report(requests),
            };
        }
    }
    let n = calls.calls.len();
    let (decisions, basis) = if n == 0 {
        (Vec::new(), Basis::Decider)
    } else {
        // The body is the hold: its decide_timeout starts now (D35).
        let fut = ti.decider.decide_by(Arc::clone(&ctx), turn, calls.calls.clone(), Instant::now());
        match tokio::time::timeout(limits.decide_timeout, fut).await {
            Ok(Ok(d)) if d.len() == n => (d, Basis::Decider),
            _ => {
                record(Metric::OnFailure("decider_error"));
                match limits.on_failure {
                    OnFailure::Block => (vec![DecidedCall::from(Decision::Block { code: BlockCode::DeciderError }); n], Basis::OnFailure),
                    OnFailure::Allow => (vec![DecidedCall::from(Decision::Allow); n], Basis::OnFailure),
                }
            }
        }
    };
    for d in &decisions {
        let decision = if d.decision.is_allow() { "allow" } else { "block" };
        record(Metric::Decision { decision, basis: basis.as_str() });
    }
    // One record per report entry, at the same place as the header (SMA-755 P-1).
    let plan = ctx.policy.as_ref().and_then(|p| p.history.as_ref()).map(|h| Arc::clone(h.fields()));
    let reported = calls.reported(&decisions, basis, plan.as_deref());
    if let Some(recorder) = &ti.recorder {
        for r in &reported {
            recorder.record_response(&ctx, r);
        }
    }
    // Intended: the settle starts before the body reaches the client. The event counts either way.
    ti.settle(&ctx, &reported);
    let entries: Vec<_> = reported.into_iter().map(|r| r.entry).collect();
    let report = report_header(&entries, requests);
    let rewritten = calls.apply(&decisions).map(Bytes::from);
    BodyOutcome::Forward { rewritten, report: Some(report) }
}

/// SMA-762 § 5.8: one event per rule that fired. Static values only, never record content.
pub(crate) fn log_rule(rule: &'static str, class: &'static str, record: Option<usize>) {
    tracing::warn!(rule, class, record, "tool interception: an upstream record broke a rule");
}

/// The unfold state. It owns the upstream, the request meter and the pending decision, so a
/// client disconnect drops all three (D25), exactly as the plain relay drops the first two.
struct Relay {
    /// `None` once the upstream has ended, failed, or been drained.
    inner: Option<UpstreamByteStream>,
    scan: StreamUsage,
    meter: RequestMeter,
    /// SMA-1155: `Some` only when the gateway asked for the usage record.
    filter: Option<UsageRecordFilter>,
    /// Chunks of the prelude that are still in `out`. They are not the first byte of the answer.
    prelude_left: usize,
    icpt: Interceptor,
    ti: Arc<ToolInterception>,
    ctx: Arc<DecisionContext>,
    turn: Arc<ToolTurn>,
    out: VecDeque<Bytes>,
    /// Completed holds waiting for the decider, in completion order (P-5).
    decide_queue: VecDeque<(HoldKey, Vec<ToolCall>)>,
    /// The one decision in flight (P-5): the holds of its batch, in completion order, with the
    /// call count of each (SMA-857 D23).
    pending: Option<(Vec<(HoldKey, usize)>, DecideFuture)>,
    sleep: Pin<Box<tokio::time::Sleep>>,
    /// How many of `Interceptor::rule_hits` this relay has logged (SMA-762 § 5.8).
    rules_logged: usize,
}

/// The result of a batch, one entry per hold (SMA-857 D23). An `Ok` is split by `counts`, the call
/// count of each hold. An `Ok` of the wrong length is a `wrong_length` error for every hold, and
/// an `Err` goes to every hold (`DeciderError` is `Copy`).
fn split_batch(counts: &[usize], result: Result<Vec<DecidedCall>, DeciderError>) -> Vec<Result<Vec<DecidedCall>, DeciderError>> {
    let total: usize = counts.iter().sum();
    match result {
        Ok(v) if v.len() == total => {
            let mut v = v.into_iter();
            counts.iter().map(|n| Ok(v.by_ref().take(*n).collect())).collect()
        }
        Ok(_) => vec![Err(DeciderError { reason: "wrong_length" }); counts.len()],
        Err(e) => vec![Err(e); counts.len()],
    }
}

/// What woke the relay.
enum Event {
    Decided(Result<Vec<DecidedCall>, DeciderError>),
    Wake,
    Upstream(Option<Result<Bytes, StreamReadError>>),
}

impl Relay {
    /// The outcome of the usage record. The first call wins (SMA-1122).
    fn finish_usage(&mut self, outcome: UsageOutcome) {
        if let Some(usage) = self.meter.usage.as_mut() {
            usage.finish(outcome, None);
        }
    }

    /// Tell the draft whether frames of the answer are still here: in the queue of the interceptor
    /// (a hold), or in `out`. The relay calls it before each point where the client can drop the
    /// stream (SMA-1122).
    fn note_withheld(&mut self) {
        let withheld = !self.out.is_empty() || self.icpt.queued_bytes() > 0;
        if let Some(usage) = self.meter.usage.as_mut() {
            usage.set_withheld(withheld);
        }
    }

    fn apply(&mut self, actions: Vec<Action>) {
        // The report entries of this call, settled once after the loop (SMA-753).
        let mut reported = Vec::new();
        for a in actions {
            match a {
                Action::Emit(b) => self.out.push_back(b),
                Action::Decide { hold, calls } => self.decide_queue.push_back((hold, calls)),
                // The core never returns a wake in the past, so this cannot spin.
                Action::Wake(at) => self.sleep.as_mut().reset(tokio::time::Instant::from_std(at)),
                Action::Count(m) => record(m),
                // The decision log records at the report entry (SMA-755 P-1).
                Action::Reported(r) => {
                    if let Some(recorder) = &self.ti.recorder {
                        recorder.record_response(&self.ctx, &r);
                    }
                    if self.ti.history.is_some() {
                        reported.push(*r);
                    }
                }
            }
        }
        // SMA-762 § 5.8: every interceptor call reaches here, so each rule hit is logged once.
        let hits = self.icpt.rule_hits();
        for h in &hits[self.rules_logged..] {
            log_rule(h.rule, h.class.as_str(), Some(h.record));
        }
        self.rules_logged = hits.len();
        // Intended: the settle starts when the batch is applied, before its bytes reach the client. The event counts either way.
        self.ti.settle(&self.ctx, &reported);
        // A hold that is no longer deciding (a timeout ruled on it) needs no answer. Drop the
        // batch future when no hold of it still decides, so the next hold is not stuck behind it
        // (SMA-857 D23). While one hold of the batch still decides, the future stays.
        if let Some((batch, _)) = &self.pending
            && !batch.iter().any(|(hold, _)| self.icpt.is_deciding(*hold))
        {
            self.pending = None;
        }
    }

    /// Give the bytes that the usage filter let through to the interceptor. None of them is no
    /// event for it.
    fn push_nonempty(&mut self, bytes: &[u8]) -> Vec<Action> {
        if bytes.is_empty() {
            return Vec::new();
        }
        self.icpt.push(bytes, Instant::now())
    }

    /// The upstream ended or failed: the bytes that the filter holds go to the interceptor.
    fn push_held(&mut self) {
        if let Some(held) = self.filter.as_mut().map(UsageRecordFilter::finish) {
            let actions = self.push_nonempty(&held);
            self.apply(actions);
        }
    }

    /// Start the next decision if none is in flight. It takes every queued hold that still
    /// decides, in completion order (SMA-857 D23). Holds ruled on while they queued are skipped.
    /// One hold is decided with `decide_by`, as before; more go to one `decide_holds` call.
    fn start_next_decision(&mut self) {
        if self.pending.is_some() {
            return;
        }
        let mut batch = Vec::new();
        let mut holds = Vec::new();
        while let Some((hold, calls)) = self.decide_queue.pop_front() {
            if self.icpt.is_deciding(hold) {
                batch.push((hold, calls.len()));
                holds.push(calls);
            }
        }
        let Some(&(first, _)) = batch.first() else { return };
        // The deadline counts from the completion of the first hold, the earliest one, not from
        // now: the holds can have waited behind an earlier decision (D35, P-10). So no hold of the
        // batch gets more time than its own deadline gives.
        let hold_start = self.icpt.deciding_since(first).unwrap_or_else(Instant::now);
        let (ctx, turn) = (Arc::clone(&self.ctx), Arc::clone(&self.turn));
        let fut = if holds.len() == 1 {
            let calls = holds.pop().expect("one hold");
            self.ti.decider.decide_by(ctx, turn, calls, hold_start)
        } else {
            self.ti.decider.decide_holds(ctx, turn, holds, hold_start)
        };
        self.pending = Some((batch, fut));
    }

    /// Give the result of a batch to its holds, in completion order (SMA-857 D23). An `Ok` is
    /// split by the call counts; a result of the wrong length is a `wrong_length` error for every
    /// hold. An `Err` goes to every hold. A hold that a timeout ruled on in the meantime is skipped,
    /// so it never gets a second report.
    fn finish_batch(&mut self, batch: Vec<(HoldKey, usize)>, result: Result<Vec<DecidedCall>, DeciderError>) {
        let counts: Vec<usize> = batch.iter().map(|(_, n)| *n).collect();
        for ((hold, _), part) in batch.into_iter().zip(split_batch(&counts, result)) {
            // `Interceptor::decided` also ignores a hold that is not deciding; this guard stays
            // because it skips the extra `settle(now)` that `decided` runs for an ignored hold.
            if self.icpt.is_deciding(hold) {
                let acts = self.icpt.decided(hold, part, Instant::now());
                self.apply(acts);
            }
        }
    }

    /// Biased in the spec's order (§ 5.2): decider, timer, upstream.
    async fn next_event(&mut self) -> Event {
        let Relay { inner, pending, sleep, .. } = self;
        tokio::select! {
            biased;
            r = async {
                match pending.as_mut() {
                    Some((_, f)) => f.as_mut().await,
                    None => std::future::pending().await,
                }
            } => Event::Decided(r),
            () = sleep.as_mut() => Event::Wake,
            c = async {
                match inner.as_mut() {
                    Some(s) => s.next().await,
                    None => std::future::pending().await,
                }
            } => Event::Upstream(c),
        }
    }

    /// The interceptor ended the client stream (an upstream error record mid-hold) while the
    /// upstream is still open. Today's relay would read the upstream to its end, so with an active
    /// meter the rest is read for billing and for the usage record only (the vendor usage usually
    /// follows), and the charge stays what it is with interception off (D24). With an inactive meter
    /// there is nothing to read, and the upstream is dropped at once.
    async fn drain_for_billing(&mut self) {
        let Some(mut inner) = self.inner.take() else { return };
        // With an inactive meter `finish_scan` reads nothing, so `end` has no effect then.
        let mut end = StreamEnd::Clean;
        if self.meter.is_active() {
            while let Some(chunk) = inner.next().await {
                let Ok(chunk) = chunk else {
                    end = StreamEnd::Broken;
                    break;
                };
                feed_scan(&mut self.scan, &mut self.meter, &chunk);
            }
        }
        finish_scan(&mut self.scan, &mut self.meter, end);
    }
}

/// The streaming relay with interception on (spec § 5.2, D17, D24, D25).
///
/// 1. Each upstream chunk goes to the usage scanner first, exactly as in the plain relay, then
///    through the usage filter (SMA-1155), and then to [`Interceptor::push`]. So the interceptor
///    sees the stream that it sees with no usage option.
/// 2. On the first upstream `Err`: `finish_scan`, the held bytes of the filter, then
///    [`Interceptor::abort`], which emits the
///    terminal frame. The relay does not emit it a second time.
/// 3. On the upstream end: `finish_scan`, the held bytes, then [`Interceptor::finish`].
/// 4. Decisions run one at a time (P-5). The holds that queue behind a decision are decided
///    together in the next one (SMA-857 D23).
/// 5. Nothing is spawned.
///
/// `prelude` holds the request-side `: paigasus-decision` comments of the tool policy (SMA-752
/// § 6.5.3). They go out before the first upstream frame.
#[allow(clippy::too_many_arguments)]
pub(crate) fn intercepted_stream(
    format: Format,
    limits: Limits,
    inner: UpstreamByteStream,
    meter: RequestMeter,
    usage: StreamUsage,
    filter: Option<UsageRecordFilter>,
    ti: Arc<ToolInterception>,
    ctx: Arc<DecisionContext>,
    turn: Arc<ToolTurn>,
    terminal: &'static [u8],
    prelude: Vec<Chunk>,
) -> impl Stream<Item = Result<Bytes, Infallible>> + Send + 'static {
    relay(format, limits, inner, meter, usage, filter, ti, ctx, turn, terminal, prelude)
}

/// [`intercepted_stream`] for any wire format. The unit tests drive an Anthropic stream through
/// it, because only that format has more than one hold per stream (an OpenAI chat stream
/// carries tool calls in choice 0 only), and P-5 and the dropped stale decision are about the
/// second hold.
#[allow(clippy::too_many_arguments)]
fn relay(
    format: Format,
    limits: Limits,
    inner: UpstreamByteStream,
    meter: RequestMeter,
    usage: StreamUsage,
    filter: Option<UsageRecordFilter>,
    ti: Arc<ToolInterception>,
    ctx: Arc<DecisionContext>,
    turn: Arc<ToolTurn>,
    terminal: &'static [u8],
    prelude: Vec<Chunk>,
) -> impl Stream<Item = Result<Bytes, Infallible>> + Send + 'static {
    let now = Instant::now();
    let plan = ctx.policy.as_ref().and_then(|p| p.history.as_ref()).map(|h| Arc::clone(h.fields()));
    let icpt = Interceptor::new(format, limits, Bytes::from_static(terminal), now).with_field_plan(plan);
    let sleep = Box::pin(tokio::time::sleep(limits.keepalive));
    let start = Relay {
        inner: Some(inner),
        scan: usage,
        meter,
        filter,
        prelude_left: prelude.len(),
        icpt,
        ti,
        ctx,
        turn,
        // The prelude is queued before any upstream chunk is read, so it goes out first.
        out: VecDeque::from(prelude),
        decide_queue: VecDeque::new(),
        pending: None,
        sleep,
        rules_logged: 0,
    };
    futures::stream::unfold(start, |mut st| async move {
        loop {
            if let Some(b) = st.out.pop_front() {
                if st.prelude_left > 0 {
                    st.prelude_left -= 1;
                } else if let Some(usage) = st.meter.usage.as_mut() {
                    usage.first_byte();
                }
                st.note_withheld();
                return Some((Ok(b), st));
            }
            // Checked before `select!`, so an elapsed timer after the end cannot spin.
            if st.icpt.is_finished() {
                st.drain_for_billing().await;
                // The end of the client stream. A decision can run until here, so the end of the
                // vendor stream does not finish the record. An earlier error outcome wins.
                st.finish_usage(UsageOutcome::Succeeded);
                return None;
            }
            st.start_next_decision();
            st.note_withheld();
            let acts = match st.next_event().await {
                Event::Decided(r) => {
                    let (batch, _) = st.pending.take().expect("the resolved decision was pending");
                    // Each hold's actions are applied in order inside; nothing is left to apply.
                    st.finish_batch(batch, r);
                    Vec::new()
                }
                Event::Wake => st.icpt.tick(Instant::now()),
                Event::Upstream(Some(Ok(chunk))) => {
                    feed_scan(&mut st.scan, &mut st.meter, &chunk);
                    match st.filter.as_mut() {
                        Some(filter) => {
                            let out = filter.push(&chunk);
                            st.push_nonempty(&out)
                        }
                        None => st.icpt.push(&chunk, Instant::now()),
                    }
                }
                Event::Upstream(Some(Err(_))) => {
                    finish_scan(&mut st.scan, &mut st.meter, StreamEnd::Broken);
                    st.inner = None;
                    st.finish_usage(UsageOutcome::UpstreamError);
                    st.push_held();
                    st.icpt.abort()
                }
                Event::Upstream(None) => {
                    finish_scan(&mut st.scan, &mut st.meter, StreamEnd::Clean);
                    st.inner = None;
                    st.push_held();
                    st.icpt.finish(Instant::now())
                }
            };
            st.apply(acts);
            // The interceptor ended while the upstream is still open: the vendor sent an error
            // record during a hold. Set the outcome now, so a client that leaves before the end
            // does not change it.
            if st.icpt.is_finished() && st.inner.is_some() {
                st.finish_usage(UsageOutcome::UpstreamError);
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use metrics_util::debugging::{DebugValue, DebuggingRecorder};

    use super::*;
    use crate::adapters::http::usage::UsageScanner;
    use crate::adapters::http::usage_filter::UsageRecordFilter;
    use crate::debug_guard::assert_no_debug;

    // Holds raw content: a Debug must redact it (SMA-760).
    assert_no_debug!(Relay);

    /// A metric name, its labels and its value.
    type Sample = (String, Vec<(String, String)>, DebugValue);

    /// P-9: every core metric lands on its registered name with its closed label set. One
    /// snapshot: the debugging recorder drains counters when it is read.
    #[test]
    fn core_metrics_map_to_the_registered_names() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        record(Metric::RecordDropped("malformed"));
        record(Metric::Decision { decision: "block", basis: "decider" });
        record(Metric::OnFailure("hold_limit"));
        record(Metric::HoldSeconds(0.25));
        let mut seen: Vec<Sample> = snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .map(|(k, _, _, v)| (k.key().name().to_owned(), k.key().labels().map(|l| (l.key().to_owned(), l.value().to_owned())).collect(), v))
            .collect();
        seen.sort_by(|a, b| a.0.cmp(&b.0));
        let labels = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect::<Vec<_>>();
        assert_eq!(
            seen,
            vec![
                (
                    names::GATEWAY_TOOL_INTERCEPTION_DECISIONS_TOTAL.to_owned(),
                    labels(&[("decision", "block"), ("basis", "decider")]),
                    DebugValue::Counter(1)
                ),
                (names::GATEWAY_TOOL_INTERCEPTION_HOLD_SECONDS.to_owned(), labels(&[]), DebugValue::Histogram(vec![0.25.into()])),
                (names::GATEWAY_TOOL_INTERCEPTION_ON_FAILURE_TOTAL.to_owned(), labels(&[("code", "hold_limit")]), DebugValue::Counter(1)),
                (
                    names::GATEWAY_TOOL_INTERCEPTION_RECORDS_DROPPED_TOTAL.to_owned(),
                    labels(&[("reason", "malformed")]),
                    DebugValue::Counter(1)
                ),
            ]
        );
    }

    #[test]
    fn prime_primes_every_reason_at_zero() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        prime_interception_metrics();
        for reason in RECORD_DROP_REASONS {
            let v = crate::test_support::counter(&snapshotter, names::GATEWAY_TOOL_INTERCEPTION_RECORDS_DROPPED_TOTAL, &[("reason", reason)]);
            assert_eq!(v, Some(0), "{reason} is primed at 0");
        }
        assert_eq!(snapshotter.snapshot().into_vec().len(), RECORD_DROP_REASONS.len());
    }

    const TERMINAL: &[u8] = b"\n\ndata: {\"error\":\"terminal\"}\n\n";

    /// Two complete `tool_use` blocks: two holds, `Block(0)` and `Block(1)`, completed in order,
    /// with `gap` between the first block's end and the second block's start.
    fn two_tool_blocks(first: &str, second: &str, gap: Duration) -> UpstreamByteStream {
        tool_blocks(&[first, second], gap)
    }

    /// One complete `tool_use` block per name, with `gap` before the second one starts.
    fn tool_blocks(names: &[&str], gap: Duration) -> UpstreamByteStream {
        timed_blocks(names, &[Duration::ZERO, gap])
    }

    /// One complete `tool_use` block per name. `gaps[i]` is the wait before block `i` starts; a
    /// block with no entry starts at once.
    fn timed_blocks(names: &[&str], gaps: &[Duration]) -> UpstreamByteStream {
        let ev = |name: &str, data: String| Ok(Bytes::from(format!("event: {name}\ndata: {data}\n\n")));
        let block = |i: u32, name: &str| {
            vec![
                ev(
                    "content_block_start",
                    format!(r#"{{"type":"content_block_start","index":{i},"content_block":{{"type":"tool_use","id":"toolu_{i}","name":"{name}","input":{{}}}}}}"#),
                ),
                ev(
                    "content_block_delta",
                    format!(r#"{{"type":"content_block_delta","index":{i},"delta":{{"type":"input_json_delta","partial_json":"{{\"p\":{i}}}"}}}}"#),
                ),
                ev("content_block_stop", format!(r#"{{"type":"content_block_stop","index":{i}}}"#)),
            ]
        };
        let mut chunks = vec![ev(
            "message_start",
            r#"{"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","content":[],"model":"claude-x","stop_reason":null}}"#.to_owned(),
        )];
        // The chunk index where each block starts, and the wait before it.
        let mut waits = std::collections::HashMap::new();
        for (i, name) in names.iter().enumerate() {
            if let Some(gap) = gaps.get(i).filter(|g| !g.is_zero()) {
                waits.insert(chunks.len(), *gap);
            }
            chunks.extend(block(u32::try_from(i).expect("small"), name));
        }
        chunks.push(ev(
            "message_delta",
            r#"{"type":"message_delta","delta":{"stop_reason":"tool_use","stop_sequence":null},"usage":{"output_tokens":7}}"#.to_owned(),
        ));
        chunks.push(ev("message_stop", r#"{"type":"message_stop"}"#.to_owned()));
        futures::stream::iter(chunks.into_iter().enumerate())
            .then(move |(i, c)| {
                let wait = waits.get(&i).copied();
                async move {
                    if let Some(wait) = wait {
                        tokio::time::sleep(wait).await;
                    }
                    c
                }
            })
            .boxed()
    }

    async fn run(decider: Arc<dyn ToolCallDecider>, limits: Limits, upstream: UpstreamByteStream) -> String {
        let ti = Arc::new(ToolInterception {
            limits,
            decider,
            recorder: None,
            history: None,
        });
        let ctx = Arc::new(DecisionContext::new("principal", "scope", None));
        run_ctx(ti, ctx, upstream).await
    }

    /// SMA-762 § 5.8: the same as `run_ctx`, with `Format::OpenAiChat` and `AllowAll`.
    async fn run_chat(limits: Limits, upstream: UpstreamByteStream) -> String {
        let ti = Arc::new(ToolInterception {
            limits,
            decider: Arc::new(paigasus_gateway_core::AllowAll),
            recorder: None,
            history: None,
        });
        let ctx = Arc::new(DecisionContext::new("principal", "scope", None));
        let turn = Arc::new(ToolTurn::Unavailable("unit test"));
        let out: Vec<Bytes> = relay(
            Format::OpenAiChat,
            ti.limits,
            upstream,
            RequestMeter { guard: None, usage: None },
            StreamUsage::Chat(UsageScanner::new()),
            None,
            ti,
            ctx,
            turn,
            TERMINAL,
            Vec::new(),
        )
        .map(|r| r.expect("infallible"))
        .collect()
        .await;
        String::from_utf8(out.concat()).expect("utf-8")
    }

    fn one_chunk(bytes: Vec<u8>) -> UpstreamByteStream {
        futures::stream::iter(vec![Ok(Bytes::from(bytes))]).boxed()
    }

    // The manifest entry is `vllm/auto-think__n2__r2.sse`: verdict `reject`, calls `["get_weather"]`,
    // four rules `multi_choice_tool_calls` of class `deviation` (records 221 to 224).
    #[tokio::test]
    async fn a_rejected_stream_logs_each_rule_once() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let capture = include_bytes!("../../../../../libs/paigasus-gateway-core/tests/fixtures/openai/upstreams/vllm/auto-think__n2__r2.sse");
        let _ = run_chat(Limits::defaults(), one_chunk(capture.to_vec())).await;
        let text = logs.text();
        let lines: Vec<&str> = text.lines().filter(|l| l.contains("broke a rule")).collect();
        assert_eq!(lines.len(), 4, "{text}");
        for l in &lines {
            assert!(l.contains(r#"rule="multi_choice_tool_calls""#) && l.contains(r#"class="deviation""#), "{l}");
        }
        assert_eq!(text.matches(r#"rule="multi_choice_tool_calls""#).count(), 4, "{text}");
        // No content of the capture: the call name, the response id and the model name.
        for content in ["get_weather", "chatcmpl", "Qwen3.6", "reasoning"] {
            assert!(!text.contains(content), "log holds `{content}`: {text}");
        }
    }

    #[tokio::test]
    async fn an_accepted_stream_logs_no_rule() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let capture = include_bytes!("../../../../../libs/paigasus-gateway-core/tests/fixtures/openai/upstreams/vllm/auto-nothink__parallel_calls.sse");
        let _ = run_chat(Limits::defaults(), one_chunk(capture.to_vec())).await;
        assert!(!logs.text().contains("broke a rule"), "{}", logs.text());
    }

    // Review Focus 4.
    #[tokio::test]
    async fn the_rule_log_stops_at_the_cap() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let upstream = one_chunk("data: {\"choices\":NaN}\n\n".repeat(300).into_bytes());
        let _ = run_chat(Limits::defaults(), upstream).await;
        let text = logs.text();
        let n = text.lines().filter(|l| l.contains("broke a rule")).count();
        assert_eq!(n, 256, "{text}");
    }

    #[tokio::test]
    async fn a_malformed_body_logs_its_rule() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let ti = ToolInterception {
            limits: Limits::defaults(),
            decider: Arc::new(paigasus_gateway_core::AllowAll),
            recorder: None,
            history: None,
        };
        let ctx = Arc::new(DecisionContext::new("principal", "scope", None));
        let turn = Arc::new(ToolTurn::Unavailable("unit test"));
        let _ = intercept_body(&ti, ti.limits, Format::OpenAiChat, ctx, turn, br#"{"choices":[],"a":1,"a":2}"#, &[]).await;
        let text = logs.text();
        assert!(text.contains(r#"rule="json""#) && text.contains(r#"class="malformed""#), "{text}");
    }

    async fn run_ctx(ti: Arc<ToolInterception>, ctx: Arc<DecisionContext>, upstream: UpstreamByteStream) -> String {
        let turn = Arc::new(ToolTurn::Unavailable("unit test"));
        let out: Vec<Bytes> = relay(
            Format::AnthropicMessages,
            ti.limits,
            upstream,
            RequestMeter { guard: None, usage: None },
            StreamUsage::Chat(UsageScanner::new()),
            None,
            ti,
            ctx,
            turn,
            TERMINAL,
            Vec::new(),
        )
        .map(|r| r.expect("infallible"))
        .collect()
        .await;
        String::from_utf8(out.concat()).expect("utf-8")
    }

    /// Allows everything after a short wait, and records the most decisions ever in flight.
    #[derive(Default)]
    struct SlowCounting {
        in_flight: Arc<AtomicUsize>,
        max_in_flight: Arc<AtomicUsize>,
        calls: Arc<AtomicUsize>,
    }

    impl ToolCallDecider for SlowCounting {
        fn decide(&self, _ctx: Arc<DecisionContext>, _turn: Arc<ToolTurn>, calls: Vec<ToolCall>) -> DecideFuture {
            let (in_flight, max, count) = (Arc::clone(&self.in_flight), Arc::clone(&self.max_in_flight), Arc::clone(&self.calls));
            Box::pin(async move {
                let now = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                max.fetch_max(now, Ordering::SeqCst);
                count.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(30)).await;
                in_flight.fetch_sub(1, Ordering::SeqCst);
                Ok(vec![DecidedCall::from(Decision::Allow); calls.len()])
            })
        }
    }

    /// Never answers for a call named `hang_*`; allows everything else at once.
    struct HangNamed;

    impl ToolCallDecider for HangNamed {
        fn decide(&self, _ctx: Arc<DecisionContext>, _turn: Arc<ToolTurn>, calls: Vec<ToolCall>) -> DecideFuture {
            if calls.iter().any(|c| c.name.starts_with("hang_")) {
                return Box::pin(std::future::pending());
            }
            Box::pin(std::future::ready(Ok(vec![DecidedCall::from(Decision::Allow); calls.len()])))
        }
    }

    /// SMA-730 R1 with interception on: a transport error after an unterminated usage record runs
    /// `finish_scan` before `abort()`, so the reported total is charged, and the core's terminal
    /// frame is the only one.
    #[tokio::test]
    async fn a_transport_error_after_an_unterminated_usage_record_charges_the_reported_tokens() {
        use crate::adapters::http::chat::TERMINAL_SSE_ERROR;
        use crate::adapters::http::chat::tests::{UNTERMINATED_USAGE, admit, make_reqwest_error, sent_guard};
        use crate::test_support::ScriptedStore;
        let store = ScriptedStore::new(admit);
        let upstream = futures::stream::iter(vec![Ok(Bytes::from_static(UNTERMINATED_USAGE))])
            .chain(futures::stream::once(async { Err(make_reqwest_error().await.into()) }))
            .boxed();
        let ti = Arc::new(ToolInterception {
            limits: Limits::defaults(),
            decider: Arc::new(paigasus_gateway_core::AllowAll),
            recorder: None,
            history: None,
        });
        let ctx = Arc::new(DecisionContext::new("principal", "scope", None));
        let turn = Arc::new(ToolTurn::Unavailable("unit test"));
        let out: Vec<Bytes> = intercepted_stream(
            Format::OpenAiChat,
            ti.limits,
            upstream,
            RequestMeter {
                guard: Some(sent_guard(&store)),
                usage: None,
            },
            StreamUsage::Chat(UsageScanner::new()),
            None,
            ti,
            ctx,
            turn,
            TERMINAL_SSE_ERROR.as_bytes(),
            Vec::new(),
        )
        .map(|r| r.expect("infallible"))
        .collect()
        .await;
        let text = String::from_utf8(out.concat()).expect("utf-8");
        assert_eq!(text.matches(TERMINAL_SSE_ERROR.trim()).count(), 1, "{text}");
        assert_eq!(store.charges(), vec![7]);
    }

    fn allow_all(limits: Limits) -> Arc<ToolInterception> {
        Arc::new(ToolInterception {
            limits,
            decider: Arc::new(paigasus_gateway_core::AllowAll),
            recorder: None,
            history: None,
        })
    }

    /// The Anthropic relay with a meter of a draft only, and `prelude` comments before it.
    fn usage_relay(upstream: UpstreamByteStream, sink: &Arc<crate::test_support::MemorySink>, prelude: Vec<Chunk>) -> impl Stream<Item = Result<Bytes, Infallible>> + Send + 'static {
        usage_relay_with(allow_all(Limits::defaults()), upstream, sink, prelude)
    }

    fn usage_relay_with(
        ti: Arc<ToolInterception>,
        upstream: UpstreamByteStream,
        sink: &Arc<crate::test_support::MemorySink>,
        prelude: Vec<Chunk>,
    ) -> impl Stream<Item = Result<Bytes, Infallible>> + Send + 'static {
        intercepted_stream(
            Format::AnthropicMessages,
            ti.limits,
            upstream,
            crate::test_support::usage_meter(sink),
            StreamUsage::Anthropic(crate::adapters::http::anthropic_usage::AnthropicUsageScanner::new()),
            None,
            ti,
            Arc::new(DecisionContext::new("principal", "scope", None)),
            Arc::new(ToolTurn::Unavailable("unit test")),
            TERMINAL,
            prelude,
        )
    }

    /// A vendor error record during a hold ends the client stream while the upstream is open. The
    /// rest of the upstream is read for the record, with a draft and no guard.
    #[tokio::test]
    async fn the_rest_of_the_vendor_stream_is_read_for_the_record() {
        let event = |name: &str, data: &str| Ok(Bytes::from(format!("event: {name}\ndata: {data}\n\n")));
        let upstream = futures::stream::iter(vec![
            event("message_start", r#"{"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","content":[],"model":"claude-x","stop_reason":null,"usage":{"input_tokens":5,"output_tokens":1}}}"#),
            event("content_block_start", r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_0","name":"a","input":{}}}"#),
            event("error", r#"{"type":"error","error":{"type":"overloaded_error","message":"busy"}}"#),
            event("message_delta", r#"{"type":"message_delta","delta":{"stop_reason":"tool_use","stop_sequence":null},"usage":{"output_tokens":7}}"#),
        ])
        .boxed();
        let sink = Arc::new(crate::test_support::MemorySink::default());
        let _out: Vec<Bytes> = usage_relay(upstream, &sink, Vec::new()).map(|r| r.expect("infallible")).collect().await;
        let r = sink.only();
        assert_eq!((r.outcome, r.usage_source), (UsageOutcome::UpstreamError, crate::domain::usage::UsageSource::Reported));
        assert_eq!((r.tokens.input, r.tokens.output), (Some(5), Some(7)));
    }

    /// A chat stream with one tool call of `name`, one record for each chunk.
    fn chat_tool_stream(name: &str, usage: bool) -> UpstreamByteStream {
        let mut records = vec![
            r#"{"id":"c","object":"chat.completion.chunk","choices":[{"index":0,"delta":{"role":"assistant","content":"a"},"finish_reason":null}]}"#.to_owned(),
            format!(
                r#"{{"id":"c","object":"chat.completion.chunk","choices":[{{"index":0,"delta":{{"tool_calls":[{{"index":0,"id":"t","type":"function","function":{{"name":"{name}","arguments":"{{}}"}}}}]}},"finish_reason":null}}]}}"#
            ),
            r#"{"id":"c","object":"chat.completion.chunk","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}"#.to_owned(),
        ];
        if usage {
            records.push(r#"{"id":"c","object":"chat.completion.chunk","choices":[],"usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15}}"#.to_owned());
        }
        records.push("[DONE]".to_owned());
        futures::stream::iter(records.into_iter().map(|r| Ok(Bytes::from(format!("data: {r}\n\n"))))).boxed()
    }

    async fn chat_run(ti: Arc<ToolInterception>, upstream: UpstreamByteStream, meter: RequestMeter, filter: Option<UsageRecordFilter>) -> String {
        let out: Vec<Bytes> = intercepted_stream(
            Format::OpenAiChat,
            ti.limits,
            upstream,
            meter,
            StreamUsage::Chat(UsageScanner::new()),
            filter,
            ti,
            Arc::new(DecisionContext::new("principal", "scope", None)),
            Arc::new(ToolTurn::Unavailable("unit test")),
            TERMINAL,
            Vec::new(),
        )
        .map(|r| r.expect("infallible"))
        .collect()
        .await;
        String::from_utf8(out.concat()).expect("utf-8")
    }

    /// The interceptor gets the stream that it gets with no usage option.
    #[tokio::test]
    async fn the_interceptor_does_not_see_the_usage_record() {
        for decider in [Arc::new(paigasus_gateway_core::AllowAll) as Arc<dyn ToolCallDecider>, Arc::new(BlockRm)] {
            for name in ["f", "rm"] {
                let ti = Arc::new(ToolInterception {
                    limits: Limits::defaults(),
                    decider: Arc::clone(&decider),
                    recorder: None,
                    history: None,
                });
                let sink = Arc::new(crate::test_support::MemorySink::default());
                let filtered = chat_run(Arc::clone(&ti), chat_tool_stream(name, true), crate::test_support::usage_meter(&sink), Some(UsageRecordFilter::new())).await;
                let plain = chat_run(ti, chat_tool_stream(name, false), RequestMeter { guard: None, usage: None }, None).await;
                assert!(plain.contains("[DONE]"), "{plain}");
                assert_eq!(filtered, plain, "{name}");
                assert_eq!(sink.only().usage_source, crate::domain::usage::UsageSource::Reported);
            }
        }
    }

    /// The interceptor ends the client stream early. The usage record then arrives in the rest of
    /// the vendor stream, which only the scanner reads.
    #[tokio::test]
    async fn the_rest_of_a_filtered_stream_is_read_for_the_record() {
        let records = [
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"t","type":"function","function":{"name":"f","arguments":"{"}}]}}]}"#,
            r#"{"error":{"message":"busy","type":"server_error"}}"#,
            r#"{"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15}}"#,
            "[DONE]",
        ];
        let upstream = futures::stream::iter(records.map(|r| Ok(Bytes::from(format!("data: {r}\n\n"))))).boxed();
        let sink = Arc::new(crate::test_support::MemorySink::default());
        let out = chat_run(allow_all(Limits::defaults()), upstream, crate::test_support::usage_meter(&sink), Some(UsageRecordFilter::new())).await;
        assert!(out.contains("busy") && !out.contains("total_tokens"), "{out}");
        let r = sink.only();
        assert_eq!((r.outcome, r.usage_source), (UsageOutcome::UpstreamError, crate::domain::usage::UsageSource::Reported));
        assert_eq!((r.tokens.input, r.tokens.output), (Some(10), Some(5)));
    }

    /// A decider that never answers.
    struct NeverDecides;

    impl ToolCallDecider for NeverDecides {
        fn decide(&self, _ctx: Arc<DecisionContext>, _turn: Arc<ToolTurn>, _calls: Vec<ToolCall>) -> DecideFuture {
            Box::pin(std::future::pending())
        }
    }

    /// One Anthropic answer with a tool call and its final usage, all in one chunk.
    fn whole_answer() -> Bytes {
        let records = [
            r#"{"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","content":[],"model":"claude-x","stop_reason":null,"usage":{"input_tokens":5,"output_tokens":1}}}"#,
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_0","name":"a","input":{}}}"#,
            r#"{"type":"content_block_stop","index":0}"#,
            r#"{"type":"message_delta","delta":{"stop_reason":"tool_use","stop_sequence":null},"usage":{"output_tokens":7}}"#,
            r#"{"type":"message_stop"}"#,
        ];
        Bytes::from(records.map(|r| format!("data: {r}\n\n")).concat())
    }

    /// The relay reads the final usage of the vendor while it still holds frames of the answer. A
    /// client that leaves then did not get the answer.
    #[tokio::test]
    async fn a_client_that_leaves_during_a_hold_is_cancelled() {
        let never = Arc::new(ToolInterception {
            limits: Limits::defaults(),
            decider: Arc::new(NeverDecides),
            recorder: None,
            history: None,
        });
        // With `allow_all` the frames are decided, but the client took only the first one.
        for ti in [never, allow_all(Limits::defaults())] {
            let sink = Arc::new(crate::test_support::MemorySink::default());
            let upstream = futures::stream::iter(vec![Ok(whole_answer())]).chain(futures::stream::pending()).boxed();
            let mut stream = Box::pin(usage_relay_with(ti, upstream, &sink, Vec::new()));
            stream.next().await.expect("the first frame").expect("infallible");
            drop(stream);
            let r = sink.only();
            assert_eq!((r.outcome, r.usage_source), (UsageOutcome::Cancelled, crate::domain::usage::UsageSource::Reported));
        }
    }

    /// The client has every frame, and the vendor did not close the stream yet.
    #[tokio::test]
    async fn a_client_that_leaves_after_the_last_frame_is_succeeded() {
        use futures::FutureExt;

        let sink = Arc::new(crate::test_support::MemorySink::default());
        let upstream = futures::stream::iter(vec![Ok(whole_answer())]).chain(futures::stream::pending()).boxed();
        let mut stream = Box::pin(usage_relay(upstream, &sink, Vec::new()));
        let mut out = Vec::new();
        while let Some(Some(chunk)) = stream.next().now_or_never() {
            out.extend_from_slice(&chunk.expect("infallible"));
        }
        assert!(String::from_utf8(out).expect("utf-8").contains("message_stop"));
        drop(stream);
        assert_eq!(sink.only().outcome, UsageOutcome::Succeeded);
    }

    /// The same with no final usage of the vendor: the end marker is the proof that the client has
    /// the whole answer, and a held tool call still is not.
    #[tokio::test]
    async fn the_end_marker_counts_only_when_the_client_has_every_frame() {
        use futures::FutureExt;

        let records = [
            r#"{"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","content":[],"model":"claude-x","stop_reason":null,"usage":{"input_tokens":5,"output_tokens":1}}}"#,
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_0","name":"a","input":{}}}"#,
            r#"{"type":"content_block_stop","index":0}"#,
            r#"{"type":"message_stop"}"#,
        ];
        let answer = Bytes::from(records.map(|r| format!("data: {r}\n\n")).concat());
        let never = Arc::new(ToolInterception {
            limits: Limits::defaults(),
            decider: Arc::new(NeverDecides),
            recorder: None,
            history: None,
        });
        for (ti, want) in [(allow_all(Limits::defaults()), UsageOutcome::Succeeded), (never, UsageOutcome::Cancelled)] {
            let sink = Arc::new(crate::test_support::MemorySink::default());
            let upstream = futures::stream::iter(vec![Ok(answer.clone())]).chain(futures::stream::pending()).boxed();
            let mut stream = Box::pin(usage_relay_with(ti, upstream, &sink, Vec::new()));
            while let Some(Some(chunk)) = stream.next().now_or_never() {
                chunk.expect("infallible");
            }
            drop(stream);
            let r = sink.only();
            assert_eq!((r.outcome, r.usage_source), (want, crate::domain::usage::UsageSource::Estimated));
        }
    }

    /// A vendor error record with no hold open goes to the client, and the vendor then closes the
    /// stream cleanly.
    #[tokio::test]
    async fn a_vendor_error_record_with_no_hold_is_an_upstream_error() {
        let sink = Arc::new(crate::test_support::MemorySink::default());
        let error = Bytes::from_static(b"event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"busy\"}}\n\n");
        let upstream = futures::stream::iter(vec![Ok(error)]).boxed();
        let out: Vec<Bytes> = usage_relay(upstream, &sink, Vec::new()).map(|r| r.expect("infallible")).collect().await;
        assert!(String::from_utf8(out.concat()).expect("utf-8").contains("overloaded_error"));
        assert_eq!(sink.only().outcome, UsageOutcome::UpstreamError);
    }

    #[tokio::test]
    async fn a_clean_intercepted_stream_is_succeeded() {
        let sink = Arc::new(crate::test_support::MemorySink::default());
        let _out: Vec<Bytes> = usage_relay(tool_blocks(&["a"], Duration::ZERO), &sink, Vec::new()).map(|r| r.expect("infallible")).collect().await;
        let r = sink.only();
        assert_eq!((r.outcome, r.first_byte_ms.is_some()), (UsageOutcome::Succeeded, true));
    }

    /// The first byte time is that of the first chunk of the answer, not of a prelude comment.
    #[tokio::test]
    async fn the_first_byte_time_is_not_the_prelude() {
        let sink = Arc::new(crate::test_support::MemorySink::default());
        let upstream = futures::stream::pending().boxed();
        let mut stream = Box::pin(usage_relay(upstream, &sink, vec![Bytes::from_static(b": paigasus-decision {}\n\n")]));
        stream.next().await.expect("the prelude").expect("infallible");
        drop(stream);
        assert_eq!(sink.only().first_byte_ms, None);
    }

    /// The intercepting relay feeds the scanner itself: a stream that the client drops before the
    /// upstream ends still counts the cache tokens of its `message_start`.
    #[tokio::test]
    async fn a_dropped_stream_records_the_cache_tokens_of_the_message_start() {
        use crate::adapters::http::anthropic_usage::AnthropicUsageScanner;
        use crate::adapters::http::chat::tests::{admit, sent_guard};
        use crate::test_support::{ScriptedStore, cache_series};
        use metrics_util::debugging::DebuggingRecorder;

        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        // The test runtime has one thread, so the stream runs on the thread of this recorder.
        let _recorder = metrics::set_default_local_recorder(&recorder);
        let store = ScriptedStore::new(admit);
        let mut guard = sent_guard(&store);
        guard.set_endpoint("messages");
        let start = Bytes::from_static(
            b"event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":5,\"cache_creation_input_tokens\":40,\"cache_read_input_tokens\":300,\"output_tokens\":1}}}\n\n",
        );
        // The upstream stays open after the first chunk.
        let upstream = futures::stream::iter(vec![Ok(start.clone())]).chain(futures::stream::pending()).boxed();
        let ti = Arc::new(ToolInterception {
            limits: Limits::defaults(),
            decider: Arc::new(paigasus_gateway_core::AllowAll),
            recorder: None,
            history: None,
        });
        let mut stream = Box::pin(intercepted_stream(
            Format::AnthropicMessages,
            ti.limits,
            upstream,
            RequestMeter { guard: Some(guard), usage: None },
            StreamUsage::Anthropic(AnthropicUsageScanner::new()),
            None,
            ti,
            Arc::new(DecisionContext::new("principal", "scope", None)),
            Arc::new(ToolTurn::Unavailable("unit test")),
            TERMINAL,
            Vec::new(),
        ));
        let first = stream.next().await.expect("the first record passes").expect("infallible");
        assert!(start.starts_with(&first), "{first:?}");
        drop(stream);
        let want = [(("messages".to_owned(), "read".to_owned()), 300), (("messages".to_owned(), "write".to_owned()), 40)];
        assert_eq!(cache_series(&snapshotter), want.into());
    }

    /// P-5: two holds, decided one after the other, never both at once.
    #[tokio::test]
    async fn the_decider_runs_one_hold_at_a_time() {
        let decider = Arc::new(SlowCounting::default());
        let text = run(decider.clone(), Limits::defaults(), two_tool_blocks("read_file", "list_dir", Duration::ZERO)).await;
        assert!(text.contains(r#""decision":"allow","basis":"decider""#), "{text}");
        assert_eq!(decider.calls.load(Ordering::SeqCst), 2);
        assert_eq!(decider.max_in_flight.load(Ordering::SeqCst), 1);
    }

    /// When a timeout rules on the hold being decided, its future is dropped and the next
    /// hold is decided. The second hold completes 600 ms after the first, so its own deadline
    /// (1.6 s) lies 600 ms after the first one's (1 s): kept, the stale future would hold it until
    /// that deadline and it would be blocked too. Wide margins, for a loaded CI runner.
    #[tokio::test]
    async fn a_timed_out_decision_does_not_block_the_next_hold() {
        let limits = Limits {
            decide_timeout: Duration::from_secs(1),
            ..Limits::defaults()
        };
        let text = tokio::time::timeout(
            Duration::from_secs(5),
            run(Arc::new(HangNamed), limits, two_tool_blocks("hang_x", "read_file", Duration::from_millis(600))),
        )
        .await
        .expect("the stream ends");
        assert!(
            text.contains(r#""name":"hang_x","name_sha256_8""#) && text.contains(&format!(r#""code":"{}""#, BlockCode::DeciderError.as_kebab())),
            "{text}"
        );
        assert!(text.contains(r#""name":"read_file","name_sha256_8""#), "{text}");
        let read_file_report = text
            .lines()
            .find(|l| l.contains(r#""name":"read_file""#) && l.starts_with(": paigasus-decision"))
            .expect("a report for read_file");
        assert!(read_file_report.contains(r#""decision":"allow","basis":"decider""#), "{read_file_report}");
        assert!(text.contains(r#""name":"read_file","input":{}"#), "the allowed call is forwarded: {text}");
    }

    /// Records the hold start that the relay gives and the instant of the call, and allows
    /// everything after `wait`.
    struct HoldStarts {
        wait: Duration,
        seen: Arc<std::sync::Mutex<Vec<(Instant, Instant)>>>,
    }

    impl ToolCallDecider for HoldStarts {
        fn decide(&self, _ctx: Arc<DecisionContext>, _turn: Arc<ToolTurn>, _calls: Vec<ToolCall>) -> DecideFuture {
            unreachable!("the relay calls decide_by")
        }

        fn decide_by(&self, _ctx: Arc<DecisionContext>, _turn: Arc<ToolTurn>, calls: Vec<ToolCall>, hold_start: Instant) -> DecideFuture {
            self.seen.lock().expect("lock").push((hold_start, Instant::now()));
            let wait = self.wait;
            Box::pin(async move {
                tokio::time::sleep(wait).await;
                Ok(vec![DecidedCall::from(Decision::Allow); calls.len()])
            })
        }
    }

    /// SMA-855 D35, P-10: the second hold of a stream waits behind the first decision, and the
    /// relay still gives its own completion instant as the hold start, not the instant its
    /// decision starts. The first decision takes 300 ms; the assertion needs only 200 ms of the
    /// wait, so a loaded runner (which only makes the wait longer) cannot red it.
    #[tokio::test]
    async fn a_queued_hold_is_decided_by_its_own_completion() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let decider = Arc::new(HoldStarts {
            wait: Duration::from_millis(300),
            seen: Arc::clone(&seen),
        });
        let text = run(decider, Limits::defaults(), two_tool_blocks("read_file", "list_dir", Duration::ZERO)).await;
        assert!(text.contains(r#""name":"list_dir","input":{}"#), "{text}");
        let seen = seen.lock().expect("lock").clone();
        assert_eq!(seen.len(), 2, "two holds, two decide_by calls");
        let (hold_start, called) = seen[1];
        assert!(
            called.saturating_duration_since(hold_start) >= Duration::from_millis(200),
            "{:?}",
            called.saturating_duration_since(hold_start)
        );
    }

    // ---- the queued holds of a stream are decided together (SMA-857 D23) -----------------------

    /// One decider call: `None` sizes for a `decide_by`, the hold sizes for a `decide_holds`, the
    /// call names in order, and the instant of the call.
    type Seen = (Option<Vec<usize>>, Vec<String>, Instant);

    /// A decider for the batch tests. A `decide_by` of a call named `slow_*` waits `slow`; one of a
    /// call named `hang_*` never answers. A `decide_holds` waits `batch`, never answers when a call
    /// is named `hang_*`, blocks the holds whose first call is in `block`, and, with `short`, gives
    /// one decision too few. Every call is recorded.
    #[derive(Default)]
    struct Batching {
        slow: Duration,
        batch: Duration,
        block: Vec<&'static str>,
        short: bool,
        seen: Arc<std::sync::Mutex<Vec<Seen>>>,
        /// The `hold_start` of each `decide_holds` call.
        batch_starts: Arc<std::sync::Mutex<Vec<Instant>>>,
    }

    impl Batching {
        fn seen(&self) -> Vec<Seen> {
            self.seen.lock().expect("lock").clone()
        }
    }

    fn call_names(calls: &[ToolCall]) -> Vec<String> {
        calls.iter().map(|c| c.name.clone()).collect()
    }

    impl ToolCallDecider for Batching {
        fn decide(&self, _ctx: Arc<DecisionContext>, _turn: Arc<ToolTurn>, _calls: Vec<ToolCall>) -> DecideFuture {
            unreachable!("the relay calls decide_by or decide_holds")
        }

        fn decide_by(&self, _ctx: Arc<DecisionContext>, _turn: Arc<ToolTurn>, calls: Vec<ToolCall>, _hold_start: Instant) -> DecideFuture {
            self.seen.lock().expect("lock").push((None, call_names(&calls), Instant::now()));
            if calls.iter().any(|c| c.name.starts_with("hang_")) {
                return Box::pin(std::future::pending());
            }
            let wait = if calls.iter().any(|c| c.name.starts_with("slow_")) { self.slow } else { Duration::ZERO };
            Box::pin(async move {
                tokio::time::sleep(wait).await;
                Ok(vec![DecidedCall::from(Decision::Allow); calls.len()])
            })
        }

        fn decide_holds(&self, _ctx: Arc<DecisionContext>, _turn: Arc<ToolTurn>, holds: Vec<Vec<ToolCall>>, hold_start: Instant) -> DecideFuture {
            self.batch_starts.lock().expect("lock").push(hold_start);
            let names: Vec<String> = holds.iter().flat_map(|h| call_names(h)).collect();
            self.seen.lock().expect("lock").push((Some(holds.iter().map(Vec::len).collect()), names.clone(), Instant::now()));
            if names.iter().any(|n| n.starts_with("hang_")) {
                return Box::pin(std::future::pending());
            }
            let mut out: Vec<DecidedCall> = holds
                .iter()
                .flat_map(|h| {
                    let blocked = h.first().is_some_and(|c| self.block.contains(&c.name.as_str()));
                    let d = if blocked { Decision::Block { code: BlockCode::Policy } } else { Decision::Allow };
                    vec![DecidedCall::from(d); h.len()]
                })
                .collect();
            if self.short {
                out.pop();
            }
            let wait = self.batch;
            Box::pin(async move {
                tokio::time::sleep(wait).await;
                Ok(out)
            })
        }
    }

    /// The report entries of the call `name` in the client bytes.
    fn entries_of<'a>(text: &'a str, name: &str) -> Vec<&'a str> {
        let key = format!(r#""name":"{name}","name_sha256_8""#);
        text.match_indices(&key)
            .map(|(at, _)| {
                let start = text[..at].rfind('{').expect("an entry opens");
                let end = at + text[at..].find('}').expect("an entry closes");
                &text[start..=end]
            })
            .collect()
    }

    /// Where the call `name` is forwarded in the client bytes, `None` when it is not forwarded.
    fn forwarded_at(text: &str, name: &str) -> Option<usize> {
        text.find(&format!(r#""name":"{name}","input":{{}}"#))
    }

    /// D23: the first hold is decided alone; the three holds that complete while it waits go to
    /// ONE `decide_holds` call, in completion order. Every call is allowed and goes out in
    /// stream order.
    #[tokio::test]
    async fn three_holds_queued_behind_a_slow_decision_are_decided_in_one_call() {
        let decider = Arc::new(Batching {
            slow: Duration::from_millis(300),
            batch: Duration::from_millis(300),
            ..Batching::default()
        });
        let text = run(decider.clone(), Limits::defaults(), tool_blocks(&["slow_a", "b", "c", "d"], Duration::ZERO)).await;
        let seen: Vec<(Option<Vec<usize>>, Vec<String>)> = decider.seen().into_iter().map(|(s, n, _)| (s, n)).collect();
        assert_eq!(seen, [(None, vec!["slow_a".to_owned()]), (Some(vec![1, 1, 1]), vec!["b".to_owned(), "c".to_owned(), "d".to_owned()])]);
        let at: Vec<Option<usize>> = ["slow_a", "b", "c", "d"].iter().map(|n| forwarded_at(&text, n)).collect();
        assert!(at.iter().all(Option::is_some), "every call is forwarded: {text}");
        assert!(at.windows(2).all(|w| w[0] < w[1]), "in stream order: {at:?}");
        for n in ["slow_a", "b", "c", "d"] {
            let e = entries_of(&text, n);
            assert_eq!(e.len(), 1, "{n}: {text}");
            assert!(e[0].contains(r#""decision":"allow""#) && e[0].contains(r#""basis":"decider""#), "{}", e[0]);
        }
    }

    /// D23: the batch result is split by the call counts, so each hold gets its own decisions.
    /// The second case blocks the FIRST hold of the batch, so a reversed split cannot pass.
    #[tokio::test]
    async fn the_results_go_to_the_right_holds() {
        for (block, blocked) in [("c", "c"), ("b", "b")] {
            let decider = Arc::new(Batching {
                slow: Duration::from_millis(300),
                block: vec![block],
                ..Batching::default()
            });
            let text = run(decider.clone(), Limits::defaults(), tool_blocks(&["slow_a", "b", "c", "d"], Duration::ZERO)).await;
            assert_eq!(decider.seen().len(), 2, "one decide_by, one decide_holds");
            for n in ["slow_a", "b", "c", "d"] {
                let e = entries_of(&text, n);
                assert_eq!(e.len(), 1, "{n} is reported once: {text}");
                if n == blocked {
                    assert!(e[0].contains(r#""decision":"block""#), "{n}: {}", e[0]);
                    assert!(forwarded_at(&text, n).is_none(), "{n} is not forwarded: {text}");
                } else {
                    assert!(e[0].contains(r#""decision":"allow""#), "{n}: {}", e[0]);
                    assert!(forwarded_at(&text, n).is_some(), "{n} is forwarded: {text}");
                }
            }
        }
    }

    /// Review Focus 1. a and b complete at t = 0, c at 700 ms. `decide_by(a)` takes 800 ms. The
    /// batch [b, c] starts at 800 ms and takes 400 ms, to 1200 ms. b's own deadline (1000 ms) rules
    /// on b first: b gets exactly one report, `on_failure`, and the batch answer for b is dropped.
    /// c (deadline 1700 ms) gets the batch result. Margins of 200 ms or more, for a loaded runner.
    #[tokio::test]
    async fn a_hold_ruled_on_during_its_batch_is_skipped_and_the_others_get_their_results() {
        let limits = Limits {
            decide_timeout: Duration::from_secs(1),
            on_failure: OnFailure::Allow,
            ..Limits::defaults()
        };
        let decider = Arc::new(Batching {
            slow: Duration::from_millis(800),
            batch: Duration::from_millis(400),
            ..Batching::default()
        });
        let upstream = timed_blocks(&["slow_a", "b", "c"], &[Duration::ZERO, Duration::ZERO, Duration::from_millis(700)]);
        let start = Instant::now();
        let text = tokio::time::timeout(Duration::from_secs(5), run(decider.clone(), limits, upstream)).await.expect("the stream ends");
        let seen = decider.seen();
        assert_eq!(seen.iter().map(|(s, _, _)| s.clone()).collect::<Vec<_>>(), [None, Some(vec![1, 1])], "{seen:?}");
        // The batch hold start is the completion of its FIRST hold, b (t = 0), not of c (700 ms).
        let starts = decider.batch_starts.lock().expect("lock").clone();
        assert_eq!(starts.len(), 1);
        let since = starts[0].saturating_duration_since(start);
        assert!(since < Duration::from_millis(300), "the batch counts from b's completion: {since:?}");
        let b = entries_of(&text, "b");
        assert_eq!(b.len(), 1, "b has exactly one report: {text}");
        assert!(b[0].contains(r#""basis":"on_failure""#), "the timeout ruled on b: {}", b[0]);
        let c = entries_of(&text, "c");
        assert_eq!(c.len(), 1, "c has exactly one report: {text}");
        assert!(c[0].contains(r#""decision":"allow""#) && c[0].contains(r#""basis":"decider""#), "c has the batch result: {}", c[0]);
        let at: Vec<Option<usize>> = ["slow_a", "b", "c"].iter().map(|n| forwarded_at(&text, n)).collect();
        assert!(at.iter().all(Option::is_some) && at.windows(2).all(|w| w[0] < w[1]), "released in stream order: {at:?}");
    }

    /// D23: a batch future is dropped only when no hold of it still decides. w (decided alone)
    /// takes 700 ms; x completes at 0 and y at 600 ms, so the batch [x, y] starts at 700 ms and
    /// never answers. x times out at 1000 ms: the future stays, because y still decides. z
    /// completes at 1100 ms and waits. y times out at 1600 ms: then z is decided. A relay that
    /// dropped the future at x's timeout would decide z at about 1100 ms.
    #[tokio::test]
    async fn the_batch_future_is_dropped_only_when_no_hold_of_it_is_deciding() {
        let limits = Limits {
            decide_timeout: Duration::from_secs(1),
            ..Limits::defaults()
        };
        let decider = Arc::new(Batching {
            slow: Duration::from_millis(700),
            ..Batching::default()
        });
        let start = Instant::now();
        let upstream = timed_blocks(
            &["slow_w", "hang_x", "hang_y", "z"],
            &[Duration::ZERO, Duration::ZERO, Duration::from_millis(600), Duration::from_millis(500)],
        );
        let text = tokio::time::timeout(Duration::from_secs(6), run(decider.clone(), limits, upstream)).await.expect("the stream ends");
        let seen = decider.seen();
        assert_eq!(
            seen.iter().map(|(s, n, _)| (s.clone(), n.clone())).collect::<Vec<_>>()[1],
            (Some(vec![1, 1]), vec!["hang_x".to_owned(), "hang_y".to_owned()])
        );
        let (sizes, names, at) = seen.last().expect("z was decided").clone();
        assert_eq!((sizes, names), (None, vec!["z".to_owned()]));
        let waited = at.saturating_duration_since(start);
        assert!(waited >= Duration::from_millis(1450), "z waited for y's timeout: {waited:?}");
        let z = entries_of(&text, "z");
        assert_eq!(z.len(), 1, "{text}");
        assert!(z[0].contains(r#""decision":"allow""#) && z[0].contains(r#""basis":"decider""#), "{}", z[0]);
        for n in ["hang_x", "hang_y"] {
            let e = entries_of(&text, n);
            assert_eq!(e.len(), 1, "{n}: {text}");
            assert!(e[0].contains(&format!(r#""code":"{}""#, BlockCode::DeciderError.as_kebab())), "{n}: {}", e[0]);
        }
    }

    /// D23: a batch result of the wrong length is a decider error for every hold of the batch,
    /// not a short last hold.
    #[tokio::test]
    async fn a_wrong_length_batch_result_errs_every_hold() {
        let decider = Arc::new(Batching {
            slow: Duration::from_millis(300),
            short: true,
            ..Batching::default()
        });
        let text = run(decider.clone(), Limits::defaults(), tool_blocks(&["slow_a", "b", "c"], Duration::ZERO)).await;
        assert_eq!(decider.seen().len(), 2, "one decide_by, one decide_holds");
        assert!(forwarded_at(&text, "slow_a").is_some(), "{text}");
        for n in ["b", "c"] {
            let e = entries_of(&text, n);
            assert_eq!(e.len(), 1, "{n}: {text}");
            assert!(e[0].contains(&format!(r#""code":"{}""#, BlockCode::DeciderError.as_kebab())), "{n}: {}", e[0]);
            assert!(forwarded_at(&text, n).is_none(), "{n}: {text}");
        }
        // The client bytes do not show the reason; the split that feeds each hold does.
        let wrong = DeciderError { reason: "wrong_length" };
        assert_eq!(split_batch(&[1, 1], Ok(vec![DecidedCall::from(Decision::Allow)])), [Err(wrong), Err(wrong)]);
        let boom = DeciderError { reason: "boom" };
        assert_eq!(split_batch(&[2, 1], Err(boom)), [Err(boom), Err(boom)], "an Err goes to every hold");
        let ok = split_batch(&[2, 0, 1], Ok(vec![DecidedCall::from(Decision::Allow); 3]));
        assert_eq!(ok.iter().map(|r| r.as_ref().map(Vec::len)).collect::<Vec<_>>(), [Ok(2), Ok(0), Ok(1)]);
    }

    /// Counts the decide calls of the Cedar decider.
    #[derive(Default)]
    struct CountingCedar(Arc<AtomicUsize>);

    impl ToolCallDecider for CountingCedar {
        fn decide(&self, ctx: Arc<DecisionContext>, turn: Arc<ToolTurn>, calls: Vec<ToolCall>) -> DecideFuture {
            self.0.fetch_add(1, Ordering::SeqCst);
            crate::application::tool_policy::CedarDecider::new(Arc::new(DecisionRecorder::tracing())).decide(ctx, turn, calls)
        }
    }

    /// Preflight F14: a stream with two holds decides twice and records ONE overhead sample, and
    /// that sample holds the request-side time plus both decide calls.
    #[tokio::test]
    async fn a_stream_with_two_holds_records_one_overhead_sample() {
        use crate::application::tool_policy::OverheadSample;
        use crate::application::tool_policy::testing::{self, FakeSource, ORG_A_PRN, PRINCIPAL, Snap, chat_request, settings};
        use paigasus_gateway_core::{TenantMode, parse_request};

        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let source = FakeSource::new(testing::FLOOR, testing::PERMIT_ALL);
        let policy = testing::policy(&source, settings(TenantMode::Enforce));
        let body = chat_request(&[], "");
        let turn = parse_request(Format::OpenAiChat, &body);
        let ctx = DecisionContext::new(PRINCIPAL, ORG_A_PRN, None);
        let out = policy.apply(&ctx, "m", Format::OpenAiChat, &turn, body).await.expect("apply");
        let snapshot = Arc::clone(&out.snapshot);
        let ctx = Arc::new(ctx.with_policy(out.snapshot));
        let calls = Arc::new(AtomicUsize::new(0));
        let ti = Arc::new(ToolInterception {
            limits: Limits::defaults(),
            decider: Arc::new(CountingCedar(Arc::clone(&calls))),
            recorder: None,
            history: None,
        });
        let s = relay(
            Format::AnthropicMessages,
            ti.limits,
            two_tool_blocks("read_file", "list_dir", Duration::ZERO),
            RequestMeter { guard: None, usage: None },
            StreamUsage::Chat(UsageScanner::new()),
            None,
            ti,
            ctx,
            Arc::new(turn),
            TERMINAL,
            Vec::new(),
        );
        let s = keep_until_end(s, OverheadSample::new(Arc::clone(&snapshot)));
        let text = String::from_utf8(s.map(|r| r.expect("infallible")).collect::<Vec<Bytes>>().await.concat()).expect("utf-8");
        assert!(text.contains(r#""name":"list_dir","input":{}"#), "both calls are allowed: {text}");
        assert_eq!(calls.load(Ordering::SeqCst), 2, "two holds, two decide calls");
        let samples = Snap::take(&snapshotter).histogram(names::GATEWAY_TOOL_POLICY_OVERHEAD_SECONDS);
        assert_eq!(samples.len(), 1, "one sample per request, not per hold: {samples:?}");
        assert!(snapshot.decide_elapsed() > Duration::ZERO);
        assert_eq!(samples[0], snapshot.overhead().as_secs_f64(), "the request side plus both decide calls");
    }

    /// SMA-752 § 6.5.3: the prelude goes out before the first upstream frame.
    #[tokio::test]
    async fn the_prelude_goes_out_before_the_first_upstream_frame() {
        let ti = Arc::new(ToolInterception {
            limits: Limits::defaults(),
            decider: Arc::new(paigasus_gateway_core::AllowAll),
            recorder: None,
            history: None,
        });
        let ctx = Arc::new(DecisionContext::new("principal", "scope", None));
        let turn = Arc::new(ToolTurn::Unavailable("unit test"));
        let prelude = vec![Bytes::from_static(b": p1\n\n"), Bytes::from_static(b": p2\n\n")];
        let out: Vec<Bytes> = relay(
            Format::AnthropicMessages,
            ti.limits,
            two_tool_blocks("a", "b", Duration::ZERO),
            RequestMeter { guard: None, usage: None },
            StreamUsage::Chat(UsageScanner::new()),
            None,
            ti,
            ctx,
            turn,
            TERMINAL,
            prelude,
        )
        .map(|r| r.expect("infallible"))
        .collect()
        .await;
        assert_eq!(&out[..2], [Bytes::from_static(b": p1\n\n"), Bytes::from_static(b": p2\n\n")]);
        assert!(String::from_utf8_lossy(&out[2]).starts_with("event: message_start"), "{:?}", out[2]);
    }

    // ---- the decision log (SMA-755) ------------------------------------------------------------

    use paigasus_gateway_core::decision_log::{AppliedEffect, DecisionRecord, RecordBasis, Side};
    use paigasus_kernel::tool_policy::Effect;

    use crate::application::decision_log::DigestKey;
    use crate::application::tool_policy::testing::{self, FakeSource, ORG_A_PRN, PRINCIPAL, chat_request, settings};
    use crate::domain::decision_log::{MemoryDecisionLog, OsEntropy};
    use crate::domain::limits::SystemClock;

    /// A recorder over a memory log. `key` gives it a digest key.
    fn memory_recorder(wants_digest: bool, key: bool) -> (Arc<MemoryDecisionLog>, Arc<DecisionRecorder>) {
        let log = Arc::new(MemoryDecisionLog::new(wants_digest));
        let key = key.then(|| DigestKey::new("k1".into(), "k".repeat(32).into()).expect("key"));
        let rec = Arc::new(DecisionRecorder::new(log.clone(), Arc::new(SystemClock), Arc::new(OsEntropy), key));
        (log, rec)
    }

    fn ti_with_recorder(limits: Limits, decider: Arc<dyn ToolCallDecider>, rec: &Arc<DecisionRecorder>) -> Arc<ToolInterception> {
        Arc::new(ToolInterception {
            limits,
            decider,
            recorder: Some(Arc::clone(rec)),
            history: None,
        })
    }

    /// Blocks a call named `rm`, allows the rest. It adds no detail.
    struct BlockRm;

    impl ToolCallDecider for BlockRm {
        fn decide(&self, _ctx: Arc<DecisionContext>, _turn: Arc<ToolTurn>, calls: Vec<ToolCall>) -> DecideFuture {
            Box::pin(std::future::ready(Ok(calls
                .iter()
                .map(|c| DecidedCall::from(if c.name == "rm" { Decision::Block { code: BlockCode::Policy } } else { Decision::Allow }))
                .collect())))
        }
    }

    /// The Cedar decider, after a short wait.
    struct SlowCedar(crate::application::tool_policy::CedarDecider);

    impl ToolCallDecider for SlowCedar {
        fn decide(&self, ctx: Arc<DecisionContext>, turn: Arc<ToolTurn>, calls: Vec<ToolCall>) -> DecideFuture {
            let inner = self.0.decide(ctx, turn, calls);
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(100)).await;
                inner.await
            })
        }
    }

    fn plain_ctx() -> Arc<DecisionContext> {
        Arc::new(DecisionContext::new("principal", "scope", None))
    }

    /// A context with the request snapshot of the Cedar policy: the floor forbids `rm`.
    async fn cedar_ctx(mode: paigasus_gateway_core::TenantMode) -> Arc<DecisionContext> {
        cedar_ctx_opted(mode, &[]).await
    }

    /// A context whose org opted in to the webhook providers `webhooks` (SMA-856 D8).
    async fn cedar_ctx_opted(mode: paigasus_gateway_core::TenantMode, webhooks: &[&str]) -> Arc<DecisionContext> {
        use paigasus_gateway_core::{Format as Fmt, parse_request};
        let source = FakeSource::new(testing::FLOOR, testing::PERMIT_ALL);
        let policy = testing::policy(&source, settings(mode));
        let req = chat_request(&[], "");
        let turn = parse_request(Fmt::OpenAiChat, &req);
        let ctx = DecisionContext::new(PRINCIPAL, ORG_A_PRN, None);
        let out = policy.apply(&ctx, "m", Fmt::OpenAiChat, &turn, req).await.expect("apply");
        Arc::new(ctx.with_policy(Arc::new(
            paigasus_gateway_core::PolicySnapshot::clone(&out.snapshot).with_webhooks(webhooks.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>().into()),
        )))
    }

    fn names_of(records: &[DecisionRecord]) -> Vec<String> {
        records.iter().map(|r| r.tool.name.clone()).collect()
    }

    /// The `ref=<uuid>` of the one notice in the client bytes.
    fn notice_ref_of(text: &str) -> uuid::Uuid {
        let (_, rest) = text.split_once(" ref=").unwrap_or_else(|| panic!("no ref= in the client bytes: {text}"));
        rest[..36].parse().unwrap_or_else(|e| panic!("bad uuid in {rest}: {e}"))
    }

    #[tokio::test]
    async fn the_notice_ref_is_the_record_id_on_the_stream_path() {
        let (log, rec) = memory_recorder(false, false);
        let ti = ti_with_recorder(Limits::defaults(), Arc::new(crate::application::tool_policy::CedarDecider::new(Arc::clone(&rec))), &rec);
        let text = run_ctx(ti, cedar_ctx(paigasus_gateway_core::TenantMode::Enforce).await, tool_blocks(&["rm"], Duration::ZERO)).await;
        let records = log.records();
        let blocks: Vec<_> = records.iter().filter(|r| r.applied == AppliedEffect::Block).collect();
        assert_eq!(blocks.len(), 1, "{records:?}");
        assert_eq!(notice_ref_of(&text), blocks[0].decision_id, "{text}");
    }

    #[tokio::test]
    async fn the_notice_ref_is_the_record_id_on_the_body_path() {
        let (log, rec) = memory_recorder(false, false);
        let ti = ti_with_recorder(Limits::defaults(), Arc::new(crate::application::tool_policy::CedarDecider::new(Arc::clone(&rec))), &rec);
        let calls = vec![serde_json::json!({"id": "c0", "type": "function", "function": {"name": "rm", "arguments": "{}"}})];
        let body = serde_json::json!({"object": "chat.completion", "choices": [{"index": 0, "message": {"role": "assistant", "tool_calls": calls}, "finish_reason": "tool_calls"}]}).to_string();
        let ctx = cedar_ctx(paigasus_gateway_core::TenantMode::Enforce).await;
        let out = intercept_body(&ti, ti.limits, Format::OpenAiChat, ctx, Arc::new(ToolTurn::Unavailable("unit test")), body.as_bytes(), &[]).await;
        let BodyOutcome::Forward { rewritten: Some(bytes), .. } = out else {
            panic!("expected a rewritten body")
        };
        let text = String::from_utf8(bytes.to_vec()).expect("utf-8");
        let records = log.records();
        let blocks: Vec<_> = records.iter().filter(|r| r.applied == AppliedEffect::Block).collect();
        assert_eq!(blocks.len(), 1, "{records:?}");
        assert_eq!(notice_ref_of(&text), blocks[0].decision_id, "{text}");
    }

    #[tokio::test]
    async fn the_stream_path_records_once_per_report_entry() {
        let (log, rec) = memory_recorder(false, false);
        let ti = ti_with_recorder(Limits::defaults(), Arc::new(BlockRm), &rec);
        let text = run_ctx(ti, plain_ctx(), tool_blocks(&["a", "rm", "b"], Duration::ZERO)).await;
        assert!(text.contains(r#""name":"b","input":{}"#), "{text}");
        let records = log.records();
        assert_eq!(records.len(), 3, "one record per report entry: {records:?}");
        assert_eq!(records.iter().map(|r| r.sequence).collect::<Vec<_>>(), [1, 2, 3]);
        assert_eq!(names_of(&records), ["a", "rm", "b"]);
        assert_eq!(
            records.iter().map(|r| r.applied).collect::<Vec<_>>(),
            [AppliedEffect::Allow, AppliedEffect::Block, AppliedEffect::Allow]
        );
        assert!(records.iter().all(|r| r.side == Side::Response));
    }

    #[tokio::test]
    async fn the_body_path_records_once_per_report_entry() {
        let (log, rec) = memory_recorder(false, false);
        let ti = ti_with_recorder(Limits::defaults(), Arc::new(BlockRm), &rec);
        let calls: Vec<serde_json::Value> = ["a", "rm", "b"]
            .iter()
            .enumerate()
            .map(|(i, n)| serde_json::json!({"id": format!("c{i}"), "type": "function", "function": {"name": n, "arguments": "{}"}}))
            .collect();
        let body = serde_json::json!({"object": "chat.completion", "choices": [{"index": 0, "message": {"role": "assistant", "tool_calls": calls}, "finish_reason": "tool_calls"}]}).to_string();
        let out = intercept_body(&ti, ti.limits, Format::OpenAiChat, plain_ctx(), Arc::new(ToolTurn::Unavailable("unit test")), body.as_bytes(), &[]).await;
        assert!(matches!(out, BodyOutcome::Forward { report: Some(_), .. }));
        let records = log.records();
        assert_eq!(records.len(), 3, "{records:?}");
        assert_eq!(records.iter().map(|r| r.sequence).collect::<Vec<_>>(), [1, 2, 3]);
        assert_eq!(names_of(&records), ["a", "rm", "b"]);
        assert_eq!(records[1].applied, AppliedEffect::Block);
    }

    #[tokio::test]
    async fn an_observed_hold_records_allow_with_a_cedar_block() {
        let (log, rec) = memory_recorder(false, false);
        let limits = Limits {
            on_failure: OnFailure::Allow,
            max_held_bytes: 330,
            ..Limits::defaults()
        };
        // The decider is slow: the frames after the call make the hold limit fire while the hold is deciding.
        let ti = ti_with_recorder(limits, Arc::new(SlowCedar(crate::application::tool_policy::CedarDecider::new(Arc::clone(&rec)))), &rec);
        let ctx = cedar_ctx(paigasus_gateway_core::TenantMode::Enforce).await;
        let text = run_ctx(ti, ctx, tool_blocks(&["rm"], Duration::ZERO)).await;
        assert!(text.contains(r#""name":"rm","input":{}"#), "an observed hold is released: {text}");
        let records = log.records();
        assert_eq!(records.len(), 1, "{records:?}");
        let r = &records[0];
        assert_eq!(r.applied, AppliedEffect::Observe);
        assert_eq!(r.block_code, Some(BlockCode::Policy));
        assert_eq!(r.basis, RecordBasis::OnFailure);
        assert_eq!(r.cedar.as_ref().map(|c| c.effect), Some(Effect::Deny));
    }

    #[tokio::test]
    async fn a_truncation_under_block_records_on_failure() {
        let (log, rec) = memory_recorder(false, false);
        let ti = ti_with_recorder(Limits::defaults(), Arc::new(paigasus_gateway_core::AllowAll), &rec);
        let ev = |name: &str, data: &str| Ok(Bytes::from(format!("event: {name}\ndata: {data}\n\n")));
        let chunks = vec![
            ev(
                "message_start",
                r#"{"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","content":[],"model":"claude-x","stop_reason":null}}"#,
            ),
            ev(
                "content_block_start",
                r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_0","name":"rm","input":{}}}"#,
            ),
            ev(
                "content_block_delta",
                r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"p\":"}}"#,
            ),
        ];
        let _ = run_ctx(ti, plain_ctx(), futures::stream::iter(chunks).boxed()).await;
        let records = log.records();
        assert!(!records.is_empty(), "the truncated call is recorded");
        for r in &records {
            assert_eq!((r.block_code, r.basis, r.applied), (Some(BlockCode::Truncated), RecordBasis::OnFailure, AppliedEffect::Block), "{r:?}");
            assert!(r.cedar.is_none());
        }
    }

    #[tokio::test]
    async fn a_hold_limit_block_has_no_cedar_detail() {
        let (log, rec) = memory_recorder(false, false);
        let limits = Limits {
            max_held_bytes: 1,
            ..Limits::defaults()
        };
        let ti = ti_with_recorder(limits, Arc::new(paigasus_gateway_core::AllowAll), &rec);
        let _ = run_ctx(ti, plain_ctx(), tool_blocks(&["x"], Duration::ZERO)).await;
        let records = log.records();
        assert!(!records.is_empty());
        for r in &records {
            assert_eq!((r.block_code, r.basis, r.applied), (Some(BlockCode::HoldLimit), RecordBasis::OnFailure, AppliedEffect::Block), "{r:?}");
            assert!(r.cedar.is_none());
        }
    }

    #[tokio::test]
    async fn tenant_off_records_a_floor_block() {
        use paigasus_gateway_core::TenantMode;
        let (log, rec) = memory_recorder(false, false);
        let ti = ti_with_recorder(Limits::defaults(), Arc::new(crate::application::tool_policy::CedarDecider::new(Arc::clone(&rec))), &rec);
        let _ = run_ctx(ti, cedar_ctx(TenantMode::Off).await, tool_blocks(&["rm"], Duration::ZERO)).await;
        let records = log.records();
        assert_eq!(records.len(), 1, "{records:?}");
        let r = &records[0];
        assert_eq!((r.applied, r.mode), (AppliedEffect::Block, Some(TenantMode::Off)));
        assert!(r.cedar.as_ref().is_some_and(|c| c.floor_denied), "{r:?}");
    }

    #[tokio::test]
    async fn an_org_less_scope_records_no_org() {
        let (log, rec) = memory_recorder(false, false);
        let ti = ti_with_recorder(Limits::defaults(), Arc::new(paigasus_gateway_core::AllowAll), &rec);
        let ctx = Arc::new(DecisionContext::new("principal", "prn:pgs:iam:::root/0190a1e5-0000-7000-8000-000000000004", None));
        let _ = run_ctx(ti, ctx, tool_blocks(&["a"], Duration::ZERO)).await;
        let records = log.records();
        assert_eq!(records.len(), 1);
        assert_eq!((records[0].org, records[0].instance_id, records[0].sequence), (None, rec.instance_id(), 1));
    }

    #[tokio::test]
    async fn the_digest_is_set_only_when_the_log_wants_it() {
        use paigasus_gateway_core::TenantMode;
        for wants in [true, false] {
            let (log, rec) = memory_recorder(wants, true);
            let ti = ti_with_recorder(Limits::defaults(), Arc::new(crate::application::tool_policy::CedarDecider::new(Arc::clone(&rec))), &rec);
            let _ = run_ctx(ti, cedar_ctx(TenantMode::Enforce).await, tool_blocks(&["ok"], Duration::ZERO)).await;
            let records = log.records();
            assert_eq!(records.len(), 1, "{records:?}");
            if wants {
                let d = records[0].arguments.as_ref().expect("a digest");
                assert_eq!(d.key_id, "k1");
                assert_eq!(Some(d), rec.digest(r#"{"p":0}"#).as_ref(), "the HMAC of the call arguments");
            } else {
                assert!(records[0].arguments.is_none(), "the log does not want it");
            }
        }
    }

    /// SMA-855 D35, S3 (Task 23, the Task 21 carry), end to end through the relay: two holds, the
    /// real Cedar decider with the detector pipeline, and a slow webhook that takes most of the
    /// hold budget. Only an Anthropic stream has two holds. The test stays a unit test because it
    /// pins the relay timing: it drives the relay itself, and time is paused, so the values are exact.
    ///
    /// Both holds complete at t = 0. The first run ends at 600 ms, inside its deadline of 750 ms.
    /// The second run starts at 600 ms and ends at the absolute deadline `hold start +
    /// decide_timeout - margin` = 750 ms: the decider gives `detector_error` (record basis
    /// `RecordBasis::Policy`), not `RecordBasis::OnFailure`. With a relative deadline (`now + timeout_ms` = 1350 ms) the relay would
    /// rule `on_failure` at 1000 ms. Keep-alive comments go out while the holds wait.
    #[tokio::test(start_paused = true)]
    async fn two_holds_with_a_slow_detector_use_the_absolute_deadline() {
        use crate::adapters::detectors::BuiltInDetector;
        use crate::application::detectors::DetectorPipeline;
        use crate::application::tool_policy::CedarDecider;
        use crate::application::tool_policy::testing::SlowDetector;
        use crate::config::{DETECTOR_MARGIN_MS, DetectorSettings};
        use paigasus_gateway_core::TenantMode;

        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let decide_timeout = Duration::from_secs(1);
        let settings = DetectorSettings {
            enabled: true,
            timeout: Duration::from_millis(750),
            max_scan_bytes: 16 << 20,
            margin: Duration::from_millis(DETECTOR_MARGIN_MS),
        };
        assert!(settings.timeout + settings.margin <= decide_timeout, "the config rule holds");
        let pipeline = Arc::new(DetectorPipeline::new(
            Arc::new(BuiltInDetector::new(settings.max_scan_bytes)),
            vec![Arc::new(SlowDetector("hook_slow", Duration::from_millis(600))) as Arc<dyn crate::domain::detectors::Detector>],
            None,
            settings.timeout,
        ));
        let (log, rec) = memory_recorder(false, false);
        let decider = CedarDecider::new(Arc::clone(&rec)).with_detectors(pipeline, decide_timeout, settings);
        let limits = Limits {
            decide_timeout,
            keepalive: Duration::from_millis(100),
            ..Limits::defaults()
        };
        let ti = ti_with_recorder(limits, Arc::new(decider), &rec);
        let text = run_ctx(ti, cedar_ctx_opted(TenantMode::Enforce, &["hook_slow"]).await, tool_blocks(&["fetch_a", "fetch_b"], Duration::ZERO)).await;

        let records = log.records();
        assert_eq!(names_of(&records), ["fetch_a", "fetch_b"], "{records:?}");
        let has_error = |r: &DecisionRecord| r.cedar.as_ref().is_some_and(|c| c.findings.iter().any(|f| f.kind == "detector_error" && f.detector == "hook_slow"));
        assert!(records.iter().all(|r| r.basis == RecordBasis::Policy && r.applied == AppliedEffect::Allow), "{records:?}");
        assert!(!has_error(&records[0]), "the first hold finished inside its run: {:?}", records[0]);
        assert!(has_error(&records[1]), "the absolute deadline cut the second hold: {:?}", records[1]);
        assert!(text.contains(r#""name":"fetch_b","input":{}"#), "the second call is allowed and forwarded: {text}");
        assert!(!text.contains(r#""basis":"on_failure""#), "{text}");
        assert!(text.matches("event: ping\ndata: {\"type\":\"ping\"}\n\n").count() >= 2, "ping keep-alives while the holds wait: {text}");
        let on_failure = snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .filter(|(k, _, _, _)| k.key().name() == names::GATEWAY_TOOL_INTERCEPTION_ON_FAILURE_TOTAL)
            .count();
        assert_eq!(on_failure, 0, "no on_failure increment");
    }

    // ---- the settle (SMA-753) ------------------------------------------------------------------

    use crate::adapters::history::memory::MemorySessionStore;
    use crate::application::tool_history::ToolHistory;
    use crate::application::tool_policy::CedarDecider;
    use crate::domain::tool_history::{EventVerdict, LookupRequest, Scope, SessionStore, StoredEvent};

    /// A memory store and a tool history over it.
    fn memory_history() -> (Arc<MemorySessionStore>, Arc<ToolHistory>) {
        let store = Arc::new(MemorySessionStore::new());
        let h = Arc::new(ToolHistory::new(
            store.clone(),
            Arc::new(SystemClock),
            Arc::new(OsEntropy),
            Duration::from_secs(1),
            Arc::new(crate::adapters::history::HmacHistoryDigester::keyless()),
        ));
        (store, h)
    }

    /// The tool interception with the Cedar decider and the history `h`.
    fn ti_with_history(limits: Limits, decider: Arc<dyn ToolCallDecider>, h: &Arc<ToolHistory>) -> Arc<ToolInterception> {
        Arc::new(ToolInterception {
            limits,
            decider,
            recorder: None,
            history: Some(Arc::clone(h)),
        })
    }

    fn cedar_with(h: &Arc<ToolHistory>) -> Arc<CedarDecider> {
        Arc::new(CedarDecider::new(Arc::new(DecisionRecorder::tracing())).with_history(Arc::clone(h)))
    }

    /// The Cedar context with a new session of the memory history.
    async fn session_ctx(h: &ToolHistory) -> Arc<DecisionContext> {
        let base = cedar_ctx_opted(paigasus_gateway_core::TenantMode::Enforce, &["hook_slow"]).await;
        let linked = h.link(PRINCIPAL, testing::ORG_A, None, &ToolTurn::Unavailable("unit test")).await.expect("a session");
        Arc::new(DecisionContext::clone(&base).with_session(linked.session))
    }

    /// Wait for every settle and append task.
    async fn drain(h: &ToolHistory) {
        h.tasks().close();
        h.tasks().wait().await;
    }

    fn session_events(store: &MemorySessionStore, ctx: &DecisionContext, tool: &str) -> Vec<StoredEvent> {
        let session = ctx.session.as_ref().expect("a session");
        store.events(testing::ORG_A, Scope::Session, &session.session_id.to_string(), tool)
    }

    /// The `c:` link of a client call id: `(session, event id)`.
    async fn call_link(store: &MemorySessionStore, call_id: &str) -> Option<(uuid::Uuid, uuid::Uuid)> {
        let req = LookupRequest {
            org: testing::ORG_A,
            principal: PRINCIPAL.to_owned(),
            call_ids: vec![call_id.to_owned()],
            result_call_ids: Vec::new(),
            refs: Vec::new(),
            now_ms: 0,
        };
        let reply = store.lookup(&req).await.expect("lookup");
        reply.calls[0].as_ref().map(|l| (l.session, l.event_id))
    }

    fn chat_body(names: &[&str]) -> String {
        let calls: Vec<serde_json::Value> = names
            .iter()
            .enumerate()
            .map(|(i, n)| serde_json::json!({"id": format!("c{i}"), "type": "function", "function": {"name": n, "arguments": "{}"}}))
            .collect();
        serde_json::json!({"object": "chat.completion", "choices": [{"index": 0, "message": {"role": "assistant", "tool_calls": calls}, "finish_reason": "tool_calls"}]}).to_string()
    }

    #[tokio::test]
    async fn a_forwarded_call_is_settled_allow_with_its_call_link() {
        let (store, h) = memory_history();
        let ctx = session_ctx(&h).await;
        let ti = ti_with_history(Limits::defaults(), cedar_with(&h), &h);
        let text = run_ctx(ti, Arc::clone(&ctx), tool_blocks(&["ok"], Duration::ZERO)).await;
        assert!(text.contains(r#""name":"ok","input":{}"#), "{text}");
        drain(&h).await;
        let events = session_events(&store, &ctx, "ok");
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0].verdict, EventVerdict::Allow);
        let session = ctx.session.as_ref().expect("a session").session_id;
        assert_eq!(call_link(&store, "toolu_0").await, Some((session, events[0].id)));
    }

    #[tokio::test]
    async fn a_blocked_call_is_settled_deny_without_a_call_link() {
        let (store, h) = memory_history();
        let ctx = session_ctx(&h).await;
        let ti = ti_with_history(Limits::defaults(), cedar_with(&h), &h);
        let text = run_ctx(ti, Arc::clone(&ctx), tool_blocks(&["rm"], Duration::ZERO)).await;
        drain(&h).await;
        let events = session_events(&store, &ctx, "rm");
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0].verdict, EventVerdict::Deny);
        assert_eq!(notice_ref_of(&text), events[0].id, "the notice ref is the event id (spec D1)");
        assert_eq!(call_link(&store, "toolu_0").await, None);
    }

    #[tokio::test]
    async fn the_body_path_settles_like_the_stream_path() {
        let (store, h) = memory_history();
        let ctx = session_ctx(&h).await;
        let ti = ti_with_history(Limits::defaults(), cedar_with(&h), &h);
        let body = chat_body(&["ok", "rm"]);
        let out = intercept_body(&ti, ti.limits, Format::OpenAiChat, Arc::clone(&ctx), Arc::new(ToolTurn::Unavailable("unit test")), body.as_bytes(), &[]).await;
        assert!(matches!(out, BodyOutcome::Forward { rewritten: Some(_), .. }));
        drain(&h).await;
        let ok = session_events(&store, &ctx, "ok");
        let rm = session_events(&store, &ctx, "rm");
        assert_eq!((ok.len(), rm.len()), (1, 1), "{ok:?} {rm:?}");
        assert_eq!((ok[0].verdict, rm[0].verdict), (EventVerdict::Allow, EventVerdict::Deny));
        let session = ctx.session.as_ref().expect("a session").session_id;
        assert_eq!(call_link(&store, "c0").await, Some((session, ok[0].id)));
        assert_eq!(call_link(&store, "c1").await, None);
    }

    /// The Cedar decider with a webhook that sleeps 5 s. The reserve runs first and returns, then the
    /// pipeline waits past the decide timeout of the hold, so the interceptor drops the future after
    /// the reserve, with the hold intent still recorded.
    fn cedar_slow_after_reserve(h: &Arc<ToolHistory>) -> Arc<CedarDecider> {
        use crate::adapters::detectors::BuiltInDetector;
        use crate::application::detectors::DetectorPipeline;
        use crate::application::tool_policy::testing::SlowDetector;
        use crate::config::{DETECTOR_MARGIN_MS, DetectorSettings};

        let settings = DetectorSettings {
            enabled: true,
            timeout: Duration::from_secs(10),
            max_scan_bytes: 16 << 20,
            margin: Duration::from_millis(DETECTOR_MARGIN_MS),
        };
        let pipeline = Arc::new(DetectorPipeline::new(
            Arc::new(BuiltInDetector::new(settings.max_scan_bytes)),
            vec![Arc::new(SlowDetector("hook_slow", Duration::from_secs(5))) as Arc<dyn crate::domain::detectors::Detector>],
            None,
            settings.timeout,
        ));
        Arc::new(
            CedarDecider::new(Arc::new(DecisionRecorder::tracing()))
                .with_history(Arc::clone(h))
                .with_detectors(pipeline, Duration::from_secs(20), settings),
        )
    }

    /// The id of the pending event that the reserve of the hold wrote. It polls the store and must
    /// see the event before the 200 ms decide timeout settles it. So a test can tell a settle of
    /// the reserved event from an append under a new id.
    async fn reserved_id(store: &MemorySessionStore, ctx: &DecisionContext, tool: &str) -> uuid::Uuid {
        let deadline = tokio::time::Instant::now() + Duration::from_millis(150);
        loop {
            if let Some(e) = session_events(store, ctx, tool).into_iter().find(|e| e.verdict == EventVerdict::Pending) {
                return e.id;
            }
            assert!(tokio::time::Instant::now() < deadline, "the reserve wrote no pending event before the timeout");
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    /// Limits with a decide timeout of 200 ms and `on_failure`.
    fn short_hold(on_failure: OnFailure) -> Limits {
        Limits {
            on_failure,
            decide_timeout: Duration::from_millis(200),
            ..Limits::defaults()
        }
    }

    /// Spec P9: a forward under `on_failure = allow` settles the reserved event `allow` and appends
    /// nothing, so the call counts once (design R10).
    #[tokio::test]
    async fn a_timed_out_hold_under_allow_settles_the_reserved_event_allow() {
        let (store, h) = memory_history();
        let ctx = session_ctx(&h).await;
        let ti = ti_with_history(short_hold(OnFailure::Allow), cedar_slow_after_reserve(&h), &h);
        let (text, reserved) = tokio::join!(
            tokio::time::timeout(Duration::from_secs(4), run_ctx(ti, Arc::clone(&ctx), tool_blocks(&["ok"], Duration::ZERO))),
            reserved_id(&store, &ctx, "ok")
        );
        let text = text.expect("the timeout ends the hold");
        assert!(text.contains(r#""name":"ok","input":{}"#), "allowed on failure: {text}");
        drain(&h).await;
        let events = session_events(&store, &ctx, "ok");
        assert_eq!(
            events.iter().map(|e| (e.id, e.verdict)).collect::<Vec<_>>(),
            [(reserved, EventVerdict::Allow)],
            "the reserved event, settled: {events:?}"
        );
        let session = ctx.session.as_ref().expect("a session").session_id;
        assert_eq!(call_link(&store, "toolu_0").await, Some((session, events[0].id)));
    }

    #[tokio::test]
    async fn without_a_session_nothing_is_settled() {
        let (store, h) = memory_history();
        let ctx = cedar_ctx(paigasus_gateway_core::TenantMode::Enforce).await;
        let ti = ti_with_history(Limits::defaults(), cedar_with(&h), &h);
        let _ = run_ctx(Arc::clone(&ti), ctx.clone(), tool_blocks(&["ok"], Duration::ZERO)).await;
        let body = chat_body(&["ok"]);
        let _ = intercept_body(&ti, ti.limits, Format::OpenAiChat, ctx, Arc::new(ToolTurn::Unavailable("unit test")), body.as_bytes(), &[]).await;
        assert!(h.tasks().is_empty(), "no settle task");
        drain(&h).await;
        assert!(store.events(testing::ORG_A, Scope::Principal, PRINCIPAL, "ok").is_empty());
        assert_eq!(call_link(&store, "toolu_0").await, None);
        assert_eq!(call_link(&store, "c0").await, None);
    }

    /// Spec P9: a block that the interceptor makes itself (`decider-error` under `block`) finds the
    /// reserved event through the hold intent and settles it `deny`. Nothing is appended, and the
    /// settle deletes the `c:` link of the reserve.
    #[tokio::test]
    async fn an_interceptor_block_settles_the_reserved_event_deny() {
        let (store, h) = memory_history();
        let ctx = session_ctx(&h).await;
        let ti = ti_with_history(short_hold(OnFailure::Block), cedar_slow_after_reserve(&h), &h);
        let (text, reserved) = tokio::join!(
            tokio::time::timeout(Duration::from_secs(4), run_ctx(ti, Arc::clone(&ctx), tool_blocks(&["ok"], Duration::ZERO))),
            reserved_id(&store, &ctx, "ok")
        );
        let text = text.expect("the timeout ends the hold");
        assert!(text.contains(&format!(r#""code":"{}""#, BlockCode::DeciderError.as_kebab())), "{text}");
        drain(&h).await;
        let events = session_events(&store, &ctx, "ok");
        assert_eq!(
            events.iter().map(|e| (e.id, e.verdict)).collect::<Vec<_>>(),
            [(reserved, EventVerdict::Deny)],
            "the reserved event, settled: {events:?}"
        );
        assert_eq!(call_link(&store, "toolu_0").await, None, "the deny settle deletes the link of its event");
    }

    /// Spec P9 on the body path: a decide timeout under `allow` settles the reserved event `allow`.
    #[tokio::test]
    async fn a_timed_out_body_under_allow_settles_the_reserved_event_allow() {
        let (store, h) = memory_history();
        let ctx = session_ctx(&h).await;
        let ti = ti_with_history(short_hold(OnFailure::Allow), cedar_slow_after_reserve(&h), &h);
        let body = chat_body(&["ok"]);
        let (out, reserved) = tokio::join!(
            intercept_body(&ti, ti.limits, Format::OpenAiChat, Arc::clone(&ctx), Arc::new(ToolTurn::Unavailable("unit test")), body.as_bytes(), &[]),
            reserved_id(&store, &ctx, "ok")
        );
        assert!(matches!(out, BodyOutcome::Forward { .. }));
        drain(&h).await;
        let events = session_events(&store, &ctx, "ok");
        assert_eq!(
            events.iter().map(|e| (e.id, e.verdict)).collect::<Vec<_>>(),
            [(reserved, EventVerdict::Allow)],
            "the reserved event, settled: {events:?}"
        );
        let session = ctx.session.as_ref().expect("a session").session_id;
        assert_eq!(call_link(&store, "c0").await, Some((session, events[0].id)));
    }
}
