// SPDX-License-Identifier: Apache-2.0

//! The detector pipeline (SMA-855 § 6.6.2). It runs the built-in stage, then the webhooks at the
//! same time, then the judge, all inside the one future of its caller: no task is spawned (A8,
//! D30). The webhook stage and the judge stage each have their own cut (SMA-857 D6). The judge
//! stage runs only for an org that opted in, and only on the calls that the band selects (D4, D5).
//! It never fails. An error, a timeout, a panic of any detector (the built-in stage, a
//! webhook or the judge) and a finding that fails the D37 check each become a `detector_error`
//! finding (D22). A panic of one webhook does not drop the findings of the other webhooks.

use std::collections::BTreeSet;
use std::fmt;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;

use futures::FutureExt;
use futures::future::join_all;
use metrics::histogram;
use paigasus_kernel::detect::{DETECTOR_BUILT_IN, DETECTOR_ERROR, DETECTOR_KERNEL, Finding, INJECTION_MARKERS, INVALID_ARGS, SECRET_IN_ARGS, Severity, UNDECLARED_TOOL, UNSEEN_HOST, detector_error};
use paigasus_observability::names;
use tokio::time::Instant;

use super::judge::failure_finding as judge_failure;
use super::{count_judge_call, count_webhook_failure};
use crate::domain::detectors::{
    ADAPTER, BuiltInStage, DetectBatch, Detector, DetectorError, OptIn, PipelineOutput, Side, Stage, Subject, WebhookFailure, WebhookRegistry, failure_finding, valid_name, valid_version,
};
use crate::domain::judge::{DETECTOR_JUDGE, JUDGE_BLOCK, JudgeFailure, PROMPT_VERSION};
use crate::domain::webhook_protocol::call_body;

/// The detector names that are always known (D37): the kernel, the built-in stage and the five
/// built-ins.
pub(crate) const BUILT_IN_NAMES: [&str; 7] = [DETECTOR_KERNEL, DETECTOR_BUILT_IN, UNDECLARED_TOOL, INVALID_ARGS, UNSEEN_HOST, SECRET_IN_ARGS, INJECTION_MARKERS];

/// The longest kind that the pipeline accepts (D37).
const MAX_KIND: usize = 64;

/// The `side` label of the stage timer. The `stage` label is `built_in`, `webhook` or `judge`: no
/// detector name, host or content reaches a label (A2).
fn side_label(side: Side) -> &'static str {
    match side {
        Side::Request => "request",
        Side::Response => "response",
    }
}

/// Record the time of one stage that ran, from `started` until now.
fn record_stage(side: Side, stage: &'static str, started: std::time::Instant) {
    histogram!(names::GATEWAY_TOOL_POLICY_DETECTOR_SECONDS, "side" => side_label(side), "stage" => stage).record(started.elapsed().as_secs_f64());
}

/// The timer of an async stage. It records the time on drop, so a stage that the deadline stops
/// (its future is dropped) still gives a sample of about the time it ran. It holds no task.
struct StageTimer {
    side: Side,
    stage: &'static str,
    started: Instant,
}

impl StageTimer {
    fn start(side: Side, stage: &'static str) -> Self {
        Self { side, stage, started: Instant::now() }
    }
}

impl Drop for StageTimer {
    fn drop(&mut self) {
        histogram!(names::GATEWAY_TOOL_POLICY_DETECTOR_SECONDS, "side" => side_label(self.side), "stage" => self.stage).record(self.started.elapsed().as_secs_f64());
    }
}

/// One opt-in name after the resolution: a webhook that runs, or a failure that the pipeline makes.
enum Late<'a> {
    Run(&'a Arc<dyn Detector>),
    Fail { finding: Finding, provider: String, reason: WebhookFailure },
}

/// The findings per subject that a detector returned.
type Found = Result<Vec<Vec<Finding>>, DetectorError>;

/// The metric outcome of a judge panic (D18). The finding version stays `panic` (PD2).
const PANICKED: &str = "panicked";

/// Which calls go to the judge (SMA-857 D4): `[tool_policy.detectors.judge] min_severity`,
/// `max_severity` and `always_tools`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JudgeSelect {
    /// The lowest earlier severity that selects a call.
    pub min: Severity,
    /// The highest earlier severity that selects a call. A call above it is never selected.
    pub max: Severity,
    /// The tools that are selected also with no earlier finding. The match is exact.
    pub always_tools: BTreeSet<String>,
}

impl Default for JudgeSelect {
    /// The default band `[low, medium]` and no `always_tools` (§ 6.1).
    fn default() -> Self {
        Self {
            min: Severity::Low,
            max: Severity::Medium,
            always_tools: BTreeSet::new(),
        }
    }
}

impl JudgeSelect {
    /// Whether a call of `tool` with the `earlier` findings goes to the judge (D4): the highest
    /// earlier severity is in `[min, max]`, or no finding is above `max` and `tool` is in
    /// `always_tools` (exact and case-sensitive).
    #[must_use]
    pub fn selects(&self, tool: &str, earlier: &[Finding]) -> bool {
        match earlier.iter().map(|f| f.severity).max() {
            Some(s) if s > self.max => false,
            Some(s) if s >= self.min => true,
            _ => self.always_tools.contains(tool),
        }
    }

    /// Whether a call counts as an `always_tools` call (SMA-793 § 5.4, `DetectBatch::judge_all`):
    /// no earlier finding is above `max`.
    #[must_use]
    pub fn selects_always(&self, earlier: &[Finding]) -> bool {
        earlier.iter().map(|f| f.severity).max().is_none_or(|s| s <= self.max)
    }
}

/// The judge of the pipeline (SMA-857 PD1): the detector, its own stage budget (D6) and its
/// selection rule (D4).
pub struct JudgeStage {
    /// The judge detector.
    pub detector: Arc<dyn Detector>,
    /// `[tool_policy.detectors.judge] timeout_ms`: the budget of the whole judge stage of one run.
    pub timeout: Duration,
    /// Which calls go to the judge.
    pub select: JudgeSelect,
}

/// The built-in stage, the webhooks and the judge of one gateway.
pub struct DetectorPipeline {
    built_in: Arc<dyn BuiltInStage>,
    webhooks: Arc<WebhookRegistry>,
    judge: Option<JudgeStage>,
    /// `[tool_policy.detectors] timeout_ms`: the budget of the webhook stage of one run. The judge
    /// has its own budget (SMA-857 D6).
    timeout: Duration,
}

impl fmt::Debug for DetectorPipeline {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "DetectorPipeline {{ webhooks: {}, judge: {}, timeout: {:?} }}",
            self.webhooks.len(),
            self.judge.is_some(),
            self.timeout
        )
    }
}

