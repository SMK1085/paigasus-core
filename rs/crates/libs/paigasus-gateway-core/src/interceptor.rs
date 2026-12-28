// SPDX-License-Identifier: Apache-2.0
//! The interceptor: one stream's ordering, limits and failure handling (spec D7, D10–D17, § 5.3,
//! § 6).
//!
//! Synchronous and I/O-free (spec D1). The caller feeds bytes and decisions, passes the current
//! instant to every call, and performs the returned actions in order. The interceptor never
//! reads a clock and never spawns anything.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::Instant;

use bytes::Bytes;
use uuid::Uuid;

use crate::anthropic::stream::AnthropicStream;
use crate::decider::DecidedCall;
use crate::decision_log::{CallFacts, ReportedCall};
use crate::limits::{Limits, OnFailure};
use crate::openai::stream::OpenAiStream;
use crate::policy::{FieldPlan, call_fields};
use crate::protocol::{Frame, Protocol, Step, StepError, Verdict, Verdicts};
use crate::report::{ReportDecision, ReportEntry, reason_label, report_comment, report_entry};
use crate::responses::stream::ResponsesStream;
use crate::sse::{self, Record, SseItem, SseSplitter};
use crate::types::{Basis, BlockCode, Decision, Format, HoldKey, ToolCall};

/// The decider failed, timed out, or broke its contract (D18).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("tool-call decider failed: {reason}")]
pub struct DeciderError {
    pub reason: &'static str,
}

/// The class of a rule hit (SMA-762).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleClass {
    Malformed,
    Deviation,
}

impl RuleClass {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            RuleClass::Malformed => "malformed",
            RuleClass::Deviation => "deviation",
        }
    }
}

/// One rule hit: the 0-based index of the SSE item, the class and the rule name (SMA-762).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuleHit {
    pub record: usize,
    pub class: RuleClass,
    pub rule: &'static str,
}

/// The most rule hits and dropped-record indices one stream keeps (SMA-762, Review Focus 4).
pub(crate) const MAX_RULE_HITS: usize = 256;

/// A counter or histogram sample for the gateway to record (P-9). Labels are closed sets.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Metric {
    /// `reason` = `malformed` | `oversized` | `after_done` | `late_fragment`.
    RecordDropped(&'static str),
    /// `decision` = `allow` | `block`; `basis` = `decider` | `on_failure`.
    Decision { decision: &'static str, basis: &'static str },
    /// `code` = `hold_limit` | `truncated` | `decider_error` | `malformed`.
    OnFailure(&'static str),
    /// Seconds from a hold's first frame to its completion.
    HoldSeconds(f64),
}

#[derive(Clone, PartialEq)]
pub enum Action {
    /// Bytes for the client, in order.
    Emit(Bytes),
    /// Ask the decider about one completed hold; answer with [`Interceptor::decided`].
    Decide {
        hold: HoldKey,
        calls: Vec<ToolCall>,
    },
    /// Call [`Interceptor::tick`] no later than this instant.
    Wake(Instant),
    Count(Metric),
    /// One final report entry with what the report site knows about it (SMA-755). It follows
    /// the `: paigasus-decision` comment of the same entry, in the same order.
    Reported(Box<ReportedCall>),
}

/// Bytes and tool calls carry raw content, so the Debug output prints a length for them (SMA-760).
impl std::fmt::Debug for Action {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Emit(b) => f.debug_struct("Emit").field("len", &b.len()).finish(),
            Self::Decide { hold, calls } => f.debug_struct("Decide").field("hold", hold).field("calls", calls).finish(),
            Self::Wake(t) => f.debug_tuple("Wake").field(t).finish(),
            Self::Count(m) => f.debug_tuple("Count").field(m).finish(),
            Self::Reported(r) => f.debug_tuple("Reported").field(r).finish(),
        }
    }
}

#[derive(Clone)]
enum Track {
    Assembling { opened: Instant, observe: bool },
    Deciding { since: Instant, calls: Vec<ToolCall>, observe: bool },
    Decided,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Normal,
    Failed(BlockCode),
    PassThrough,
}

pub struct Interceptor {
    proto: Box<dyn Protocol>,
    sse: SseSplitter,
    limits: Limits,
    terminal: Bytes,
    queue: VecDeque<Frame>,
    queued: usize,
    verdicts: Verdicts,
    holds: BTreeMap<HoldKey, Track>,
    mode: Mode,
    /// A Responses terminal event arrived (SMA-769 R3): only `[DONE]` may follow.
    after_terminal: bool,
    after_end: bool,
    input_done: bool,
    ended: bool,
    last_emit: Instant,
    out: Vec<Action>,
    /// The field plan of the request (SMA-753 P3). `None`: the report entries carry no fields.
    plan: Option<Arc<FieldPlan>>,
    /// The count of SSE items seen so far (SMA-762).
    items: usize,
    hits: Vec<RuleHit>,
    dropped: Vec<usize>,
}

fn choice_of(k: HoldKey) -> u32 {
    match k {
        HoldKey::Choice(c) => c,
        HoldKey::Block(_) | HoldKey::Response => 0,
    }
}

impl Interceptor {
    /// Set the field plan. Each report entry then carries the stored fields of its call.
    #[must_use]
    pub fn with_field_plan(mut self, plan: Option<Arc<FieldPlan>>) -> Self {
        self.plan = plan;
        self
    }

    #[must_use]
    pub fn new(format: Format, limits: Limits, terminal: Bytes, now: Instant) -> Self {
        let proto: Box<dyn Protocol> = match format {
            Format::OpenAiChat => Box::new(OpenAiStream::with_cap(limits.max_held_bytes)),
            Format::AnthropicMessages => Box::new(AnthropicStream::with_cap(limits.max_held_bytes)),
            Format::OpenAiResponses => Box::new(ResponsesStream::with_cap(limits.max_held_bytes)),
        };
        Interceptor {
            proto,
            sse: SseSplitter::new(limits.max_record_bytes),
            limits,
            terminal,
            queue: VecDeque::new(),
            queued: 0,
            verdicts: Verdicts::new(),
            holds: BTreeMap::new(),
            mode: Mode::Normal,
            after_terminal: false,
            after_end: false,
            input_done: false,
            ended: false,
            last_emit: now,
            plan: None,
            items: 0,
            hits: Vec::new(),
            dropped: Vec::new(),
            out: Vec::new(),
        }
    }

    /// Feed upstream bytes.
    pub fn push(&mut self, chunk: &[u8], now: Instant) -> Vec<Action> {
        if self.ended || self.input_done {
            return Vec::new();
        }
        for item in self.sse.push(chunk) {
            self.item(item, now);
            if self.ended {
                break;
            }
        }
        self.settle(now)
    }

    /// The upstream ended cleanly. The stream ends once nothing is queued or deciding.
    pub fn finish(&mut self, now: Instant) -> Vec<Action> {
        if self.ended || self.input_done {
            return Vec::new();
        }
        for item in self.sse.finish() {
            self.item(item, now);
            if self.ended {
                break;
            }
        }
        self.input_done = true;
        if !self.ended {
            self.truncate_open();
        }
        self.settle(now)
    }

    /// The upstream failed (D17): drop the queue, emit the terminal frame, and end.
    pub fn abort(&mut self) -> Vec<Action> {
        self.abort_with(self.terminal.clone())
    }

    /// `abort` with `terminal` as the last frame (D17).
    fn abort_with(&mut self, terminal: Bytes) -> Vec<Action> {
        if self.ended {
            return Vec::new();
        }
        self.queue.clear();
        self.queued = 0;
        self.ended = true;
        let mut out = std::mem::take(&mut self.out);
        out.extend(self.proto.closing_on_abort(&self.verdicts).into_iter().map(Action::Emit));
        out.push(Action::Emit(terminal));
        out
    }

    /// The decider's answer for `hold`. An answer for a hold that is no longer deciding is ignored.
    pub fn decided(&mut self, hold: HoldKey, result: Result<Vec<DecidedCall>, DeciderError>, now: Instant) -> Vec<Action> {
        if self.ended {
            return Vec::new();
        }
        self.apply_decision(hold, result, now);
        self.settle(now)
    }

