// SPDX-License-Identifier: Apache-2.0

//! The usage record of one judge call (SMA-1173).
//!
//! [`JudgeDraft`] lives in the future of one call and makes its record in its `Drop`, as the draft
//! of a model call does. So a call that the pipeline cuts still has its record. A call whose
//! [`SendMark`] stays empty sent nothing, and it has no record.
//!
//! The record holds ids, configured names and numbers. It holds no text of the call, no verdict
//! and no person. A judge call has no price. The sink never blocks, so the record cannot delay the
//! verdict, and a sink that panics does not change it.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use paigasus_gateway_core::CallAttribution;
use paigasus_iam_core::model_registry::{ModelProvider, Prices};
use paigasus_kernel::mint_uuid7;

use crate::application::request_meter::UsageCapture;
use crate::domain::judge::{JudgeError, JudgeFailure, JudgeUsed, SendMark, TokenUsage};
use crate::domain::usage::{TokenCounts, UsageKind, UsageOutcome, UsageRecord, UsageSink, UsageSource};
use crate::domain::usage_cost::{CostStatus, cost_of};

/// The longest model name of a judge record, in characters.
const MAX_NAME_CHARS: usize = 256;

/// What the call gave: its result, where the token numbers come from, and the numbers.
type Ended = (UsageOutcome, UsageSource, TokenCounts);

/// The record of one judge call while the call runs.
pub(super) struct JudgeDraft {
    sink: Arc<dyn UsageSink>,
    /// `Some` until the drop.
    record: Option<UsageRecord>,
    sent: SendMark,
    prompt_estimate: u64,
    output_estimate: u64,
    /// `None`: the call was dropped before it ended.
    ended: Option<Ended>,
}

impl JudgeDraft {
    /// The draft of one call of `model`, caused by `call`. The two estimates are the numbers of a
    /// call that the vendor did not count for the gateway.
    pub(super) fn start(capture: &UsageCapture, call: &CallAttribution, model: &str, prompt_estimate: u64, output_estimate: u64) -> Self {
        let millis = capture.clock.now().duration_since(UNIX_EPOCH).map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        let model = clean_judge_name(model);
        let record = UsageRecord {
            id: mint_uuid7(millis, capture.entropy.bytes10()),
            // The millisecond of the id, so that a read by id finds the partition.
            occurred_at: UNIX_EPOCH + Duration::from_millis(millis),
            kind: UsageKind::Judge,
            parent_id: call.parent_id,
            org_id: call.org_id,
            team_id: call.team_id,
            project_id: call.project_id,
            // No person and no account asked for a judge call.
            principal_prn: None,
            api_key_id: call.api_key_id,
            // The route of the judge vendor, not the route of the causing call.
            endpoint: "chat_completions",
            stream: false,
            model_name: model.clone(),
            model_id: None,
            model_credential_id: None,
            credential_generation: None,
            provider: Some(ModelProvider::OpenAiCompatible.as_str()),
            vendor_model: Some(model),
            outcome: UsageOutcome::Cancelled,
            // The column is the status that the client got. No client got this answer.
            http_status: None,
            // The column holds only codes of the error registry, and a judge failure has none.
            error_code: None,
            usage_source: UsageSource::None,
            usage_asked: false,
            tokens: TokenCounts::default(),
            prices: Prices::default(),
            cost_usd: None,
            cost_status: CostStatus::NoTokens,
            duration_ms: 0,
            first_byte_ms: None,
            request_id: call.request_id,
            correlation_id: call.correlation_id,
            team_name: call.team_name.clone(),
            project_name: call.project_name.clone(),
            principal_name: None,
            key_prefix: call.key_prefix.clone(),
        };
        Self {
            sink: Arc::clone(&capture.sink),
            record: Some(record),
            sent: SendMark::default(),
            prompt_estimate,
            output_estimate,
            ended: None,
        }
    }

    /// The mark of the call. Give it to [`crate::domain::judge::JudgeModel::judge`].
    pub(super) fn mark(&self) -> &SendMark {
        &self.sent
    }

    /// The call gave a verdict.
    pub(super) fn verdict(&mut self, usage: Option<TokenUsage>) {
        let (source, tokens) = match usage {
            Some(usage) => reported(usage),
            None => self.estimated(self.output_estimate),
        };
        self.ended = Some((UsageOutcome::Succeeded, source, tokens));
    }

