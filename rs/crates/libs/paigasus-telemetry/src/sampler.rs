// SPDX-License-Identifier: Apache-2.0

//! The root sampler. It decides at the root span and stores the exporter mask in the TraceState.
//!
//! The mask is local. A service never sends the `paigasus` entry in an outgoing `traceparent`.

use opentelemetry::trace::{Link, SpanKind, TraceContextExt, TraceId, TraceState};
use opentelemetry::{Context, KeyValue};
use opentelemetry_sdk::trace::{Sampler, SamplingDecision, SamplingResult, ShouldSample};

/// The TraceState key that holds the exporter mask.
pub const MASK_KEY: &str = "paigasus";

/// Read the exporter mask from a TraceState. Returns 0 when the entry is absent or not hex.
pub fn mask_of(state: &TraceState) -> u32 {
    state.get(MASK_KEY).and_then(|v| u32::from_str_radix(v, 16).ok()).unwrap_or(0)
}

/// Samples a root span when at least one exporter lists its name, and applies the ratio.
/// A child span copies the decision and the TraceState of its parent.
#[derive(Debug, Clone)]
pub struct RootSampler {
    lists: Vec<Vec<String>>,
    ratio: f64,
}

impl RootSampler {
    /// `root_spans[i]` is the list of root span names of the exporter with index `i`.
    ///
    /// # Panics
    ///
    /// When there are more than 32 lists: the mask has one bit for each exporter. The config
    /// check refuses such a config before this.
    pub fn new(root_spans: Vec<Vec<String>>, sample_ratio: f64) -> Self {
        assert!(root_spans.len() <= u32::BITS as usize, "at most 32 exporters, got {}", root_spans.len());
        Self {
            lists: root_spans,
            ratio: sample_ratio,
        }
    }
}

impl ShouldSample for RootSampler {
    fn should_sample(&self, parent_context: Option<&Context>, trace_id: TraceId, name: &str, span_kind: &SpanKind, attributes: &[KeyValue], links: &[Link]) -> SamplingResult {
        // The SDK makes a new root for a parent that is not valid, so the sampler does too.
        if let Some(cx) = parent_context.filter(|cx| cx.has_active_span() && cx.span().span_context().is_valid()) {
            let parent = cx.span().span_context().clone();
            let decision = if parent.is_sampled() { SamplingDecision::RecordAndSample } else { SamplingDecision::Drop };
            return SamplingResult {
                decision,
                attributes: Vec::new(),
                trace_state: parent.trace_state().clone(),
            };
        }
        let mask = self.lists.iter().enumerate().filter(|(_, names)| names.iter().any(|n| n == name)).fold(0u32, |m, (i, _)| m | (1 << i));
        if mask == 0 || Sampler::TraceIdRatioBased(self.ratio).should_sample(None, trace_id, name, span_kind, attributes, links).decision != SamplingDecision::RecordAndSample {
            return SamplingResult {
                decision: SamplingDecision::Drop,
                attributes: Vec::new(),
                trace_state: TraceState::NONE,
            };
        }
        let trace_state = TraceState::NONE.insert(MASK_KEY, format!("{mask:x}")).unwrap_or_default();
        SamplingResult {
            decision: SamplingDecision::RecordAndSample,
            attributes: Vec::new(),
            trace_state,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opentelemetry::trace::{SpanContext, SpanId, TraceFlags};

    const TID: u128 = 0x4bf92f3577b34da6a3ce929d0e0e4736;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    fn sample(sampler: &RootSampler, parent: Option<&Context>, name: &str) -> SamplingResult {
        sampler.should_sample(parent, TraceId::from(TID), name, &SpanKind::Internal, &[], &[])
    }

    fn parent_cx(sampled: bool, state: TraceState) -> Context {
        let flags = if sampled { TraceFlags::SAMPLED } else { TraceFlags::default() };
        Context::new().with_remote_span_context(SpanContext::new(TraceId::from(TID), SpanId::from(1u64), flags, true, state))
    }

    #[test]
    fn a_root_in_no_list_is_dropped() {
        let sampler = RootSampler::new(vec![s(&["agent_host.run"])], 1.0);
        let r = sample(&sampler, None, "nats_message");
        assert_eq!(r.decision, SamplingDecision::Drop);
        assert_eq!(r.trace_state.get(MASK_KEY), None);
    }

    #[test]
    fn a_root_gets_the_mask_of_the_exporters_that_list_it() {
        let sampler = RootSampler::new(vec![s(&["agent_host.run"]), s(&["x"]), s(&["agent_host.run", "y"])], 1.0);
        let r = sample(&sampler, None, "agent_host.run");
        assert_eq!(r.decision, SamplingDecision::RecordAndSample);
        assert_eq!(r.trace_state.get("paigasus"), Some("5"));
    }

    #[test]
    fn the_ratio_applies_to_allowed_roots_only() {
        let lists = vec![s(&["agent_host.run"])];
        let zero = RootSampler::new(lists.clone(), 0.0);
        assert_eq!(sample(&zero, None, "agent_host.run").decision, SamplingDecision::Drop);
        let one = RootSampler::new(lists, 1.0);
        assert_eq!(sample(&one, None, "agent_host.run").decision, SamplingDecision::RecordAndSample);
        let state = TraceState::NONE.insert(MASK_KEY, "1").unwrap();
        let parent = parent_cx(true, state);
        assert_eq!(sample(&zero, Some(&parent), "nats_message").decision, SamplingDecision::RecordAndSample);
    }

    #[test]
    fn a_child_copies_the_decision_and_the_trace_state_of_its_parent() {
        let sampler = RootSampler::new(vec![s(&["agent_host.run"])], 1.0);
        let state = TraceState::NONE.insert(MASK_KEY, "2").unwrap();
        let parent = parent_cx(true, state);
        let r = sample(&sampler, Some(&parent), "nats_message");
        assert_eq!(r.decision, SamplingDecision::RecordAndSample);
        assert_eq!(r.trace_state.get(MASK_KEY), Some("2"));
        let unsampled = parent_cx(false, TraceState::NONE);
        let r = sample(&sampler, Some(&unsampled), "agent_host.run");
        assert_eq!(r.decision, SamplingDecision::Drop);
    }

    #[test]
    fn a_listed_root_under_an_invalid_parent_is_a_root() {
        let sampler = RootSampler::new(vec![s(&["agent_host.run"])], 1.0);
        let invalid = Context::new().with_remote_span_context(SpanContext::empty_context());
        let r = sample(&sampler, Some(&invalid), "agent_host.run");
        assert_eq!(r.decision, SamplingDecision::RecordAndSample);
        assert_eq!(r.trace_state.get(MASK_KEY), Some("1"));
    }

    #[test]
    fn thirty_two_lists_are_allowed() {
        let sampler = RootSampler::new(vec![s(&["agent_host.run"]); 32], 1.0);
        let r = sample(&sampler, None, "agent_host.run");
        assert_eq!(r.trace_state.get(MASK_KEY), Some("ffffffff"));
    }

    #[test]
    #[should_panic(expected = "at most 32 exporters")]
    fn more_than_thirty_two_lists_panic() {
        let _ = RootSampler::new(vec![s(&["agent_host.run"]); 33], 1.0);
    }

    #[test]
    fn the_mask_reads_lowercase_hex() {
        let with = |v: &str| TraceState::NONE.insert(MASK_KEY, v).unwrap();
        assert_eq!(mask_of(&with("ff")), 255);
        assert_eq!(mask_of(&with("zz")), 0);
        assert_eq!(mask_of(&TraceState::NONE), 0);
    }
}