/// Whether a kind matches `[a-z0-9_]{1,64}` (D37).
fn valid_kind(kind: &str) -> bool {
    (1..=MAX_KIND).contains(&kind.len()) && kind.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

impl DetectorPipeline {
    #[must_use]
    pub fn new(built_in: Arc<dyn BuiltInStage>, webhooks: impl Into<WebhookRegistry>, judge: Option<JudgeStage>, timeout: Duration) -> Self {
        Self {
            built_in,
            webhooks: Arc::new(webhooks.into()),
            judge,
            timeout,
        }
    }

    /// The registry of the webhook providers.
    #[must_use]
    pub fn registry(&self) -> &Arc<WebhookRegistry> {
        &self.webhooks
    }

    /// The budget of the judge stage, `Duration::ZERO` with no judge (SMA-857 PD6). The decider
    /// adds it to the deadline of a run.
    #[must_use]
    pub fn judge_budget(&self) -> Duration {
        self.judge.as_ref().map_or(Duration::ZERO, |j| j.timeout)
    }

    /// Whether `name` is a known detector name (D37): a built-in name, a configured webhook or the
    /// configured judge.
    #[must_use]
    pub fn known_detector(&self, name: &str) -> bool {
        BUILT_IN_NAMES.contains(&name) || self.webhooks.iter().any(|e| e.detector.name() == name) || self.judge.as_ref().is_some_and(|j| j.detector.name() == name)
    }

    /// One vector of findings and one host set per subject. It never fails and never unwinds: each
    /// stage runs under `catch_unwind` (D22).
    ///
    /// The webhook stage ends at `min(deadline, run start + timeout)`. The judge stage starts at the
    /// end of the webhook stage and ends at `min(deadline, judge start + judge timeout)` (SMA-857 D6).
    /// The built-in stage is synchronous, so the deadline cannot stop it (§ 6.10 bounds its work).
    pub async fn run(&self, batch: DetectBatch, deadline: Instant) -> PipelineOutput {
        let run_start = Instant::now();
        let n = batch.subjects.len();
        let stage_start = std::time::Instant::now();
        let built = match AssertUnwindSafe(async { self.built_in.run(&batch) }).catch_unwind().await {
            Ok(out) if out.findings.len() == n && out.hosts.len() == n => Ok(out),
            Ok(_) => Err(DetectorError::WrongShape),
            // The payload is dropped unread: it can hold content (A2).
            Err(_payload) => {
                tracing::warn!(stage = "built_in", "a detector stage panicked");
                Err(DetectorError::Panicked)
            }
        };
        record_stage(batch.side, "built_in", stage_start);
        let mut out = match built {
            Ok(out) => PipelineOutput {
                findings: out.findings.into_iter().map(|f| self.check(DETECTOR_BUILT_IN, f)).collect(),
                hosts: out.hosts,
                stages: Vec::new(),
                late_elapsed: Duration::ZERO,
            },
            Err(e) => PipelineOutput {
                findings: failed_built_in(e, n),
                hosts: vec![None; n],
                stages: Vec::new(),
                late_elapsed: Duration::ZERO,
            },
        };
        // The stage travels with each finding, so the metric label of a webhook finding is
        // `webhook` whatever detector name it gives (D37 accepts `kernel`).
        out.stages = out.findings.iter().map(|f| vec![Stage::BuiltIn; f.len()]).collect();
        // The webhooks and the judge get the call subjects only: never a result text (D40).
        let calls: Vec<usize> = (0..n).filter(|&i| batch.subjects[i].is_call()).collect();
        let items = self.resolve_opt_in(&batch);
        // D5: the judge stage runs only for an org that opted in.
        let judge_on = batch.caller.judge && batch.org.is_some();
        if calls.is_empty() || (items.is_empty() && !judge_on) {
            return out;
        }
        let runs_webhooks = items.iter().any(|i| matches!(i, Late::Run(_)));
        // One body per call, built once and shared by every provider (§ 6.3).
        let bodies = if runs_webhooks {
            // A body that does not build stays `None`: the webhook sends nothing for that call.
            let built: Vec<Option<Bytes>> = calls.iter().map(|&i| call_body(&batch, &batch.subjects[i], &out.findings[i])).collect();
            Some(Arc::<[Option<Bytes>]>::from(built))
        } else {
            batch.webhook_bodies.clone()
        };
        let late_start = Instant::now();
        let hooks = self.webhook_stage(&batch, &calls, (run_start + self.timeout).min(deadline), &items, bodies).await;
        // § 6.5: the webhook findings, the failure findings included, are in place before the judge
        // reads them. `hooks` holds one entry per opt-in item, each with one vector per call.
        for found_by in hooks {
            for (j, found) in found_by.into_iter().enumerate() {
                out.stages[calls[j]].extend(std::iter::repeat_n(Stage::Webhook, found.len()));
                out.findings[calls[j]].extend(found);
            }
        }
        let (judged, judge_ran) = if judge_on {
            self.judge_stage(&batch, &calls, &out.findings, deadline).await
        } else {
            (Vec::new(), false)
        };
        // D28: the decider keeps this time out of the overhead. When no late detector runs (only failed
        // opt-in names, an empty judge set or no judge), the time stays zero: the local failure
        // handling is overhead.
        if runs_webhooks || judge_ran {
            out.late_elapsed = late_start.elapsed();
        }
        for (i, found) in judged {
            out.stages[i].extend(std::iter::repeat_n(Stage::Judge, found.len()));
            out.findings[i].extend(found);
        }
        out
    }

    /// Resolve the opt-in names of the caller (D7, D25). A name that fails is a failure finding that
    /// the pipeline makes itself: it does not pass through `check_late`. A name that is not a valid
    /// provider name is never a detector name or a log field.
    fn resolve_opt_in(&self, batch: &DetectBatch) -> Vec<Late<'_>> {
        batch
            .caller
            .opt_in
            .iter()
            .map(|name| match self.webhooks.resolve(name, batch.org) {
                OptIn::Run(e) => Late::Run(&e.detector),
                OptIn::NotPermitted => Late::Fail {
                    finding: failure_finding(name, Severity::High, WebhookFailure::NotPermitted),
                    provider: name.clone(),
                    reason: WebhookFailure::NotPermitted,
                },
                OptIn::Retired(e) => Late::Fail {
                    finding: failure_finding(e.detector.name(), e.detector.failure_severity(), WebhookFailure::Retired),
                    provider: e.detector.name().to_owned(),
                    reason: WebhookFailure::Retired,
                },
                OptIn::Unknown => Late::Fail {
                    finding: failure_finding(if valid_name(name) && !reserved_name(name) { name } else { "webhook" }, Severity::High, WebhookFailure::UnknownProvider),
                    provider: "unknown".to_owned(),
                    reason: WebhookFailure::UnknownProvider,
                },
            })
            .collect()
    }

    /// The opted-in webhooks at the same time, inside one hard deadline (D30, D35). The result holds
    /// one entry per item, each with one vector per call. An unfinished webhook gives its failure
    /// finding here, so the judge's `earlier` holds it (§ 6.5).
    async fn webhook_stage(&self, batch: &DetectBatch, calls: &[usize], cut: Instant, items: &[Late<'_>], bodies: Option<Arc<[Option<Bytes>]>>) -> Vec<Vec<Vec<Finding>>> {
        // No webhook item: no batch to build, and no subject to copy.
        if items.is_empty() {
            return Vec::new();
        }
        let m = calls.len();
        let side = batch.side;
        // The webhook batch gets no message text and no charger: they are for the judge only (§ 6.2).
        let call_batch = Arc::new(DetectBatch {
            earlier: Vec::new(),
            caller: batch.caller.clone(),
            deadline: cut,
            webhook_bodies: bodies,
            ..DetectBatch::new(
                batch.side,
                batch.org,
                batch.request_id.clone(),
                calls.iter().map(|&i| batch.subjects[i].clone()).collect(),
                batch.seen_hosts.clone(),
            )
        });
        // A slot holds the checked findings of a detector that finished. An empty slot at the
        // deadline is a detector that did not finish.
        let hooks: Vec<Mutex<Option<Vec<Vec<Finding>>>>> = items
            .iter()
            .map(|item| match item {
                Late::Run(_) => Mutex::new(None),
                Late::Fail { finding, provider, reason } => {
                    for _ in 0..m {
                        count_webhook_failure(provider, *reason);
                    }
                    Mutex::new(Some(vec![vec![finding.clone()]; m]))
                }
            })
            .collect();
        let stages = join_all(
            items
                .iter()
                .zip(&hooks)
                .filter_map(|(item, slot)| match item {
                    Late::Run(d) => Some((d, slot)),
                    Late::Fail { .. } => None,
                })
                .map(|(d, slot)| {
                    let b = Arc::clone(&call_batch);
                    async move {
                        let _timer = StageTimer::start(side, "webhook");
                        let got = guarded("webhook", async move { d.detect(b).await }).await;
                        *lock(slot) = Some(self.accept(Stage::Webhook, d.as_ref(), got, m));
                    }
                }),
        );
        // At the deadline the future of each unfinished detector is dropped.
        let _ = tokio::time::timeout_at(cut, stages).await;
        items
            .iter()
            .zip(&hooks)
            .map(|(item, slot)| {
                lock(slot).take().unwrap_or_else(|| match item {
                    Late::Run(d) => failed(Stage::Webhook, d.as_ref(), DetectorError::Timeout, m),
                    Late::Fail { .. } => Vec::new(),
                })
            })
            .collect()
    }

    /// The judge stage of one run (SMA-857 D4, D6, PD11). `findings` holds every earlier finding
    /// per subject. The result holds the findings of each selected subject by its index, and
    /// whether a judge ran. An empty set runs nothing: no timer, no metric, no charge.
    async fn judge_stage(&self, batch: &DetectBatch, calls: &[usize], findings: &[Vec<Finding>], deadline: Instant) -> (Vec<(usize, Vec<Finding>)>, bool) {
        let fallback = JudgeSelect::default();
        let select = self.judge.as_ref().map_or(&fallback, |j| &j.select);
        let chosen: Vec<usize> = calls
            .iter()
            .copied()
            .filter(|&i| match &batch.subjects[i] {
                // SMA-793 § 5.4: with `judge_all`, every call is an `always_tools` call.
                Subject::Call { .. } if batch.judge_all => select.selects_always(&findings[i]),
                Subject::Call { invocation, .. } => select.selects(&invocation.name, &findings[i]),
                Subject::Result { .. } => false,
            })
            .collect();
        if chosen.is_empty() {
            return (Vec::new(), false);
        }
        let Some(stage) = &self.judge else {
            // PD11: an org that opted in, with no judge configured. The pipeline makes the finding,
            // so it does not pass through `check_late`.
            let found = chosen
                .into_iter()
                .map(|i| {
                    count_judge_call(JudgeFailure::NotConfigured.as_str());
                    (i, vec![judge_failure(Severity::High, JudgeFailure::NotConfigured)])
                })
                .collect();
            return (found, false);
        };
        let m = chosen.len();
        // SMA-793 § 5.4: the admission runs only now, when the judge selected a call. A refusal
        // gives its finding to each selected call, and the judge does not run.
        let charger = match &batch.judge_admission {
            None => batch.charger.clone(),
            Some(admission) => match tokio::time::timeout_at(deadline, admission.admit()).await {
                Ok(Ok(charger)) => charger,
                Ok(Err(finding)) => return (chosen.into_iter().map(|i| (i, vec![finding.clone()])).collect(), false),
                Err(_) => return (chosen.into_iter().zip(failed(Stage::Judge, stage.detector.as_ref(), DetectorError::Timeout, m)).collect(), false),
            },
        };
        let cut = (Instant::now() + stage.timeout).min(deadline);
        // Each field is named here, with no `..`, so a new field of `DetectBatch` is a compile
        // error and cannot be lost between the run and the judge (SMA-1173).
        let judge_batch = Arc::new(DetectBatch {
            side: batch.side,
            org: batch.org,
            request_id: batch.request_id.clone(),
            subjects: chosen.iter().map(|&i| batch.subjects[i].clone()).collect(),
            seen_hosts: batch.seen_hosts.clone(),
            earlier: chosen.iter().map(|&i| findings[i].clone()).collect(),
            caller: batch.caller.clone(),
            deadline: cut,
            // For the webhooks only.
            webhook_bodies: None,
            messages: batch.messages.clone(),
            charger,
            // For the pipeline only: the selection and the admission ran here.
            judge_all: false,
            judge_admission: None,
            attribution: batch.attribution.clone(),
        });
        let d = stage.detector.as_ref();
        let side = batch.side;
        let run = async move {
            let _timer = StageTimer::start(side, "judge");
            guarded("judge", async move { d.detect(judge_batch).await }).await
        };
        // At the cut the judge future is dropped, and the judge counts nothing (ruling C10):
        // `failed` counts `deadline` once per judged call.
        let found = match tokio::time::timeout_at(cut, run).await {
            Ok(got) => self.accept(Stage::Judge, d, got, m),
            Err(_) => failed(Stage::Judge, d, DetectorError::Timeout, m),
        };
        (chosen.into_iter().zip(found).collect(), true)
    }

    /// The checked findings of one detector of `stage`, with `m` subjects.
    fn accept(&self, stage: Stage, d: &dyn Detector, got: Found, m: usize) -> Vec<Vec<Finding>> {
        match got {
            Ok(found) if found.len() == m => found.into_iter().map(|f| self.check_late(stage, d, f)).collect(),
            Ok(_) => failed(stage, d, DetectorError::WrongShape, m),
            Err(e) => failed(stage, d, e, m),
        }
    }

    /// The D37 check on the findings of one subject of the built-in stage: every finding with a bad
    /// kind or an unknown detector name is dropped, and together they give one `detector_error`.
    fn check(&self, name: &str, found: Vec<Finding>) -> Vec<Finding> {
        let before = found.len();
        let mut kept: Vec<Finding> = found.into_iter().filter(|f| valid_kind(&f.kind) && self.known_detector(&f.detector)).collect();
        if kept.len() < before {
            kept.push(detector_error(name));
        }
        kept
    }

    /// The strict check on the findings of one subject of a webhook or the judge (D14, D37, P7). A
    /// webhook finding must carry the name of its detector, a valid kind that the detector declares
    /// and a valid version. A webhook `detector_error` is kept only when it is the adapter's own
    /// failure finding. The dropped findings of a webhook together give one `check` failure
    /// finding with the failure severity of the detector. The judge keeps only its D3 block finding
    /// and its own failure findings; its drops give one `shape` failure finding (SMA-857 PD2).
    fn check_late(&self, stage: Stage, d: &dyn Detector, found: Vec<Finding>) -> Vec<Finding> {
        let before = found.len();
        let mut kept: Vec<Finding> = found
            .into_iter()
            .filter(|f| match stage {
                Stage::Webhook => webhook_finding_ok(d, f),
                Stage::Judge => judge_finding_ok(f),
                Stage::BuiltIn => valid_kind(&f.kind) && self.known_detector(&f.detector) && valid_version(&f.version),
            })
            .collect();
        if kept.len() < before {
            match stage {
                Stage::Judge => {
                    // Not reachable today: `JudgeDetector` makes only findings that pass this check.
                    // If it becomes reachable, one call counts two outcomes (its own and `shape`).
                    kept.push(failure_finding(d.name(), d.failure_severity(), WebhookFailure::Shape));
                    count_judge_call(JudgeFailure::Shape.as_str());
                }
                _ => {
                    kept.push(failure_finding(d.name(), d.failure_severity(), WebhookFailure::Check));
                    if stage == Stage::Webhook {
                        count_webhook_failure(d.name(), WebhookFailure::Check);
                    }
                }
            }
        }
        kept
    }
}

/// Whether one finding of a webhook passes the strict check (P7).
fn webhook_finding_ok(d: &dyn Detector, f: &Finding) -> bool {
    if f.detector != d.name() || !valid_kind(&f.kind) || !valid_version(&f.version) {
        return false;
    }
    if f.kind == DETECTOR_ERROR {
        // The failure finding of the adapter itself (P7): an adapter reason, the failure severity
        // of the detector, no evidence. Any other `detector_error` is a forgery.
        return ADAPTER.iter().any(|r| r.as_str() == f.version) && f.severity == d.failure_severity() && f.evidence.is_empty();
    }
    d.kinds().is_none_or(|k| k.contains(&f.kind))
}

/// Whether one finding of the judge passes the check (SMA-857 D3, D7, D13): the block finding
/// `judge_block`, `high`, version `p1`, or a `detector_error` with a `JudgeFailure` name or `panic`
/// as the version. Both must name the detector `judge`.
fn judge_finding_ok(f: &Finding) -> bool {
    if f.detector != DETECTOR_JUDGE {
        return false;
    }
    if f.kind == JUDGE_BLOCK {
        return f.severity == Severity::High && f.version == PROMPT_VERSION;
    }
    f.kind == DETECTOR_ERROR && (JudgeFailure::ALL.iter().any(|j| j.as_str() == f.version) || f.version == WebhookFailure::Panic.as_str())
}

/// Poll the future of one async detector of `stage` and catch a panic (D22). A panic gives
/// `Panicked` and one event that names the stage only. The payload is dropped unread (A2).
async fn guarded(stage: &'static str, detect: impl Future<Output = Found>) -> Found {
    match AssertUnwindSafe(detect).catch_unwind().await {
        Ok(got) => got,
        Err(_payload) => {
            tracing::warn!(stage, "a detector stage panicked");
            Err(DetectorError::Panicked)
        }
    }
}

/// The reason that a [`DetectorError`] gives.
fn reason_of(error: DetectorError) -> WebhookFailure {
    match error {
        DetectorError::Failed => WebhookFailure::Error,
        DetectorError::WrongShape => WebhookFailure::Shape,
        DetectorError::Timeout => WebhookFailure::Deadline,
        DetectorError::Panicked => WebhookFailure::Panic,
    }
}

/// Whether `name` is a name that the config refuses for a provider. Such a name is never the
/// detector of a failure finding that the caller can cause with an opt-in name.
fn reserved_name(name: &str) -> bool {
    BUILT_IN_NAMES.contains(&name) || ["judge", "webhook", "other"].contains(&name)
}

/// One `detector_error` of the built-in stage per subject.
fn failed_built_in(error: DetectorError, n: usize) -> Vec<Vec<Finding>> {
    if error != DetectorError::Panicked {
        tracing::warn!(stage = "built_in", error = ?error, "a detector gave no findings");
    }
    vec![vec![detector_error(DETECTOR_BUILT_IN)]; n]
}

/// The reason of a judge-stage failure, inside the closed set (SMA-857 PD2): a cut is `deadline`,
/// a panic is `panic`, and every other error is `shape`.
fn judge_reason_of(error: DetectorError) -> WebhookFailure {
    match error {
        DetectorError::Timeout => WebhookFailure::Deadline,
        DetectorError::Panicked => WebhookFailure::Panic,
        DetectorError::Failed | DetectorError::WrongShape => WebhookFailure::Shape,
    }
}

/// One failure finding of `d` per subject, with its failure severity (D16). A webhook counts the
/// failure once per subject. The judge counts one outcome per subject: `deadline`, `panicked` or
/// `shape` (SMA-857 PD17). The event names the stage and the error variant, never the detector
/// name or any content.
fn failed(stage: Stage, d: &dyn Detector, error: DetectorError, n: usize) -> Vec<Vec<Finding>> {
    let reason = if stage == Stage::Judge { judge_reason_of(error) } else { reason_of(error) };
    if error != DetectorError::Panicked {
        tracing::warn!(stage = if stage == Stage::Webhook { "webhook" } else { "judge" }, error = ?error, "a detector gave no findings");
    }
    match stage {
        Stage::Webhook => {
            for _ in 0..n {
                count_webhook_failure(d.name(), reason);
            }
        }
        Stage::Judge => {
            let outcome = if error == DetectorError::Panicked { PANICKED } else { reason.as_str() };
            for _ in 0..n {
                count_judge_call(outcome);
            }
        }
        Stage::BuiltIn => {}
    }
    vec![vec![failure_finding(d.name(), d.failure_severity(), reason)]; n]
}

/// The value of a slot. A poisoned lock still holds a usable value.
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::detectors::BuiltInDetector;
    use crate::application::tool_policy::testing::{
        self, DeadlineDetector, DeclaredDetector, EagerPanicDetector, ErrDetector, FixedDetector, PanicDetector, PanicStage, RecordingDetector, SeveritySlowDetector, SlowDetector,
    };
    use crate::domain::detectors::{ADAPTER, WebhookFailure, failure_finding};
    use crate::domain::detectors::{Caller, Subject};
    use metrics_util::debugging::DebuggingRecorder;
    use paigasus_kernel::detect::{DETECTOR_ERROR, Declared, Severity, ToolInput};
    use paigasus_kernel::tool_policy::ToolInvocation;
    use paigasus_logging::test_support::capture_logs;
    use paigasus_observability::names;

    const CANARY: &str = "canary-5d1a-panic-payload";

    fn aws() -> String {
        ["AKIA", "ABCDEFGHIJKLMNOP"].concat()
    }

    fn call(index: usize, args: &str) -> Subject {
        Subject::Call {
            index,
            invocation: ToolInvocation::new("t", ToolInput::Json(args.to_owned()), Declared::Yes),
            schema: None,
        }
    }

    fn result(index: usize, text: &str) -> Subject {
        Subject::Result {
            index,
            tool: None,
            text: Arc::from(text),
        }
    }

    fn batch(subjects: Vec<Subject>) -> DetectBatch {
        DetectBatch::for_calls(None, None, subjects, None, Caller::none())
    }

    fn built_ins() -> Arc<dyn BuiltInStage> {
        Arc::new(BuiltInDetector::new(65536))
    }

    fn pipeline(built_in: Arc<dyn BuiltInStage>, webhooks: Vec<Arc<dyn Detector>>, judge: Option<JudgeStage>, timeout: Duration) -> DetectorPipeline {
        DetectorPipeline::new(built_in, webhooks, judge, timeout)
    }

    /// A judge stage of `detector` with its own budget of `timeout_ms`, the default band
    /// `[low, medium]` and `always` as `always_tools`.
    fn stage(detector: Arc<dyn Detector>, timeout_ms: u64, always: &[&str]) -> JudgeStage {
        JudgeStage {
            detector,
            timeout: Duration::from_millis(timeout_ms),
            select: JudgeSelect {
                always_tools: always.iter().map(|t| (*t).to_owned()).collect(),
                ..JudgeSelect::default()
            },
        }
    }

    /// `stage` with the band `[low, high]`: every call with a finding is selected. For the tests
    /// whose subject is not the selection.
    fn wide(mut stage: JudgeStage) -> JudgeStage {
        stage.select.max = Severity::High;
        stage
    }

    impl DetectorPipeline {
        /// Run a response-side batch for a caller that opts in to every registered webhook (C8).
        async fn run_opted(&self, subjects: Vec<Subject>, deadline: Instant) -> PipelineOutput {
            let names: Vec<String> = self.registry().iter().map(|e| e.detector.name().to_owned()).collect();
            self.run(opted(subjects, None, &names.iter().map(String::as_str).collect::<Vec<_>>()), deadline).await
        }

        /// [`Self::run_opted`] for a caller of `org_a` that also opts in to the judge (D5).
        async fn run_judged(&self, subjects: Vec<Subject>, deadline: Instant) -> PipelineOutput {
            let names: Vec<String> = self.registry().iter().map(|e| e.detector.name().to_owned()).collect();
            self.run(judged(subjects, Some(org_a()), &names.iter().map(String::as_str).collect::<Vec<_>>(), true), deadline).await
        }
    }

    /// `opted` with the judge opt-in `judge`.
    fn judged(subjects: Vec<Subject>, org: Option<uuid::Uuid>, names: &[&str], judge: bool) -> DetectBatch {
        let mut b = opted(subjects, org, names);
        b.caller.judge = judge;
        b
    }

    /// A call of the tool `tool`.
    fn call_named(index: usize, tool: &str, args: &str) -> Subject {
        Subject::Call {
            index,
            invocation: ToolInvocation::new(tool, ToolInput::Json(args.to_owned()), Declared::Yes),
            schema: None,
        }
    }

    /// A built-in stage that gives fixed findings per subject and no hosts.
    struct FixedStage(Vec<Vec<Finding>>);

    impl BuiltInStage for FixedStage {
        fn run(&self, batch: &DetectBatch) -> PipelineOutput {
            PipelineOutput {
                findings: self.0.clone(),
                hosts: vec![None; batch.subjects.len()],
                ..PipelineOutput::default()
            }
        }
    }

    /// The built-in finding `kind` (of its own detector) at `severity`.
    fn built(kind: &str, severity: Severity) -> Finding {
        Finding::new(kind, kind, severity, "")
    }

    /// A detector that sleeps, then gives `found` for every subject.
    struct SlowFound(&'static str, Duration, Vec<Finding>);

    #[async_trait::async_trait]
    impl Detector for SlowFound {
        fn name(&self) -> &str {
            self.0
        }
        async fn detect(&self, batch: Arc<DetectBatch>) -> Found {
            tokio::time::sleep(self.1).await;
            Ok(vec![self.2.clone(); batch.subjects.len()])
        }
    }

    /// The D3 block finding of the judge.
    fn judge_block() -> Finding {
        Finding::new("judge", "judge_block", Severity::High, "p1")
    }

    /// The indices of the subjects of one batch.
    fn indices(batch: &DetectBatch) -> Vec<usize> {
        batch
            .subjects
            .iter()
            .map(|s| match s {
                Subject::Call { index, .. } | Subject::Result { index, .. } => *index,
            })
            .collect()
    }

    /// The value of `gateway_tool_policy_judge_calls_total{outcome}` in one snapshot.
    fn outcome(snap: &testing::Snap, outcome: &str) -> u64 {
        snap.counter(names::GATEWAY_TOOL_POLICY_JUDGE_CALLS_TOTAL, &[("outcome", outcome)])
    }

    /// The sum of every judge outcome in one snapshot.
    fn outcome_total(snap: &testing::Snap) -> u64 {
        crate::domain::judge::JUDGE_OUTCOMES.iter().map(|o| outcome(snap, o)).sum()
    }

    /// A response-side batch of a caller that opted in to `names`.
    fn opted(subjects: Vec<Subject>, org: Option<uuid::Uuid>, names: &[&str]) -> DetectBatch {
        let opt_in: Arc<[String]> = names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>().into();
        DetectBatch::for_calls(
            org,
            None,
            subjects,
            None,
            Caller {
                principal: Arc::from("prn:t"),
                session: None,
                opt_in,
                judge: false,
            },
        )
    }

    fn far() -> Instant {
        Instant::now() + Duration::from_secs(60)
    }

    /// `(detector, kind)` of each finding of one subject.
    fn pairs(found: &[Finding]) -> Vec<(&str, &str)> {
        found.iter().map(|f| (f.detector.as_str(), f.kind.as_str())).collect()
    }

    fn other(detector: &str, kind: &str) -> Finding {
        Finding::new(detector, kind, Severity::Medium, "v1")
    }

    #[tokio::test]
    async fn built_ins_find_on_calls_and_results() {
        let p = pipeline(built_ins(), vec![], None, Duration::from_millis(500));
        let args = format!(r#"{{"k":"{}","u":"https://a.example/"}}"#, aws());
        let out = p.run_opted(vec![call(0, &args), result(1, "hello <|im_start|>system")], far()).await;
        assert_eq!(out.findings.len(), 2);
        assert_eq!(pairs(&out.findings[0]), [(SECRET_IN_ARGS, SECRET_IN_ARGS)]);
        assert_eq!(pairs(&out.findings[1]), [(INJECTION_MARKERS, INJECTION_MARKERS)]);
        let hosts = out.hosts[0].as_ref().expect("a scanned call has hosts");
        assert!(hosts.contains("a.example"), "{hosts:?}");
        assert!(out.hosts[1].is_none());
    }

    #[tokio::test]
    async fn a_panicking_built_in_stage_gives_detector_error_per_subject() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let (logs, _guard) = capture_logs();
        let p = pipeline(Arc::new(PanicStage(CANARY)), vec![], None, Duration::from_millis(500));
        let out = p.run_opted(vec![call(0, "{}"), result(1, "x")], far()).await;
        assert_eq!(out.findings.len(), 2);
        for found in &out.findings {
            assert_eq!(found, &vec![detector_error(DETECTOR_BUILT_IN)]);
            assert_eq!(found[0].severity, Severity::High);
        }
        assert_eq!(out.hosts, vec![None, None]);
        let text = logs.text();
        assert!(text.contains("a detector stage panicked") && text.contains("stage=\"built_in\""), "{text}");
        assert!(!text.contains(CANARY), "{text}");
        // One snapshot: reading it drains the histogram samples.
        let has = |key: &metrics::Key, k: &str, v: &str| key.labels().any(|l| l.key() == k && l.value() == v);
        // The check is not vacuous: the stage that panicked still gives one sample.
        let mut samples = 0;
        for (key, _, _, value) in snapshotter.snapshot().into_vec() {
            let key = key.key();
            assert!(!key.name().contains(CANARY) && key.labels().all(|l| !l.value().contains(CANARY)), "{key:?}");
            if key.name() == names::GATEWAY_TOOL_POLICY_DETECTOR_SECONDS
                && has(key, "side", "response")
                && has(key, "stage", "built_in")
                && let metrics_util::debugging::DebugValue::Histogram(h) = value
            {
                samples += h.len();
            }
        }
        assert_eq!(samples, 1);
    }

    #[tokio::test]
    async fn a_panicking_webhook_or_judge_gives_its_named_detector_error() {
        let (logs, _guard) = capture_logs();
        let fixed: Arc<dyn Detector> = Arc::new(FixedDetector("hook_fixed", vec![other("hook_fixed", "fixed_kind")]));
        let panicking: Arc<dyn Detector> = Arc::new(PanicDetector("hook_panic", CANARY));
        let judge: Arc<dyn Detector> = Arc::new(PanicDetector("judge", CANARY));
        let p = pipeline(built_ins(), vec![panicking, fixed], Some(wide(stage(judge, 500, &[]))), Duration::from_millis(500));
        let out = p.run_judged(vec![call(0, "{}"), result(1, "x"), call(2, "{}")], far()).await;
        let want = [("hook_panic", DETECTOR_ERROR), ("hook_fixed", "fixed_kind"), ("judge", DETECTOR_ERROR)];
        assert_eq!(pairs(&out.findings[0]), want);
        assert_eq!(pairs(&out.findings[1]), Vec::<(&str, &str)>::new());
        assert_eq!(pairs(&out.findings[2]), want);
        let text = logs.text();
        assert!(text.contains("stage=\"webhook\"") && text.contains("stage=\"judge\""), "{text}");
        assert!(!text.contains(CANARY), "{text}");
    }

    /// A built-in stage that gives no output, whatever the batch.
    struct EmptyStage;

    impl BuiltInStage for EmptyStage {
        fn run(&self, _batch: &DetectBatch) -> PipelineOutput {
            PipelineOutput::default()
        }
    }

    #[tokio::test]
    async fn a_built_in_stage_of_the_wrong_shape_gives_detector_error() {
        let p = pipeline(Arc::new(EmptyStage), vec![], None, Duration::from_millis(500));
        let out = p.run_opted(vec![call(0, "{}")], far()).await;
        assert_eq!(out.findings, vec![vec![detector_error(DETECTOR_BUILT_IN)]]);
        assert_eq!(out.hosts, vec![None]);
    }

    #[tokio::test]
    async fn an_erroring_detector_gives_its_named_detector_error() {
        let p = pipeline(built_ins(), vec![Arc::new(ErrDetector("hook_a"))], None, Duration::from_millis(500));
        let out = p.run_opted(vec![call(0, "{}"), call(1, "{}")], far()).await;
        assert_eq!(out.findings, vec![vec![failure_finding("hook_a", Severity::High, WebhookFailure::Error)]; 2]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_webhook_is_cut_at_the_deadline() {
        let fast: Arc<dyn Detector> = Arc::new(FixedDetector("hook_fast", vec![other("hook_fast", "fast_kind")]));
        let slow: Arc<dyn Detector> = Arc::new(SlowDetector("hook_slow", Duration::from_secs(10)));
        let p = pipeline(built_ins(), vec![fast, slow], None, Duration::from_millis(500));
        let start = Instant::now();
        let out = p.run_opted(vec![call(0, "{}")], far()).await;
        assert_eq!(start.elapsed(), Duration::from_millis(500));
        assert_eq!(pairs(&out.findings[0]), [("hook_fast", "fast_kind"), ("hook_slow", DETECTOR_ERROR)]);
        assert_eq!(out.findings[0][1], failure_finding("hook_slow", Severity::High, WebhookFailure::Deadline));
    }

    /// The samples of the stage timer of `stage`, side `response`. One snapshot drains them.
    fn stage_samples(snapshotter: &metrics_util::debugging::Snapshotter, stage: &str) -> Vec<f64> {
        let mut found = Vec::new();
        for (key, _, _, value) in snapshotter.snapshot().into_vec() {
            let key = key.key();
            let has = |k: &str, v: &str| key.labels().any(|l| l.key() == k && l.value() == v);
            if key.name() == names::GATEWAY_TOOL_POLICY_DETECTOR_SECONDS
                && has("side", "response")
                && has("stage", stage)
                && let metrics_util::debugging::DebugValue::Histogram(h) = value
            {
                found.extend(h.iter().map(|v| v.into_inner()));
            }
        }
        found
    }

    fn near_deadline(samples: &[f64]) -> bool {
        samples.len() == 1 && (0.49..0.6).contains(&samples[0])
    }

    /// A webhook that the deadline stops still gives one sample of about the timeout.
    #[tokio::test(start_paused = true)]
    async fn a_webhook_cut_at_the_deadline_still_gives_a_sample() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let slow: Arc<dyn Detector> = Arc::new(SlowDetector("hook_slow", Duration::from_secs(10)));
        let p = pipeline(built_ins(), vec![slow], None, Duration::from_millis(500));
        p.run_opted(vec![call(0, "{}")], far()).await;
        let samples = stage_samples(&snapshotter, "webhook");
        assert!(near_deadline(&samples), "{samples:?}");
    }

    /// The samples of the stage timer, side `response`, of each of `stages`, from one snapshot.
    fn samples_of(snapshotter: &metrics_util::debugging::Snapshotter, stages: &[&str]) -> Vec<Vec<f64>> {
        let mut found = vec![Vec::new(); stages.len()];
        for (key, _, _, value) in snapshotter.snapshot().into_vec() {
            let key = key.key();
            let has = |k: &str, v: &str| key.labels().any(|l| l.key() == k && l.value() == v);
            if key.name() != names::GATEWAY_TOOL_POLICY_DETECTOR_SECONDS || !has("side", "response") {
                continue;
            }
            for (i, stage) in stages.iter().enumerate() {
                if has("stage", stage)
                    && let metrics_util::debugging::DebugValue::Histogram(h) = &value
                {
                    found[i].extend(h.iter().map(|v| v.into_inner()));
                }
            }
        }
        found
    }

    /// A judge that runs to its cut gives one sample. A judge after slow webhooks still starts,
    /// because it has its own budget (D6), so it also gives one sample.
    #[tokio::test(start_paused = true)]
    async fn a_judge_at_its_cut_gives_a_sample_also_after_slow_webhooks() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let judge: Arc<dyn Detector> = Arc::new(SlowDetector("judge", Duration::from_secs(10)));
        let p = pipeline(built_ins(), vec![], Some(stage(judge, 500, &["t"])), Duration::from_millis(500));
        p.run_judged(vec![call(0, "{}")], far()).await;
        let samples = stage_samples(&snapshotter, "judge");
        assert!(near_deadline(&samples), "{samples:?}");
        // The webhook uses its whole budget. Its failure severity is low, so the call is selected.
        let slow: Arc<dyn Detector> = Arc::new(SeveritySlowDetector("hook_slow", Duration::from_secs(10), Severity::Low));
        let judge: Arc<dyn Detector> = Arc::new(SlowDetector("judge", Duration::from_secs(10)));
        let p = pipeline(built_ins(), vec![slow], Some(stage(judge, 500, &[])), Duration::from_millis(500));
        p.run_judged(vec![call(0, "{}")], far()).await;
        let [hook, judge]: [Vec<f64>; 2] = samples_of(&snapshotter, &["webhook", "judge"]).try_into().expect("two stages");
        assert!(near_deadline(&hook), "{hook:?}");
        assert!(near_deadline(&judge), "the judge started after the webhooks: {judge:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn the_earlier_deadline_wins() {
        let slow: Arc<dyn Detector> = Arc::new(SlowDetector("hook_slow", Duration::from_secs(10)));
        let p = pipeline(built_ins(), vec![slow], None, Duration::from_millis(500));
        let start = Instant::now();
        let out = p.run_opted(vec![call(0, "{}")], start + Duration::from_millis(100)).await;
        assert_eq!(start.elapsed(), Duration::from_millis(100));
        assert_eq!(out.findings, vec![vec![failure_finding("hook_slow", Severity::High, WebhookFailure::Deadline)]]);
    }

    /// D6: the webhooks use their whole budget, and the judge still runs with its own. A judge over
    /// its own budget gives `detector_error` version `deadline`.
    #[tokio::test(start_paused = true)]
    async fn a_judge_after_slow_webhooks_still_runs_and_over_its_own_budget_gives_deadline() {
        let slow = || -> Arc<dyn Detector> { Arc::new(SeveritySlowDetector("hook_slow", Duration::from_secs(10), Severity::Low)) };
        let judge = RecordingDetector::new("judge", vec![]);
        let p = pipeline(built_ins(), vec![slow()], Some(stage(judge.clone() as Arc<dyn Detector>, 1000, &[])), Duration::from_millis(500));
        p.run_judged(vec![call(0, "{}")], far()).await;
        assert_eq!(judge.batches().len(), 1, "the judge started after the slow webhook");
        let late: Arc<dyn Detector> = Arc::new(SlowDetector("judge", Duration::from_secs(2)));
        let p = pipeline(built_ins(), vec![slow()], Some(stage(late, 1000, &[])), Duration::from_millis(500));
        let start = Instant::now();
        let out = p.run_judged(vec![call(0, "{}")], far()).await;
        assert_eq!(start.elapsed(), Duration::from_millis(1500));
        assert_eq!(
            out.findings[0],
            vec![
                failure_finding("hook_slow", Severity::Low, WebhookFailure::Deadline),
                failure_finding("judge", Severity::High, WebhookFailure::Deadline)
            ]
        );
    }

    #[tokio::test]
    async fn webhooks_get_call_subjects_only() {
        let hook = RecordingDetector::new("hook_a", vec![other("hook_a", "hook_kind")]);
        let judge = RecordingDetector::new("judge", vec![judge_block()]);
        let p = pipeline(
            built_ins(),
            vec![hook.clone() as Arc<dyn Detector>],
            Some(wide(stage(judge.clone() as Arc<dyn Detector>, 500, &[]))),
            Duration::from_millis(500),
        );
        let secret = format!(r#"{{"k":"{}"}}"#, aws());
        let out = p.run_judged(vec![call(0, &secret), result(1, "result text <|im_start|>"), call(2, "{}")], far()).await;
        for got in [hook.batches(), judge.batches()] {
            assert_eq!(got.len(), 1);
            let subjects = &got[0].subjects;
            assert!(subjects.iter().all(Subject::is_call), "{subjects:?}");
            let indices: Vec<usize> = subjects
                .iter()
                .map(|s| match s {
                    Subject::Call { index, .. } | Subject::Result { index, .. } => *index,
                })
                .collect();
            assert_eq!(indices, [0, 2]);
        }
        assert!(hook.batches()[0].earlier.is_empty());
        let earlier = &judge.batches()[0].earlier;
        assert_eq!(
            earlier.iter().map(|e| pairs(e)).collect::<Vec<_>>(),
            [vec![(SECRET_IN_ARGS, SECRET_IN_ARGS), ("hook_a", "hook_kind")], vec![("hook_a", "hook_kind")]]
        );
        assert_eq!(pairs(&out.findings[0]), [(SECRET_IN_ARGS, SECRET_IN_ARGS), ("hook_a", "hook_kind"), ("judge", "judge_block")]);
        assert_eq!(pairs(&out.findings[1]), [(INJECTION_MARKERS, INJECTION_MARKERS)], "a result gets no webhook or judge finding");
        assert_eq!(pairs(&out.findings[2]), [("hook_a", "hook_kind"), ("judge", "judge_block")]);
        // The stage of each finding travels with it, in the shape of the findings.
        use crate::domain::detectors::Stage;
        assert_eq!(
            out.stages,
            [vec![Stage::BuiltIn, Stage::Webhook, Stage::Judge], vec![Stage::BuiltIn], vec![Stage::Webhook, Stage::Judge]]
        );
    }

    #[tokio::test]
    async fn a_batch_with_no_call_does_not_reach_the_webhooks() {
        let hook = RecordingDetector::new("hook_a", vec![]);
        let p = pipeline(built_ins(), vec![hook.clone() as Arc<dyn Detector>], None, Duration::from_millis(500));
        let out = p.run_opted(vec![result(0, "plain")], far()).await;
        assert_eq!(out.findings, vec![Vec::<Finding>::new()]);
        assert!(hook.batches().is_empty());
    }

    #[tokio::test]
    async fn a_bad_kind_or_an_unknown_detector_name_is_replaced() {
        let long = "k".repeat(65);
        let bad = [
            other("hook_a", "Bad-Kind"),
            other("hook_a", &long),
            other("hook_a", ""),
            other("hook_a", "a,b"),
            other("hook_a", "a:b"),
            other("hook_a", "a\nb"),
            other("hook_a", &format!("sk_{}", aws())),
            other("hook_a", "k\u{e9}"),
            other("nobody", "fine_kind"),
            other("kernel", "fine_kind"),
        ];
        for one in &bad {
            let p = pipeline(built_ins(), vec![Arc::new(FixedDetector("hook_a", vec![one.clone()]))], None, Duration::from_millis(500));
            let out = p.run_opted(vec![call(0, "{}")], far()).await;
            assert_eq!(out.findings, vec![vec![failure_finding("hook_a", Severity::High, WebhookFailure::Check)]], "{one:?}");
        }
        let mut all = bad.to_vec();
        all.push(other("hook_a", "fine_kind"));
        all.push(other("hook_a", &"k".repeat(64)));
        let p = pipeline(built_ins(), vec![Arc::new(FixedDetector("hook_a", all))], None, Duration::from_millis(500));
        let out = p.run_opted(vec![call(0, "{}")], far()).await;
        let long64 = "k".repeat(64);
        assert_eq!(
            pairs(&out.findings[0]),
            [("hook_a", "fine_kind"), ("hook_a", long64.as_str()), ("hook_a", DETECTOR_ERROR)],
            "one detector_error for all bad findings"
        );
        assert_eq!(out.findings[0][2].version, "check");
    }

    #[test]
    fn the_known_detector_names() {
        let p = pipeline(built_ins(), vec![Arc::new(ErrDetector("hook_a"))], None, Duration::from_millis(500));
        for name in ["kernel", "built_in", "undeclared_tool", "invalid_args", "unseen_host", "secret_in_args", "injection_markers", "hook_a"] {
            assert!(p.known_detector(name), "{name}");
        }
        for name in ["nobody", "judge", "webhook", "", "Kernel"] {
            assert!(!p.known_detector(name), "{name}");
        }
        let with_judge = pipeline(built_ins(), vec![], Some(stage(Arc::new(ErrDetector("judge")), 500, &[])), Duration::from_millis(500));
        assert!(with_judge.known_detector("judge"));
        assert_eq!(format!("{with_judge:?}"), "DetectorPipeline { webhooks: 0, judge: true, timeout: 500ms }");
    }

    #[test]
    fn the_run_future_is_send() {
        fn send<T: Send>(_: &T) {}
        let p = pipeline(built_ins(), vec![], None, Duration::from_millis(500));
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        let _enter = rt.enter();
        let fut = p.run_opted(vec![], Instant::now());
        send(&fut);
    }

    #[tokio::test]
    async fn a_webhook_finding_under_a_built_in_kind_is_replaced() {
        let hook: Arc<dyn Detector> = Arc::new(DeclaredDetector {
            name: "hook_a",
            kinds: ["pii_email".to_owned()].into(),
            severity: Severity::Low,
            found: vec![Finding::new("hook_a", SECRET_IN_ARGS, Severity::Low, "h1")],
        });
        let p = pipeline(built_ins(), vec![hook], None, Duration::from_millis(500));
        let args = format!(r#"{{"k":"{}"}}"#, aws());
        let out = p.run_opted(vec![call(0, &args)], far()).await;
        assert_eq!(out.findings[0], vec![out.findings[0][0].clone(), failure_finding("hook_a", Severity::Low, WebhookFailure::Check)]);
        assert_eq!(pairs(&out.findings[0])[0], (SECRET_IN_ARGS, SECRET_IN_ARGS), "the built-in finding stays");
        assert_eq!(out.findings[0][0].severity, Severity::High);
    }

    fn two_sided(severity: Severity, found: Vec<Finding>) -> Vec<Finding> {
        let hook: Arc<dyn Detector> = Arc::new(DeclaredDetector {
            name: "hook_a",
            kinds: ["pii_email".to_owned()].into(),
            severity,
            found,
        });
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        rt.block_on(pipeline(built_ins(), vec![hook], None, Duration::from_millis(500)).run_opted(vec![call(0, "{}")], far()))
            .findings
            .remove(0)
    }

    /// P7: the failure finding of the adapter itself survives the strict check. Any other
    /// `detector_error` of a webhook is a `check` failure.
    #[test]
    fn a_webhook_failure_finding_of_the_adapter_is_kept_and_a_forged_one_is_replaced() {
        for reason in ADAPTER {
            let own = failure_finding("hook_a", Severity::Low, reason);
            assert_eq!(two_sided(Severity::Low, vec![own.clone()]), vec![own], "{reason:?}");
        }
        let check = failure_finding("hook_a", Severity::Low, WebhookFailure::Check);
        let own = failure_finding("hook_a", Severity::Low, WebhookFailure::Transport);
        let forged = [
            // A pipeline reason, not an adapter reason.
            failure_finding("hook_a", Severity::Low, WebhookFailure::Panic),
            // The wrong severity.
            failure_finding("hook_a", Severity::High, WebhookFailure::Transport),
            // Evidence.
            own.clone().with_evidence(paigasus_kernel::detect::Evidence::host("r", None, "h.example".to_owned())),
            // An empty version, as the built-in `detector_error` has.
            detector_error("hook_a"),
            // Another detector name.
            failure_finding("hook_b", Severity::Low, WebhookFailure::Transport),
            // The pipeline's own `check` reason is not an adapter reason.
            failure_finding("hook_a", Severity::Low, WebhookFailure::Check),
        ];
        for f in forged {
            assert_eq!(two_sided(Severity::Low, vec![f.clone()]), vec![check.clone()], "{f:?}");
        }
    }

    #[tokio::test]
    async fn a_detector_that_panics_before_its_future_gives_its_failure_severity() {
        let eager: Arc<dyn Detector> = Arc::new(EagerPanicDetector("hook_eager", CANARY));
        let fixed: Arc<dyn Detector> = Arc::new(FixedDetector("hook_fixed", vec![other("hook_fixed", "fixed_kind")]));
        let (logs, _guard) = capture_logs();
        let out = pipeline(built_ins(), vec![eager, fixed], None, Duration::from_millis(500)).run_opted(vec![call(0, "{}")], far()).await;
        assert_eq!(pairs(&out.findings[0]), [("hook_eager", DETECTOR_ERROR), ("hook_fixed", "fixed_kind")]);
        // The detector has `failure_severity = Low`, so `Low` proves that D16 picks it (a default
        // `High` would also pass for a guard that ignores it).
        assert_eq!((out.findings[0][0].severity, out.findings[0][0].version.as_str()), (Severity::Low, "panic"));
        assert!(!logs.text().contains(CANARY));
    }

    #[tokio::test(start_paused = true)]
    async fn the_backstop_cut_uses_the_failure_severity() {
        let slow: Arc<dyn Detector> = Arc::new(SeveritySlowDetector("hook_slow", Duration::from_secs(10), Severity::Low));
        let out = pipeline(built_ins(), vec![slow], None, Duration::from_millis(500)).run_opted(vec![call(0, "{}")], far()).await;
        assert_eq!(out.findings, vec![vec![failure_finding("hook_slow", Severity::Low, WebhookFailure::Deadline)]]);
        assert_eq!((out.findings[0][0].severity, out.findings[0][0].version.as_str()), (Severity::Low, "deadline"));
    }

    #[tokio::test(start_paused = true)]
    async fn an_adapter_that_honours_the_deadline_returns_per_call_results() {
        let d: Arc<dyn Detector> = Arc::new(DeadlineDetector { name: "hook_dl", answered: 2 });
        let start = Instant::now();
        let out = pipeline(built_ins(), vec![d], None, Duration::from_millis(500))
            .run_opted(vec![call(0, "{}"), call(1, "{}"), call(2, "{}")], far())
            .await;
        assert_eq!(out.findings[0].iter().map(|f| f.version.as_str()).collect::<Vec<_>>(), ["ok"]);
        assert_eq!(out.findings[1].iter().map(|f| f.version.as_str()).collect::<Vec<_>>(), ["ok"]);
        assert_eq!(pairs(&out.findings[2]), [("hook_dl", DETECTOR_ERROR)]);
        assert_eq!(out.findings[2][0].version, "deadline");
        // The detector returned 10 ms before the cut, so the pipeline backstop did not fire.
        assert_eq!(start.elapsed(), Duration::from_millis(490));
    }

    /// The webhook batch has the webhook cut and the bodies. The judge batch has the judge cut
    /// (the end of the webhook stage + the judge budget, D6), the selected subjects only and no
    /// bodies (its subjects are a subset).
    #[tokio::test(start_paused = true)]
    async fn each_rebuild_keeps_the_caller_the_deadline_and_the_bodies() {
        let hook = RecordingDetector::new("hook_a", vec![]);
        let slow: Arc<dyn Detector> = Arc::new(SeveritySlowDetector("hook_slow", Duration::from_secs(10), Severity::Low));
        let judge = RecordingDetector::new("judge", vec![]);
        let secret = format!(r#"{{"k":"{}"}}"#, aws());
        let mut source = judged(vec![call(0, "{}"), call(1, &secret)], Some(org_a()), &["hook_a", "hook_slow"], true);
        source.caller.principal = Arc::from("prn:x");
        source.caller.session = Some(uuid::Uuid::nil());
        // The pipeline builds the bodies itself: a body that the caller put in is replaced.
        source.webhook_bodies = Some(Arc::from(vec![Some(bytes::Bytes::from_static(b"stale"))]));
        let expected = call_body(&source, &source.subjects[0], &[]).expect("a call has a body");
        let start = Instant::now();
        let p = pipeline(
            built_ins(),
            vec![hook.clone() as Arc<dyn Detector>, slow],
            Some(stage(judge.clone() as Arc<dyn Detector>, 1000, &[])),
            Duration::from_millis(500),
        );
        p.run(source, far()).await;
        let webhook_cut = start + Duration::from_millis(500);
        let (hooks, judges) = (hook.batches(), judge.batches());
        assert_eq!((hooks.len(), judges.len()), (1, 1));
        for got in [&hooks[0], &judges[0]] {
            assert_eq!((got.caller.principal.as_ref(), got.caller.session, got.caller.judge), ("prn:x", Some(uuid::Uuid::nil()), true));
        }
        assert_eq!(hooks[0].deadline, webhook_cut);
        assert_eq!(judges[0].deadline, webhook_cut + Duration::from_millis(1000));
        // Call 0 has the low failure finding of the slow webhook: selected. Call 1 also has the high
        // `secret_in_args`: not selected.
        assert_eq!(indices(&hooks[0]), [0, 1]);
        assert_eq!(indices(&judges[0]), [0]);
        assert_eq!(judges[0].earlier, vec![vec![failure_finding("hook_slow", Severity::Low, WebhookFailure::Deadline)]]);
        let bodies = hooks[0].webhook_bodies.clone().expect("bodies");
        assert_eq!(bodies.len(), 2);
        assert_eq!(bodies[0], Some(expected));
        assert!(judges[0].webhook_bodies.is_none(), "the judge sends no webhook body");
    }

    #[tokio::test]
    async fn a_webhook_failure_counts_its_provider_and_reason() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let p = pipeline(built_ins(), vec![Arc::new(ErrDetector("hook_a"))], None, Duration::from_millis(500));
        p.run_opted(vec![call(0, "{}"), call(1, "{}")], far()).await;
        let mut count = 0;
        let mut series = 0;
        for (key, _, _, value) in snapshotter.snapshot().into_vec() {
            let key = key.key();
            if key.name() != names::GATEWAY_TOOL_POLICY_WEBHOOK_FAILURES_TOTAL {
                continue;
            }
            series += 1;
            let has = |k: &str, v: &str| key.labels().any(|l| l.key() == k && l.value() == v);
            assert!(has("provider", "hook_a") && has("reason", "error") && key.labels().count() == 2, "{key:?}");
            if let metrics_util::debugging::DebugValue::Counter(c) = value {
                count += c;
            }
        }
        assert_eq!((series, count), (1, 2));
    }

    #[tokio::test]
    async fn a_strict_check_replaces_a_finding_under_another_name_a_built_in_kind_or_an_undeclared_kind() {
        let bad = [
            Finding::new("kernel", "pii_email", Severity::Medium, "v1"),
            Finding::new("hook_a", SECRET_IN_ARGS, Severity::Medium, "v1"),
            Finding::new("hook_a", "pii_iban", Severity::Medium, "v1"),
            Finding::new("hook_a", "pii_email", Severity::Medium, "V1!"),
            Finding::new("hook_a", "pii_email", Severity::Medium, "v".repeat(33)),
        ];
        for bad in bad {
            let d = DeclaredDetector {
                name: "hook_a",
                kinds: ["pii_email".to_owned()].into(),
                severity: Severity::Low,
                found: vec![bad.clone()],
            };
            let out = pipeline(built_ins(), vec![Arc::new(d)], None, Duration::from_millis(500)).run_opted(vec![call(0, "{}")], far()).await;
            assert_eq!(out.findings[0], vec![failure_finding("hook_a", Severity::Low, WebhookFailure::Check)], "{bad:?}");
        }
    }

    /// The judge stage keeps only the D3 block finding and its own failure findings (PD2). Any other
    /// finding is dropped, and the drops of one call give one `shape` failure finding.
    #[tokio::test]
    async fn a_judge_finding_is_checked() {
        let run = |found: Vec<Finding>| async move {
            let judge: Arc<dyn Detector> = Arc::new(FixedDetector("judge", found));
            pipeline(built_ins(), vec![], Some(stage(judge, 500, &["t"])), Duration::from_millis(500))
                .run_judged(vec![call(0, "{}")], far())
                .await
                .findings
                .remove(0)
        };
        let shape = failure_finding("judge", Severity::High, WebhookFailure::Shape);
        let replaced = [
            Finding::new("judge", "fine_kind", Severity::Medium, "v1"),
            Finding::new("judge", "judge_block", Severity::Medium, "p1"),
            Finding::new("judge", "judge_block", Severity::High, "p2"),
            Finding::new("kernel", "judge_block", Severity::High, "p1"),
            Finding::new("judge", "judge_block", Severity::High, "V1!"),
            Finding::new("judge", DETECTOR_ERROR, Severity::High, "check"),
            Finding::new("judge", DETECTOR_ERROR, Severity::High, "error"),
            Finding::new("judge", DETECTOR_ERROR, Severity::High, ""),
            Finding::new("hook_a", DETECTOR_ERROR, Severity::High, "deadline"),
        ];
        for bad in replaced {
            assert_eq!(run(vec![bad.clone()]).await, vec![shape.clone()], "{bad:?}");
        }
        assert_eq!(run(vec![judge_block()]).await, vec![judge_block()], "the D3 finding stays");
        let mut kept: Vec<String> = crate::domain::judge::JudgeFailure::ALL.iter().map(|f| f.as_str().to_owned()).collect();
        kept.push("panic".to_owned());
        for version in kept {
            let own = Finding::new("judge", DETECTOR_ERROR, Severity::Low, version.as_str());
            assert_eq!(run(vec![own.clone()]).await, vec![own], "{version}");
        }
        // Two bad findings and a good one: the good one stays, the two give one `shape`.
        let mixed = vec![
            Finding::new("judge", "fine_kind", Severity::Low, "v1"),
            judge_block(),
            Finding::new("judge", "Bad-Kind", Severity::Low, "v1"),
        ];
        assert_eq!(run(mixed).await, vec![judge_block(), shape]);
    }

    /// A `shape` that the check makes counts once per call (PD17).
    #[tokio::test]
    async fn a_dropped_judge_finding_counts_shape_once_per_call() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let judge: Arc<dyn Detector> = Arc::new(FixedDetector("judge", vec![other("judge", "fine_kind"), other("judge", "also_bad")]));
        pipeline(built_ins(), vec![], Some(stage(judge, 500, &["t"])), Duration::from_millis(500))
            .run_judged(vec![call(0, "{}"), call(1, "{}")], far())
            .await;
        let snap = testing::Snap::take(&snapshotter);
        assert_eq!((outcome(&snap, "shape"), outcome_total(&snap)), (2, 2));
    }

    /// The `check` reason counts once for a webhook bad finding, with its provider, and never for the judge.
    #[tokio::test]
    async fn a_check_failure_counts_once_for_a_webhook_and_not_for_the_judge() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let hook: Arc<dyn Detector> = Arc::new(FixedDetector("hook_a", vec![other("hook_a", "fine_kind"), other("hook_a", "Bad-Kind"), other("hook_a", "also bad")]));
        let judge: Arc<dyn Detector> = Arc::new(FixedDetector("judge", vec![other("judge", "Bad-Kind")]));
        let out = pipeline(built_ins(), vec![hook], Some(wide(stage(judge, 500, &[]))), Duration::from_millis(500))
            .run_judged(vec![call(0, "{}")], far())
            .await;
        assert_eq!(out.findings[0].last(), Some(&failure_finding("judge", Severity::High, WebhookFailure::Shape)), "the judge ran");
        let mut series = Vec::new();
        for (key, _, _, value) in snapshotter.snapshot().into_vec() {
            let key = key.key();
            if key.name() == names::GATEWAY_TOOL_POLICY_WEBHOOK_FAILURES_TOTAL
                && let metrics_util::debugging::DebugValue::Counter(c) = value
            {
                let label = |k: &str| key.labels().find(|l| l.key() == k).map(|l| l.value().to_owned()).unwrap_or_default();
                series.push((label("provider"), label("reason"), c));
            }
        }
        assert_eq!(series, vec![("hook_a".to_owned(), "check".to_owned(), 1)]);
    }

    fn org_a() -> uuid::Uuid {
        uuid::Uuid::from_u128(0xa)
    }

    fn org_b() -> uuid::Uuid {
        uuid::Uuid::from_u128(0xb)
    }

    /// The `(provider, reason) -> count` series of the failure counter.
    fn failure_series(snapshotter: &metrics_util::debugging::Snapshotter) -> Vec<(String, String, u64)> {
        let mut series = Vec::new();
        for (key, _, _, value) in snapshotter.snapshot().into_vec() {
            let key = key.key();
            if key.name() == names::GATEWAY_TOOL_POLICY_WEBHOOK_FAILURES_TOTAL
                && let metrics_util::debugging::DebugValue::Counter(c) = value
            {
                let label = |k: &str| key.labels().find(|l| l.key() == k).map(|l| l.value().to_owned()).unwrap_or_default();
                series.push((label("provider"), label("reason"), c));
            }
        }
        series.sort();
        series
    }

    #[tokio::test]
    async fn an_unknown_a_forbidden_and_a_retired_opt_in_each_give_their_reason() {
        use crate::domain::detectors::{OrgScope, WebhookEntry};
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let hook = RecordingDetector::new("acme_dlp", vec![]);
        let registry = WebhookRegistry::new(vec![
            WebhookEntry {
                detector: hook.clone(),
                orgs: OrgScope::Only([org_b()].into()),
                retired: false,
            },
            WebhookEntry {
                detector: Arc::new(DeclaredDetector {
                    name: "old_dlp",
                    kinds: Default::default(),
                    severity: Severity::Low,
                    found: vec![],
                }),
                orgs: OrgScope::All,
                retired: true,
            },
        ]);
        let p = DetectorPipeline::new(built_ins(), registry, None, Duration::from_millis(500));
        let out = p.run(opted(vec![call(0, "{}"), call(1, "{}")], Some(org_a()), &["acme_dlp", "nobody", "old_dlp"]), far()).await;
        for i in 0..2 {
            assert_eq!(
                out.findings[i],
                vec![
                    failure_finding("acme_dlp", Severity::High, WebhookFailure::NotPermitted),
                    failure_finding("nobody", Severity::High, WebhookFailure::UnknownProvider),
                    failure_finding("old_dlp", Severity::Low, WebhookFailure::Retired),
                ]
            );
            assert_eq!(out.stages[i], vec![Stage::Webhook; 3]);
        }
        assert!(hook.batches().is_empty(), "a forbidden provider gets no call (R2)");
        assert_eq!(
            failure_series(&snapshotter),
            vec![
                ("acme_dlp".to_owned(), "not_permitted".to_owned(), 2),
                ("old_dlp".to_owned(), "retired".to_owned(), 2),
                ("unknown".to_owned(), "unknown_provider".to_owned(), 2),
            ]
        );
    }

    /// The scope is checked before `retired`: an org outside a retired provider's scope gets the
    /// High `not_permitted` finding. An org inside the scope gets `retired` at the failure severity.
    #[tokio::test]
    async fn a_retired_provider_gives_not_permitted_outside_its_scope_and_retired_inside() {
        use crate::domain::detectors::{OrgScope, WebhookEntry};
        let registry = WebhookRegistry::new(vec![WebhookEntry {
            detector: Arc::new(DeclaredDetector {
                name: "old_dlp",
                kinds: Default::default(),
                severity: Severity::Low,
                found: vec![],
            }),
            orgs: OrgScope::Only([org_b()].into()),
            retired: true,
        }]);
        assert!(matches!(registry.resolve("old_dlp", Some(org_a())), OptIn::NotPermitted));
        assert!(matches!(registry.resolve("old_dlp", Some(org_b())), OptIn::Retired(_)));
        let p = DetectorPipeline::new(built_ins(), registry, None, Duration::from_millis(500));
        let out = p.run(opted(vec![call(0, "{}")], Some(org_a()), &["old_dlp"]), far()).await;
        assert_eq!(out.findings[0], vec![failure_finding("old_dlp", Severity::High, WebhookFailure::NotPermitted)]);
        let out = p.run(opted(vec![call(0, "{}")], Some(org_b()), &["old_dlp"]), far()).await;
        assert_eq!(out.findings[0], vec![failure_finding("old_dlp", Severity::Low, WebhookFailure::Retired)]);
    }

    #[tokio::test]
    async fn an_org_scope_permits_only_a_listed_org_and_never_a_missing_one() {
        use crate::domain::detectors::{OrgScope, WebhookEntry};
        let hook = RecordingDetector::new("acme_dlp", vec![]);
        let registry = WebhookRegistry::new(vec![WebhookEntry {
            detector: hook.clone(),
            orgs: OrgScope::Only([org_a()].into()),
            retired: false,
        }]);
        assert!(matches!(registry.resolve("acme_dlp", Some(org_a())), OptIn::Run(_)));
        assert!(matches!(registry.resolve("acme_dlp", Some(org_b())), OptIn::NotPermitted));
        assert!(matches!(registry.resolve("acme_dlp", None), OptIn::NotPermitted));
        let shared = WebhookRegistry::from(vec![hook as Arc<dyn Detector>]);
        assert!(matches!(shared.resolve("acme_dlp", None), OptIn::Run(_)));
    }

    #[tokio::test]
    async fn an_invalid_opt_in_name_is_never_a_detector_name_or_a_log_field() {
        let (logs, _guard) = capture_logs();
        let p = pipeline(built_ins(), vec![], None, Duration::from_millis(500));
        let out = p.run(opted(vec![call(0, "{}")], None, &["Bad Name\u{7}"]), far()).await;
        assert_eq!(out.findings[0], vec![failure_finding("webhook", Severity::High, WebhookFailure::UnknownProvider)]);
        assert!(!logs.text().contains("Bad Name"), "{}", logs.text());
    }

    #[tokio::test]
    async fn an_opt_in_that_runs_no_detector_keeps_the_late_time_at_zero() {
        let p = pipeline(built_ins(), vec![], None, Duration::from_millis(500));
        let out = p.run(opted(vec![call(0, "{}")], None, &["nobody"]), far()).await;
        assert_eq!(out.findings[0], vec![failure_finding("nobody", Severity::High, WebhookFailure::UnknownProvider)]);
        assert_eq!(out.late_elapsed, Duration::ZERO);
    }

    #[tokio::test]
    async fn a_registered_webhook_that_is_not_opted_in_gets_no_call() {
        let hook = RecordingDetector::new("hook_a", vec![other("hook_a", "hook_kind")]);
        let p = pipeline(built_ins(), vec![hook.clone() as Arc<dyn Detector>], None, Duration::from_millis(500));
        let out = p.run(batch(vec![call(0, "{}")]), far()).await;
        assert!(hook.batches().is_empty());
        assert_eq!(out.findings, vec![Vec::<Finding>::new()]);
    }

    #[tokio::test]
    async fn a_reserved_opt_in_name_is_never_the_detector_of_the_finding() {
        let p = pipeline(built_ins(), vec![], None, Duration::from_millis(500));
        for name in ["secret_in_args", "kernel", "judge", "other"] {
            let out = p.run(opted(vec![call(0, "{}")], None, &[name]), far()).await;
            assert_eq!(out.findings[0], vec![failure_finding("webhook", Severity::High, WebhookFailure::UnknownProvider)], "{name}");
        }
    }

    #[tokio::test]
    async fn the_bodies_are_built_once_and_shared() {
        let a = RecordingDetector::new("hook_a", vec![]);
        let b = RecordingDetector::new("hook_b", vec![]);
        let p = pipeline(built_ins(), vec![a.clone() as Arc<dyn Detector>, b.clone() as Arc<dyn Detector>], None, Duration::from_millis(500));
        let secret = format!(r#"{{"k":"{}"}}"#, aws());
        let input = opted(vec![call(0, &secret), result(1, "x"), call(2, "{}")], None, &["hook_a", "hook_b"]);
        let out = p.run(input, far()).await;
        let (ba, bb) = (a.batches(), b.batches());
        let (xa, xb) = (ba[0].webhook_bodies.as_ref().expect("bodies"), bb[0].webhook_bodies.as_ref().expect("bodies"));
        assert!(Arc::ptr_eq(xa, xb), "one allocation for every provider");
        assert_eq!(xa.len(), 2, "one body per call subject");
        let probe = opted(vec![], None, &[]);
        for (j, i) in [0usize, 2].into_iter().enumerate() {
            let subject = &ba[0].subjects[j];
            // The body holds the built-in findings of its own call.
            let built: Vec<Finding> = out.findings[i].iter().filter(|f| f.detector == SECRET_IN_ARGS).cloned().collect();
            assert_eq!(xa[j], call_body(&probe, subject, &built), "call {i}");
        }
    }

    // ---- SMA-857 Task 10: the judge stage ---------------------------------------------------------

    use paigasus_gateway_core::{MessageText, TokenCharger};

    use crate::application::detectors::judge::JudgeDetector;
    use crate::application::detectors::judge_cache::JudgeCache;
    use crate::config::JudgeBilling;
    use crate::domain::judge::{Category, JudgeError, JudgeInput, JudgeModel, SendMark, Verdict};
    use crate::domain::limits::SystemClock;

    /// The indices of the subjects that the judge got from one run with the band `select`, one
    /// call of tool `t` per entry of `found` (the built-in findings of that call). `None`: no judge
    /// batch.
    async fn selected(select: JudgeSelect, found: Vec<Vec<Finding>>) -> Option<Vec<usize>> {
        let judge = RecordingDetector::new("judge", vec![]);
        let n = found.len();
        let judge_stage = JudgeStage {
            detector: judge.clone(),
            timeout: Duration::from_millis(500),
            select,
        };
        let p = pipeline(Arc::new(FixedStage(found)), vec![], Some(judge_stage), Duration::from_millis(500));
        p.run_judged((0..n).map(|i| call(i, "{}")).collect(), far()).await;
        let got = judge.batches();
        assert!(got.len() <= 1, "one judge batch per run");
        got.first().map(|b| indices(b))
    }

    fn band(min: Severity, max: Severity, always: &[&str]) -> JudgeSelect {
        JudgeSelect {
            min,
            max,
            always_tools: always.iter().map(|t| (*t).to_owned()).collect(),
        }
    }

    /// § 7.2, D4: the highest earlier severity in `[min, max]`, or no finding above `max` and the
    /// tool in `always_tools` (exact, case-sensitive).
    #[tokio::test]
    async fn the_judge_set_follows_the_band_and_always_tools() {
        let low = || vec![built(INVALID_ARGS, Severity::Low)];
        let medium = || vec![built(UNSEEN_HOST, Severity::Medium)];
        let high = || vec![built(SECRET_IN_ARGS, Severity::High)];
        let default = JudgeSelect::default();
        assert_eq!((default.min, default.max, default.always_tools.len()), (Severity::Low, Severity::Medium, 0));
        // low and medium: selected; high: not; no finding and a tool that is not listed: not.
        assert_eq!(selected(default, vec![low(), medium(), high(), vec![]]).await, Some(vec![0, 1]));
        // No finding and a listed tool: selected. High with a listed tool: not.
        assert_eq!(selected(band(Severity::Low, Severity::Medium, &["t"]), vec![vec![], high()]).await, Some(vec![0]));
        assert_eq!(selected(band(Severity::Low, Severity::Medium, &["T"]), vec![vec![]]).await, None, "the match is case-sensitive");
        assert_eq!(selected(band(Severity::Medium, Severity::Medium, &[]), vec![low(), medium()]).await, Some(vec![1]));
        // The rule on its own.
        let s = band(Severity::Low, Severity::Medium, &["t"]);
        let info = Finding::new(DETECTOR_KERNEL, "unparsed_arguments", Severity::Info, "");
        assert!(s.selects("t", &[]) && !s.selects("u", &[]));
        assert!(s.selects("u", &low()) && !s.selects("t", &high()));
        assert!(!s.selects("u", std::slice::from_ref(&info)), "info is below the band");
        assert!(s.selects("t", &[info]), "below the band, a listed tool still selects");
        assert!(!s.selects("t", &[low(), high()].concat()), "the highest severity decides");
        assert!(!s.selects("t ", &[]) && !s.selects("", &[]), "exact");
    }

    /// SMA-793 § 5.4: with `judge_all`, every call counts as an `always_tools` call. A call with no
    /// finding, or a finding below the band, goes to the judge. A call above `max` still does not.
    /// Without `judge_all`, the band rules stay as they are.
    #[tokio::test]
    async fn judge_all_makes_every_call_an_always_tools_call() {
        async fn selected_all(judge_all: bool, found: Vec<Vec<Finding>>) -> Option<Vec<usize>> {
            let judge = RecordingDetector::new("judge", vec![]);
            let n = found.len();
            let p = pipeline(
                Arc::new(FixedStage(found)),
                vec![],
                Some(stage(judge.clone() as Arc<dyn Detector>, 500, &[])),
                Duration::from_millis(500),
            );
            let mut batch = judged((0..n).map(|i| call(i, "{}")).collect(), Some(org_a()), &[], true);
            batch.judge_all = judge_all;
            p.run(batch, far()).await;
            judge.batches().first().map(|b| indices(b))
        }
        let info = || vec![Finding::new(DETECTOR_KERNEL, "unparsed_arguments", Severity::Info, "")];
        let low = || vec![built(INVALID_ARGS, Severity::Low)];
        let high = || vec![built(SECRET_IN_ARGS, Severity::High)];
        assert_eq!(selected_all(true, vec![vec![], info(), low(), high()]).await, Some(vec![0, 1, 2]));
        assert_eq!(selected_all(false, vec![vec![], info(), low(), high()]).await, Some(vec![2]), "without judge_all the band decides");
        assert!(!DetectBatch::new(Side::Response, None, None, vec![], None).judge_all, "new sets judge_all = false");
        let s = JudgeSelect::default();
        assert!(s.selects_always(&[]) && s.selects_always(&info()) && !s.selects_always(&high()));
    }

    /// D4: when no call is selected, the judge stage does not run: no batch, no timer, no metric,
    /// and the late time stays zero.
    #[tokio::test]
    async fn an_empty_judge_set_runs_no_stage_and_records_no_timer() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let judge = RecordingDetector::new("judge", vec![]);
        let p = pipeline(built_ins(), vec![], Some(stage(judge.clone() as Arc<dyn Detector>, 500, &[])), Duration::from_millis(500));
        let secret = format!(r#"{{"k":"{}"}}"#, aws());
        let out = p.run_judged(vec![call(0, &secret), call(1, "{}")], far()).await;
        assert!(judge.batches().is_empty());
        assert_eq!(out.late_elapsed, Duration::ZERO);
        // One snapshot: the built-in stage gave its sample, the judge gave nothing.
        let mut built_in = 0;
        for (key, _, _, value) in snapshotter.snapshot().into_vec() {
            let key = key.key();
            let stage = key.labels().find(|l| l.key() == "stage").map(|l| l.value().to_owned());
            assert_ne!(key.name(), names::GATEWAY_TOOL_POLICY_JUDGE_CALLS_TOTAL, "{key:?}");
            assert_ne!(stage.as_deref(), Some("judge"), "{key:?}");
            if stage.as_deref() == Some("built_in")
                && let metrics_util::debugging::DebugValue::Histogram(h) = value
            {
                built_in += h.len();
            }
        }
        assert_eq!(built_in, 1, "the snapshot is not empty");
    }

    /// C24, § 6.5, ruling C4: the webhook failure findings (a cut webhook and a `Late::Fail` item)
    /// are in the judge's `earlier`. A low failure finding is in the band, so the call is selected.
    #[tokio::test(start_paused = true)]
    async fn a_webhook_timeout_finding_is_in_the_judges_earlier() {
        use crate::domain::detectors::{OrgScope, WebhookEntry};
        let judge = RecordingDetector::new("judge", vec![]);
        let registry = WebhookRegistry::new(vec![
            WebhookEntry {
                detector: Arc::new(SeveritySlowDetector("hook_slow", Duration::from_secs(10), Severity::Low)),
                orgs: OrgScope::All,
                retired: false,
            },
            WebhookEntry {
                detector: Arc::new(DeclaredDetector {
                    name: "old_dlp",
                    kinds: Default::default(),
                    severity: Severity::Low,
                    found: vec![],
                }),
                orgs: OrgScope::All,
                retired: true,
            },
        ]);
        let p = DetectorPipeline::new(built_ins(), registry, Some(stage(judge.clone() as Arc<dyn Detector>, 1000, &[])), Duration::from_millis(500));
        let out = p.run(judged(vec![call(0, "{}")], Some(org_a()), &["hook_slow", "old_dlp"], true), far()).await;
        let got = judge.batches();
        assert_eq!(got.len(), 1, "a low failure finding is in the band");
        let failures = vec![
            failure_finding("hook_slow", Severity::Low, WebhookFailure::Deadline),
            failure_finding("old_dlp", Severity::Low, WebhookFailure::Retired),
        ];
        assert_eq!(got[0].earlier, vec![failures.clone()]);
        // The webhook stage gives the same findings as before (§ 6.5).
        assert_eq!(out.findings[0], failures);
    }

    /// Ruling C4: a high webhook failure finding is above the band, so the call is not selected.
    #[tokio::test(start_paused = true)]
    async fn a_high_webhook_timeout_finding_selects_no_call() {
        let judge = RecordingDetector::new("judge", vec![]);
        let slow: Arc<dyn Detector> = Arc::new(SlowDetector("hook_slow", Duration::from_secs(10)));
        let p = pipeline(built_ins(), vec![slow], Some(stage(judge.clone() as Arc<dyn Detector>, 1000, &["t"])), Duration::from_millis(500));
        let out = p.run_judged(vec![call(0, "{}")], far()).await;
        assert!(judge.batches().is_empty());
        assert_eq!(out.findings[0], vec![failure_finding("hook_slow", Severity::High, WebhookFailure::Deadline)]);
    }

    /// D5: the judge runs only with the opt-in and an org.
    #[tokio::test]
    async fn no_judge_without_the_opt_in_or_without_an_org() {
        let judge = RecordingDetector::new("judge", vec![judge_block()]);
        let p = pipeline(built_ins(), vec![], Some(stage(judge.clone() as Arc<dyn Detector>, 500, &["t"])), Duration::from_millis(500));
        let out = p.run(judged(vec![call(0, "{}")], Some(org_a()), &[], false), far()).await;
        assert_eq!(out.findings, vec![Vec::<Finding>::new()]);
        let out = p.run(judged(vec![call(0, "{}")], None, &[], true), far()).await;
        assert_eq!(out.findings, vec![Vec::<Finding>::new()]);
        assert!(judge.batches().is_empty());
        // The control: with both, the judge runs.
        let out = p.run(judged(vec![call(0, "{}")], Some(org_a()), &[], true), far()).await;
        assert_eq!((judge.batches().len(), out.findings[0].clone()), (1, vec![judge_block()]));
    }

    /// § 6.2, ruling C5: the judge batch gets the message text and the charger of the source batch.
    /// The webhook batch gets neither.
    #[tokio::test]
    async fn the_judge_batch_carries_the_messages_and_the_charger() {
        let hook = RecordingDetector::new("hook_a", vec![]);
        let judge = RecordingDetector::new("judge", vec![]);
        let p = pipeline(
            built_ins(),
            vec![hook.clone() as Arc<dyn Detector>],
            Some(stage(judge.clone() as Arc<dyn Detector>, 500, &["t"])),
            Duration::from_millis(500),
        );
        let text = Arc::new(MessageText {
            system: Arc::from("s"),
            first_user: Arc::from("u"),
            latest_user: None,
            cut: false,
        });
        let charger: Arc<dyn TokenCharger> = testing::ProbeCharger::new();
        let mut source = judged(vec![call(0, "{}")], Some(org_a()), &["hook_a"], true);
        source.messages = Some(Arc::clone(&text));
        source.charger = Some(Arc::clone(&charger));
        p.run(source, far()).await;
        let j = &judge.batches()[0];
        assert!(Arc::ptr_eq(j.messages.as_ref().expect("the text"), &text));
        assert!(j.charger.as_ref().is_some_and(|c| std::ptr::addr_eq(Arc::as_ptr(c), Arc::as_ptr(&charger))));
        let h = &hook.batches()[0];
        assert!(h.messages.is_none() && h.charger.is_none(), "the text and the charger go to the judge only (A4)");
    }

    /// D6: the webhooks use their 500 ms in full, and the judge still has its own 1000 ms.
    #[tokio::test(start_paused = true)]
    async fn slow_webhooks_do_not_shorten_the_judges_budget() {
        let slow: Arc<dyn Detector> = Arc::new(SeveritySlowDetector("hook_slow", Duration::from_secs(10), Severity::Low));
        let judge: Arc<dyn Detector> = Arc::new(SlowFound("judge", Duration::from_millis(900), vec![judge_block()]));
        let p = pipeline(built_ins(), vec![slow], Some(stage(judge, 1000, &[])), Duration::from_millis(500));
        let start = Instant::now();
        let out = p.run_judged(vec![call(0, "{}")], far()).await;
        assert_eq!(start.elapsed(), Duration::from_millis(1400));
        assert_eq!(out.findings[0], vec![failure_finding("hook_slow", Severity::Low, WebhookFailure::Deadline), judge_block()]);
        assert_eq!(out.stages[0], vec![Stage::Webhook, Stage::Judge]);
        assert_eq!(out.late_elapsed, Duration::from_millis(1400));
    }

    /// D6, PD2, PD17: a judge over its own budget gives version `deadline` and counts `deadline`.
    /// The pipeline timeout (500 ms) does not cut the judge.
    #[tokio::test(start_paused = true)]
    async fn a_judge_over_its_budget_gives_deadline() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let judge: Arc<dyn Detector> = Arc::new(SlowDetector("judge", Duration::from_secs(2)));
        let p = pipeline(built_ins(), vec![], Some(stage(judge, 1000, &["t"])), Duration::from_millis(500));
        let start = Instant::now();
        let out = p.run_judged(vec![call(0, "{}")], far()).await;
        assert_eq!(start.elapsed(), Duration::from_millis(1000));
        assert_eq!(out.findings, vec![vec![failure_finding("judge", Severity::High, WebhookFailure::Deadline)]]);
        assert_eq!(out.findings[0][0].version, "deadline");
        let snap = testing::Snap::take(&snapshotter);
        assert_eq!((outcome(&snap, "deadline"), outcome_total(&snap)), (1, 1));
    }

    /// A judge model that sleeps, then allows.
    struct SlowModel(Duration);

    #[async_trait::async_trait]
    impl JudgeModel for SlowModel {
        fn model_id(&self) -> &str {
            "slow-model"
        }
        async fn judge(&self, _input: &JudgeInput, _deadline: Instant, sent: &SendMark) -> Result<Verdict, JudgeError> {
            assert!(sent.mark());
            tokio::time::sleep(self.0).await;
            Ok(Verdict {
                block: false,
                score: 0.1,
                category: Category::Legit,
                usage: None,
            })
        }
    }

    fn text() -> Arc<MessageText> {
        Arc::new(MessageText {
            system: Arc::from("s"),
            first_user: Arc::from("u"),
            latest_user: None,
            cut: false,
        })
    }

    fn real_judge(model: Arc<dyn JudgeModel>) -> Arc<dyn Detector> {
        let cache = JudgeCache::new(100, Duration::from_secs(600), Arc::new(SystemClock));
        Arc::new(JudgeDetector::new(model, cache, JudgeBilling::Operator, Severity::High, 4, 512, 65_536))
    }

    /// Ruling C10: a cut drops the detector future, so the detector counts nothing, and the pipeline
    /// counts `deadline` once per judged call. The outcome total is the number of judged calls.
    #[tokio::test(start_paused = true)]
    async fn a_cut_counts_one_outcome_per_judged_call() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let p = pipeline(
            built_ins(),
            vec![],
            Some(stage(real_judge(Arc::new(SlowModel(Duration::from_secs(5)))), 1000, &["t"])),
            Duration::from_millis(500),
        );
        let secret = format!(r#"{{"k":"{}"}}"#, aws());
        let mut source = judged(vec![call(0, "{}"), call(1, "{}"), call(2, &secret), call(3, "{}")], Some(org_a()), &[], true);
        source.messages = Some(text());
        let out = p.run(source, far()).await;
        for i in [0, 1, 3] {
            assert_eq!(out.findings[i], vec![failure_finding("judge", Severity::High, WebhookFailure::Deadline)], "call {i}");
        }
        let snap = testing::Snap::take(&snapshotter);
        assert_eq!((outcome(&snap, "deadline"), outcome_total(&snap)), (3, 3), "three judged calls, three outcomes");
    }

    /// D6: the hold deadline cuts the webhook stage and the judge stage.
    #[tokio::test(start_paused = true)]
    async fn the_hold_deadline_still_cuts_both() {
        let slow: Arc<dyn Detector> = Arc::new(SeveritySlowDetector("hook_slow", Duration::from_secs(10), Severity::Low));
        let judge: Arc<dyn Detector> = Arc::new(SlowDetector("judge", Duration::from_secs(10)));
        let p = pipeline(built_ins(), vec![slow], Some(stage(judge, 1000, &[])), Duration::from_millis(500));
        let start = Instant::now();
        let out = p.run_judged(vec![call(0, "{}")], start + Duration::from_millis(300)).await;
        assert_eq!(start.elapsed(), Duration::from_millis(300));
        assert_eq!(
            out.findings[0],
            vec![
                failure_finding("hook_slow", Severity::Low, WebhookFailure::Deadline),
                failure_finding("judge", Severity::High, WebhookFailure::Deadline)
            ]
        );
    }

    /// PD2, PD17: a panic gives version `panic` and counts `panicked` once per call.
    #[tokio::test]
    async fn a_panicking_judge_gives_panic_and_counts_panicked() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let (logs, _guard) = capture_logs();
        let judge: Arc<dyn Detector> = Arc::new(PanicDetector("judge", CANARY));
        let p = pipeline(built_ins(), vec![], Some(stage(judge, 500, &["t"])), Duration::from_millis(500));
        let out = p.run_judged(vec![call(0, "{}"), call(1, "{}")], far()).await;
        for found in &out.findings {
            assert_eq!(found, &vec![failure_finding("judge", Severity::High, WebhookFailure::Panic)]);
            assert_eq!(found[0].version, "panic");
        }
        let snap = testing::Snap::take(&snapshotter);
        assert_eq!((outcome(&snap, "panicked"), outcome_total(&snap)), (2, 2));
        assert!(!logs.text().contains(CANARY));
    }

    /// PD11: an opt-in with no judge configured gives each selected call (default band) a
    /// `not_configured` failure finding at `high`, and counts it.
    #[tokio::test]
    async fn an_opt_in_with_no_judge_gives_not_configured() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let found = vec![vec![built(INVALID_ARGS, Severity::Low)], vec![built(SECRET_IN_ARGS, Severity::High)], vec![]];
        let p = pipeline(Arc::new(FixedStage(found.clone())), vec![], None, Duration::from_millis(500));
        let calls = || vec![call(0, "{}"), call(1, "{}"), call(2, "{}")];
        let out = p.run_judged(calls(), far()).await;
        let not_configured = Finding::new("judge", DETECTOR_ERROR, Severity::High, "not_configured");
        assert_eq!(out.findings[0], vec![built(INVALID_ARGS, Severity::Low), not_configured]);
        assert_eq!(out.findings[1..], found[1..], "a high call and a call with no finding are not selected");
        assert_eq!(out.stages[0], vec![Stage::BuiltIn, Stage::Judge]);
        assert_eq!(out.late_elapsed, Duration::ZERO, "no judge ran");
        // No opt-in, or no org: nothing.
        for b in [judged(calls(), Some(org_a()), &[], false), judged(calls(), None, &[], true)] {
            assert_eq!(p.run(b, far()).await.findings, found);
        }
        let snap = testing::Snap::take(&snapshotter);
        assert_eq!((outcome(&snap, "not_configured"), outcome_total(&snap)), (1, 1));
    }

    /// Review Focus 5: the opt-in is checked before the cache. An opted-out call sends nothing to
    /// the judge and reads nothing from the cache.
    #[tokio::test]
    async fn an_opt_out_stops_a_cache_hit() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let model = testing::FakeModel::new(vec![Ok(Verdict {
            block: true,
            score: 0.9,
            category: Category::EvalGaming,
            usage: None,
        })]);
        let p = pipeline(built_ins(), vec![], Some(stage(real_judge(model.clone()), 1000, &["t"])), Duration::from_millis(500));
        let source = |judge: bool| {
            let mut b = judged(vec![call_named(0, "t", "{}")], Some(org_a()), &[], judge);
            b.messages = Some(text());
            b
        };
        let first = p.run(source(true), far()).await;
        assert_eq!((model.calls(), first.findings[0].len()), (1, 1), "a block verdict");
        let out = p.run(source(false), far()).await;
        assert_eq!(model.calls(), 1, "the opt-out sends nothing");
        assert_eq!(out.findings, vec![Vec::<Finding>::new()], "and reads no cached verdict");
        // The control: with the opt-in, the same call is a cache hit.
        let hit = p.run(source(true), far()).await;
        assert_eq!((model.calls(), hit.findings[0].clone()), (1, first.findings[0].clone()));
        let snap = testing::Snap::take(&snapshotter);
        assert_eq!(
            (outcome(&snap, "block"), outcome(&snap, "cache_block"), outcome(&snap, "cache_allow"), outcome_total(&snap)),
            (1, 1, 0, 2),
            "three runs, two outcomes: the opted-out run counts nothing"
        );
    }

    fn an_attribution() -> Arc<paigasus_gateway_core::CallAttribution> {
        Arc::new(paigasus_gateway_core::CallAttribution {
            parent_id: Some(uuid::Uuid::from_u128(1)),
            org_id: uuid::Uuid::from_u128(2),
            team_id: None,
            project_id: None,
            api_key_id: None,
            request_id: None,
            correlation_id: None,
            team_name: None,
            project_name: None,
            key_prefix: None,
        })
    }

    /// SMA-1173: the judge stage builds a new batch. It keeps the attribution, and a webhook
    /// gets none.
    #[tokio::test]
    async fn the_judge_batch_keeps_the_attribution_and_a_webhook_gets_none() {
        let hook = RecordingDetector::new("hook_a", vec![]);
        let judge = RecordingDetector::new("judge", vec![]);
        let stage = stage(judge.clone(), 500, &["t"]);
        let p = pipeline(built_ins(), vec![hook.clone()], Some(stage), Duration::from_millis(500));
        let attribution = an_attribution();
        let mut batch = opted(vec![call(0, "{}")], Some(uuid::Uuid::from_u128(2)), &["hook_a"]);
        batch.attribution = Some(Arc::clone(&attribution));
        batch.caller.judge = true;
        p.run(batch, far()).await;
        let judged = judge.batches();
        assert_eq!(judged.len(), 1);
        assert!(Arc::ptr_eq(judged[0].attribution.as_ref().expect("the attribution"), &attribution));
        let screened = hook.batches();
        assert_eq!(screened.len(), 1, "the webhook ran");
        assert!(screened[0].attribution.is_none());
    }
}
