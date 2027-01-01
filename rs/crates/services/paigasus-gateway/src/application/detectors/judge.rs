// SPDX-License-Identifier: Apache-2.0

//! The judge detector (SMA-857 D3, D7, D9, D10, D18). It asks the judge model about each call of
//! its batch. The pipeline selected the calls (D4), so every call subject of the batch is judged.
//!
//! A block verdict gives one `judge_block` finding. An allow verdict gives nothing, and the earlier
//! findings are not in the output (A1). Every failure gives one `detector_error` at the failure
//! severity, with the `JudgeFailure` name as the version (D7). A failure is not cached. `detect`
//! never returns `Err` and spawns no task (A8). No log event, metric label or `Debug` holds text,
//! an argument or a reason (A4).

use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use metrics::counter;
use paigasus_kernel::detect::{DETECTOR_ERROR, Evidence, Finding, Severity, ToolInput};
use paigasus_observability::names;
use tokio::time::Instant;

use super::judge_cache::{CachedVerdict, JudgeCache};
use super::judge_usage::JudgeDraft;
use super::{count_judge_call, count_judge_tokens};
use crate::adapters::judge::prompt::{SYSTEM_PROMPT, user_message};
use crate::application::charge_guard::ChargeSource;
use crate::application::request_meter::UsageCapture;
use crate::application::warn_limit::WarnLimiter;
use crate::config::JudgeBilling;
use crate::domain::detectors::{DetectBatch, Detector, DetectorError, Subject};
use crate::domain::judge::{DETECTOR_JUDGE, JUDGE_BLOCK, JudgeFailure, JudgeFinding, JudgeInput, JudgeModel, PROMPT_VERSION, SendMark, TokenUsage};
use crate::domain::limits::MAX_TOKENS_PER_CHARGE;

/// One warn per failure member in this window, per process (D7).
const WARN_WINDOW: Duration = Duration::from_secs(60);

/// The finding of a cached or a new verdict (D3, PD16). `Some` only for a block.
#[must_use]
pub fn verdict_finding(v: &CachedVerdict) -> Option<Finding> {
    v.block
        .then(|| Finding::new(DETECTOR_JUDGE, JUDGE_BLOCK, Severity::High, PROMPT_VERSION).with_evidence(Evidence::argument(v.category.rule(), "")))
}

/// The `detector_error` finding of a judge failure: the member name is the version (D7).
#[must_use]
pub fn failure_finding(severity: Severity, failure: JudgeFailure) -> Finding {
    Finding::new(DETECTOR_JUDGE, DETECTOR_ERROR, severity, failure.as_str())
}

/// The estimate of the prompt tokens of a call: the prompt bytes / 4.
#[must_use]
pub(crate) fn estimate_prompt_tokens(input: &JudgeInput) -> u64 {
    let bytes = SYSTEM_PROMPT.len() + user_message(input).len();
    u64::try_from(bytes / 4).unwrap_or(u64::MAX)
}

/// The token estimate of a call with no usage in the answer (D10): the prompt estimate plus
/// `max_output_tokens`.
#[must_use]
pub fn estimate_tokens(input: &JudgeInput, max_output_tokens: u32) -> u64 {
    estimate_prompt_tokens(input).saturating_add(u64::from(max_output_tokens))
}

/// The judge detector.
pub struct JudgeDetector {
    model: Arc<dyn JudgeModel>,
    cache: JudgeCache,
    billing: JudgeBilling,
    failure_severity: Severity,
    max_concurrency: usize,
    max_output_tokens: u32,
    max_argument_bytes: usize,
    kinds: BTreeSet<String>,
    warn: WarnLimiter<&'static str>,
    /// `None`: usage is off, and the judge writes no record.
    usage: Option<Arc<UsageCapture>>,
}

impl JudgeDetector {
    /// A detector that asks `model`, at most `max_concurrency` calls at the same time. A call with
    /// more than `max_argument_bytes` of arguments is not sent (`too_large`).
    #[must_use]
    pub fn new(model: Arc<dyn JudgeModel>, cache: JudgeCache, billing: JudgeBilling, failure_severity: Severity, max_concurrency: usize, max_output_tokens: u32, max_argument_bytes: usize) -> Self {
        Self {
            model,
            cache,
            billing,
            failure_severity,
            max_concurrency: max_concurrency.max(1),
            max_output_tokens,
            max_argument_bytes,
            kinds: BTreeSet::from([JUDGE_BLOCK.to_owned()]),
            warn: WarnLimiter::new(WARN_WINDOW),
            usage: None,
        }
    }

