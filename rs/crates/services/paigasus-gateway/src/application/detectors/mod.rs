// SPDX-License-Identifier: Apache-2.0

//! The detector use case (SMA-855 § 6.6.2): the pipeline that runs the built-in stage, the
//! webhooks and the judge on one batch.

pub mod judge;
pub mod judge_cache;
pub mod pipeline;
pub(crate) mod warn_limit;

pub use pipeline::DetectorPipeline;

use metrics::counter;
use paigasus_observability::names;

use crate::config::JudgeBilling;
use crate::domain::detectors::WebhookFailure;
use crate::domain::judge::{JUDGE_OUTCOMES, JudgeFailure};

/// Count one failed call of a webhook provider (SMA-856 D17). `provider` is the configured name,
/// never tenant content.
pub fn count_webhook_failure(provider: &str, reason: WebhookFailure) {
    counter!(
        names::GATEWAY_TOOL_POLICY_WEBHOOK_FAILURES_TOTAL,
        "provider" => provider.to_owned(),
        "reason" => reason.as_str()
    )
    .increment(1);
}

/// Count one judge outcome of one call (SMA-857 D18). `outcome` is one of [`JUDGE_OUTCOMES`].
pub fn count_judge_call(outcome: &'static str) {
    counter!(names::GATEWAY_TOOL_POLICY_JUDGE_CALLS_TOTAL, "outcome" => outcome).increment(1);
}

/// Count the tokens of one judge call under who pays (SMA-857 D10, D18).
pub fn count_judge_tokens(billing: JudgeBilling, tokens: u64) {
    counter!(names::GATEWAY_TOOL_POLICY_JUDGE_TOKENS_TOTAL, "billing" => billing_label(billing)).increment(tokens);
}

/// Register every judge series at zero (SMA-857 D18): the 14 outcomes and the two billing values.
/// The runtime calls it when the detectors are on and a judge is configured.
pub fn prime_judge_metrics() {
    for outcome in JUDGE_OUTCOMES {
        counter!(names::GATEWAY_TOOL_POLICY_JUDGE_CALLS_TOTAL, "outcome" => outcome).increment(0);
    }
    for billing in [JudgeBilling::Tenant, JudgeBilling::Operator] {
        counter!(names::GATEWAY_TOOL_POLICY_JUDGE_TOKENS_TOTAL, "billing" => billing_label(billing)).increment(0);
    }
}

/// Register only the `not_configured` outcome at zero (ruling C11). The runtime calls it when the
/// detectors are on and no judge is configured: an IAM opt-in then counts `not_configured` (PD11),
/// and no other judge series can move.
pub fn prime_judge_not_configured() {
    counter!(names::GATEWAY_TOOL_POLICY_JUDGE_CALLS_TOTAL, "outcome" => JudgeFailure::NotConfigured.as_str()).increment(0);
}

/// The `billing` label of the judge token counter.
fn billing_label(billing: JudgeBilling) -> &'static str {
    match billing {
        JudgeBilling::Tenant => "tenant",
        JudgeBilling::Operator => "operator",
    }
}

#[cfg(test)]
mod tests {
    use metrics_util::debugging::DebuggingRecorder;

    use super::*;
    use crate::test_support::counter;

    #[test]
    fn prime_judge_metrics_primes_all_16_series_at_zero() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, prime_judge_metrics);
        for outcome in JUDGE_OUTCOMES {
            assert_eq!(counter(&snapshotter, names::GATEWAY_TOOL_POLICY_JUDGE_CALLS_TOTAL, &[("outcome", outcome)]), Some(0), "{outcome}");
        }
        for billing in ["tenant", "operator"] {
            assert_eq!(counter(&snapshotter, names::GATEWAY_TOOL_POLICY_JUDGE_TOKENS_TOTAL, &[("billing", billing)]), Some(0), "{billing}");
        }
        assert_eq!(snapshotter.snapshot().into_vec().len(), 16, "no other series");
    }
}