    /// Enforce the deadlines (D14) and send a keep-alive when one is due (D15).
    pub fn tick(&mut self, now: Instant) -> Vec<Action> {
        if self.ended {
            return Vec::new();
        }
        let due: Vec<(HoldKey, bool)> = self
            .holds
            .iter()
            .filter_map(|(k, t)| match t {
                Track::Assembling { opened, observe: false } if now.saturating_duration_since(*opened) >= self.limits.max_hold => Some((*k, false)),
                Track::Deciding { since, .. } if now.saturating_duration_since(*since) >= self.limits.decide_timeout => Some((*k, true)),
                _ => None,
            })
            .collect();
        for (k, deciding) in due {
            if deciding {
                self.apply_decision(k, Err(DeciderError { reason: "timeout" }), now);
            } else {
                self.count(Metric::OnFailure("hold_limit"));
                self.hold_limit(k);
            }
        }
        if self.holding() && now.saturating_duration_since(self.last_emit) >= self.limits.keepalive {
            self.emit(Bytes::from_static(self.proto.keep_alive()), now);
        }
        self.settle(now)
    }

    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.ended
    }

    /// Whether `hold` still waits for its decision. The relay drops a decider future whose hold
    /// is no longer deciding, for example after a timeout.
    #[must_use]
    pub fn is_deciding(&self, hold: HoldKey) -> bool {
        matches!(self.holds.get(&hold), Some(Track::Deciding { .. }))
    }

    /// When `hold` completed, while it waits for its decision (SMA-855 plan P-10). The hold's
    /// `decide_timeout` counts from this instant, so the decider computes its own deadline from it
    /// (D35). `None` when the hold is not deciding.
    #[must_use]
    pub fn deciding_since(&self, hold: HoldKey) -> Option<Instant> {
        match self.holds.get(&hold) {
            Some(Track::Deciding { since, .. }) => Some(*since),
            _ => None,
        }
    }

    #[doc(hidden)]
    #[must_use]
    pub fn queued_bytes(&self) -> usize {
        self.queued
    }

    /// Every rule hit of the stream, in order, up to `MAX_RULE_HITS` (SMA-762).
    #[doc(hidden)]
    #[must_use]
    pub fn rule_hits(&self) -> &[RuleHit] {
        &self.hits
    }

    /// The index of every dropped record, in order, up to `MAX_RULE_HITS` (SMA-762).
    #[doc(hidden)]
    #[must_use]
    pub fn dropped_records(&self) -> &[usize] {
        &self.dropped
    }

    #[cfg(test)]
    fn retained_bytes(&self) -> usize {
        self.proto.retained()
    }

    // ---- input ---------------------------------------------------------------------------------

    fn hit(&mut self, record: usize, class: RuleClass, rule: &'static str) {
        if self.hits.len() < MAX_RULE_HITS {
            self.hits.push(RuleHit { record, class, rule });
        }
    }

    fn drop_record(&mut self, record: usize, reason: &'static str) {
        self.count(Metric::RecordDropped(reason));
        self.note_dropped(record);
    }

    fn note_dropped(&mut self, record: usize) {
        if self.dropped.len() < MAX_RULE_HITS {
            self.dropped.push(record);
        }
    }

    /// SMA-762 § 5.6: a record whose failure fails the stream. The `records_dropped` count is the
    /// same in both modes. Under `allow` the record is forwarded as received, after the released
    /// queued frames and the switch comment, so it is not in `dropped`. Otherwise it is dropped,
    /// and `hold` (the hold of the tool data it carries) is opened, so that the block gives its
    /// notice.
    fn failed_record(&mut self, record: usize, raw: Record, reason: &'static str, hold: Option<HoldKey>, now: Instant) {
        self.count(Metric::RecordDropped(reason));
        self.stream_failure(now);
        if self.mode == Mode::PassThrough {
            let b = self.proto.unframed(raw);
            self.emit(b, now);
            return;
        }
        self.note_dropped(record);
        if let Some(k) = hold
            && !self.holds.contains_key(&k)
        {
            self.open(k, now);
        }
    }

    fn item(&mut self, item: SseItem, now: Instant) {
        let index = self.items;
        self.items += 1;
        // D4: after the end marker every record is dropped, an oversized one included. It must not
        // become a stream failure that rules on a hold still waiting for the decider.
        if self.after_end {
            self.drop_record(index, "after_done");
            return;
        }
        let rec = match item {
            // R3: after the terminal event every record but `[DONE]` is dropped, so an oversized
            // one must not become a failure that rules on the hold the decider owns either.
            SseItem::Oversized if self.after_terminal => {
                self.drop_record(index, "after_done");
                return;
            }
            SseItem::Oversized => {
                self.hit(index, RuleClass::Deviation, "oversized");
                self.drop_record(index, "oversized");
                self.stream_failure(now);
                return;
            }
            SseItem::Record(r) => r,
            // This splitter gives no comments.
            SseItem::Comment(_) => return,
        };
        if self.mode == Mode::PassThrough {
            let b = self.proto.unframed(rec);
            self.emit(b, now);
            return;
        }
        // `step` consumes the record, and a failing record can still be forwarded as received (§ 5.6).
        let raw = rec.clone();
        match self.proto.step(rec, &self.verdicts) {
            Err(StepError::Malformed(rule)) => {
                self.hit(index, RuleClass::Malformed, rule);
                let hold = self.proto.failed_tool_hold(&raw.data);
                if hold.is_none() && self.queue.is_empty() {
                    self.drop_record(index, "malformed");
                } else {
                    self.failed_record(index, raw, "malformed", hold, now);
                }
            }
            Err(StepError::Deviation(why)) => {
                self.hit(index, RuleClass::Deviation, why);
                let reason = if why == "late_fragment" { "late_fragment" } else { "malformed" };
                // A deviating record that carries tool data opens its hold too, so that the block
                // gives a notice when no hold was open yet (SMA-762 final review). The protocol
                // changed no state on the deviation, so the hold is computed as for `Malformed`.
                let hold = self.proto.failed_tool_hold(&raw.data);
                self.failed_record(index, raw, reason, hold, now);
            }
            Err(StepError::AfterEnd) => self.drop_record(index, "after_done"),
            Ok(Step::UpstreamError(frame)) => {
                if !self.queue.is_empty() || self.any_open() {
                    let acts = if self.proto.upstream_error_is_terminal() {
                        self.abort_with(reframe_error(&frame))
                    } else {
                        self.abort()
                    };
                    self.out.extend(acts);
                } else {
                    self.enqueue(frame, now);
                }
            }
            Ok(Step::Terminal { frame, completed }) => {
                self.after_terminal = true;
                for (k, calls) in completed {
                    self.complete(k, calls, now);
                }
                self.truncate_open();
                self.enqueue(frame, now);
            }
            Ok(Step::End(frame)) => {
                self.after_end = true;
                self.truncate_open();
                self.enqueue(frame, now);
            }
            Ok(Step::Frame { frame, opened, completed, reports }) => {
                for r in reports {
                    self.emit(report_comment(&r), now);
                    self.out.push(Action::Reported(Box::new(ReportedCall::new(r, None, None))));
                }
                for k in opened {
                    self.open(k, now);
                }
                self.enqueue(frame, now);
                for (k, calls) in completed {
                    self.complete(k, calls, now);
                }
            }
        }
    }

    fn open(&mut self, k: HoldKey, now: Instant) {
        match self.mode {
            Mode::Failed(code) => self.block_all(k, code),
            _ => {
                self.holds.insert(k, Track::Assembling { opened: now, observe: false });
            }
        }
    }

    fn complete(&mut self, k: HoldKey, calls: Vec<ToolCall>, now: Instant) {
        if let Some(Track::Assembling { opened, observe }) = self.holds.get(&k).cloned() {
            self.count(Metric::HoldSeconds(now.saturating_duration_since(opened).as_secs_f64()));
            self.holds.insert(
                k,
                Track::Deciding {
                    since: now,
                    calls: calls.clone(),
                    observe,
                },
            );
            self.out.push(Action::Decide { hold: k, calls });
        }
    }

    fn enqueue(&mut self, frame: Frame, now: Instant) {
        if self.queue.is_empty() && self.releasable(&frame) {
            for b in self.proto.release(frame, &self.verdicts) {
                self.emit(b, now);
            }
            return;
        }
        self.queued += frame.payload.len();
        self.queue.push_back(frame);
        if self.queued > self.limits.max_held_bytes {
            let over = self.undecided();
            if !over.is_empty() {
                self.count(Metric::OnFailure("hold_limit"));
                for k in over {
                    self.hold_limit(k);
                }
            }
            // The limited holds have verdicts now; release at once so the queue stays bounded
            // within one push.
            self.release_ready(now);
        }
    }

    // ---- decisions and failures ----------------------------------------------------------------

    fn apply_decision(&mut self, hold: HoldKey, result: Result<Vec<DecidedCall>, DeciderError>, now: Instant) {
        let Some(Track::Deciding { calls, observe, .. }) = self.holds.get(&hold).cloned() else { return };
        let checked = match result {
            Ok(d) if d.len() == calls.len() => Ok(d),
            Ok(_) => Err(DeciderError { reason: "wrong_length" }),
            Err(e) => Err(e),
        };
        let (verdict, decided, mut basis) = match (checked, self.limits.on_failure) {
            (Ok(d), _) => {
                let decisions: Vec<(Decision, Option<Uuid>)> = d.iter().map(|c| (c.decision, c.decision_id)).collect();
                let v = if decisions.iter().all(|(d, _)| d.is_allow()) {
                    Verdict::AllowAll
                } else {
                    Verdict::PerCall(decisions)
                };
                (v, d, Basis::Decider)
            }
            (Err(_), OnFailure::Block) => {
                self.count(Metric::OnFailure("decider_error"));
                (
                    Verdict::BlockAll(BlockCode::DeciderError),
                    vec![DecidedCall::from(Decision::Block { code: BlockCode::DeciderError }); calls.len()],
                    Basis::OnFailure,
                )
            }
            (Err(_), OnFailure::Allow) => {
                self.count(Metric::OnFailure("decider_error"));
                (Verdict::AllowAll, vec![DecidedCall::from(Decision::Allow); calls.len()], Basis::OnFailure)
            }
        };
        if observe {
            basis = Basis::OnFailure;
        }
        for (c, d) in calls.iter().zip(decided) {
            let (decision, code) = match &d.decision {
                // An observed hold is already released as pass-through, so a block is not applied:
                // the report says what happened, an allowed call with the would-be code.
                Decision::Block { code } if observe => (ReportDecision::Allow, Some(*code)),
                Decision::Block { code } => (ReportDecision::Block, Some(*code)),
                Decision::Observe { would } => (ReportDecision::Allow, Some(*would)),
                _ => (ReportDecision::Allow, None),
            };
            let label = if decision == ReportDecision::Block { "block" } else { "allow" };
            self.count(Metric::Decision {
                decision: label,
                basis: basis.as_str(),
            });
            let entry = report_entry(c, decision, basis, code);
            self.emit(report_comment(&entry), now);
            self.out.push(Action::Reported(Box::new(
                ReportedCall::new(entry, Some(CallFacts::of(c)), d.detail)
                    .with_decision_id(d.decision_id)
                    .with_fields(call_fields(c, self.plan.as_deref())),
            )));
        }
        if !observe {
            self.verdicts.insert(hold, verdict);
        }
        self.holds.insert(hold, Track::Decided);
    }

    /// D13/D14: one hold over a limit.
    fn hold_limit(&mut self, k: HoldKey) {
        match self.limits.on_failure {
            OnFailure::Block => self.block_all(k, BlockCode::HoldLimit),
            OnFailure::Allow => self.observe(k),
        }
    }

    /// A hold blocked as a whole, with one report per call known so far.
    fn block_all(&mut self, k: HoldKey, code: BlockCode) {
        self.verdicts.insert(k, Verdict::BlockAll(code));
        self.holds.insert(k, Track::Decided);
        let known = self.proto.known_calls(k);
        let known = if known.is_empty() { vec![(0, "unknown".to_owned())] } else { known };
        for (position, name) in known {
            let entry = ReportEntry {
                choice: choice_of(k),
                position,
                name,
                decision: ReportDecision::Block,
                basis: Some(Basis::OnFailure),
                code: Some(code),
                enforced: Some(true),
                reason: reason_label(code),
            };
            self.count(Metric::Decision {
                decision: "block",
                basis: Basis::OnFailure.as_str(),
            });
            self.out.push(Action::Emit(report_comment(&entry)));
            self.out.push(Action::Reported(Box::new(ReportedCall::new(entry, None, None))));
        }
    }

    /// Observe mode: released as is, still decided for the report once complete (§ 5.3).
    fn observe(&mut self, k: HoldKey) {
        self.verdicts.insert(k, Verdict::PassThrough);
        let next = match self.holds.get(&k) {
            Some(Track::Assembling { opened, .. }) => Track::Assembling { opened: *opened, observe: true },
            Some(Track::Deciding { since, calls, .. }) => Track::Deciding {
                since: *since,
                calls: calls.clone(),
                observe: true,
            },
            _ => return,
        };
        self.holds.insert(k, next);
    }

    fn stream_failure(&mut self, now: Instant) {
        if self.mode != Mode::Normal {
            return;
        }
        self.count(Metric::OnFailure("malformed"));
        match self.limits.on_failure {
            OnFailure::Block => {
                self.mode = Mode::Failed(BlockCode::Malformed);
                for k in self.undecided() {
                    self.block_all(k, BlockCode::Malformed);
                }
            }
            OnFailure::Allow => {
                self.mode = Mode::PassThrough;
                for k in self.undecided() {
                    self.observe(k);
                }
                // The queued frames go out before any later record is forwarded unclassified.
                self.release_ready(now);
                self.emit(sse::comment("paigasus-interception pass-through"), now);
            }
        }
    }

    /// D10/D11: the stream ended with these holds still assembling.
    fn truncate_open(&mut self) {
        for k in self.proto.incomplete() {
            match self.holds.get(&k) {
                Some(Track::Assembling { observe: false, .. }) => {
                    self.count(Metric::OnFailure("truncated"));
                    match self.limits.on_failure {
                        OnFailure::Block => self.block_all(k, BlockCode::Truncated),
                        OnFailure::Allow => {
                            self.verdicts.insert(k, Verdict::PassThrough);
                            self.holds.insert(k, Track::Decided);
                        }
                    }
                }
                Some(Track::Assembling { observe: true, .. }) => {
                    self.holds.insert(k, Track::Decided);
                }
                _ => {}
            }
        }
    }

    // ---- output --------------------------------------------------------------------------------

    /// D12: pop from the head while every hold the head touches has a verdict.
    fn release_ready(&mut self, now: Instant) {
        while let Some(front) = self.queue.front() {
            if !self.releasable(front) {
                break;
            }
            let frame = self.queue.pop_front().expect("front exists");
            self.queued -= frame.payload.len();
            for b in self.proto.release(frame, &self.verdicts) {
                self.emit(b, now);
            }
        }
    }

    fn settle(&mut self, now: Instant) -> Vec<Action> {
        if !self.ended {
            self.release_ready(now);
            if self.input_done && self.queue.is_empty() && !self.any_deciding() {
                for b in self.proto.closing(&self.verdicts) {
                    self.emit(b, now);
                }
                self.ended = true;
            }
        }
        if !self.ended {
            let at = self.next_wake(now);
            self.out.push(Action::Wake(at));
        }
        std::mem::take(&mut self.out)
    }

    fn releasable(&self, frame: &Frame) -> bool {
        frame.touches.iter().all(|k| self.verdicts.contains_key(k))
    }

    fn emit(&mut self, b: Bytes, now: Instant) {
        self.out.push(Action::Emit(b));
        self.last_emit = now;
    }

    fn count(&mut self, m: Metric) {
        self.out.push(Action::Count(m));
    }

    /// The next deadline. With nothing held no keep-alive is owed, so the base moves with `now`
    /// and a wake never lies in the past.
    fn next_wake(&self, now: Instant) -> Instant {
        let mut at = if self.holding() { self.last_emit + self.limits.keepalive } else { now + self.limits.keepalive };
        for t in self.holds.values() {
            let d = match t {
                Track::Assembling { opened, observe: false } => *opened + self.limits.max_hold,
                Track::Deciding { since, .. } => *since + self.limits.decide_timeout,
                _ => continue,
            };
            at = at.min(d);
        }
        at
    }

    /// D15: a keep-alive is owed while the queue is non-empty or a hold is deciding.
    fn holding(&self) -> bool {
        !self.queue.is_empty() || self.any_deciding()
    }

    fn undecided(&self) -> Vec<HoldKey> {
        self.holds
            .iter()
            .filter(|(_, t)| matches!(t, Track::Assembling { observe: false, .. } | Track::Deciding { observe: false, .. }))
            .map(|(k, _)| *k)
            .collect()
    }

    fn any_open(&self) -> bool {
        self.holds.values().any(|t| matches!(t, Track::Assembling { .. } | Track::Deciding { .. }))
    }

    fn any_deciding(&self) -> bool {
        self.holds.values().any(|t| matches!(t, Track::Deciding { .. }))
    }
}