    /// The call gave no verdict.
    pub(super) fn failed(&mut self, error: &JudgeError) {
        let outcome = match error.failure {
            // The vendor answered, and the answer is no verdict.
            JudgeFailure::Shape | JudgeFailure::Refused => UsageOutcome::GatewayError,
            // A status, a transport failure or a time limit. The last three send no request, so
            // they make no record.
            JudgeFailure::Timeout
            | JudgeFailure::Deadline
            | JudgeFailure::Transport
            | JudgeFailure::Overloaded
            | JudgeFailure::Status
            | JudgeFailure::NoText
            | JudgeFailure::NotConfigured
            | JudgeFailure::TooLarge => UsageOutcome::UpstreamError,
        };
        let (source, tokens) = match error.used {
            // `Nothing` has no mark, so this makes no record.
            JudgeUsed::Nothing | JudgeUsed::Unbilled => (UsageSource::None, TokenCounts::default()),
            // No answer arrived: the prompt, as for a model call.
            JudgeUsed::Prompt => self.estimated(0),
            JudgeUsed::Answer => self.estimated(self.output_estimate),
            JudgeUsed::Reported(usage) => reported(usage),
        };
        self.ended = Some((outcome, source, tokens));
    }

    fn estimated(&self, output: u64) -> (UsageSource, TokenCounts) {
        let tokens = TokenCounts {
            input: Some(self.prompt_estimate),
            output: Some(output),
            ..TokenCounts::default()
        };
        (UsageSource::Estimated, tokens)
    }
}

fn reported(usage: TokenUsage) -> (UsageSource, TokenCounts) {
    (UsageSource::Reported, TokenCounts::from_openai(Some(usage.prompt), Some(usage.completion), usage.cached))
}

impl Drop for JudgeDraft {
    fn drop(&mut self) {
        // The close ends the call: after it, no request can leave for this mark.
        if !self.sent.close() {
            return;
        }
        let Some(mut record) = self.record.take() else { return };
        // No end: the pipeline cut the call, or the client left.
        let (outcome, usage_source, tokens) = self.ended.unwrap_or_else(|| {
            let (source, tokens) = self.estimated(0);
            (UsageOutcome::Cancelled, source, tokens)
        });
        record.outcome = outcome;
        record.usage_source = usage_source;
        record.tokens = tokens;
        (record.cost_usd, record.cost_status) = cost_of(&tokens, &record.prices);
        // From the send to the end. The time before the send is not in it.
        record.duration_ms = self.sent.at().map_or(0, |at| u64::try_from(at.elapsed().as_millis()).unwrap_or(u64::MAX));
        let sink = &self.sink;
        // A sink must not panic. A panic here would abort the process during an unwind.
        if catch_unwind(AssertUnwindSafe(|| sink.record(record))).is_err() {
            tracing::error!("the usage sink panicked; one record is lost");
        }
    }
}

