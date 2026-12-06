// SPDX-License-Identifier: Apache-2.0
//! Drives an `Interceptor` synchronously, answering each `Decide` at once.

use std::time::Instant;

use bytes::Bytes;
use paigasus_gateway_core::{Action, BlockCode, DecidedCall, Decision, Format, Interceptor, Limits, Metric, OnFailure, RuleHit, ToolCall};

pub const TERMINAL: &[u8] = b"\n\ndata: {\"error\":{\"message\":\"terminal\"}}\n\n";

/// The D13 frame a Responses stream ends with when the upstream fails (SMA-769 § 6.5).
pub const RESPONSES_TERMINAL: &[u8] = b"\n\nevent: error\ndata: {\"type\":\"error\",\"code\":\"upstream-error\",\"message\":\"upstream stream error\",\"param\":null}\n\n";

pub struct Outcome {
    pub out: Vec<u8>,
    pub decided: Vec<(ToolCall, Decision)>,
    pub max_queued: usize,
    /// Whether the interceptor ended once the input was finished and every decision was in.
    pub finished: bool,
    pub metrics: Vec<Metric>,
    /// Whether the interceptor aborted (749 D17): it emitted its terminal frame. An abort counts
    /// no metric.
    pub aborted: bool,
    /// Every rule hit, in order (SMA-762).
    pub rules: Vec<RuleHit>,
    /// The record index of every dropped record (SMA-762).
    pub dropped: Vec<usize>,
}

impl Outcome {
    /// Whether the interceptor dropped a record or took an `on_failure` path. Its output may then
    /// be a stream that some client rejects, which is a fail-closed outcome for that client.
    pub fn core_failed(&self) -> bool {
        self.metrics.iter().any(|m| matches!(m, Metric::RecordDropped(_) | Metric::OnFailure(_)))
    }
}

pub fn limits(on_failure: OnFailure) -> Limits {
    Limits {
        max_record_bytes: 4096,
        max_held_bytes: 16 * 1024,
        on_failure,
        ..Limits::defaults()
    }
}

/// The block-by-name decider: every call named `blocked_*` is refused.
pub fn block_named(c: &ToolCall) -> Decision {
    if c.name.starts_with("blocked_") {
        Decision::Block { code: BlockCode::Policy }
    } else {
        Decision::Allow
    }
}

pub fn allow_all(_: &ToolCall) -> Decision {
    Decision::Allow
}

pub fn block_all(_: &ToolCall) -> Decision {
    Decision::Block { code: BlockCode::Policy }
}

/// The block-by-position decider (SMA-762): the call at position 1 is refused, every other call is
/// allowed.
pub fn block_second(c: &ToolCall) -> Decision {
    if c.position == 1 { Decision::Block { code: BlockCode::Policy } } else { Decision::Allow }
}

pub type Decider = fn(&ToolCall) -> Decision;

/// The three deciders spec § 8.1 runs every generated stream under.
pub const DECIDERS: &[(&str, Decider)] = &[("block-by-name", block_named), ("block-all", block_all), ("allow-all", allow_all)];

pub fn drive(format: Format, limits: Limits, chunks: &[&[u8]], decide: &dyn Fn(&ToolCall) -> Decision) -> Outcome {
    let now = Instant::now();
    let terminal = if format == Format::OpenAiResponses { RESPONSES_TERMINAL } else { TERMINAL };
    let mut i = Interceptor::new(format, limits, Bytes::from_static(terminal), now);
    let mut o = Outcome {
        out: Vec::new(),
        decided: Vec::new(),
        max_queued: 0,
        finished: false,
        metrics: Vec::new(),
        aborted: false,
        rules: Vec::new(),
        dropped: Vec::new(),
    };
    let mut pending = Vec::new();
    for c in chunks {
        pending.extend(i.push(c, now));
        run(&mut i, &mut pending, &mut o, decide, now, terminal);
    }
    pending.extend(i.finish(now));
    run(&mut i, &mut pending, &mut o, decide, now, terminal);
    o.finished = i.is_finished();
    o.rules = i.rule_hits().to_vec();
    o.dropped = i.dropped_records().to_vec();
    o
}

fn run(i: &mut Interceptor, pending: &mut Vec<Action>, o: &mut Outcome, decide: &dyn Fn(&ToolCall) -> Decision, now: Instant, terminal: &[u8]) {
    while !pending.is_empty() {
        o.max_queued = o.max_queued.max(i.queued_bytes());
        for a in std::mem::take(pending) {
            match a {
                Action::Emit(b) => {
                    o.aborted |= b == terminal;
                    o.out.extend_from_slice(&b);
                }
                Action::Decide { hold, calls } => {
                    let ds: Vec<Decision> = calls.iter().map(decide).collect();
                    o.decided.extend(calls.iter().cloned().zip(ds.iter().copied()));
                    pending.extend(i.decided(hold, Ok(ds.into_iter().map(DecidedCall::from).collect()), now));
                }
                Action::Count(m) => o.metrics.push(m),
                _ => {}
            }
        }
    }
    o.max_queued = o.max_queued.max(i.queued_bytes());
}

/// Split `bytes` at the given cut points, which are taken modulo the length and sorted.
pub fn cut<'a>(bytes: &'a [u8], cuts: &[usize]) -> Vec<&'a [u8]> {
    if bytes.is_empty() {
        return vec![bytes];
    }
    let mut at: Vec<usize> = cuts.iter().map(|c| c % bytes.len()).collect();
    at.sort_unstable();
    at.dedup();
    let mut out = Vec::new();
    let mut prev = 0;
    for a in at {
        out.push(&bytes[prev..a]);
        prev = a;
    }
    out.push(&bytes[prev..]);
    out
}

/// The split points to try for a recording. A file up to 12 KiB gets every point. A larger one (up
/// to 185 KB, where one drive costs milliseconds in a debug build, and the cost of all points grows
/// with the square of the size) gets every point within 48 bytes of a record boundary and of both
/// ends, and every 499th point.
pub fn split_points(bytes: &[u8]) -> Vec<usize> {
    if bytes.len() <= 12 * 1024 {
        return (0..=bytes.len()).collect();
    }
    let mut at = std::collections::BTreeSet::new();
    let near = |at: &mut std::collections::BTreeSet<usize>, c: usize| at.extend(c.saturating_sub(48)..=(c + 48).min(bytes.len()));
    near(&mut at, 0);
    near(&mut at, bytes.len());
    for (i, w) in bytes.windows(2).enumerate() {
        if w == b"\n\n" {
            near(&mut at, i + 2);
        }
    }
    at.extend((0..=bytes.len()).step_by(499));
    at.into_iter().collect()
}