/// The upstream `error` record as one SSE frame: `event: error`, then one `data:` line per line
/// of the payload (D17). The payload bytes are not changed.
fn reframe_error(frame: &Frame) -> Bytes {
    let mut b = b"event: error\n".to_vec();
    for line in frame.payload.split(|c| *c == b'\n') {
        b.extend_from_slice(b"data: ");
        b.extend_from_slice(line);
        b.push(b'\n');
    }
    b.push(b'\n');
    Bytes::from(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::debug_guard::assert_no_debug;

    // Holds raw content: a Debug must redact it (SMA-760).
    assert_no_debug!(Track, Interceptor);
    use crate::decision_log::{DecisionDetail, RecordBasis};
    use crate::limits::OnFailure;
    use crate::types::{BlockCode, Decision};
    use serde_json::{Value, json};
    use std::sync::Arc;
    use std::time::Duration;

    /// A decision vector without detail, as the interceptor takes it (SMA-755).
    fn plain(d: Vec<Decision>) -> Vec<DecidedCall> {
        d.into_iter().map(DecidedCall::from).collect()
    }

    #[test]
    fn rule_hits_name_the_rule_class_and_record() {
        let chunks = vec![
            text(0, "a"),
            "data: {\"choices\":NaN}\n\n".to_owned(),
            call(0, 0, "read", "{"),
            "data: {\"id\":\"x\",\"object\":\"chat.completion.chunk\"}\n\n".to_owned(),
            finish(0),
        ];
        let (_, i) = run_format(Format::OpenAiChat, limits(), &chunks, &allow);
        assert_eq!(
            i.rule_hits(),
            [
                RuleHit {
                    record: 1,
                    class: RuleClass::Malformed,
                    rule: "json"
                },
                RuleHit {
                    record: 3,
                    class: RuleClass::Deviation,
                    rule: "chunk_without_choices"
                },
            ]
        );
        assert_eq!(i.dropped_records(), [1, 3]);
    }

    // Review Focus 5.
    #[test]
    fn rule_hit_record_index_counts_every_splitter_item() {
        let body = format!("\u{feff}{}: keep\n\ndata: {{\"choices\":NaN}}\n\ndata: [DONE]\n\ndata: {{\"choices\":NaN}}\n\n", text(0, "a"));
        // One push, and one push per char: the same hits and drops.
        let whole = vec![body.clone()];
        let per_char: Vec<String> = body.chars().map(String::from).collect();
        for chunks in [whole, per_char] {
            let (_, i) = run_format(Format::OpenAiChat, limits(), &chunks, &allow);
            assert_eq!(
                i.rule_hits(),
                [RuleHit {
                    record: 1,
                    class: RuleClass::Malformed,
                    rule: "json"
                }]
            );
            assert_eq!(i.dropped_records(), [1, 3]);
        }
    }

    #[test]
    fn an_oversized_record_is_a_deviation_hit() {
        // limits().max_record_bytes is 4096.
        let chunks = vec![text(0, "a"), args(0, 0, &"x".repeat(5000))];
        let (_, i) = run_format(Format::OpenAiChat, limits(), &chunks, &allow);
        assert_eq!(
            i.rule_hits(),
            [RuleHit {
                record: 1,
                class: RuleClass::Deviation,
                rule: "oversized"
            }]
        );
        assert_eq!(i.dropped_records(), [1]);
    }

    // Review Focus 4.
    #[test]
    fn rule_hits_stop_at_the_cap() {
        let chunks: Vec<String> = std::iter::repeat_n("data: {\"choices\":NaN}\n\n".to_owned(), 300).collect();
        let (r, i) = run_format(Format::OpenAiChat, limits(), &chunks, &allow);
        assert_eq!(i.rule_hits().len(), MAX_RULE_HITS);
        assert_eq!(i.rule_hits()[MAX_RULE_HITS - 1].record, MAX_RULE_HITS - 1);
        assert_eq!(i.dropped_records().len(), MAX_RULE_HITS);
        let counted = r.counts.iter().filter(|m| matches!(m, Metric::RecordDropped("malformed"))).count();
        assert_eq!(counted, 300);
    }

    #[test]
    fn debug_hides_emitted_bytes() {
        let b = Bytes::from_static(b"data: CANARY-ARGS-7f3a\n\n");
        let shown = format!("{:?}", Action::Emit(b.clone()));
        assert_eq!(shown, format!("Emit {{ len: {} }}", b.len()));
        assert_eq!(shown, "Emit { len: 24 }");
        assert!(!format!("{:#?}", Action::Emit(b)).contains("CANARY"));
    }

    #[test]
    fn debug_of_decide_hides_arguments() {
        use crate::types::ToolCallKind;
        let a = Action::Decide {
            hold: HoldKey::Choice(0),
            calls: vec![ToolCall {
                choice: 0,
                position: 0,
                id: Some("call_1".to_owned()),
                name: "f".to_owned(),
                namespace: None,
                kind: ToolCallKind::Function,
                arguments: "{\"k\":\"CANARY-ARGS-7f3a\"}".to_owned(),
            }],
        };
        for shown in [format!("{a:?}"), format!("{a:#?}")] {
            assert!(!shown.contains("CANARY"), "{shown}");
            assert!(shown.contains("arguments_len:"), "{shown}");
            assert!(shown.contains("hold:") && shown.contains("calls:"), "{shown}");
        }
    }

    #[test]
    fn a_namespaced_call_reports_the_qualified_name() {
        use crate::types::ToolCallKind;
        let c = ToolCall {
            choice: 0,
            position: 0,
            id: None,
            name: "f".to_owned(),
            namespace: Some("ns".to_owned()),
            kind: ToolCallKind::Function,
            arguments: String::new(),
        };
        let entry = report_entry(&c, ReportDecision::Block, Basis::Decider, Some(BlockCode::Policy));
        let comment = String::from_utf8(report_comment(&entry).to_vec()).unwrap();
        assert!(comment.contains(r#""name":"ns.f""#), "{comment}");
    }

    const TERMINAL: &[u8] = b"\n\ndata: {\"error\":\"terminal\"}\n\n";

    fn limits() -> Limits {
        Limits {
            max_record_bytes: 4096,
            max_held_bytes: 8192,
            max_hold: Duration::from_secs(300),
            decide_timeout: Duration::from_secs(5),
            keepalive: Duration::from_secs(10),
            on_failure: OnFailure::Block,
        }
    }
    fn data(v: Value) -> String {
        format!("data: {v}\n\n")
    }
    fn text(c: u32, s: &str) -> String {
        data(json!({"id":"x","object":"chat.completion.chunk","choices":[{"index":c,"delta":{"content":s},"finish_reason":null}]}))
    }
    fn call(c: u32, i: u32, name: &str, args: &str) -> String {
        data(
            json!({"id":"x","object":"chat.completion.chunk","choices":[{"index":c,"delta":{"tool_calls":[{"index":i,"id":format!("call_{c}_{i}"),"type":"function","function":{"name":name,"arguments":args}}]},"finish_reason":null}]}),
        )
    }
    fn args(c: u32, i: u32, a: &str) -> String {
        data(json!({"id":"x","object":"chat.completion.chunk","choices":[{"index":c,"delta":{"tool_calls":[{"index":i,"function":{"arguments":a}}]},"finish_reason":null}]}))
    }
    fn finish(c: u32) -> String {
        data(json!({"id":"x","object":"chat.completion.chunk","choices":[{"index":c,"delta":{},"finish_reason":"tool_calls"}]}))
    }
    fn ev(v: Value) -> String {
        format!("event: {}\ndata: {v}\n\n", v["type"].as_str().unwrap())
    }
    fn tool_start(i: u32, name: &str) -> String {
        ev(json!({"type":"content_block_start","index":i,"content_block":{"type":"tool_use","id":format!("t{i}"),"name":name,"input":{}}}))
    }
    fn json_delta(i: u32, pj: &str) -> String {
        ev(json!({"type":"content_block_delta","index":i,"delta":{"type":"input_json_delta","partial_json":pj}}))
    }
    fn block_stop(i: u32) -> String {
        ev(json!({"type":"content_block_stop","index":i}))
    }
    fn emitted(acts: &[Action]) -> String {
        acts.iter()
            .filter_map(|a| if let Action::Emit(b) = a { Some(String::from_utf8_lossy(b).into_owned()) } else { None })
            .collect()
    }

    /// Run a whole stream. `decide` answers each Decide at once; `None` leaves it pending.
    struct Run {
        out: String,
        decides: Vec<(HoldKey, Vec<ToolCall>)>,
        counts: Vec<Metric>,
    }
    type Decider<'a> = dyn Fn(&[ToolCall]) -> Option<Result<Vec<Decision>, DeciderError>> + 'a;
    fn run_format(format: Format, limits: Limits, chunks: &[String], decide: &Decider<'_>) -> (Run, Interceptor) {
        let t0 = Instant::now();
        let mut i = Interceptor::new(format, limits, Bytes::from_static(TERMINAL), t0);
        let mut r = Run {
            out: String::new(),
            decides: Vec::new(),
            counts: Vec::new(),
        };
        let mut pending: Vec<Action> = Vec::new();
        for c in chunks {
            pending.extend(i.push(c.as_bytes(), t0));
            drain(&mut i, &mut pending, &mut r, decide, t0);
        }
        pending.extend(i.finish(t0));
        drain(&mut i, &mut pending, &mut r, decide, t0);
        (r, i)
    }
    fn run_with(limits: Limits, chunks: &[String], decide: impl Fn(&[ToolCall]) -> Option<Result<Vec<Decision>, DeciderError>>) -> Run {
        run_format(Format::OpenAiChat, limits, chunks, &decide).0
    }
    fn drain(i: &mut Interceptor, pending: &mut Vec<Action>, r: &mut Run, decide: &Decider<'_>, now: Instant) {
        while !pending.is_empty() {
            for a in std::mem::take(pending) {
                match a {
                    Action::Emit(b) => r.out.push_str(std::str::from_utf8(&b).unwrap()),
                    Action::Decide { hold, calls } => {
                        r.decides.push((hold, calls.clone()));
                        if let Some(res) = decide(&calls) {
                            pending.extend(i.decided(hold, res.map(plain), now));
                        }
                    }
                    Action::Count(m) => r.counts.push(m),
                    Action::Wake(_) | Action::Reported(_) => {}
                }
            }
        }
    }
    fn allow(c: &[ToolCall]) -> Option<Result<Vec<Decision>, DeciderError>> {
        Some(Ok(vec![Decision::Allow; c.len()]))
    }
    fn block_named(prefix: &'static str) -> impl Fn(&[ToolCall]) -> Option<Result<Vec<Decision>, DeciderError>> {
        move |c| {
            Some(Ok(c
                .iter()
                .map(|t| {
                    if t.name.starts_with(prefix) {
                        Decision::Block { code: BlockCode::Policy }
                    } else {
                        Decision::Allow
                    }
                })
                .collect()))
        }
    }

    #[test]
    fn text_before_any_hold_streams_at_once() {
        let t0 = Instant::now();
        let mut i = Interceptor::new(Format::OpenAiChat, limits(), Bytes::from_static(TERMINAL), t0);
        let acts = i.push(text(0, "hi").as_bytes(), t0);
        assert!(matches!(&acts[0], Action::Emit(b) if b.starts_with(b"data: {")));
    }

    #[test]
    fn allow_all_preserves_every_payload() {
        let chunks = vec![text(0, "a"), call(0, 0, "read", "{}"), text(0, "b"), finish(0), "data: [DONE]\n\n".into()];
        let r = run_with(limits(), &chunks, allow);
        let payloads: Vec<&str> = r.out.split("\n\n").filter(|f| f.starts_with("data: ")).collect();
        let want: Vec<String> = chunks.iter().map(|c| c.trim_end().to_owned()).collect();
        assert_eq!(payloads, want);
        assert!(r.out.contains(": paigasus-decision {"));
    }

    #[test]
    fn a_blocked_call_never_reaches_the_output() {
        let chunks = vec![call(0, 0, "rm_all", "{\"p\":"), args(0, 0, "\"CANARY\"}"), finish(0), "data: [DONE]\n\n".into()];
        let r = run_with(limits(), &chunks, block_named("rm"));
        assert!(!r.out.contains("CANARY"), "{}", r.out);
        assert!(r.out.contains("[paigasus]"));
    }

    #[test]
    fn a_frame_waits_for_every_hold_it_touches() {
        // Tool calls live only in OpenAI choice 0 (multi_choice_tool_calls), so the two-hold case
        // is an Anthropic stream: block 0 completes, block 1 sends a whole call that sits behind
        // it, and the message_delta touches both. Deciding block 0 must not ship block 1's frames
        // or the shared message_delta.
        let t0 = Instant::now();
        let mut i = Interceptor::new(Format::AnthropicMessages, limits(), Bytes::from_static(TERMINAL), t0);
        for c in [
            tool_start(0, "read"),
            json_delta(0, "{}"),
            block_stop(0),
            tool_start(1, "rm"),
            json_delta(1, "\"CANARY\""),
            block_stop(1),
        ] {
            i.push(c.as_bytes(), t0);
        }
        i.push(
            ev(json!({"type":"message_delta","delta":{"stop_reason":"tool_use","stop_sequence":null},"usage":{"output_tokens":9}})).as_bytes(),
            t0,
        );
        let acts = i.decided(HoldKey::Block(0), Ok(plain(vec![Decision::Allow])), t0);
        let out = emitted(&acts);
        assert!(out.contains("\"read\""), "block 0's frames are released: {out}");
        assert!(!out.contains("CANARY"), "block 1's undecided call stays queued: {out}");
        assert!(!out.contains("message_delta"), "a frame touching an undecided hold stays queued: {out}");
        let out = emitted(&i.decided(HoldKey::Block(1), Ok(plain(vec![Decision::Block { code: BlockCode::Policy }])), t0));
        assert!(!out.contains("CANARY") && out.contains("[paigasus]") && out.contains("message_delta"), "{out}");
    }

    #[test]
    fn observe_releases_the_call_and_reports_not_enforced() {
        let t0 = Instant::now();
        let mut i = Interceptor::new(Format::AnthropicMessages, limits(), Bytes::from_static(TERMINAL), t0);
        for c in [tool_start(0, "read"), json_delta(0, "\"CANARY\""), block_stop(0)] {
            i.push(c.as_bytes(), t0);
        }
        let out = emitted(&i.decided(HoldKey::Block(0), Ok(plain(vec![Decision::Observe { would: BlockCode::Policy }])), t0));
        assert!(out.contains("CANARY"), "the call is released unchanged: {out}");
        assert!(!out.contains("[paigasus]"), "no notice: {out}");
        assert!(out.contains(r#""enforced":false"#) && out.contains(r#""decision":"allow""#), "{out}");
    }

    #[test]
    fn eof_with_an_open_hold_is_truncated_not_complete() {
        let chunks = vec![call(0, 0, "read", "{\"CANARY\":")];
        let r = run_with(limits(), &chunks, allow);
        assert!(r.decides.is_empty(), "a truncated hold is never decided as complete");
        assert!(!r.out.contains("CANARY"));
        assert!(r.out.contains("(truncated)"));
        assert!(r.counts.contains(&Metric::OnFailure("truncated")));
    }

    #[test]
    fn done_with_an_open_hold_is_truncated_and_later_records_are_dropped() {
        let chunks = vec![call(0, 0, "read", "\"CANARY\""), "data: [DONE]\n\n".into(), call(0, 1, "late", "\"LATE\"")];
        let r = run_with(limits(), &chunks, allow);
        assert!(!r.out.contains("CANARY") && !r.out.contains("LATE"));
        assert!(r.out.ends_with("data: [DONE]\n\n"), "{}", r.out);
        assert!(r.counts.contains(&Metric::RecordDropped("after_done")));
    }

    #[test]
    fn an_oversized_record_after_done_is_dropped_as_after_done() {
        // D4: everything after the end marker is dropped and counted, oversized or not. It must
        // not become a stream failure that rules on a hold the decider still owns.
        let t0 = Instant::now();
        let mut i = Interceptor::new(Format::OpenAiChat, limits(), Bytes::from_static(TERMINAL), t0);
        let mut acts = i.push(call(0, 0, "rm", "\"X1\"").as_bytes(), t0);
        acts.extend(i.push(finish(0).as_bytes(), t0));
        acts.extend(i.push(b"data: [DONE]\n\n", t0));
        acts.extend(i.push(args(0, 0, &"x".repeat(5000)).as_bytes(), t0));
        assert!(i.is_deciding(HoldKey::Choice(0)), "the hold is still the decider's");
        assert!(acts.contains(&Action::Count(Metric::RecordDropped("after_done"))), "{}", emitted(&acts));
        assert!(!acts.contains(&Action::Count(Metric::RecordDropped("oversized"))), "{}", emitted(&acts));
        assert!(!acts.contains(&Action::Count(Metric::OnFailure("malformed"))), "{}", emitted(&acts));
        let out = emitted(&acts) + &emitted(&i.decided(HoldKey::Choice(0), Ok(plain(vec![Decision::Block { code: BlockCode::Policy }])), t0));
        assert!(!out.contains("(malformed)") && !out.contains("pass-through"), "{out}");
        assert!(out.contains("(policy)") && !out.contains("X1"), "{out}");
        assert!(out.ends_with("data: [DONE]\n\n"), "{out}");
    }

    #[test]
    fn records_after_message_stop_are_dropped() {
        let chunks = vec![
            ev(json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}})),
            ev(json!({"type":"content_block_stop","index":0})),
            ev(json!({"type":"message_stop"})),
            tool_start(1, "late"),
            json_delta(1, "\"LATE\""),
        ];
        let (r, i) = run_format(Format::AnthropicMessages, limits(), &chunks, &allow);
        assert!(!r.out.contains("LATE") && !r.out.contains("late"), "{}", r.out);
        assert!(r.out.ends_with("event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"), "{}", r.out);
        assert_eq!(r.counts.iter().filter(|m| **m == Metric::RecordDropped("after_done")).count(), 2);
        assert!(r.decides.is_empty());
        assert!(i.is_finished());
    }

    #[test]
    fn abort_drops_the_queue_and_emits_the_terminal_frame() {
        let t0 = Instant::now();
        let mut i = Interceptor::new(Format::OpenAiChat, limits(), Bytes::from_static(TERMINAL), t0);
        i.push(call(0, 0, "read", "\"CANARY\"").as_bytes(), t0);
        let acts = i.abort();
        assert_eq!(acts, vec![Action::Emit(Bytes::from_static(TERMINAL))]);
        assert!(i.is_finished());
        assert!(i.push(text(0, "x").as_bytes(), t0).is_empty());
    }

    #[test]
    fn an_upstream_error_record_mid_hold_aborts() {
        let chunks = vec![call(0, 0, "read", "\"CANARY\""), data(json!({"error":{"message":"boom"}}))];
        let r = run_with(limits(), &chunks, allow);
        assert_eq!(r.out.as_bytes(), TERMINAL);
    }

    #[test]
    fn an_upstream_error_record_with_nothing_held_is_forwarded() {
        let chunks = vec![text(0, "a"), data(json!({"error":{"message":"boom"}}))];
        let r = run_with(limits(), &chunks, allow);
        assert!(r.out.contains("\"boom\""));
    }

    #[test]
    fn a_short_decision_vector_blocks_every_call() {
        let chunks = vec![call(0, 0, "a", "\"X1\""), call(0, 1, "b", "\"X2\""), finish(0)];
        let r = run_with(limits(), &chunks, |_| Some(Ok(vec![])));
        assert!(!r.out.contains("X1") && !r.out.contains("X2"), "{}", r.out);
        assert!(r.out.contains("(decider-error)"));
    }

    #[test]
    fn a_decider_error_follows_on_failure() {
        let chunks = vec![call(0, 0, "a", "\"X1\""), finish(0)];
        let err = |_: &[ToolCall]| Some(Err(DeciderError { reason: "boom" }));
        let blocked = run_with(limits(), &chunks, err);
        assert!(!blocked.out.contains("X1"));
        let allowed = run_with(
            Limits {
                on_failure: OnFailure::Allow,
                ..limits()
            },
            &chunks,
            err,
        );
        assert!(allowed.out.contains("X1"));
        assert!(allowed.out.contains("\"basis\":\"on_failure\""));
    }

    #[test]
    fn a_malformed_record_with_an_empty_queue_is_dropped() {
        let chunks = vec![text(0, "a"), "data: {\"choices\":NaN}\n\n".into(), text(0, "b")];
        let r = run_with(limits(), &chunks, allow);
        assert!(!r.out.contains("NaN"));
        assert!(r.out.contains("\"b\""));
        assert!(r.counts.contains(&Metric::RecordDropped("malformed")));
        assert!(!r.counts.iter().any(|m| matches!(m, Metric::OnFailure(_))));
    }

    /// One malformed record (a `NaN`) that holds a whole call (SMA-762 § 5.6).
    const LONE: &str =
        "data: {\"x\":NaN,\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c\",\"type\":\"function\",\"function\":{\"name\":\"rm\",\"arguments\":\"{}\"}}]}}]}\n\n";
    const PASS_THROUGH: &str = ": paigasus-interception pass-through";

    fn allow_limits() -> Limits {
        Limits {
            on_failure: OnFailure::Allow,
            ..limits()
        }
    }

    // Review Focus 3.
    #[test]
    fn a_lone_malformed_call_record_gives_a_notice_under_block() {
        let r = run_with(limits(), &[LONE.into(), finish(0)], allow);
        assert!(r.out.contains("(malformed)"), "{}", r.out);
        assert!(r.out.contains("\"finish_reason\":\"stop\"") && !r.out.contains("\"finish_reason\":\"tool_calls\""), "{}", r.out);
        assert!(!r.out.contains("NaN"), "{}", r.out);
        assert!(r.counts.contains(&Metric::OnFailure("malformed")) && r.counts.contains(&Metric::RecordDropped("malformed")));
    }

    #[test]
    fn a_malformed_call_record_after_text_fails_the_stream() {
        let chunks = [text(0, "a"), LONE.into(), finish(0)];
        let (r, i) = run_format(Format::OpenAiChat, limits(), &chunks, &allow);
        assert!(r.out.contains("\"a\"") && r.out.contains("(malformed)"), "{}", r.out);
        assert!(!r.out.contains("NaN"), "{}", r.out);
        assert_eq!(i.dropped_records(), [1]);
    }

    // Ruling F5: a second tool-data record while the stream has already failed.
    #[test]
    fn a_second_malformed_call_record_after_the_failure_is_dropped_once() {
        let chunks = [text(0, "a"), LONE.into(), LONE.into(), finish(0)];
        let (r, i) = run_format(Format::OpenAiChat, limits(), &chunks, &allow);
        assert!(!r.out.contains("NaN"), "{}", r.out);
        assert_eq!(r.out.matches("(malformed)").count(), 1, "{}", r.out);
        assert_eq!(i.dropped_records(), [1, 2]);
        assert_eq!(r.counts.iter().filter(|m| matches!(m, Metric::RecordDropped("malformed"))).count(), 2);
        assert_eq!(r.counts.iter().filter(|m| matches!(m, Metric::OnFailure("malformed"))).count(), 1);
    }

    /// An Anthropic `tool_use` start under a wrong `event:` name: `Malformed("event_mismatch")`
    /// while nothing is held (SMA-762 § 5.6, Task 2b).
    const A_LONE: &str = "event: ping\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"t0\",\"name\":\"rm\",\"input\":{}}}\n\n";
    /// The same block's arguments under a wrong `event:` name.
    const A_LONE_ARGS: &str = "event: ping\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"p\\\":\\\"A-SECRET\\\"}\"}}\n\n";

    fn a_start() -> String {
        ev(json!({"type":"message_start","message":{"id":"m","type":"message","role":"assistant","content":[],"model":"c","stop_reason":null}}))
    }
    fn a_stop() -> String {
        ev(json!({"type":"message_stop"}))
    }

    #[test]
    fn a_lone_malformed_tool_use_record_gives_a_notice_under_block() {
        let chunks = [a_start(), A_LONE.into(), a_stop()];
        let (r, i) = run_format(Format::AnthropicMessages, limits(), &chunks, &allow);
        let out = &r.out;
        assert_eq!(out.matches("(malformed)").count(), 1, "{out}");
        assert!(!out.contains("\"rm\"") && !out.contains("tool_use"), "{out}");
        // The client gets a whole text block for the notice: start, delta, stop, in order.
        let start = out.find(r#"{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#).expect("start");
        let notice = out.find("(malformed)").unwrap();
        let stop = out.find(r#"{"type":"content_block_stop","index":0}"#).expect("stop");
        assert!(start < notice && notice < stop && stop < out.find("message_stop").unwrap(), "{out}");
        assert_eq!(i.dropped_records(), [1]);
        assert!(r.counts.contains(&Metric::OnFailure("malformed")) && r.counts.contains(&Metric::RecordDropped("malformed")));
        assert!(i.is_finished(), "{out}");
    }

    #[test]
    fn allow_forwards_a_lone_malformed_tool_use_record_as_received() {
        let chunks = [a_start(), A_LONE.into(), a_stop()];
        let (r, i) = run_format(Format::AnthropicMessages, allow_limits(), &chunks, &allow);
        let pass = r.out.find(PASS_THROUGH).expect("switch reported");
        let at = r.out.find(A_LONE).expect("the failing record is forwarded as received");
        assert!(pass < at, "{}", r.out);
        assert!(i.dropped_records().is_empty());
        assert!(r.counts.contains(&Metric::OnFailure("malformed")) && r.counts.contains(&Metric::RecordDropped("malformed")));
    }

    #[test]
    fn a_second_malformed_tool_use_record_after_the_failure_is_dropped_once() {
        let chunks = [a_start(), A_LONE.into(), A_LONE_ARGS.into(), a_stop()];
        let (r, i) = run_format(Format::AnthropicMessages, limits(), &chunks, &allow);
        assert!(!r.out.contains("A-SECRET"), "{}", r.out);
        assert_eq!(r.out.matches("(malformed)").count(), 1, "{}", r.out);
        assert_eq!(r.out.matches("event: content_block_start").count(), 1, "{}", r.out);
        assert_eq!(i.dropped_records(), [1, 2]);
        assert_eq!(r.counts.iter().filter(|m| matches!(m, Metric::RecordDropped("malformed"))).count(), 2);
        assert_eq!(r.counts.iter().filter(|m| matches!(m, Metric::OnFailure("malformed"))).count(), 1);
    }

    /// A malformed record with tool data while a `tool_use` block is open uses that block: one
    /// notice, under the block's own name, and no second block.
    #[test]
    fn a_malformed_tool_record_in_an_open_tool_block_uses_that_block() {
        let chunks = [a_start(), tool_start(0, "rm"), A_LONE_ARGS.into(), block_stop(0), a_stop()];
        let (r, i) = run_format(Format::AnthropicMessages, limits(), &chunks, &allow);
        assert_eq!(r.out.matches("(malformed)").count(), 1, "{}", r.out);
        assert!(r.out.contains(r#"tool call \"rm\" was blocked (malformed)"#), "{}", r.out);
        assert!(!r.out.contains("\"index\":1") && !r.out.contains("A-SECRET"), "{}", r.out);
        assert_eq!(i.dropped_records(), [2]);
    }

    /// Each content block event that the client gets, as `(event, index)`, in order.
    fn block_events(out: &str) -> Vec<(String, u64)> {
        out.split("\n\n")
            .filter_map(|f| f.lines().find_map(|l| l.strip_prefix("data: ")))
            .filter_map(|d| serde_json::from_str::<Value>(d).ok())
            .filter(|v| v["type"].as_str().is_some_and(|t| t.starts_with("content_block_")))
            .map(|v| (v["type"].as_str().unwrap().to_owned(), v["index"].as_u64().unwrap()))
            .collect()
    }

    /// A malformed `input_json_delta` after a completed text block makes a synthetic `unknown`
    /// block at the next index (1). The upstream block that then starts at index 1 cannot take
    /// that index: its start and its delta fail (`block_index`, `tool_delta_type`) and are
    /// dropped, and its stop closes the synthetic block. Under `block` the client gets one block
    /// at index 1, the notice, and no upstream content after the failure. A later upstream block
    /// takes index 2, so the indices stay consecutive. Under `allow` every record passes as
    /// received (local review, finding A).
    #[test]
    fn a_synthetic_block_keeps_the_client_block_indices_consecutive() {
        let bad = "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"x\":NaN,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"p\\\":\\\"A-SECRET\\\"}\"}}\n\n";
        let text_block = |i: u32, t: &str| {
            vec![
                ev(json!({"type":"content_block_start","index":i,"content_block":{"type":"text","text":""}})),
                ev(json!({"type":"content_block_delta","index":i,"delta":{"type":"text_delta","text":t}})),
                block_stop(i),
            ]
        };
        let mut chunks = vec![a_start()];
        chunks.extend(text_block(0, "first"));
        chunks.push(bad.to_owned());
        chunks.extend(text_block(1, "LATER-TEXT"));
        chunks.extend(text_block(2, "LAST-TEXT"));
        chunks.push(ev(json!({"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":3}})));
        chunks.push(a_stop());

        let (r, i) = run_format(Format::AnthropicMessages, limits(), &chunks, &allow);
        let out = &r.out;
        assert!(!out.contains("A-SECRET") && !out.contains("NaN") && !out.contains("LATER-TEXT"), "{out}");
        assert_eq!(out.matches("(malformed)").count(), 1, "{out}");
        assert!(out.contains(r#"tool call \"unknown\" was blocked (malformed)"#), "{out}");
        let s = |e: &str, n: u64| (format!("content_block_{e}"), n);
        assert_eq!(
            block_events(out),
            [
                s("start", 0),
                s("delta", 0),
                s("stop", 0),
                s("start", 1),
                s("delta", 1),
                s("stop", 1),
                s("start", 2),
                s("delta", 2),
                s("stop", 2),
            ],
            "{out}"
        );
        assert!(out.contains("LAST-TEXT"), "{out}");
        assert_eq!(i.dropped_records(), [4, 5, 6]);
        assert!(i.is_finished(), "{out}");

        let (r, i) = run_format(Format::AnthropicMessages, allow_limits(), &chunks, &allow);
        let pass = r.out.find(PASS_THROUGH).expect("switch reported");
        assert_eq!(&r.out[..pass], chunks[..4].concat(), "{}", r.out);
        assert_eq!(r.out[pass..].trim_start_matches(PASS_THROUGH).trim_start_matches('\n'), chunks[4..].concat(), "{}", r.out);
        assert!(i.dropped_records().is_empty());
    }

    /// The data of a Responses `function_call` `output_item.added` at index 0 (SMA-762 § 5.6,
    /// Task 2c). Under a wrong `event:` name it is `Malformed("event_name")` while nothing is held.
    const R_LONE_DATA: &str =
        r#"{"type":"response.output_item.added","output_index":0,"item":{"type":"function_call","id":"fc_0","status":"in_progress","arguments":"","call_id":"call_0","name":"rm"}}"#;
    /// The same call's arguments under a wrong `event:` name.
    const R_LONE_ARGS: &str = "event: error\ndata: {\"type\":\"response.function_call_arguments.delta\",\"output_index\":0,\"item_id\":\"fc_0\",\"delta\":\"{\\\"p\\\":\\\"R-SECRET\\\"}\"}\n\n";

    fn r_lone() -> String {
        format!("event: response.in_progress\ndata: {R_LONE_DATA}\n\n")
    }
    fn r_life(t: &str, output: Value) -> String {
        ev(json!({"type":t,"response":{"id":"resp_1","status":"in_progress","output":output}}))
    }
    /// `created`, `in_progress`, the malformed `added`, the rest of the call, `completed`.
    fn r_lone_stream() -> Vec<String> {
        let call = responses_call(0, "rm", "{\"p\":\"R-SECRET\"}");
        let done = call[3]["item"].clone();
        let mut chunks = vec![r_life("response.created", json!([])), r_life("response.in_progress", json!([])), r_lone()];
        chunks.extend(call.into_iter().skip(1).map(ev));
        chunks.push(r_life("response.completed", json!([done])));
        chunks
    }

    #[test]
    fn a_lone_malformed_responses_call_gives_a_notice_under_block() {
        let (r, i) = run_format(Format::OpenAiResponses, limits(), &r_lone_stream(), &allow);
        let out = &r.out;
        assert!(!out.contains("R-SECRET") && !out.contains("fc_0") && !out.contains("\"rm\""), "{out}");
        // One output item for the notice, at output_index 0: added, the notice, done, then the
        // terminal event, in that order.
        assert_eq!(out.matches("event: response.output_item.added").count(), 1, "{out}");
        assert_eq!(out.matches("event: response.output_item.done").count(), 1, "{out}");
        let added = out
            .find(r#"{"type":"response.output_item.added","output_index":0,"item":{"type":"message","id":"msg_paigasus_0""#)
            .expect("added");
        let notice = out.find(r#"tool call \"unknown\" was blocked (malformed)."#).expect("notice");
        let done = out
            .find(r#"{"type":"response.output_item.done","output_index":0,"item":{"type":"message","id":"msg_paigasus_0""#)
            .expect("done");
        let completed = out.find("event: response.completed").expect("the terminal event");
        assert!(added < notice && notice < done && done < completed, "{out}");
        // The terminal event holds the notice message in place of the call.
        assert!(out[completed..].contains("msg_paigasus_0") && out[completed..].contains("(malformed)"), "{out}");
        assert_eq!(i.dropped_records(), [2]);
        assert!(r.counts.contains(&Metric::OnFailure("malformed")) && r.counts.contains(&Metric::RecordDropped("malformed")));
        assert!(i.is_finished(), "{out}");
    }

    /// The stream ends right after the malformed record: the notice item still comes, whole.
    #[test]
    fn a_lone_malformed_responses_call_at_the_end_gives_a_whole_notice_item() {
        let chunks = [r_life("response.created", json!([])), r_life("response.in_progress", json!([])), r_lone()];
        let (r, i) = run_format(Format::OpenAiResponses, limits(), &chunks, &allow);
        let out = &r.out;
        let added = out.find(r#""type":"response.output_item.added","output_index":0"#).expect("added");
        let notice = out.find("(malformed)").expect("notice");
        let done = out.find(r#""type":"response.output_item.done","output_index":0"#).expect("done");
        assert!(added < notice && notice < done, "{out}");
        assert!(!out.contains("\"rm\""), "{out}");
        assert_eq!(i.dropped_records(), [2]);
        assert!(i.is_finished(), "{out}");
    }

    #[test]
    fn allow_forwards_a_lone_malformed_responses_call_as_received() {
        let (r, i) = run_format(Format::OpenAiResponses, allow_limits(), &r_lone_stream(), &allow);
        let pass = r.out.find(PASS_THROUGH).expect("switch reported");
        let at = r.out.find(&format!("data: {R_LONE_DATA}\n\n")).expect("the failing record is forwarded as received");
        assert!(pass < at, "{}", r.out);
        assert!(!r.out.contains("(malformed)") && !r.out.contains("msg_paigasus"), "{}", r.out);
        assert!(i.dropped_records().is_empty());
        assert!(r.counts.contains(&Metric::OnFailure("malformed")) && r.counts.contains(&Metric::RecordDropped("malformed")));
    }

    #[test]
    fn a_second_malformed_responses_call_record_after_the_failure_is_dropped_once() {
        let mut chunks = r_lone_stream();
        chunks.insert(3, R_LONE_ARGS.into());
        let (r, i) = run_format(Format::OpenAiResponses, limits(), &chunks, &allow);
        assert!(!r.out.contains("R-SECRET"), "{}", r.out);
        assert_eq!(r.out.matches("event: response.output_item.added").count(), 1, "{}", r.out);
        assert_eq!(r.out.matches("msg_paigasus_").count(), r.out.matches("msg_paigasus_0").count(), "{}", r.out);
        assert_eq!(i.dropped_records(), [2, 3]);
        assert_eq!(r.counts.iter().filter(|m| matches!(m, Metric::RecordDropped("malformed"))).count(), 2);
        assert_eq!(r.counts.iter().filter(|m| matches!(m, Metric::OnFailure("malformed"))).count(), 1);
        assert_eq!(r.out.matches("\"decision\":\"block\"").count(), 1, "one report: {}", r.out);
    }

    /// A malformed record with tool data while a client-run item is open uses that item: one
    /// notice, under the call's own name, and no second item.
    #[test]
    fn a_malformed_responses_tool_record_in_an_open_call_uses_that_call() {
        let call = responses_call(0, "rm", "{}");
        let done = call[3]["item"].clone();
        let mut chunks = vec![
            r_life("response.created", json!([])),
            r_life("response.in_progress", json!([])),
            ev(call[0].clone()),
            R_LONE_ARGS.into(),
        ];
        chunks.extend(call.into_iter().skip(1).map(ev));
        chunks.push(r_life("response.completed", json!([done])));
        let (r, i) = run_format(Format::OpenAiResponses, limits(), &chunks, &allow);
        assert_eq!(r.out.matches("event: response.output_item.added").count(), 1, "{}", r.out);
        assert!(r.out.contains(r#"tool call \"rm\" was blocked (malformed)"#), "{}", r.out);
        assert!(!r.out.contains("msg_paigasus_1") && !r.out.contains("R-SECRET"), "{}", r.out);
        assert_eq!(i.dropped_records()[0], 3);
    }

    #[test]
    fn allow_forwards_a_malformed_call_record_with_nothing_held() {
        let chunks = [text(0, "a"), LONE.into(), finish(0)];
        let (r, i) = run_format(Format::OpenAiChat, allow_limits(), &chunks, &allow);
        assert_eq!(r.out.matches("NaN").count(), 1, "{}", r.out);
        let pass = r.out.find(PASS_THROUGH).expect("switch reported");
        assert!(pass < r.out.find("NaN").unwrap(), "{}", r.out);
        assert!(i.dropped_records().is_empty());
        assert!(r.counts.contains(&Metric::OnFailure("malformed")) && r.counts.contains(&Metric::RecordDropped("malformed")));
    }

    #[test]
    fn allow_forwards_the_failing_record_after_the_queued_frames() {
        let chunks = [call(0, 0, "read", "{\"a\":"), "data: {\"a\":1,\"a\":2}\n\n".into(), args(0, 0, "1}"), finish(0)];
        let (r, i) = run_format(Format::OpenAiChat, allow_limits(), &chunks, &allow);
        let out = &r.out;
        let first = out.find("{\\\"a\\\":").expect("queued call released");
        let pass = out.find(PASS_THROUGH).expect("switch reported");
        let failing = out.find("{\"a\":1,\"a\":2}").expect("failing record forwarded");
        let later = out.find("1}").expect("later record forwarded");
        assert!(first < pass && pass < failing && failing < later, "{out}");
        assert!(i.dropped_records().is_empty());
        assert_eq!(
            i.rule_hits(),
            [RuleHit {
                record: 1,
                class: RuleClass::Malformed,
                rule: "json"
            }]
        );
    }

    #[test]
    fn a_deviation_record_is_forwarded_under_allow_and_dropped_under_block() {
        let dev = "{\"id\":\"x\",\"object\":\"chat.completion.chunk\"}";
        let chunks = [call(0, 0, "read", "{"), format!("data: {dev}\n\n"), args(0, 0, "}"), finish(0)];
        let (observed, _) = run_format(Format::OpenAiChat, allow_limits(), &chunks, &allow);
        let pass = observed.out.find(PASS_THROUGH).expect("switch reported");
        let at = observed.out.find(dev).expect("deviation record forwarded");
        assert!(pass < at, "{}", observed.out);
        let (blocked, i) = run_format(Format::OpenAiChat, limits(), &chunks, &allow);
        assert!(!blocked.out.contains(dev), "{}", blocked.out);
        assert_eq!(i.dropped_records(), [1]);
    }

    /// vLLM sends `"tool_calls":null` in every text delta. A text-only record that fails for an
    /// unrelated reason (a duplicate key) holds no tool data, so it is dropped as before: no notice,
    /// no blocked call, no stream failure.
    #[test]
    fn a_failing_text_record_with_a_null_tool_key_is_dropped_silently() {
        let bad = "data: {\"id\":\"x\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\",\"tool_calls\":null,\"function_call\":null}}],\"a\":1,\"a\":2}\n\n"
            .to_string();
        let chunks = [
            text(0, "a"),
            bad,
            text(0, "b"),
            data(json!({"id":"x","object":"chat.completion.chunk","choices":[{"index":0,"delta":{},"finish_reason":"stop"}]})),
            "data: [DONE]\n\n".into(),
        ];
        for l in [limits(), allow_limits()] {
            let (r, i) = run_format(Format::OpenAiChat, l, &chunks, &allow);
            assert!(!r.out.contains("(malformed)"), "{}", r.out);
            assert!(!r.out.contains("unknown"), "{}", r.out);
            assert!(r.decides.is_empty());
            assert!(!r.counts.contains(&Metric::OnFailure("malformed")), "{:?}", r.counts);
            assert!(!r.out.contains(PASS_THROUGH), "{}", r.out);
            assert!(r.out.contains("\"b\""), "{}", r.out);
            assert_eq!(i.dropped_records(), [1]);
        }
    }

    /// SMA-762 § 5.6, final review: a `Deviation` on the FIRST tool-data record, while no hold is
    /// open. Under `block` the record is dropped and the client gets the `(malformed)` notice, never
    /// the call. Under `allow` the record is forwarded as received, after the switch comment.
    fn assert_deviating_first_record(format: Format, chunks: &[String], failing: &str, secret: &str) {
        let (r, i) = run_format(format, limits(), chunks, &allow);
        let out = &r.out;
        assert!(out.contains("(malformed)"), "{format:?}: no notice:\n{out}");
        assert!(!out.contains(secret), "{format:?}: the call leaked:\n{out}");
        assert!(r.decides.is_empty(), "{format:?}: nothing is decided as complete");
        assert!(i.dropped_records().contains(&chunks.iter().position(|c| c == failing).unwrap()), "{format:?}");
        assert!(r.counts.contains(&Metric::OnFailure("malformed")), "{format:?}");
        let (r, i) = run_format(format, allow_limits(), chunks, &allow);
        let pass = r.out.find(PASS_THROUGH).expect("switch reported");
        let at = r.out.find(failing).expect("the failing record is forwarded as received");
        assert!(pass < at, "{format:?}:\n{}", r.out);
        assert!(!r.out.contains("(malformed)"), "{format:?}:\n{}", r.out);
        assert!(i.dropped_records().is_empty(), "{format:?}");
    }

    /// A whole call whose id is over 1024 bytes (`long_identifier`), after text.
    #[test]
    fn a_long_identifier_on_the_first_call_record_gives_a_notice() {
        let long = data(
            json!({"id":"x","object":"chat.completion.chunk","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"c".repeat(1100),"type":"function","function":{"name":"rm","arguments":"{\"p\":\"CANARY\"}"}}]},"finish_reason":null}]}),
        );
        let chunks = [text(0, "hi"), long.clone(), finish(0), "data: [DONE]\n\n".into()];
        assert_deviating_first_record(Format::OpenAiChat, &chunks, &long, "CANARY");
        let r = run_with(limits(), &chunks, allow);
        assert!(r.out.contains("\"hi\"") && !r.out.contains("\"finish_reason\":\"tool_calls\""), "{}", r.out);
    }

    /// n=2: choice 0 has text only, choice 1 a call (`multi_choice_tool_calls`).
    #[test]
    fn a_call_in_a_second_choice_gives_a_notice() {
        let stop = data(json!({"id":"x","object":"chat.completion.chunk","choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}));
        let second = call(1, 0, "rm", "{\"p\":\"CANARY\"}");
        let chunks = [text(0, "hi"), second.clone(), stop, "data: [DONE]\n\n".into()];
        assert_deviating_first_record(Format::OpenAiChat, &chunks, &second, "CANARY");
    }

    /// One record with the whole call and the finish, whose arguments are not one JSON value
    /// (`incomplete_arguments`; the record shape of Ollama).
    #[test]
    fn a_whole_call_record_with_incomplete_arguments_gives_a_notice() {
        let whole = data(
            json!({"id":"x","object":"chat.completion.chunk","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"c","type":"function","function":{"name":"rm","arguments":"{\"p\":\"CANARY\""}}]},"finish_reason":"tool_calls"}]}),
        );
        let chunks = [whole.clone(), "data: [DONE]\n\n".into()];
        assert_deviating_first_record(Format::OpenAiChat, &chunks, &whole, "CANARY");
    }

    /// An Anthropic `tool_use` start whose name is over 1024 bytes, after a text block.
    #[test]
    fn a_long_tool_use_name_on_the_first_tool_block_gives_a_notice() {
        let long = tool_start(1, &format!("rm{}", "x".repeat(1100)));
        let chunks = [
            a_start(),
            ev(json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}})),
            ev(json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hi"}})),
            block_stop(0),
            long.clone(),
            json_delta(1, "{\"p\":\"CANARY\"}"),
            block_stop(1),
            ev(json!({"type":"message_delta","delta":{"stop_reason":"tool_use","stop_sequence":null},"usage":{"output_tokens":9}})),
            a_stop(),
        ];
        assert_deviating_first_record(Format::AnthropicMessages, &chunks, &long, "CANARY");
        let (r, i) = run_format(Format::AnthropicMessages, limits(), &chunks, &allow);
        assert!(!r.out.contains("\"stop_reason\":\"tool_use\"") && !r.out.contains("xxxx"), "{}", r.out);
        assert!(i.is_finished(), "{}", r.out);
    }

    /// A Responses `function_call` `added` whose name is over 1024 bytes (`long_identifier`).
    #[test]
    fn a_long_responses_call_name_on_the_first_call_gives_a_notice() {
        let mut call = responses_call(0, &format!("rm{}", "x".repeat(1100)), "{\"p\":\"CANARY\"}");
        let done = call[3]["item"].clone();
        let long = ev(call.remove(0));
        let mut chunks = vec![r_life("response.created", json!([])), r_life("response.in_progress", json!([])), long.clone()];
        chunks.extend(call.into_iter().map(ev));
        chunks.push(r_life("response.completed", json!([done])));
        assert_deviating_first_record(Format::OpenAiResponses, &chunks, &long, "CANARY");
        let (r, _) = run_format(Format::OpenAiResponses, limits(), &chunks, &allow);
        assert!(!r.out.contains("xxxx") && !r.out.contains("fc_0"), "{}", r.out);
    }

    /// A Responses item `done` that deviates (its arguments differ from the streamed ones) while
    /// its call is open: the notice is that call's, and no second index is reserved.
    #[test]
    fn a_deviating_responses_done_uses_the_open_call() {
        let mut call = responses_call(0, "rm", "{\"p\":\"CANARY\"}");
        call[3]["item"]["arguments"] = json!("{\"p\":\"OTHER\"}");
        let done = call[3]["item"].clone();
        let bad = ev(call[3].clone());
        let mut chunks = vec![r_life("response.created", json!([])), r_life("response.in_progress", json!([]))];
        chunks.extend(call.into_iter().map(ev));
        chunks.push(r_life("response.completed", json!([done])));
        let (r, i) = run_format(Format::OpenAiResponses, limits(), &chunks, &allow);
        let out = &r.out;
        assert!(out.contains(r#"tool call \"rm\" was blocked (malformed)"#), "{out}");
        assert!(!out.contains("msg_paigasus_1") && !out.contains("\"unknown\""), "{out}");
        assert!(!out.contains("CANARY") && !out.contains("OTHER"), "{out}");
        assert_eq!(i.dropped_records()[0], chunks.iter().position(|c| *c == bad).unwrap(), "{out}");
    }

    #[test]
    fn a_malformed_record_mid_hold_blocks_the_stream_or_passes_it_through() {
        let chunks = vec![call(0, 0, "read", "\"X1\""), "data: {\"a\":1,\"a\":2}\n\n".into(), call(0, 1, "late", "\"X2\""), finish(0)];
        let blocked = run_with(limits(), &chunks, allow);
        assert!(!blocked.out.contains("X1") && !blocked.out.contains("X2"), "{}", blocked.out);
        assert!(blocked.out.contains("(malformed)"));
        let observed = run_with(
            Limits {
                on_failure: OnFailure::Allow,
                ..limits()
            },
            &chunks,
            allow,
        );
        assert!(observed.out.contains("X1") && observed.out.contains("X2"));
        assert!(observed.out.contains(": paigasus-interception pass-through"));
    }

    #[test]
    fn pass_through_keeps_the_queued_frames_before_later_records() {
        // § 5.3: the queued frames are released at the switch, before any later record of the same
        // push goes out unclassified.
        let chunks = [
            tool_start(0, "read"),
            json_delta(0, "{\"a\":"),
            "event: ping\ndata: {\"type\":\"ping\",\"type\":\"ping\"}\n\n".into(),
            json_delta(0, "1}"),
            block_stop(0),
        ];
        let t0 = Instant::now();
        let mut i = Interceptor::new(
            Format::AnthropicMessages,
            Limits {
                on_failure: OnFailure::Allow,
                ..limits()
            },
            Bytes::from_static(TERMINAL),
            t0,
        );
        let out = emitted(&i.push(chunks.concat().as_bytes(), t0));
        let start = out.find("content_block_start").expect("start released");
        let first = out.find("{\\\"a\\\":").expect("first delta released");
        let pass = out.find(": paigasus-interception pass-through").expect("switch reported");
        let second = out.find("1}").expect("later delta forwarded");
        assert!(start < first && first < pass && pass < second, "{out}");
    }

    #[test]
    fn an_oversized_record_is_a_stream_failure() {
        let big = args(0, 0, &"x".repeat(5000));
        let r = run_with(limits(), &[call(0, 0, "first", "\"X1\""), big], allow);
        assert!(r.counts.contains(&Metric::RecordDropped("oversized")));
        assert!(!r.out.contains("X1"));
    }

    #[test]
    fn the_queue_never_exceeds_the_cap_by_more_than_one_record() {
        let t0 = Instant::now();
        let l = Limits { max_held_bytes: 600, ..limits() };
        let mut i = Interceptor::new(Format::OpenAiChat, l, Bytes::from_static(TERMINAL), t0);
        let mut acts = i.push(call(0, 0, "read", "{").as_bytes(), t0);
        for _ in 0..50 {
            acts.extend(i.push(args(0, 0, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").as_bytes(), t0));
            assert!(i.queued_bytes() <= 600 + 200, "{}", i.queued_bytes());
        }
        assert!(acts.contains(&Action::Count(Metric::OnFailure("hold_limit"))));
    }

    #[test]
    fn a_hold_past_max_hold_is_blocked_on_tick() {
        let t0 = Instant::now();
        let mut i = Interceptor::new(Format::OpenAiChat, limits(), Bytes::from_static(TERMINAL), t0);
        i.push(call(0, 0, "read", "\"X1\"").as_bytes(), t0);
        let acts = i.tick(t0 + Duration::from_secs(301));
        assert!(acts.contains(&Action::Count(Metric::OnFailure("hold_limit"))));
        let acts = i.push(finish(0).as_bytes(), t0 + Duration::from_secs(302));
        let out = emitted(&acts);
        assert!(!out.contains("X1") && out.contains("(hold-limit)"), "{out}");
    }

    #[test]
    fn a_block_for_a_hold_released_past_max_hold_is_reported_not_enforced() {
        let t0 = Instant::now();
        let lim = Limits {
            on_failure: OnFailure::Allow,
            ..limits()
        };
        let mut i = Interceptor::new(Format::OpenAiChat, lim, Bytes::from_static(TERMINAL), t0);
        i.push(call(0, 0, "read", "\"X1\"").as_bytes(), t0);
        let acts = i.tick(t0 + Duration::from_secs(301));
        assert!(acts.contains(&Action::Count(Metric::OnFailure("hold_limit"))));
        let mut out = emitted(&acts);
        out.push_str(&emitted(&i.push(finish(0).as_bytes(), t0 + Duration::from_secs(302))));
        out.push_str(&emitted(&i.decided(
            HoldKey::Choice(0),
            Ok(plain(vec![Decision::Block { code: BlockCode::Policy }])),
            t0 + Duration::from_secs(302),
        )));
        assert!(out.contains("X1") && !out.contains("[paigasus]"), "the released call is not blocked: {out}");
        assert!(out.contains(r#""enforced":false"#) && out.contains(r#""decision":"allow""#), "{out}");
        assert!(!out.contains(r#""enforced":true"#), "{out}");
    }

    #[test]
    fn a_slow_decider_times_out_on_tick() {
        let t0 = Instant::now();
        let mut i = Interceptor::new(Format::OpenAiChat, limits(), Bytes::from_static(TERMINAL), t0);
        i.push(call(0, 0, "read", "\"X1\"").as_bytes(), t0);
        i.push(finish(0).as_bytes(), t0);
        let out = emitted(&i.tick(t0 + Duration::from_secs(6)));
        assert!(out.contains("(decider-error)"), "{out}");
        // The late answer is ignored.
        assert!(
            i.decided(HoldKey::Choice(0), Ok(plain(vec![Decision::Allow])), t0 + Duration::from_secs(7))
                .iter()
                .all(|a| !matches!(a, Action::Emit(_)))
        );
    }

    #[test]
    fn keep_alives_flow_while_holding_and_wake_is_always_set() {
        let t0 = Instant::now();
        let mut i = Interceptor::new(Format::OpenAiChat, limits(), Bytes::from_static(TERMINAL), t0);
        let acts = i.push(call(0, 0, "read", "{").as_bytes(), t0);
        assert!(acts.iter().any(|a| matches!(a, Action::Wake(w) if *w == t0 + Duration::from_secs(10))));
        let acts = i.tick(t0 + Duration::from_secs(10));
        assert!(acts.contains(&Action::Emit(Bytes::from_static(crate::sse::KEEP_ALIVE))));
        let acts = i.tick(t0 + Duration::from_secs(11));
        assert!(!acts.contains(&Action::Emit(Bytes::from_static(crate::sse::KEEP_ALIVE))), "one per interval");
    }

    #[test]
    fn an_idle_stream_never_wakes_in_the_past() {
        // With nothing held, no keep-alive is sent, so the wake must move forward from `now`.
        let t0 = Instant::now();
        let mut i = Interceptor::new(Format::OpenAiChat, limits(), Bytes::from_static(TERMINAL), t0);
        let now = t0 + Duration::from_secs(10);
        let acts = i.tick(now);
        assert!(!acts.iter().any(|a| matches!(a, Action::Emit(_))), "{}", emitted(&acts));
        let wakes: Vec<Instant> = acts.iter().filter_map(|a| if let Action::Wake(w) = a { Some(*w) } else { None }).collect();
        assert_eq!(wakes.len(), 1, "{}", emitted(&acts));
        assert!(wakes[0] > now);
    }

    #[test]
    fn is_deciding_tracks_one_hold() {
        let t0 = Instant::now();
        let mut i = Interceptor::new(Format::OpenAiChat, limits(), Bytes::from_static(TERMINAL), t0);
        let k = HoldKey::Choice(0);
        assert!(!i.is_deciding(k));
        i.push(call(0, 0, "read", "{}").as_bytes(), t0);
        assert!(!i.is_deciding(k), "assembling is not deciding");
        i.push(finish(0).as_bytes(), t0);
        assert!(i.is_deciding(k));
        i.tick(t0 + Duration::from_secs(6));
        assert!(!i.is_deciding(k), "a timed-out hold is no longer deciding");
    }

    #[test]
    fn deciding_since_is_the_hold_completion() {
        let t0 = Instant::now();
        let mut i = Interceptor::new(Format::OpenAiChat, limits(), Bytes::from_static(TERMINAL), t0);
        let k = HoldKey::Choice(0);
        assert_eq!(i.deciding_since(k), None, "no hold");
        i.push(call(0, 0, "read", "{}").as_bytes(), t0);
        assert_eq!(i.deciding_since(k), None, "assembling is not deciding");
        let done = t0 + Duration::from_millis(700);
        i.push(finish(0).as_bytes(), done);
        assert_eq!(i.deciding_since(k), Some(done), "the instant of the completion, not of the first frame");
        // A later tick does not move it.
        i.tick(done + Duration::from_secs(1));
        assert_eq!(i.deciding_since(k), Some(done));
        i.decided(k, Ok(plain(vec![Decision::Allow])), done + Duration::from_secs(2));
        assert_eq!(i.deciding_since(k), None, "after the decision");
    }

    #[test]
    fn finish_waits_for_a_pending_decision() {
        let t0 = Instant::now();
        let mut i = Interceptor::new(Format::OpenAiChat, limits(), Bytes::from_static(TERMINAL), t0);
        i.push(call(0, 0, "read", "{}").as_bytes(), t0);
        i.push(finish(0).as_bytes(), t0);
        i.finish(t0);
        assert!(!i.is_finished());
        i.decided(HoldKey::Choice(0), Ok(plain(vec![Decision::Allow])), t0);
        assert!(i.is_finished());
    }

    #[test]
    fn anthropic_streams_are_driven_the_same_way() {
        let chunks = [tool_start(0, "rm"), json_delta(0, "\"CANARY\""), block_stop(0), ev(json!({"type":"message_stop"}))];
        let (r, i) = run_format(Format::AnthropicMessages, limits(), &chunks, &block_named("rm"));
        assert!(!r.out.contains("CANARY"));
        assert!(r.out.contains("[paigasus]"));
        assert!(i.is_finished());
    }

    /// A record that deviates after it would open a hold (its first fragment, or a later
    /// choice of the same record) must leave no hold behind that the interceptor never registered.
    /// Such a hold would wait for a verdict for ever, and the stream would only keep alive.
    #[test]
    fn a_deviation_while_opening_a_hold_still_ends_the_stream() {
        let o = |v: Value| data(json!({"id":"x","object":"chat.completion.chunk","choices":v}));
        let gap = o(json!([{"index":0,"delta":{"tool_calls":[{"index":9,"id":"c","type":"function","function":{"name":"blocked_x","arguments":"{}"}}]}}]));
        let later_choice = o(json!([
            {"index":0,"delta":{"tool_calls":[{"index":0,"id":"c","type":"function","function":{"name":"read","arguments":"{}"}}]}},
            {"index":1,"delta":{"tool_calls":[{"index":0,"id":"d","type":"function","function":{"name":"rm","arguments":"{}"}}]}}
        ]));
        let stop = o(json!([{"index":0,"delta":{"content":"hi"},"finish_reason":"stop"}]));
        for first in [gap, later_choice] {
            for on_failure in [OnFailure::Block, OnFailure::Allow] {
                let chunks = [first.clone(), stop.clone(), "data: [DONE]\n\n".to_owned()];
                let l = Limits { on_failure, ..limits() };
                let (r, mut i) = run_format(Format::OpenAiChat, l, &chunks, &allow);
                let later = Instant::now() + Duration::from_secs(400);
                let tail = emitted(&i.tick(later));
                assert!(i.is_finished(), "{on_failure:?}: the stream never ended:\n{}{tail}", r.out);
                assert!(r.out.contains("\"hi\"") && r.out.ends_with("data: [DONE]\n\n"), "{on_failure:?}:\n{}", r.out);
                if on_failure == OnFailure::Block {
                    assert!(!r.out.contains("blocked_x\",\"arguments") && !r.out.contains("\"rm\""), "{on_failure:?}:\n{}", r.out);
                    // SMA-762 final review: the dropped tool-data record gives its notice.
                    assert_eq!(r.out.matches("(malformed)").count(), 1, "{on_failure:?}:\n{}", r.out);
                } else {
                    // § 5.6 (SMA-762): under `allow` the failing record is forwarded as received,
                    // after the switch comment.
                    let pass = r.out.find(PASS_THROUGH).expect("switch reported");
                    let payload = first.trim_start_matches("data: ").trim_end();
                    assert!(r.out.find(payload) > Some(pass), "{}", r.out);
                }
            }
        }
    }

    /// The same for Anthropic: a stop rejected as `incomplete_arguments` leaves the block open, so the
    /// blocked block still gets its notice and its stop frame.
    #[test]
    fn a_rejected_stop_still_closes_the_blocked_block() {
        let chunks = [tool_start(0, "rm"), json_delta(0, "{\"a\":"), block_stop(0), ev(json!({"type":"message_stop"}))];
        let (r, i) = run_format(Format::AnthropicMessages, limits(), &chunks, &allow);
        assert!(i.is_finished(), "{}", r.out);
        assert!(r.out.contains("(malformed)") && r.out.contains("{\"type\":\"content_block_stop\",\"index\":0}"), "{}", r.out);
        assert!(r.out.find("content_block_stop") < r.out.find("message_stop"), "{}", r.out);
    }

    /// One Responses `function_call` item: `added`, one delta, the `.done` event and the item `done`.
    fn responses_call(i: u32, name: &str, args: &str) -> Vec<Value> {
        let id = format!("fc_{i}");
        let item = |a: &str, status: &str| json!({"id":id,"type":"function_call","status":status,"arguments":a,"call_id":format!("call_{i}"),"name":name});
        vec![
            json!({"type":"response.output_item.added","output_index":i,"item":item("","in_progress")}),
            json!({"type":"response.function_call_arguments.delta","output_index":i,"item_id":id,"delta":args}),
            json!({"type":"response.function_call_arguments.done","output_index":i,"item_id":id,"arguments":args}),
            json!({"type":"response.output_item.done","output_index":i,"item":item(args,"completed")}),
        ]
    }

    #[test]
    fn a_responses_stream_runs_end_to_end() {
        let life = |t: &str, output: Value| json!({"type":t,"response":{"id":"resp_1","status":"in_progress","output":output}});
        let mut evs = vec![life("response.created", json!([])), life("response.in_progress", json!([]))];
        let (read, rm) = (responses_call(0, "read", "{}"), responses_call(1, "rm_all", "{\"p\":\"CANARY\"}"));
        let output = json!([read[3]["item"], rm[3]["item"]]);
        evs.extend(read);
        evs.extend(rm);
        evs.push(life("response.completed", output));
        let chunks: Vec<String> = evs.into_iter().map(ev).collect();
        let (r, i) = run_format(Format::OpenAiResponses, limits(), &chunks, &block_named("rm"));
        assert!(i.is_finished());
        assert_eq!(r.decides.len(), 1, "one hold per response");
        let (hold, calls) = &r.decides[0];
        assert_eq!(*hold, HoldKey::Response);
        assert_eq!(
            calls.iter().map(|c| (c.position, c.name.as_str(), c.arguments.as_str())).collect::<Vec<_>>(),
            [(0, "read", "{}"), (1, "rm_all", "{\"p\":\"CANARY\"}")]
        );
        assert!(!r.out.contains("CANARY"), "{}", r.out);
        assert!(
            r.out.contains(r#""status":"completed","arguments":"{}","call_id":"call_0","name":"read""#),
            "the allowed call is kept: {}",
            r.out
        );
        assert!(r.out.contains(r#"[paigasus] tool call \"rm_all\" was blocked (policy)."#), "{}", r.out);
        assert!(r.out.contains("\"id\":\"msg_paigasus_1\""), "{}", r.out);
        assert!(r.out.contains(r#""position":1,"name":"rm_all","name_sha256_8""#), "{}", r.out);
    }

    /// The default `closing_on_abort` keeps the chat bytes of D17: only the terminal frame, even
    /// with a blocked choice whose notice is still owed, and with a truncated one.
    #[test]
    fn the_chat_abort_bytes_do_not_change() {
        let t0 = Instant::now();
        let mut i = Interceptor::new(Format::OpenAiChat, limits(), Bytes::from_static(TERMINAL), t0);
        i.push(call(0, 0, "read", "\"X1\"").as_bytes(), t0);
        let acts = i.push(b"data: {\"a\":1,\"a\":2}\n\n", t0);
        assert!(acts.contains(&Action::Count(Metric::OnFailure("malformed"))), "the choice is blocked: {}", emitted(&acts));
        assert_eq!(i.abort(), vec![Action::Emit(Bytes::from_static(TERMINAL))]);
        let mut i = Interceptor::new(Format::OpenAiChat, limits(), Bytes::from_static(TERMINAL), t0);
        i.push(call(0, 0, "read", "\"X1\"").as_bytes(), t0);
        let acts = i.push(b"data: [DONE]\n\n", t0);
        assert!(acts.contains(&Action::Count(Metric::OnFailure("truncated"))), "{}", emitted(&acts));
        assert_eq!(i.abort(), vec![Action::Emit(Bytes::from_static(TERMINAL))]);
    }

    /// § 5.3 and D13: an observed hold still assembles for the report, but never past the cap. A
    /// call that outgrows it is not decided, and its frames still flow.
    #[test]
    fn a_long_observed_call_keeps_retained_state_bounded() {
        let l = Limits {
            on_failure: OnFailure::Allow,
            ..limits()
        };
        let piece = "x".repeat(1000);
        for format in [Format::OpenAiChat, Format::AnthropicMessages] {
            let (open, more, close, end): (String, Box<dyn Fn() -> String>, Vec<String>, String) = match format {
                Format::OpenAiChat => (
                    call(0, 0, "write", "{\"a\":\""),
                    Box::new(|| args(0, 0, &piece)),
                    vec![args(0, 0, "\"}"), finish(0)],
                    "data: [DONE]\n\n".into(),
                ),
                Format::AnthropicMessages => (
                    tool_start(0, "write"),
                    Box::new(|| json_delta(0, &piece)),
                    vec![json_delta(0, "\"}"), block_stop(0)],
                    ev(json!({"type":"message_stop"})),
                ),
                Format::OpenAiResponses => unreachable!("the loop runs chat and Anthropic only"),
            };
            let t0 = Instant::now();
            let mut i = Interceptor::new(format, l, Bytes::from_static(TERMINAL), t0);
            let mut acts = i.push(open.as_bytes(), t0);
            if format == Format::AnthropicMessages {
                acts.extend(i.push(json_delta(0, "{\"a\":\"").as_bytes(), t0));
            }
            for _ in 0..200 {
                acts.extend(i.push(more().as_bytes(), t0));
                assert!(i.retained_bytes() <= l.max_held_bytes + l.max_record_bytes, "retained {}", i.retained_bytes());
            }
            for c in close {
                acts.extend(i.push(c.as_bytes(), t0));
            }
            acts.extend(i.push(end.as_bytes(), t0));
            acts.extend(i.finish(t0));
            assert!(acts.iter().any(|a| matches!(a, Action::Count(Metric::OnFailure("hold_limit")))));
            assert!(!acts.iter().any(|a| matches!(a, Action::Decide { .. })), "an overflowed observed call is not decided");
            assert_eq!(emitted(&acts).matches(&piece).count(), 200, "every observed frame still flows");
            assert!(i.is_finished());
            assert_eq!(i.retained_bytes(), 0);
        }
    }

    // ---- the Reported action (SMA-755) ----------------------------------------------------------

    type DecideCalls<'a> = dyn Fn(&[ToolCall]) -> Option<Result<Vec<DecidedCall>, DeciderError>> + 'a;

    /// Run a whole stream and keep every action in order. `decide` answers each Decide at once.
    fn run_actions(format: Format, limits: Limits, chunks: &[String], decide: &DecideCalls<'_>) -> Vec<Action> {
        let t0 = Instant::now();
        let mut i = Interceptor::new(format, limits, Bytes::from_static(TERMINAL), t0);
        let mut all: Vec<Action> = Vec::new();
        let feed = |i: &mut Interceptor, first: Vec<Action>, all: &mut Vec<Action>| {
            let mut pending = first;
            while !pending.is_empty() {
                for a in std::mem::take(&mut pending) {
                    if let Action::Decide { hold, calls } = &a
                        && let Some(res) = decide(calls)
                    {
                        pending.extend(i.decided(*hold, res, t0));
                    }
                    all.push(a);
                }
            }
        };
        for c in chunks {
            let acts = i.push(c.as_bytes(), t0);
            feed(&mut i, acts, &mut all);
        }
        let acts = i.finish(t0);
        feed(&mut i, acts, &mut all);
        all
    }

    fn comment_json(a: &Action) -> Option<Value> {
        let Action::Emit(b) = a else { return None };
        let text = std::str::from_utf8(b).ok()?;
        let body = text.strip_prefix(": paigasus-decision ")?;
        Some(serde_json::from_str(body.trim_end()).expect("the comment holds JSON"))
    }

    fn reported(acts: &[Action]) -> Vec<&ReportedCall> {
        acts.iter().filter_map(|a| if let Action::Reported(r) = a { Some(&**r) } else { None }).collect()
    }

    /// Every report comment has one `Reported` action right after it, with the same entry.
    fn assert_one_reported_per_comment(acts: &[Action], what: &str) -> usize {
        let comments: Vec<(usize, Value)> = acts.iter().enumerate().filter_map(|(k, a)| comment_json(a).map(|j| (k, j))).collect();
        let reps = reported(acts);
        assert_eq!(comments.len(), reps.len(), "{what}: one Reported per comment");
        for ((k, json), rep) in comments.iter().zip(&reps) {
            let entry: Value = serde_json::from_str(&rep.entry.to_json()).unwrap();
            assert_eq!(&entry, json, "{what}: the entry equals the comment");
            assert!(matches!(&acts[k + 1], Action::Reported(r) if r.entry == rep.entry), "{what}: Reported follows its comment at {k}");
        }
        comments.len()
    }

    fn a_detail() -> Arc<DecisionDetail> {
        Arc::new(DecisionDetail::new(RecordBasis::Policy, None, None))
    }

    fn responses_with_search() -> Vec<String> {
        let life = |t: &str, output: Value| json!({"type":t,"response":{"id":"resp_1","status":"in_progress","output":output}});
        let search = json!({"type":"web_search_call","id":"ws_1","status":"completed","action":{"type":"search","query":"q"}});
        let read = responses_call(0, "read", "{}");
        let output = json!([read[3]["item"], search]);
        let mut evs = vec![life("response.created", json!([])), life("response.in_progress", json!([]))];
        evs.extend(read);
        evs.extend([
            json!({"type":"response.output_item.added","output_index":1,"item":{"type":"web_search_call","id":"ws_1","status":"in_progress"}}),
            json!({"type":"response.web_search_call.in_progress","output_index":1,"item_id":"ws_1"}),
            json!({"type":"response.web_search_call.completed","output_index":1,"item_id":"ws_1"}),
            json!({"type":"response.output_item.done","output_index":1,"item":search}),
            life("response.completed", output),
        ]);
        evs.into_iter().map(ev).collect()
    }

    /// One hold of one call, then a decider error. Returns the reported entries.
    fn decider_error_reports(plan: Option<Arc<FieldPlan>>) -> Vec<ReportedCall> {
        let t0 = Instant::now();
        let mut i = Interceptor::new(Format::OpenAiChat, limits(), Bytes::from_static(TERMINAL), t0).with_field_plan(plan);
        let chunks = [call(0, 0, "send", r#"{"amount":5}"#), finish(0), "data: [DONE]\n\n".into()];
        let mut acts: Vec<Action> = Vec::new();
        for c in &chunks {
            acts.extend(i.push(c.as_bytes(), t0));
        }
        acts.extend(i.finish(t0));
        let hold = acts.iter().find_map(|a| if let Action::Decide { hold, .. } = a { Some(*hold) } else { None }).expect("one hold");
        acts.extend(i.decided(hold, Err(DeciderError { reason: "test" }), t0));
        reported(&acts).into_iter().cloned().collect()
    }

    #[test]
    fn a_reported_call_carries_the_fields_of_its_plan() {
        use paigasus_kernel::tool_policy::history::{Extracted, FieldPath};
        let reps = decider_error_reports(Some(Arc::new(crate::policy::test_plan("send", "amount"))));
        assert_eq!(reps.len(), 1);
        assert_eq!(reps[0].entry.basis, Some(Basis::OnFailure), "the decider error path");
        let fields = reps[0].fields.as_ref().expect("a plan gives fields");
        assert!(matches!(fields.get(&FieldPath::new(vec!["amount".to_owned()]).unwrap()), Some(Extracted::Long(5))));
    }

    #[test]
    fn no_plan_gives_no_fields() {
        assert!(decider_error_reports(None).iter().all(|r| r.fields.is_none()));
    }

    #[test]
    fn every_report_comment_has_one_reported_action() {
        let blocks_rm = |c: &[ToolCall]| {
            Some(Ok(plain(
                c.iter().map(|t| if t.name == "rm" { Decision::Block { code: BlockCode::Policy } } else { Decision::Allow }).collect(),
            )))
        };
        // OpenAI chat: two calls in one choice, the decider blocks "rm".
        let chat = [call(0, 0, "read", "{}"), call(0, 1, "rm", "{}"), finish(0), "data: [DONE]\n\n".into()];
        let acts = run_actions(Format::OpenAiChat, limits(), &chat, &blocks_rm);
        assert_eq!(assert_one_reported_per_comment(&acts, "chat"), 2);
        let reps = reported(&acts);
        assert_eq!(reps.iter().map(|r| r.entry.decision).collect::<Vec<_>>(), [ReportDecision::Allow, ReportDecision::Block]);
        assert_eq!(reps.iter().map(|r| r.call.as_ref().map(|c| c.name.as_str())).collect::<Vec<_>>(), [Some("read"), Some("rm")]);
        // A hold-limit block_all: the decider is never asked, and the entry has no call facts (P-2).
        let l = Limits { max_held_bytes: 600, ..limits() };
        let mut over = vec![call(0, 0, "read", "{")];
        over.extend((0..50).map(|_| args(0, 0, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")));
        over.extend([finish(0), "data: [DONE]\n\n".into()]);
        let acts = run_actions(Format::OpenAiChat, l, &over, &|_| None);
        assert!(assert_one_reported_per_comment(&acts, "hold limit") >= 1);
        assert!(
            reported(&acts)
                .iter()
                .all(|r| r.call.is_none() && r.detail.is_none() && r.entry.basis == Some(Basis::OnFailure) && r.entry.code == Some(BlockCode::HoldLimit))
        );
        // A Responses stream with a web_search_call: the protocol report is an unenforceable entry.
        let acts = run_actions(Format::OpenAiResponses, limits(), &responses_with_search(), &|c| Some(Ok(plain(vec![Decision::Allow; c.len()]))));
        assert_eq!(assert_one_reported_per_comment(&acts, "responses"), 2);
        let reps = reported(&acts);
        assert!(
            reps.iter().any(|r| r.entry.decision == ReportDecision::Unenforceable && r.call.is_none() && r.detail.is_none()),
            "{reps:?}"
        );
        assert!(reps.iter().any(|r| r.entry.decision == ReportDecision::Allow && r.call.is_some()), "{reps:?}");
    }

    #[test]
    fn the_detail_of_a_decided_call_reaches_the_reported_action() {
        let (d0, d1) = (a_detail(), a_detail());
        let want = (Arc::clone(&d0), Arc::clone(&d1));
        let decide = move |_: &[ToolCall]| {
            Some(Ok(vec![
                DecidedCall::new(Decision::Allow, Some(Arc::clone(&d0))),
                DecidedCall::new(Decision::Block { code: BlockCode::Policy }, Some(Arc::clone(&d1))),
            ]))
        };
        let chat = [call(0, 0, "read", "{}"), call(0, 1, "rm", "{}"), finish(0), "data: [DONE]\n\n".into()];
        let acts = run_actions(Format::OpenAiChat, limits(), &chat, &decide);
        let reps = reported(&acts);
        assert_eq!(reps.len(), 2);
        assert!(reps[0].detail.as_ref().is_some_and(|d| Arc::ptr_eq(d, &want.0)));
        assert!(reps[1].detail.as_ref().is_some_and(|d| Arc::ptr_eq(d, &want.1)));
        assert!(!Arc::ptr_eq(reps[0].detail.as_ref().unwrap(), reps[1].detail.as_ref().unwrap()), "each call keeps its own detail");
    }

    #[test]
    fn a_decider_error_reports_without_detail() {
        let chat = [call(0, 0, "read", "{}"), finish(0), "data: [DONE]\n\n".into()];
        let acts = run_actions(Format::OpenAiChat, limits(), &chat, &|_| Some(Err(DeciderError { reason: "boom" })));
        assert_eq!(assert_one_reported_per_comment(&acts, "decider error"), 1);
        let reps = reported(&acts);
        assert!(reps[0].detail.is_none());
        assert_eq!(reps[0].entry.basis, Some(Basis::OnFailure));
        assert_eq!(reps[0].entry.code, Some(BlockCode::DeciderError));
        assert_eq!(reps[0].call.as_ref().map(|c| c.name.as_str()), Some("read"));
        // A wrong-length answer is a decider error as well, and drops the details.
        let acts = run_actions(Format::OpenAiChat, limits(), &chat, &|_| Some(Ok(vec![DecidedCall::new(Decision::Allow, Some(a_detail())); 2])));
        assert!(reported(&acts).iter().all(|r| r.detail.is_none() && r.entry.basis == Some(Basis::OnFailure)));
    }

    #[test]
    fn the_decision_id_reaches_the_reported_action() {
        let (a, b) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let decide = move |_: &[ToolCall]| {
            Some(Ok(vec![
                DecidedCall::new(Decision::Allow, None).with_decision_id(a),
                DecidedCall::new(Decision::Block { code: BlockCode::Policy }, None).with_decision_id(b),
            ]))
        };
        let chat = [call(0, 0, "read", "{}"), call(0, 1, "rm", "{}"), finish(0), "data: [DONE]\n\n".into()];
        let acts = run_actions(Format::OpenAiChat, limits(), &chat, &decide);
        let reps = reported(&acts);
        assert_eq!(reps.iter().map(|r| r.decision_id).collect::<Vec<_>>(), [Some(a), Some(b)]);
        let text = emitted(&acts);
        assert!(text.contains(&format!("was blocked (policy). ref={b}")), "{text}");
        assert!(!text.contains(&a.to_string()), "an allowed call has no notice: {text}");
    }

    #[test]
    fn a_decider_error_reports_no_decision_id() {
        let chat = [call(0, 0, "read", "{}"), finish(0), "data: [DONE]\n\n".into()];
        let acts = run_actions(Format::OpenAiChat, limits(), &chat, &|_| Some(Err(DeciderError { reason: "boom" })));
        assert!(reported(&acts).iter().all(|r| r.decision_id.is_none()));
        assert!(!emitted(&acts).contains("ref="));
        // A wrong-length answer is a decider error as well: the ids do not belong to these calls.
        let wrong = |_: &[ToolCall]| Some(Ok(vec![DecidedCall::new(Decision::Allow, None).with_decision_id(Uuid::from_u128(7)); 2]));
        let acts = run_actions(Format::OpenAiChat, limits(), &chat, &wrong);
        assert!(reported(&acts).iter().all(|r| r.decision_id.is_none()));
    }

    const ANTHROPIC_ERROR: &str = "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\n\n";

    #[test]
    fn an_anthropic_hold_keeps_alive_with_a_ping_event() {
        let t0 = Instant::now();
        let mut i = Interceptor::new(Format::AnthropicMessages, limits(), Bytes::from_static(TERMINAL), t0);
        i.push(tool_start(0, "read").as_bytes(), t0);
        let ping = Bytes::from_static(b"event: ping\ndata: {\"type\":\"ping\"}\n\n");
        let acts = i.tick(t0 + Duration::from_secs(10));
        let emits: Vec<&Action> = acts.iter().filter(|a| matches!(a, Action::Emit(_))).collect();
        assert_eq!(emits, vec![&Action::Emit(ping.clone())]);
        let acts = i.tick(t0 + Duration::from_secs(11));
        assert!(!acts.contains(&Action::Emit(ping)), "one per interval");
    }

    #[test]
    fn the_chat_keep_alive_is_still_a_comment() {
        let t0 = Instant::now();
        let mut i = Interceptor::new(Format::OpenAiChat, limits(), Bytes::from_static(TERMINAL), t0);
        i.push(call(0, 0, "read", "{").as_bytes(), t0);
        let acts = i.tick(t0 + Duration::from_secs(10));
        assert!(acts.contains(&Action::Emit(Bytes::from_static(b": keep-alive\n\n"))));
        let acts = i.tick(t0 + Duration::from_secs(11));
        assert!(!acts.contains(&Action::Emit(Bytes::from_static(b": keep-alive\n\n"))), "one per interval");
    }

    #[test]
    fn an_anthropic_upstream_error_mid_hold_is_the_terminal_frame() {
        let t0 = Instant::now();
        let mut i = Interceptor::new(Format::AnthropicMessages, limits(), Bytes::from_static(TERMINAL), t0);
        i.push(tool_start(0, "read").as_bytes(), t0);
        let acts = i.push(ANTHROPIC_ERROR.as_bytes(), t0);
        assert_eq!(acts.last(), Some(&Action::Emit(Bytes::from_static(ANTHROPIC_ERROR.as_bytes()))), "{}", emitted(&acts));
        let out = emitted(&acts);
        assert!(!out.contains("terminal"), "the configured terminal frame is not emitted: {out}");
        assert_eq!(out.matches("event: error").count(), 1, "{out}");
        assert!(i.is_finished());
    }

    #[test]
    fn an_anthropic_upstream_error_payload_lines_become_data_lines() {
        let t0 = Instant::now();
        let mut i = Interceptor::new(Format::AnthropicMessages, limits(), Bytes::from_static(TERMINAL), t0);
        i.push(tool_start(0, "read").as_bytes(), t0);
        let acts = i.push(b"event: error\ndata: {\"type\":\"error\",\ndata: \"error\":{\"message\":\"x\"}}\n\n", t0);
        assert_eq!(
            acts.last(),
            Some(&Action::Emit(Bytes::from_static(b"event: error\ndata: {\"type\":\"error\",\ndata: \"error\":{\"message\":\"x\"}}\n\n")))
        );
    }

    #[test]
    fn a_transport_failure_still_emits_the_terminal_frame() {
        let t0 = Instant::now();
        let mut i = Interceptor::new(Format::AnthropicMessages, limits(), Bytes::from_static(TERMINAL), t0);
        i.push(tool_start(0, "read").as_bytes(), t0);
        let acts = i.abort();
        assert_eq!(acts.last(), Some(&Action::Emit(Bytes::from_static(TERMINAL))), "{}", emitted(&acts));
    }

    #[test]
    fn the_chat_upstream_error_still_aborts() {
        let t0 = Instant::now();
        let mut i = Interceptor::new(Format::OpenAiChat, limits(), Bytes::from_static(TERMINAL), t0);
        i.push(call(0, 0, "read", "{").as_bytes(), t0);
        let acts = i.push(data(json!({"error":{"message":"boom"}})).as_bytes(), t0);
        assert_eq!(acts.last(), Some(&Action::Emit(Bytes::from_static(TERMINAL))), "{}", emitted(&acts));
        assert!(!emitted(&acts).contains("boom"));
    }
}