/// `judge.model` for a record: no control character, at most [`MAX_NAME_CHARS`] characters. The
/// rule of the model registry does not apply: a judge name can start with `@`.
fn clean_judge_name(name: &str) -> String {
    name.chars().filter(|c| !c.is_control()).take(MAX_NAME_CHARS).collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, UNIX_EPOCH};

    use async_trait::async_trait;
    use axum::Router;
    use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};
    use paigasus_gateway_core::{MessageText, TokenCharger};
    use paigasus_iam_core::model_registry::Prices;
    use paigasus_kernel::detect::{Declared, Finding, Severity, ToolInput};
    use paigasus_kernel::tool_policy::ToolInvocation;
    use paigasus_logging::test_support::capture_logs;
    use paigasus_observability::names;
    use secrecy::SecretString;
    use serde_json::json;
    use tokio::time::Instant;
    use uuid::Uuid;

    use super::*;
    use crate::adapters::detectors::BuiltInDetector;
    use crate::adapters::judge::openai::{OpenAiJudge, RequestSettings, TokenField};
    use crate::application::detectors::DetectorPipeline;
    use crate::application::detectors::judge::{JudgeDetector, estimate_prompt_tokens};
    use crate::application::detectors::judge_cache::JudgeCache;
    use crate::application::detectors::pipeline::{JudgeSelect, JudgeStage};
    use crate::application::tool_policy::testing::{FakeModel, ProbeCharger};
    use crate::application::usage_fanout::{UsageFanout, UsageQueueSettings};
    use crate::config::JudgeBilling;
    use crate::domain::decision_log::OsEntropy;
    use crate::domain::detectors::{Caller, DetectBatch, Detector, Subject};
    use crate::domain::judge::{Category, JudgeFailure, JudgeInput, JudgeModel, JudgeUsed, Verdict};
    use crate::domain::limits::SystemClock;
    use crate::domain::usage::{TokenCounts, UsageBackend, UsageBackendError, UsageKind, UsageLoss, UsageOutcome, UsageRecord, UsageSink, UsageSource};
    use crate::domain::usage_cost::CostStatus;
    use crate::test_support::{FixedClock, MemorySink, at};

    const NOW: &str = "2026-10-02T12:00:00.123456Z";
    const ORG: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000a1);
    const CANARY: &str = "canary-51f0-judge-usage";
    /// `max_output_tokens` of the test detectors.
    const MAX_OUTPUT: u32 = 512;

    fn capture(sink: Arc<dyn UsageSink>) -> Arc<UsageCapture> {
        Arc::new(UsageCapture {
            sink,
            clock: Arc::new(FixedClock(at(NOW))),
            entropy: Arc::new(OsEntropy),
        })
    }

    fn cause() -> Arc<CallAttribution> {
        Arc::new(CallAttribution {
            parent_id: Some(Uuid::from_u128(0x9a)),
            org_id: ORG,
            team_id: Some(Uuid::from_u128(0x7ea)),
            project_id: Some(Uuid::from_u128(0x9f0)),
            api_key_id: Some(Uuid::from_u128(0xe5)),
            request_id: Some(Uuid::from_u128(11)),
            correlation_id: Some(Uuid::from_u128(12)),
            team_name: Some("core".to_owned()),
            project_name: Some("chat".to_owned()),
            key_prefix: Some("pgs_1a2b".to_owned()),
        })
    }

    fn call(index: usize, args: &str) -> Subject {
        Subject::Call {
            index,
            invocation: ToolInvocation::new("shell", ToolInput::Json(args.to_owned()), Declared::Yes),
            schema: None,
        }
    }

    fn text() -> Arc<MessageText> {
        Arc::new(MessageText {
            system: Arc::from(format!("system {CANARY}")),
            first_user: Arc::from(format!("first {CANARY}")),
            latest_user: None,
            cut: false,
        })
    }

    /// A judge batch of `subjects` with the message text, the cause of `cause()` and `wait` left.
    fn batch_of(subjects: Vec<Subject>, wait: Duration) -> DetectBatch {
        let mut b = DetectBatch::for_calls(Some(ORG), None, subjects, None, Caller::none());
        b.messages = Some(text());
        b.attribution = Some(cause());
        b.deadline = Instant::now() + wait;
        b
    }

    fn one_call() -> DetectBatch {
        batch_of(vec![call(0, "{\"n\":1}")], Duration::from_secs(10))
    }

    fn detector_of(model: Arc<dyn JudgeModel>, billing: JudgeBilling, usage: Option<Arc<UsageCapture>>) -> JudgeDetector {
        let cache = JudgeCache::new(100, Duration::from_secs(600), Arc::new(SystemClock));
        JudgeDetector::new(model, cache, billing, Severity::High, 4, MAX_OUTPUT, 1024).with_usage(usage)
    }

    fn detector(model: Arc<dyn JudgeModel>, sink: &Arc<MemorySink>) -> JudgeDetector {
        detector_of(model, JudgeBilling::Tenant, Some(capture(sink.clone())))
    }

    async fn detect(d: &JudgeDetector, batch: DetectBatch) -> Vec<Vec<Finding>> {
        d.detect(Arc::new(batch)).await.expect("never Err")
    }

    const REPORTED: TokenUsage = TokenUsage {
        prompt: 1000,
        completion: 50,
        total: 1050,
        cached: Some(400),
    };

    fn verdict(usage: Option<TokenUsage>) -> Result<Verdict, JudgeError> {
        Ok(Verdict {
            block: true,
            score: 0.9,
            category: Category::EvalGaming,
            usage,
        })
    }

    fn error(failure: JudgeFailure, used: JudgeUsed) -> Result<Verdict, JudgeError> {
        Err(JudgeError { failure, used })
    }

    /// The prompt estimate of the one call of [`one_call`], from the input that the model got.
    fn prompt_of(model: &FakeModel) -> u64 {
        let prompt = estimate_prompt_tokens(&model.inputs()[0]);
        assert!(prompt > 0);
        prompt
    }

    fn counts(input: u64, output: u64, cache_read: Option<u64>) -> TokenCounts {
        TokenCounts {
            input: Some(input),
            output: Some(output),
            cache_read,
            cache_write: None,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_verdict_gives_one_record() {
        let sink = Arc::new(MemorySink::default());
        let model = FakeModel::new(vec![verdict(Some(REPORTED))]);
        detect(&detector(model.clone(), &sink), one_call()).await;
        let got = sink.only();
        let millis = at(NOW).duration_since(UNIX_EPOCH).unwrap().as_millis();
        assert_eq!(got.id.as_u128() >> 80, millis, "a UUIDv7 of the start of the call");
        assert_eq!(
            got,
            UsageRecord {
                id: got.id,
                occurred_at: UNIX_EPOCH + Duration::from_millis(u64::try_from(millis).unwrap()),
                kind: UsageKind::Judge,
                parent_id: Some(Uuid::from_u128(0x9a)),
                org_id: ORG,
                team_id: Some(Uuid::from_u128(0x7ea)),
                project_id: Some(Uuid::from_u128(0x9f0)),
                principal_prn: None,
                api_key_id: Some(Uuid::from_u128(0xe5)),
                endpoint: "chat_completions",
                stream: false,
                model_name: FakeModel::MODEL_ID.to_owned(),
                model_id: None,
                model_credential_id: None,
                credential_generation: None,
                provider: Some("openai_compatible"),
                vendor_model: Some(FakeModel::MODEL_ID.to_owned()),
                outcome: UsageOutcome::Succeeded,
                http_status: None,
                error_code: None,
                usage_source: UsageSource::Reported,
                usage_asked: false,
                tokens: counts(600, 50, Some(400)),
                prices: Prices::default(),
                cost_usd: None,
                cost_status: CostStatus::NoPrice,
                duration_ms: 0,
                first_byte_ms: None,
                request_id: Some(Uuid::from_u128(11)),
                correlation_id: Some(Uuid::from_u128(12)),
                team_name: Some("core".to_owned()),
                project_name: Some("chat".to_owned()),
                principal_name: None,
                key_prefix: Some("pgs_1a2b".to_owned()),
            }
        );
    }

    #[tokio::test]
    async fn a_verdict_with_no_usage_is_estimated() {
        let sink = Arc::new(MemorySink::default());
        let model = FakeModel::new(vec![verdict(None)]);
        detect(&detector(model.clone(), &sink), one_call()).await;
        let got = sink.only();
        assert_eq!(
            (got.outcome, got.usage_source, got.tokens),
            (UsageOutcome::Succeeded, UsageSource::Estimated, counts(prompt_of(&model), u64::from(MAX_OUTPUT), None))
        );
    }

    /// The result table of A3, for each failure that the adapter returns after a send.
    #[tokio::test]
    async fn each_failure_gives_its_outcome_and_tokens() {
        use JudgeFailure::{Deadline, Refused, Shape, Status, Timeout, Transport};
        use UsageOutcome::{GatewayError, UpstreamError};
        /// `None`: no tokens. `Some(output)`: the prompt estimate and this output.
        enum Want {
            None,
            Estimate(u64),
            Reported,
        }
        let rows = [
            (Shape, JudgeUsed::Reported(REPORTED), GatewayError, Want::Reported),
            (Refused, JudgeUsed::Reported(REPORTED), GatewayError, Want::Reported),
            (Shape, JudgeUsed::Answer, GatewayError, Want::Estimate(u64::from(MAX_OUTPUT))),
            (Refused, JudgeUsed::Answer, GatewayError, Want::Estimate(u64::from(MAX_OUTPUT))),
            (Status, JudgeUsed::Unbilled, UpstreamError, Want::None),
            (Timeout, JudgeUsed::Prompt, UpstreamError, Want::Estimate(0)),
            (Transport, JudgeUsed::Prompt, UpstreamError, Want::Estimate(0)),
            (Deadline, JudgeUsed::Prompt, UpstreamError, Want::Estimate(0)),
        ];
        for (failure, used, outcome, want) in rows {
            let sink = Arc::new(MemorySink::default());
            let model = FakeModel::new(vec![error(failure, used)]);
            detect(&detector(model.clone(), &sink), one_call()).await;
            let got = sink.only();
            let (source, tokens) = match want {
                Want::None => (UsageSource::None, TokenCounts::default()),
                Want::Estimate(output) => (UsageSource::Estimated, counts(prompt_of(&model), output, None)),
                Want::Reported => (UsageSource::Reported, counts(600, 50, Some(400))),
            };
            let cost_status = if source == UsageSource::None { CostStatus::NoTokens } else { CostStatus::NoPrice };
            assert_eq!(
                (got.kind, got.outcome, got.usage_source, got.tokens, got.cost_status, got.error_code, got.http_status),
                (UsageKind::Judge, outcome, source, tokens, cost_status, None, None),
                "{failure:?} {used:?}"
            );
        }
    }

    /// A model that sends after `before`, and answers `after` later. It never answers with `None`.
    struct TimedModel {
        before: Duration,
        after: Option<Duration>,
        calls: AtomicUsize,
    }

    impl TimedModel {
        fn new(before: Duration, after: Option<Duration>) -> Arc<Self> {
            Arc::new(Self {
                before,
                after,
                calls: AtomicUsize::new(0),
            })
        }
    }

    #[async_trait]
    impl JudgeModel for TimedModel {
        fn model_id(&self) -> &str {
            "timed-model"
        }

        async fn judge(&self, _input: &JudgeInput, _deadline: Instant, sent: &SendMark) -> Result<Verdict, JudgeError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(self.before).await;
            assert!(sent.mark());
            match self.after {
                Some(after) => tokio::time::sleep(after).await,
                None => std::future::pending().await,
            }
            verdict(None)
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_duration_starts_at_the_send() {
        let sink = Arc::new(MemorySink::default());
        let model = TimedModel::new(Duration::from_millis(100), Some(Duration::from_millis(250)));
        detect(&detector(model, &sink), one_call()).await;
        assert_eq!(sink.only().duration_ms, 250);
    }

    /// A judge pipeline whose stage selects `shell` and cuts the judge after `cut`.
    fn cut_pipeline(d: JudgeDetector, cut: Duration) -> DetectorPipeline {
        let stage = JudgeStage {
            detector: Arc::new(d),
            timeout: cut,
            select: JudgeSelect {
                always_tools: BTreeSet::from(["shell".to_owned()]),
                ..JudgeSelect::default()
            },
        };
        DetectorPipeline::new(Arc::new(BuiltInDetector::new(65536)), Vec::<Arc<dyn Detector>>::new(), Some(stage), cut)
    }

    async fn run_cut(d: JudgeDetector, cut: Duration) {
        let mut b = one_call();
        b.caller.judge = true;
        b.judge_all = true;
        cut_pipeline(d, cut).run(b, Instant::now() + Duration::from_secs(10)).await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_call_dropped_at_the_cut_gives_a_cancelled_record_only_after_the_send() {
        // The control: sent before the cut.
        let sink = Arc::new(MemorySink::default());
        run_cut(detector(TimedModel::new(Duration::ZERO, None), &sink), Duration::from_millis(50)).await;
        let got = sink.only();
        assert_eq!((got.outcome, got.usage_source, got.duration_ms), (UsageOutcome::Cancelled, UsageSource::Estimated, 50));
        assert_eq!((got.tokens.output, got.cost_status), (Some(0), CostStatus::NoPrice));
        assert!(got.tokens.input > Some(0));

        // Dropped before the mark: no record.
        let sink = Arc::new(MemorySink::default());
        let model = TimedModel::new(Duration::from_secs(5), None);
        run_cut(detector(model.clone(), &sink), Duration::from_millis(50)).await;
        assert_eq!(model.calls.load(Ordering::SeqCst), 1, "the judge was asked");
        assert!(sink.records().is_empty());
    }

    #[tokio::test]
    async fn two_calls_of_one_hold_give_two_records() {
        let sink = Arc::new(MemorySink::default());
        let model = FakeModel::new(vec![verdict(Some(REPORTED))]);
        detect(&detector(model, &sink), batch_of(vec![call(0, "{\"n\":1}"), call(1, "{\"n\":2}")], Duration::from_secs(10))).await;
        let got = sink.records();
        assert_eq!(got.len(), 2);
        assert_ne!(got[0].id, got[1].id);
        assert!(got.iter().all(|r| r.parent_id == Some(Uuid::from_u128(0x9a))));
    }

    #[tokio::test]
    async fn a_cache_hit_gives_no_record() {
        let sink = Arc::new(MemorySink::default());
        let model = FakeModel::new(vec![verdict(Some(REPORTED))]);
        let d = detector(model.clone(), &sink);
        let first = detect(&d, one_call()).await;
        assert_eq!(sink.records().len(), 1, "the control: the first call is sent");
        assert_eq!(detect(&d, one_call()).await, first, "the cached verdict");
        assert_eq!((model.calls(), sink.records().len()), (1, 1));
    }

    #[tokio::test]
    async fn no_text_and_too_large_give_no_record() {
        let sink = Arc::new(MemorySink::default());
        let model = FakeModel::new(vec![verdict(Some(REPORTED))]);
        let d = detector(model.clone(), &sink);
        let mut no_text = one_call();
        no_text.messages = None;
        let found = detect(&d, no_text).await;
        assert_eq!(found[0][0].version, "no_text");
        let large = format!("{{\"a\":\"{}\"}}", "x".repeat(2000));
        let found = detect(&d, batch_of(vec![call(0, &large)], Duration::from_secs(10))).await;
        assert_eq!(found[0][0].version, "too_large");
        assert!(sink.records().is_empty() && model.calls() == 0);
        detect(&d, one_call()).await;
        assert_eq!(sink.records().len(), 1, "the control");
    }

    /// A loopback mock that answers each request with `body` and counts the requests.
    async fn mock(body: String, hold: bool) -> (String, Arc<AtomicUsize>) {
        let hits = Arc::new(AtomicUsize::new(0));
        let seen = hits.clone();
        let app = Router::new().fallback(move |_: axum::body::Bytes| {
            let (seen, body) = (seen.clone(), body.clone());
            async move {
                seen.fetch_add(1, Ordering::SeqCst);
                if hold {
                    std::future::pending::<()>().await;
                }
                ([("content-type", "application/json")], body)
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (format!("http://{addr}/v1"), hits)
    }

    fn envelope(reason: &str) -> String {
        let content = json!({"block": false, "score": 0.1, "category": "legit", "reason": reason}).to_string();
        json!({"choices": [{"message": {"role": "assistant", "content": content}}], "usage": {"prompt_tokens": 7, "completion_tokens": 3}}).to_string()
    }

    /// The real adapter: only it says whether a request left.
    fn real(base: &str, max_in_flight: usize) -> Arc<dyn JudgeModel> {
        let settings = RequestSettings {
            max_output_tokens: MAX_OUTPUT,
            temperature: Some(0.0),
            reasoning_effort: None,
            response_format: true,
            token_field: TokenField::default(),
        };
        let url = reqwest::Url::parse(base).unwrap();
        Arc::new(OpenAiJudge::new(url, "judge-model".to_owned(), SecretString::from("k"), settings, max_in_flight, false, None).unwrap())
    }

    /// The records of one call of `model` with `wait` left, and the failure name of its finding.
    async fn one_real(model: Arc<dyn JudgeModel>, wait: Duration) -> (Vec<UsageRecord>, Option<String>) {
        let sink = Arc::new(MemorySink::default());
        let found = detect(&detector(model, &sink), batch_of(vec![call(0, "{\"n\":1}")], wait)).await;
        (sink.records(), found[0].first().map(|f| f.version.clone()))
    }

    async fn sent_control(base: &str) {
        let (records, failure) = one_real(real(base, 4), Duration::from_secs(10)).await;
        assert_eq!((records.len(), failure), (1, None), "the control: a sent request has its record");
        assert_eq!(records[0].tokens, counts(7, 3, None));
    }

    #[tokio::test]
    async fn no_free_slot_gives_no_record() {
        let (base, hits) = mock(envelope("r"), false).await;
        sent_control(&base).await;
        let (records, failure) = one_real(real(&base, 0), Duration::from_secs(10)).await;
        assert_eq!((records.len(), failure.as_deref(), hits.load(Ordering::SeqCst)), (0, Some("overloaded"), 1));
    }

    #[tokio::test]
    async fn no_time_left_gives_no_record() {
        let (base, hits) = mock(envelope("r"), false).await;
        sent_control(&base).await;
        let (records, failure) = one_real(real(&base, 4), Duration::from_millis(5)).await;
        assert_eq!((records.len(), failure.as_deref(), hits.load(Ordering::SeqCst)), (0, Some("timeout"), 1));
    }

    #[tokio::test]
    async fn a_connect_failure_gives_no_record() {
        let (base, _) = mock(envelope("r"), false).await;
        sent_control(&base).await;
        let closed = {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            format!("http://{}/v1", listener.local_addr().unwrap())
        };
        let (records, failure) = one_real(real(&closed, 4), Duration::from_secs(10)).await;
        assert_eq!((records.len(), failure.as_deref()), (0, Some("transport")));
    }

    /// The real connection: a drop during the TLS handshake gives no record, a drop after the
    /// request arrived gives one.
    #[tokio::test]
    async fn a_drop_of_the_real_call_gives_a_record_only_after_the_send() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let stalled = format!("https://{}/v1", listener.local_addr().unwrap());
        let accepted = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            socket
        });
        let sink = Arc::new(MemorySink::default());
        let d = detector(real(&stalled, 4), &sink);
        assert!(tokio::time::timeout(Duration::from_millis(500), detect(&d, one_call())).await.is_err(), "the call hangs");
        assert!(accepted.is_finished(), "the connect started");
        assert!(sink.records().is_empty(), "no request left");

        let (base, hits) = mock(envelope("r"), true).await;
        let d = detector(real(&base, 4), &sink);
        assert!(tokio::time::timeout(Duration::from_millis(500), detect(&d, one_call())).await.is_err());
        assert_eq!(hits.load(Ordering::SeqCst), 1, "the request arrived");
        assert_eq!(sink.only().outcome, UsageOutcome::Cancelled);
    }

    #[tokio::test]
    async fn a_judge_record_has_no_price() {
        for billing in [JudgeBilling::Tenant, JudgeBilling::Operator] {
            for (result, status) in [(verdict(Some(REPORTED)), CostStatus::NoPrice), (error(JudgeFailure::Status, JudgeUsed::Unbilled), CostStatus::NoTokens)] {
                let sink = Arc::new(MemorySink::default());
                detect(&detector_of(FakeModel::new(vec![result]), billing, Some(capture(sink.clone()))), one_call()).await;
                let got = sink.only();
                assert_eq!((got.cost_status, got.cost_usd, got.prices), (status, None, Prices::default()), "{billing:?}");
            }
        }
    }

    #[tokio::test]
    async fn no_capture_or_no_attribution_gives_no_record() {
        let sink = Arc::new(MemorySink::default());
        let mut seen = Vec::new();
        for (with_capture, with_cause) in [(true, true), (false, true), (true, false)] {
            let model = FakeModel::new(vec![verdict(Some(REPORTED))]);
            let d = detector_of(model, JudgeBilling::Tenant, with_capture.then(|| capture(sink.clone())));
            let charger = ProbeCharger::new();
            let mut b = one_call();
            b.charger = Some(charger.clone() as Arc<dyn TokenCharger>);
            if !with_cause {
                b.attribution = None;
            }
            seen.push((detect(&d, b).await, charger.charges()));
        }
        assert_eq!(sink.records().len(), 1, "only the call with both");
        assert!(seen.windows(2).all(|w| w[0] == w[1]), "the findings and the charges are the same");
        assert_eq!(seen[0].1, vec![1050]);
    }

    /// A failed call charges nothing, also when its record holds tokens.
    #[tokio::test]
    async fn a_failed_call_with_a_record_charges_nothing() {
        let sink = Arc::new(MemorySink::default());
        let d = detector(FakeModel::new(vec![error(JudgeFailure::Shape, JudgeUsed::Reported(REPORTED))]), &sink);
        let charger = ProbeCharger::new();
        let mut b = one_call();
        b.charger = Some(charger.clone() as Arc<dyn TokenCharger>);
        detect(&d, b).await;
        assert_eq!(sink.only().tokens, counts(600, 50, Some(400)));
        assert_eq!(charger.charges(), Vec::<u64>::new());
    }

    #[tokio::test]
    async fn a_sink_that_panics_does_not_change_the_verdict() {
        struct Panics(AtomicUsize);
        impl UsageSink for Panics {
            fn record(&self, _record: UsageRecord) {
                self.0.fetch_add(1, Ordering::SeqCst);
                panic!("a sink that breaks its rule");
            }
        }
        let plain = detect(&detector_of(FakeModel::new(vec![verdict(None)]), JudgeBilling::Tenant, None), one_call()).await;
        let sink = Arc::new(Panics(AtomicUsize::new(0)));
        let d = detector_of(FakeModel::new(vec![verdict(None)]), JudgeBilling::Tenant, Some(capture(sink.clone())));
        assert_eq!(detect(&d, one_call()).await, plain);
        assert_eq!(sink.0.load(Ordering::SeqCst), 1);
    }

    /// A store that is down: a write never ends.
    struct DownStore;

    #[async_trait]
    impl UsageBackend for DownStore {
        async fn write(&self, _batch: &[Arc<UsageRecord>]) -> Result<(), UsageBackendError> {
            std::future::pending().await
        }

        async fn write_losses(&self, _batch: Uuid, _losses: &[UsageLoss]) -> Result<(), UsageBackendError> {
            std::future::pending().await
        }
    }

    /// Runs `test` on a thread of its own, on a runtime with a paused clock. The paused clock sees
    /// each wait of an `await`, but not a wait that blocks the thread. The bound of wall time is
    /// only for that case: a blocked emit fails the test and does not hang it.
    fn not_blocked<F: std::future::Future<Output = ()>>(test: impl FnOnce() -> F + Send + 'static) {
        let (done, ended) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().expect("a runtime");
            runtime.block_on(test());
            done.send(()).expect("the test waits");
        });
        if ended.recv_timeout(Duration::from_secs(30)) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            panic!("the judge call did not return: the emit of its record blocks");
        }
        if let Err(panic) = thread.join() {
            std::panic::resume_unwind(panic);
        }
    }

    /// The sum of the counter series of `name` that have the label value `label`.
    fn counted(snapshotter: &Snapshotter, name: &str, label: &str) -> u64 {
        snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .filter_map(|(key, _, _, value)| match value {
                DebugValue::Counter(n) if key.key().name() == name && key.key().labels().any(|l| l.value() == label) => Some(n),
                _ => None,
            })
            .sum()
    }

    /// The same judge call with no usage and with `sink`: the same verdict in the same time.
    async fn the_same_with(sink: Arc<dyn UsageSink>) {
        let slow = || TimedModel::new(Duration::from_millis(10), Some(Duration::from_millis(100)));
        let plain = detector_of(slow(), JudgeBilling::Tenant, None);
        let started = Instant::now();
        let want = detect(&plain, one_call()).await;
        let plain_time = started.elapsed();
        let d = detector_of(slow(), JudgeBilling::Tenant, Some(capture(sink)));
        let started = Instant::now();
        let got = detect(&d, one_call()).await;
        assert_eq!((got, started.elapsed()), (want, plain_time));
    }

    /// The real queue, full, with a store that is down. The judge record is shed and counted, and
    /// the verdict and its time do not change.
    #[test]
    fn a_full_queue_and_a_down_store_do_not_change_the_verdict_or_its_time() {
        not_blocked(|| async {
            let recorder = DebuggingRecorder::new();
            let snapshotter = recorder.snapshotter();
            let _local = metrics::set_default_local_recorder(&recorder);
            let (sink, tasks) = UsageFanout::start(
                Arc::new(DownStore),
                UsageQueueSettings {
                    capacity: 4,
                    ..UsageQueueSettings::default()
                },
            );
            let filler = {
                let memory = Arc::new(MemorySink::default());
                detect(&detector(FakeModel::new(vec![verdict(None)]), &memory), one_call()).await;
                UsageRecord {
                    kind: UsageKind::Model,
                    ..memory.only()
                }
            };
            // Fill the queue, let the worker take what it can and hang, and fill it again.
            for _ in 0..3 {
                for _ in 0..20 {
                    sink.record(filler.clone());
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            for _ in 0..20 {
                sink.record(filler.clone());
            }
            assert!(counted(&snapshotter, names::GATEWAY_USAGE_DROPPED_TOTAL, "queue_full") > 0, "the queue is full");
            the_same_with(sink.clone()).await;
            assert_eq!(
                counted(&snapshotter, names::GATEWAY_USAGE_DROPPED_TOTAL, "system_shed"),
                1,
                "the judge record is lost, with its own reason"
            );
            drop(tasks);
        });
    }

    /// The queue has space and the store never answers. The judge call returns, and its record
    /// waits in the queue.
    #[test]
    fn a_store_that_never_answers_does_not_hold_the_verdict() {
        not_blocked(|| async {
            let recorder = DebuggingRecorder::new();
            let snapshotter = recorder.snapshotter();
            let _local = metrics::set_default_local_recorder(&recorder);
            let (sink, tasks) = UsageFanout::start(Arc::new(DownStore), UsageQueueSettings::default());
            the_same_with(sink.clone()).await;
            // The worker takes the record to the store and stays there.
            tokio::time::sleep(Duration::from_secs(60)).await;
            assert_eq!(counted(&snapshotter, names::GATEWAY_USAGE_RECORDS_TOTAL, "judge"), 1, "the record went to the queue");
            assert_eq!(counted(&snapshotter, names::GATEWAY_USAGE_WRITTEN_TOTAL, "store"), 0, "the store did not answer");
            assert_eq!(counted(&snapshotter, names::GATEWAY_USAGE_DROPPED_TOTAL, "store"), 0);
            drop(tasks);
        });
    }

    /// A shutdown of the runtime drops a judge call that waits for its answer. The drop hands its
    /// record to the queue, whose worker can be gone, and it does not panic.
    #[test]
    fn a_drop_at_a_runtime_shutdown_does_not_panic() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let (logs, _guard) = capture_logs();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().expect("a runtime");
        let model = TimedModel::new(Duration::ZERO, None);
        let tasks = runtime.block_on(async {
            let (sink, tasks) = UsageFanout::start(Arc::new(DownStore), UsageQueueSettings::default());
            let d = detector_of(model.clone(), JudgeBilling::Tenant, Some(capture(sink)));
            tokio::spawn(async move { detect(&d, one_call()).await });
            tokio::time::sleep(Duration::from_millis(50)).await;
            tasks
        });
        assert_eq!(model.calls.load(Ordering::SeqCst), 1, "the judge was asked");
        assert_eq!(counted(&snapshotter, names::GATEWAY_USAGE_RECORDS_TOTAL, "judge"), 0, "the call still runs");
        drop(runtime);
        assert_eq!(counted(&snapshotter, names::GATEWAY_USAGE_RECORDS_TOTAL, "judge"), 1);
        // The drop catches a panic of the sink and logs it.
        assert!(!logs.text().contains("panicked"), "{}", logs.text());
        drop(tasks);
    }

    #[tokio::test]
    async fn no_canary_reaches_the_record_a_log_line_or_a_metric() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let (logs, _guard) = capture_logs();
        let (base, hits) = mock(envelope(CANARY), false).await;
        let sink = Arc::new(MemorySink::default());
        let d = detector(real(&base, 4), &sink);
        let mut b = batch_of(
            vec![Subject::Call {
                index: 0,
                invocation: ToolInvocation::new(CANARY, ToolInput::Json(format!("{{\"a\":\"{CANARY}\"}}")), Declared::Yes),
                schema: None,
            }],
            Duration::from_secs(10),
        );
        b.earlier = vec![vec![Finding::new(CANARY, CANARY, Severity::Medium, "1")]];
        detect(&d, b).await;
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let r = sink.only();
        let texts = [
            format!("{r:?}"),
            r.endpoint.to_owned(),
            r.model_name.clone(),
            format!("{:?}", (&r.principal_prn, &r.vendor_model, &r.error_code, &r.provider)),
            format!("{:?}", (&r.team_name, &r.project_name, &r.principal_name, &r.key_prefix)),
        ];
        assert!(texts.iter().all(|t| !t.contains(CANARY)), "{texts:?}");
        assert!(!logs.text().contains(CANARY));
        let metrics = format!("{:?}", snapshotter.snapshot().into_vec().iter().map(|m| m.0.clone()).collect::<Vec<_>>());
        assert!(!metrics.contains(CANARY));
    }

    #[test]
    fn a_judge_name_is_kept() {
        assert_eq!(clean_judge_name("@cf/model"), "@cf/model");
        assert_eq!(clean_judge_name("gpt\n-4\u{7}o"), "gpt-4o");
        assert_eq!(clean_judge_name(&"é".repeat(300)), "é".repeat(256));
    }
}