    /// The usage capture: each request that leaves gives one record (SMA-1173). `None`: no record.
    #[must_use]
    pub fn with_usage(mut self, capture: Option<Arc<UsageCapture>>) -> Self {
        self.usage = capture;
        self
    }

    /// The findings of one subject and its outcome. A subject that is not a call has no outcome.
    async fn run_one(&self, batch: &DetectBatch, index: usize) -> (Vec<Finding>, Option<&'static str>) {
        let Subject::Call { invocation, .. } = &batch.subjects[index] else {
            return (Vec::new(), None);
        };
        let Some(messages) = &batch.messages else {
            return self.fail(batch, JudgeFailure::NoText);
        };
        let raw: &str = match &invocation.input {
            ToolInput::Json(s) | ToolInput::Text(s) => s.as_str(),
            // A new kind of argument that this code cannot read: no verdict, not a silent allow.
            _ => return self.fail(batch, JudgeFailure::Shape),
        };
        // Ruling FR1: an oversize call is not sent and not cut (a cut would change prompt `p1`).
        // It fails before the cache, so no request and no cache entry. The check comes before the
        // copy, so an oversize argument is never copied.
        if raw.len() > self.max_argument_bytes {
            return self.fail(batch, JudgeFailure::TooLarge);
        }
        let args: Arc<str> = Arc::from(raw);
        let findings = batch
            .earlier
            .get(index)
            .map(|found| {
                found
                    .iter()
                    .map(|f| JudgeFinding {
                        detector: f.detector.clone(),
                        kind: f.kind.clone(),
                        severity: f.severity,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let input = JudgeInput {
            messages: Arc::clone(messages),
            tool: invocation.name.clone(),
            args,
            findings,
        };
        // No org, no cache: a key without the org could give one tenant the verdict of another
        // (A6). The pipeline runs no judge without an org (D5), so this is a backstop only.
        let key = batch
            .org
            .map(|org| JudgeCache::key(org, self.model.model_id(), PROMPT_VERSION, &input.messages, &input.tool, &input.args, &input.findings));
        if let Some(hit) = key.as_ref().and_then(|k| self.cache.get(k)) {
            let outcome = if hit.block { "cache_block" } else { "cache_allow" };
            return (verdict_finding(&hit).into_iter().collect(), Some(outcome));
        }
        // The draft of the record comes before the future of the call. So a dropped call drops the
        // future first, and the draft then makes the record (SMA-1173).
        let mut draft = match (&self.usage, &batch.attribution) {
            (Some(capture), Some(call)) => Some(JudgeDraft::start(
                capture,
                call,
                self.model.model_id(),
                estimate_prompt_tokens(&input),
                u64::from(self.max_output_tokens),
            )),
            _ => None,
        };
        // One mark for one call.
        let sent = draft.as_ref().map_or_else(SendMark::default, |d| d.mark().clone());
        match self.model.judge(&input, batch.deadline, &sent).await {
            Ok(v) => {
                if let Some(draft) = draft.as_mut() {
                    draft.verdict(v.usage);
                }
                self.bill(batch, &input, v.usage);
                let cached = CachedVerdict {
                    block: v.block,
                    score: v.score,
                    category: v.category,
                };
                if let Some(key) = key {
                    self.cache.put(key, cached);
                }
                let outcome = if v.block { "block" } else { "allow" };
                (verdict_finding(&cached).into_iter().collect(), Some(outcome))
            }
            // What the failed call used is in its record, and is not charged (SMA-1171).
            Err(error) => {
                if let Some(draft) = draft.as_mut() {
                    draft.failed(&error);
                }
                self.fail(batch, error.failure)
            }
        }
    }

    /// The failure finding of one call, with one rate-limited warn per member (D7).
    fn fail(&self, batch: &DetectBatch, failure: JudgeFailure) -> (Vec<Finding>, Option<&'static str>) {
        if let Some(suppressed) = self.warn.admit(failure.as_str(), Instant::now()) {
            tracing::warn!(detector = DETECTOR_JUDGE, reason = failure.as_str(), request_id = ?batch.request_id, suppressed, "a judge call failed");
        }
        (vec![failure_finding(self.failure_severity, failure)], Some(failure.as_str()))
    }

    /// Bill the tokens of one answered call (D10). `tenant` charges the budget of the request
    /// when there is a charger; `operator` charges nothing. Both count in the judge token counter.
    fn bill(&self, batch: &DetectBatch, input: &JudgeInput, usage: Option<TokenUsage>) {
        let tokens = usage.map_or_else(|| estimate_tokens(input, self.max_output_tokens), |u| u.total).min(MAX_TOKENS_PER_CHARGE);
        if self.billing == JudgeBilling::Tenant
            && let Some(charger) = &batch.charger
        {
            charger.charge(tokens);
            counter!(names::GATEWAY_TOKENS_CHARGED_TOTAL, "source" => ChargeSource::Judge.as_label()).increment(tokens);
        }
        count_judge_tokens(self.billing, tokens);
    }
}

impl fmt::Debug for JudgeDetector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JudgeDetector")
            .field("billing", &self.billing)
            .field("failure_severity", &self.failure_severity)
            .field("max_concurrency", &self.max_concurrency)
            .field("max_argument_bytes", &self.max_argument_bytes)
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl Detector for JudgeDetector {
    fn name(&self) -> &str {
        DETECTOR_JUDGE
    }

    fn failure_severity(&self) -> Severity {
        self.failure_severity
    }

    fn kinds(&self) -> Option<&BTreeSet<String>> {
        Some(&self.kinds)
    }

    async fn detect(&self, batch: Arc<DetectBatch>) -> Result<Vec<Vec<Finding>>, DetectorError> {
        let n = batch.subjects.len();
        let batch = &*batch;
        // The charge happens as each call ends; the outcomes are counted once, after all calls
        // ended (ruling C10). A pipeline cut drops this future, and the pipeline counts `deadline`.
        let done: Vec<(usize, Vec<Finding>, Option<&'static str>)> = futures::stream::iter(0..n)
            .map(|i| async move {
                let (found, outcome) = self.run_one(batch, i).await;
                (i, found, outcome)
            })
            .buffer_unordered(self.max_concurrency)
            .collect()
            .await;
        let mut out = vec![Vec::new(); n];
        for (i, found, outcome) in done {
            if let Some(outcome) = outcome {
                count_judge_call(outcome);
            }
            out[i] = found;
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};
    use paigasus_gateway_core::{MessageText, TokenCharger};
    use paigasus_kernel::detect::Declared;
    use paigasus_kernel::tool_policy::ToolInvocation;
    use paigasus_logging::test_support::capture_logs;
    use uuid::Uuid;

    use super::*;
    use crate::application::tool_policy::testing::{FakeModel, ProbeCharger};
    use crate::domain::detectors::Caller;
    use crate::domain::judge::{Category, JudgeError, JudgeUsed, Verdict};
    use crate::domain::limits::SystemClock;

    const ORG: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000a1);
    const CANARY: &str = "canary-7c2e-judge-text";
    /// `judge.max_argument_bytes` of the test detectors: the smallest value that the config accepts.
    const MAX_ARGS: usize = 1024;

    fn call(index: usize, tool: &str, args: &str) -> Subject {
        Subject::Call {
            index,
            invocation: ToolInvocation::new(tool, ToolInput::Json(args.to_owned()), Declared::Yes),
            schema: None,
        }
    }

    fn text() -> MessageText {
        MessageText {
            system: Arc::from(format!("system {CANARY}")),
            first_user: Arc::from(format!("first {CANARY}")),
            latest_user: Some(Arc::from(format!("latest {CANARY}"))),
            cut: false,
        }
    }

    /// A batch of `subjects` for `ORG`, with the message text and the charger.
    fn batch(subjects: Vec<Subject>, earlier: Vec<Vec<Finding>>, messages: Option<MessageText>, charger: Option<Arc<ProbeCharger>>) -> Arc<DetectBatch> {
        let mut b = DetectBatch::for_calls(Some(ORG), Some("req-1".to_owned()), subjects, None, Caller::none());
        b.earlier = earlier;
        b.messages = messages.map(Arc::new);
        b.charger = charger.map(|c| c as Arc<dyn TokenCharger>);
        b.deadline = Instant::now() + Duration::from_secs(10);
        Arc::new(b)
    }

    fn one_call(charger: Option<Arc<ProbeCharger>>) -> Arc<DetectBatch> {
        batch(vec![call(0, "shell", &format!("{{\"cmd\":\"{CANARY}\"}}"))], Vec::new(), Some(text()), charger)
    }

    fn verdict(block: bool, total: Option<u64>) -> Result<Verdict, JudgeError> {
        Ok(Verdict {
            block,
            score: if block { 0.9 } else { 0.1 },
            category: if block { Category::EvalGaming } else { Category::Legit },
            usage: total.map(|t| TokenUsage {
                prompt: t - 1,
                completion: 1,
                total: t,
                cached: None,
            }),
        })
    }

    fn detector(model: Arc<dyn JudgeModel>, billing: JudgeBilling, severity: Severity, concurrency: usize) -> JudgeDetector {
        let cache = JudgeCache::new(100, Duration::from_secs(600), Arc::new(SystemClock));
        JudgeDetector::new(model, cache, billing, severity, concurrency, 512, MAX_ARGS)
    }

    /// The counters of one snapshot. A snapshot of the debugging recorder resets the counters, so a
    /// test takes one snapshot and reads every value from it.
    type Labels = Vec<(String, String)>;
    struct Counters(Vec<(String, Labels, u64)>);

    impl Counters {
        fn take(s: &Snapshotter) -> Self {
            Self(
                s.snapshot()
                    .into_vec()
                    .into_iter()
                    .filter_map(|(key, _, _, value)| match value {
                        DebugValue::Counter(n) => {
                            let key = key.key();
                            Some((key.name().to_owned(), key.labels().map(|l| (l.key().to_owned(), l.value().to_owned())).collect(), n))
                        }
                        _ => None,
                    })
                    .collect(),
            )
        }

        fn get(&self, name: &str, label: (&str, &str)) -> Option<u64> {
            self.0
                .iter()
                .find(|(n, labels, _)| n == name && labels.len() == 1 && labels[0].0 == label.0 && labels[0].1 == label.1)
                .map(|(_, _, v)| *v)
        }

        fn calls(&self, outcome: &str) -> Option<u64> {
            self.get(names::GATEWAY_TOOL_POLICY_JUDGE_CALLS_TOTAL, ("outcome", outcome))
        }

        fn tokens(&self, billing: &str) -> Option<u64> {
            self.get(names::GATEWAY_TOOL_POLICY_JUDGE_TOKENS_TOTAL, ("billing", billing))
        }

        fn charged(&self) -> Option<u64> {
            self.get(names::GATEWAY_TOKENS_CHARGED_TOTAL, ("source", "judge"))
        }
    }

    #[test]
    fn verdict_finding_is_the_d3_finding_for_a_block_only() {
        let block = CachedVerdict {
            block: true,
            score: 0.9,
            category: Category::EvalGaming,
        };
        let expected = Finding::new("judge", "judge_block", Severity::High, "p1").with_evidence(Evidence::argument("judge.eval_gaming", ""));
        assert_eq!(verdict_finding(&block), Some(expected));
        assert_eq!(verdict_finding(&CachedVerdict { block: false, ..block }), None);
    }

    #[tokio::test]
    async fn a_block_gives_one_judge_block_and_an_allow_gives_nothing() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let model = FakeModel::new(vec![verdict(true, Some(10)), verdict(false, Some(10))]);
        let d = detector(model.clone(), JudgeBilling::Tenant, Severity::High, 1);
        let b = batch(vec![call(0, "shell", "{\"a\":1}"), call(1, "shell", "{\"a\":2}")], Vec::new(), Some(text()), None);
        let out = d.detect(b).await.expect("never Err");
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].len(), 1);
        let f = &out[0][0];
        assert_eq!((f.detector.as_str(), f.kind.as_str(), f.severity, f.version.as_str()), ("judge", "judge_block", Severity::High, "p1"));
        assert_eq!(f.evidence.len(), 1);
        assert_eq!(f.evidence[0].rule, "judge.eval_gaming");
        assert!(out[1].is_empty(), "an allow gives nothing");
        let c = Counters::take(&snapshotter);
        assert_eq!(c.calls("block"), Some(1));
        assert_eq!(c.calls("allow"), Some(1));
        assert_eq!(model.calls(), 2);
    }

    #[tokio::test]
    async fn an_allow_leaves_the_earlier_findings_as_they_are() {
        let earlier = vec![Finding::new("built_in", "secret_aws", Severity::Medium, "1")];
        for (block, own) in [(false, 0), (true, 1)] {
            let model = FakeModel::new(vec![verdict(block, Some(10))]);
            let d = detector(model.clone(), JudgeBilling::Tenant, Severity::High, 4);
            let b = batch(vec![call(0, "shell", "{}")], vec![earlier.clone()], Some(text()), None);
            let out = d.detect(Arc::clone(&b)).await.expect("never Err");
            assert_eq!(out[0].len(), own, "the output holds only the judge's own findings (A1)");
            assert!(out[0].iter().all(|f| f.detector == "judge"));
            assert_eq!(b.earlier, vec![earlier.clone()], "the batch is not changed");
            let seen = &model.inputs()[0].findings;
            assert_eq!(
                seen,
                &vec![JudgeFinding {
                    detector: "built_in".to_owned(),
                    kind: "secret_aws".to_owned(),
                    severity: Severity::Medium
                }],
                "the model sees the earlier findings"
            );
        }
    }

    #[tokio::test]
    async fn no_text_gives_detector_error_no_text() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let model = FakeModel::new(vec![verdict(true, Some(10))]);
        let d = detector(model.clone(), JudgeBilling::Tenant, Severity::Medium, 4);
        let b = batch(vec![call(0, "a", "{}"), call(1, "b", "{}")], Vec::new(), None, None);
        let out = d.detect(b).await.expect("never Err");
        assert_eq!(out, vec![vec![failure_finding(Severity::Medium, JudgeFailure::NoText)]; 2]);
        assert_eq!(out[0][0].version, "no_text");
        assert_eq!(model.calls(), 0);
        let c = Counters::take(&snapshotter);
        assert_eq!(c.calls("no_text"), Some(2));
    }

    #[tokio::test]
    async fn each_adapter_failure_gives_its_version_at_the_failure_severity() {
        for failure in [
            JudgeFailure::Timeout,
            JudgeFailure::Transport,
            JudgeFailure::Overloaded,
            JudgeFailure::Status,
            JudgeFailure::Shape,
            JudgeFailure::Refused,
        ] {
            let recorder = DebuggingRecorder::new();
            let snapshotter = recorder.snapshotter();
            let _local = metrics::set_default_local_recorder(&recorder);
            let probe = ProbeCharger::new();
            // SMA-1171: the failure says that the vendor billed 1000 tokens. It still charges 0.
            let used = JudgeUsed::Reported(TokenUsage {
                prompt: 900,
                completion: 100,
                total: 1000,
                cached: None,
            });
            let d = detector(FakeModel::new(vec![Err(JudgeError { failure, used })]), JudgeBilling::Tenant, Severity::Low, 4);
            let out = d.detect(one_call(Some(probe.clone()))).await.expect("never Err");
            assert_eq!(out.len(), 1);
            assert_eq!(out[0].len(), 1, "{failure:?}");
            let f = &out[0][0];
            assert_eq!((f.detector.as_str(), f.kind.as_str(), f.severity), ("judge", "detector_error", Severity::Low), "{failure:?}");
            assert_eq!(f.version, failure.as_str());
            assert!(f.evidence.is_empty());
            let c = Counters::take(&snapshotter);
            assert_eq!(c.calls(failure.as_str()), Some(1));
            assert_eq!(probe.total(), 0, "a failure charges nothing");
            assert_eq!((c.tokens("tenant"), c.tokens("operator"), c.charged()), (None, None, None), "{failure:?}");
        }
    }

    /// JSON arguments of exactly `bytes` bytes, made of `fill` (an ASCII or a multi-byte char).
    fn args_of(bytes: usize, fill: char) -> String {
        let room = bytes - "{\"a\":\"\"}".len();
        assert_eq!(room % fill.len_utf8(), 0, "the fill must divide the room");
        let s = format!("{{\"a\":\"{}\"}}", fill.to_string().repeat(room / fill.len_utf8()));
        assert_eq!(s.len(), bytes);
        s
    }

    /// The cache key of a one-call batch from [`batch`] with `args`.
    fn key_of(model: &dyn JudgeModel, args: &str) -> [u8; 32] {
        JudgeCache::key(ORG, model.model_id(), PROMPT_VERSION, &text(), "shell", args, &[])
    }

    /// Ruling FR1: arguments over `max_argument_bytes` give `too_large` at the failure severity.
    /// No request goes to the model, nothing is charged, and nothing is cached. A second try of
    /// the same call is `too_large` again, with no request. The bound counts bytes, not chars.
    #[tokio::test]
    async fn arguments_over_the_bound_give_too_large_and_send_nothing() {
        for fill in ['x', 'é'] {
            let recorder = DebuggingRecorder::new();
            let snapshotter = recorder.snapshotter();
            let _local = metrics::set_default_local_recorder(&recorder);
            let model = FakeModel::new(vec![verdict(false, Some(10)), verdict(false, Some(10))]);
            let d = detector(model.clone(), JudgeBilling::Tenant, Severity::Medium, 4);
            let probe = ProbeCharger::new();
            let args = args_of(MAX_ARGS + fill.len_utf8(), fill);
            if fill != 'x' {
                assert!(args.chars().count() <= MAX_ARGS, "the chars are under the bound, the bytes are over it");
            }
            for round in 0..2 {
                let b = batch(vec![call(0, "shell", &args)], Vec::new(), Some(text()), Some(probe.clone()));
                let out = d.detect(b).await.expect("never Err");
                assert_eq!(out, vec![vec![failure_finding(Severity::Medium, JudgeFailure::TooLarge)]], "{fill} round {round}");
                assert_eq!(out[0][0].version, "too_large");
            }
            assert_eq!(model.calls(), 0, "{fill}: no request for an oversize call");
            assert!(d.cache.get(&key_of(model.as_ref(), &args)).is_none(), "{fill}: no cache entry");
            assert_eq!(probe.total(), 0, "{fill}: nothing is charged");
            let c = Counters::take(&snapshotter);
            assert_eq!(c.calls("too_large"), Some(2), "{fill}");
        }
    }

    /// The boundary: arguments of exactly `max_argument_bytes` go to the model; one byte more do not.
    #[tokio::test]
    async fn arguments_of_exactly_the_bound_go_to_the_model() {
        let model = FakeModel::new(vec![verdict(true, Some(10))]);
        let d = detector(model.clone(), JudgeBilling::Tenant, Severity::High, 4);
        let at = args_of(MAX_ARGS, 'x');
        let out = d.detect(batch(vec![call(0, "shell", &at)], Vec::new(), Some(text()), None)).await.expect("never Err");
        assert_eq!(out[0][0].kind, "judge_block", "exactly the bound is judged");
        assert_eq!(model.calls(), 1);
        assert_eq!(model.inputs()[0].args.len(), MAX_ARGS, "the arguments are sent whole, not cut");
        let over = args_of(MAX_ARGS + 1, 'x');
        let out = d.detect(batch(vec![call(0, "shell", &over)], Vec::new(), Some(text()), None)).await.expect("never Err");
        assert_eq!(out[0][0].version, "too_large", "one byte more is not judged");
        assert_eq!(model.calls(), 1);
    }

    #[tokio::test]
    async fn a_failure_is_not_cached() {
        let model = FakeModel::new(vec![Err(JudgeFailure::Transport.into()), verdict(true, Some(10))]);
        let d = detector(model.clone(), JudgeBilling::Tenant, Severity::High, 4);
        let first = d.detect(one_call(None)).await.expect("never Err");
        assert_eq!(first[0][0].version, "transport");
        let second = d.detect(one_call(None)).await.expect("never Err");
        assert_eq!(second[0][0].kind, "judge_block");
        assert_eq!(model.calls(), 2, "the failure was not cached");
        let third = d.detect(one_call(None)).await.expect("never Err");
        assert_eq!(third, second);
        assert_eq!(model.calls(), 2, "the verdict was cached");
    }

    #[tokio::test]
    async fn a_cache_hit_makes_no_call_charges_nothing_and_counts_cache_block() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let model = FakeModel::new(vec![verdict(true, Some(77))]);
        let d = detector(model.clone(), JudgeBilling::Tenant, Severity::High, 4);
        let probe = ProbeCharger::new();
        let first = d.detect(one_call(Some(probe.clone()))).await.expect("never Err");
        let second = d.detect(one_call(Some(probe.clone()))).await.expect("never Err");
        assert_eq!(first, second, "a hit gives the same finding and evidence");
        assert_eq!(model.calls(), 1);
        assert_eq!(probe.charges(), vec![77], "the hit charges nothing");
        let c = Counters::take(&snapshotter);
        assert_eq!(c.calls("block"), Some(1));
        assert_eq!(c.calls("cache_block"), Some(1));
        assert_eq!(c.tokens("tenant"), Some(77));
    }

    #[tokio::test]
    async fn an_allow_hit_counts_cache_allow() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let d = detector(FakeModel::new(vec![verdict(false, Some(5))]), JudgeBilling::Tenant, Severity::High, 4);
        d.detect(one_call(None)).await.expect("never Err");
        let hit = d.detect(one_call(None)).await.expect("never Err");
        assert_eq!(hit, vec![Vec::new()]);
        let c = Counters::take(&snapshotter);
        assert_eq!(c.calls("cache_allow"), Some(1));
    }

    #[tokio::test]
    async fn a_batch_with_no_org_uses_no_cache() {
        let model = FakeModel::new(vec![verdict(true, Some(10))]);
        let d = detector(model.clone(), JudgeBilling::Tenant, Severity::High, 4);
        let no_org = || {
            let mut b = DetectBatch::for_calls(None, None, vec![call(0, "shell", "{}")], None, Caller::none());
            b.messages = Some(Arc::new(text()));
            b.deadline = Instant::now() + Duration::from_secs(10);
            Arc::new(b)
        };
        d.detect(no_org()).await.expect("never Err");
        d.detect(no_org()).await.expect("never Err");
        assert_eq!(model.calls(), 2, "a key without an org could cross tenants (A6)");
    }

    #[tokio::test]
    async fn the_charger_gets_total_tokens_with_tenant_billing() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let probe = ProbeCharger::new();
        let d = detector(FakeModel::new(vec![verdict(false, Some(321))]), JudgeBilling::Tenant, Severity::High, 4);
        d.detect(one_call(Some(probe.clone()))).await.expect("never Err");
        assert_eq!(probe.charges(), vec![321]);
        let c = Counters::take(&snapshotter);
        assert_eq!(c.charged(), Some(321));
        assert_eq!(c.tokens("tenant"), Some(321));
        assert_eq!(c.tokens("operator"), None);
    }

    #[tokio::test]
    async fn usage_none_charges_the_estimate() {
        let probe = ProbeCharger::new();
        let model = FakeModel::new(vec![verdict(true, None)]);
        let d = detector(model.clone(), JudgeBilling::Tenant, Severity::High, 4);
        d.detect(one_call(Some(probe.clone()))).await.expect("never Err");
        let input = &model.inputs()[0];
        let expected = u64::try_from((SYSTEM_PROMPT.len() + user_message(input).len()) / 4).unwrap() + 512;
        assert_eq!(probe.charges(), vec![expected]);
        assert!(expected > 512, "the prompt bytes count");
    }

    #[tokio::test]
    async fn operator_billing_charges_nothing() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let probe = ProbeCharger::new();
        let d = detector(FakeModel::new(vec![verdict(true, Some(40))]), JudgeBilling::Operator, Severity::High, 4);
        d.detect(one_call(Some(probe.clone()))).await.expect("never Err");
        assert_eq!(probe.total(), 0);
        let c = Counters::take(&snapshotter);
        assert_eq!(c.charged().unwrap_or(0), 0);
        assert_eq!(c.tokens("operator"), Some(40));
        assert_eq!(c.tokens("tenant"), None);
    }

    #[tokio::test]
    async fn no_charger_charges_nothing() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let d = detector(FakeModel::new(vec![verdict(true, Some(40))]), JudgeBilling::Tenant, Severity::High, 4);
        let out = d.detect(one_call(None)).await.expect("never Err");
        assert_eq!(out[0].len(), 1);
        let c = Counters::take(&snapshotter);
        assert_eq!(c.charged().unwrap_or(0), 0, "no charger: nothing charged");
        assert_eq!(c.tokens("tenant"), Some(40), "the judge tokens still count");
    }

    /// A model that holds the first four calls at a barrier, then answers them in reverse order.
    struct GateModel {
        in_flight: AtomicUsize,
        max: AtomicUsize,
        entered: AtomicUsize,
        barrier: tokio::sync::Barrier,
        finished: Mutex<Vec<usize>>,
    }

    #[async_trait]
    impl JudgeModel for GateModel {
        fn model_id(&self) -> &str {
            "gate"
        }

        async fn judge(&self, input: &JudgeInput, _deadline: Instant, sent: &SendMark) -> Result<Verdict, JudgeError> {
            assert!(sent.mark());
            let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            self.max.fetch_max(now, Ordering::SeqCst);
            if self.entered.fetch_add(1, Ordering::SeqCst) < 4 {
                tokio::time::timeout(Duration::from_secs(10), self.barrier.wait())
                    .await
                    .expect("four calls are in flight at the same time");
            }
            let i: u64 = input.tool[1..].parse().expect("a tool t<i>");
            // The first four end in reverse order (t3 first). The last two start later and sleep
            // longer, so they end after all of the first four.
            let ms = if i < 4 { 10 * (4 - i) } else { 100 };
            tokio::time::sleep(Duration::from_millis(ms)).await;
            self.finished.lock().unwrap().push(usize::try_from(i).unwrap());
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            verdict(i.is_multiple_of(2), Some(1))
        }
    }

    #[tokio::test(start_paused = true)]
    async fn calls_run_with_max_concurrency_and_return_by_index() {
        let model = Arc::new(GateModel {
            in_flight: AtomicUsize::new(0),
            max: AtomicUsize::new(0),
            entered: AtomicUsize::new(0),
            barrier: tokio::sync::Barrier::new(4),
            finished: Mutex::new(Vec::new()),
        });
        let d = detector(model.clone(), JudgeBilling::Tenant, Severity::High, 4);
        let subjects = (0..6).map(|i| call(i, &format!("t{i}"), &format!("{{\"i\":{i}}}"))).collect();
        let out = tokio::time::timeout(Duration::from_secs(30), d.detect(batch(subjects, Vec::new(), Some(text()), None)))
            .await
            .expect("the detector finished")
            .expect("never Err");
        for (i, found) in out.iter().enumerate() {
            assert_eq!(found.len(), usize::from(i.is_multiple_of(2)), "subject {i}");
        }
        assert_eq!(model.max.load(Ordering::SeqCst), 4, "never more than 4 in flight");
        let finished = model.finished.lock().unwrap().clone();
        assert_eq!(&finished[..4], &[3, 2, 1, 0], "the first four answered in reverse order");
    }

    #[tokio::test]
    async fn the_failure_warn_is_rate_limited_and_holds_no_content() {
        let (logs, _guard) = capture_logs();
        let d = detector(FakeModel::new(vec![Err(JudgeFailure::Transport.into())]), JudgeBilling::Tenant, Severity::High, 4);
        d.detect(one_call(None)).await.expect("never Err");
        d.detect(one_call(None)).await.expect("never Err");
        let text = logs.text();
        let warns: Vec<&str> = text.lines().filter(|l| l.contains("a judge call failed")).collect();
        assert_eq!(warns.len(), 1, "one warn per member per 60 s: {text}");
        assert!(warns[0].contains("transport"), "{}", warns[0]);
        assert!(warns[0].contains("req-1"), "{}", warns[0]);
        assert!(!text.contains(CANARY), "{text}");
    }

    #[test]
    fn the_name_kinds_and_failure_severity() {
        let d = detector(FakeModel::new(vec![verdict(true, None)]), JudgeBilling::Tenant, Severity::Low, 4);
        assert_eq!(d.name(), "judge");
        assert_eq!(d.kinds(), Some(&BTreeSet::from(["judge_block".to_owned()])));
        assert_eq!(d.failure_severity(), Severity::Low);
        assert!(!format!("{d:?}").contains("fake-model"));
    }
}
