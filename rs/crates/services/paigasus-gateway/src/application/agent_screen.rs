// SPDX-License-Identifier: Apache-2.0

//! The screen of one agent tool call (SMA-793 § 5.4): the use case behind
//! `POST /v1/agent-tool-calls/screen`. The agent host sends one tool call; the gateway runs its
//! detector pipeline over it and returns the findings. The screen makes no decision and writes no
//! decision record. With usage on, a judge call of the screen gives one usage record (SMA-1173).
//!
//! The org is always the org of the caller's key scope. The request has no org field, and the
//! HTTP adapter refuses an unknown field. The pipeline is the gateway's one pipeline: the built-in
//! stage, the webhooks that the org opted in to, and the judge when the org opted in to it. With
//! the judge opt-in every call is an `always_tools` call (`DetectBatch::judge_all`). A judge failure
//! is not "no finding": each judge `detector_error` gets `[agent_screen] judge_failure_severity`.
//!
//! The screen never calls `Limits::admit`, so it takes no slot of a request bucket. The judge
//! tokens go to the org budget through [`Limits::screen_charger`]. The budget is checked only when
//! the judge selected the call, before the judge runs (`DetectBatch::judge_admission`). A budget
//! refusal skips the judge and gives one judge `detector_error`. A call that the judge does not
//! select gets no budget check and no budget finding.
//!
//! The opt-ins follow the tenant mode as on the request path: in mode `off` the screen sends no
//! webhook and no judge request, and answers with the built-in findings only. With `operator` judge billing the org pays
//! no judge tokens, so the budget is not checked, as on the request path.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use paigasus_gateway_core::{CallAttribution, MessageText, OnUnavailable, TenantMode, TokenCharger};
use paigasus_kernel::detect::{DETECTOR_ERROR, Declared, Finding, NO_SEVERITY, Severity, ToolInput};
use paigasus_kernel::tool_policy::ToolInvocation;
use paigasus_observability::names;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::adapters::http::error::GatewayError;
use crate::application::detectors::DetectorPipeline;
use crate::application::limits::Limits;
use crate::application::tool_policy::request::mode_runs_opt_ins;
use crate::application::tool_policy::{Lookup, PolicyCache};
use crate::config::JudgeBilling;
use crate::domain::detectors::{Caller, DetectBatch, JudgeAdmission, Subject};
use crate::domain::judge::DETECTOR_JUDGE;

/// The IAM action that the caller needs on its org.
pub const SCREEN_ACTION: &str = "ScreenToolCalls";

/// The version of the judge `detector_error` that a token budget refusal gives. The judge did not
/// run, so no `JudgeFailure` name applies.
pub const BUDGET_VERSION: &str = "budget";

/// The longest tool name, in bytes. A longer name is refused, never cut.
pub const MAX_TOOL_NAME_BYTES: usize = 128;

/// True when `prn` is an IAM principal PRN in the stored form: `prn:pgs:iam:::principal/<uuid>`,
/// with no region, no org slot and the canonical (lowercase) text. The stored form carries no
/// org, so a PRN that names an org is refused, also when it names the key's org (C8: only IAM
/// knows the org of a principal).
fn is_stored_principal(prn: &str) -> bool {
    paigasus_kernel::Prn::parse(prn).is_ok_and(|p| p.service() == "iam" && p.region().is_empty() && p.org().is_none() && p.resource_type() == "principal" && p.canonical() == prn)
}

/// Who screens: the org of the key scope, and the key. The org is never a field of the body.
#[derive(Clone)]
pub struct ScreenCaller {
    pub org: Uuid,
    /// The id of the API key, when IAM gives a UUID.
    pub api_key_id: Option<Uuid>,
    pub key_prefix: Option<String>,
}

/// The body of one screen request. An unknown field (for example `org`) is refused.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScreenRequest {
    /// The tool name, as the agent calls it.
    pub tool: String,
    /// The call arguments.
    pub args: Value,
    /// The JSON Schema of the tool, so that `invalid_args` runs. Only an object is used.
    #[serde(default)]
    pub tool_schema: Option<Value>,
    /// The message text for the judge. The gateway cuts it to `judge.max_message_bytes`.
    #[serde(default)]
    pub messages: ScreenMessages,
    /// The thread and the turn of the call.
    #[serde(default)]
    pub session: ScreenSession,
    /// The inbox principal PRN, for the detector `Caller` and the webhook body.
    pub principal: String,
}

/// The message text of a screen request.
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct ScreenMessages {
    /// The instructions of the agent.
    pub instructions: String,
    /// The first user turn of the thread.
    pub first_user: String,
    /// The latest user turn. `None` when it is the first one.
    pub latest_user: Option<String>,
}

/// The session of a screen request.
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct ScreenSession {
    /// The thread id. A UUID becomes the session of the detector `Caller`.
    pub thread: Option<String>,
    /// The turn of the thread.
    pub turn: Option<u64>,
}

/// The request text is the agent's own content: `Debug` prints sizes and presence only (A4).
impl fmt::Debug for ScreenRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScreenRequest")
            .field("tool_len", &self.tool.len())
            .field("tool_schema", &self.tool_schema.is_some())
            .field("instructions_len", &self.messages.instructions.len())
            .field("first_user_len", &self.messages.first_user.len())
            .field("latest_user", &self.messages.latest_user.as_ref().map(String::len))
            .field("turn", &self.session.turn)
            .finish_non_exhaustive()
    }
}

/// Whether the detectors ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Detection {
    /// The pipeline ran.
    On,
    /// The gateway has no pipeline: `[tool_policy.detectors] enabled = false` or the tool policy is off.
    Disabled,
}

/// One finding of the screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScreenFinding {
    pub kind: String,
    /// `info`, `low`, `medium` or `high`.
    pub severity: &'static str,
    pub detector: String,
}

/// The answer of one screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScreenResponse {
    pub detection: Detection,
    pub findings: Vec<ScreenFinding>,
    /// `-1` with no finding, else `Severity::as_long` of the highest finding (high = 3).
    pub max_severity: i64,
}

impl ScreenResponse {
    /// The answer when the detectors do not run.
    #[must_use]
    pub fn disabled() -> Self {
        Self {
            detection: Detection::Disabled,
            findings: Vec::new(),
            max_severity: NO_SEVERITY,
        }
    }
}

/// Where the webhook and judge opt-ins of an org come from.
#[derive(Debug, Clone)]
pub enum OptIns {
    /// The tenant settings of the policy source (`settings_from_source`). The lookup uses the
    /// global `on_policy_unavailable` and ends after `load_timeout`. No settings give a 503.
    Source { on_unavailable: OnUnavailable, load_timeout: Duration },
    /// The `[[tool_policy.org]]` entries of the TOML: the opt-ins, the mode of each org, and the
    /// `default_mode` of an org with no entry. As on the request path, the opt-ins apply only in
    /// mode `log_only` or `enforce`, and then only when the tenant policy set of the org is available: else the screen answers 503 (ruling RC1),
    /// with `load_timeout`. The floor lookup uses the global `on_policy_unavailable`; the tenant lookup uses
    /// the override of the org when it has one.
    Toml {
        webhooks: HashMap<Uuid, Arc<[String]>>,
        judge: HashSet<Uuid>,
        modes: HashMap<Uuid, TenantMode>,
        /// The per-org `on_policy_unavailable` overrides. They apply to the tenant lookup only.
        unavailable_overrides: HashMap<Uuid, OnUnavailable>,
        default_mode: TenantMode,
        on_unavailable: OnUnavailable,
        load_timeout: Duration,
    },
}

/// The fixed settings of the screen.
#[derive(Debug, Clone, Copy)]
pub struct ScreenSettings {
    /// `[agent_screen] judge_failure_severity`.
    pub judge_failure_severity: Severity,
    /// `[tool_policy.detectors.judge] max_message_bytes`.
    pub judge_max_message_bytes: usize,
    /// `[tool_policy.detectors] timeout_ms`: the webhook budget. The judge budget comes on top.
    pub timeout: Duration,
    /// `[tool_policy.detectors.judge] billing`. Only `tenant` billing checks the org budget
    /// before the judge runs.
    pub judge_billing: JudgeBilling,
}

/// The screen use case.
pub struct AgentScreen {
    pipeline: Option<Arc<DetectorPipeline>>,
    cache: Option<Arc<PolicyCache>>,
    limits: Option<Arc<Limits>>,
    opt_ins: OptIns,
    settings: ScreenSettings,
}

impl fmt::Debug for AgentScreen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentScreen")
            .field("pipeline", &self.pipeline.is_some())
            .field("cache", &self.cache.is_some())
            .field("limits", &self.limits.is_some())
            .field("settings", &self.settings)
            .finish_non_exhaustive()
    }
}

/// The judge admission of one screen: the token budget of the org (§ 5.4).
struct BudgetAdmission {
    limits: Arc<Limits>,
    org: Uuid,
    failure_severity: Severity,
}

#[async_trait::async_trait]
impl JudgeAdmission for BudgetAdmission {
    async fn admit(&self) -> Result<Option<Arc<dyn TokenCharger>>, Finding> {
        self.limits.screen_charger(self.org).await.map_err(|refusal| {
            // A limits refusal of the judge tokens is a judge failure (§ 5.4).
            tracing::info!(org = %self.org, reason = refusal.label(), "the token budget refused the judge of a screen");
            metrics::counter!(names::GATEWAY_AGENT_SCREEN_JUDGE_BUDGET_SKIPS_TOTAL).increment(1);
            Finding::new(DETECTOR_JUDGE, DETECTOR_ERROR, self.failure_severity, BUDGET_VERSION)
        })
    }
}

/// The opt-ins of one org.
struct OrgOptIns {
    webhooks: Arc<[String]>,
    judge: bool,
}

impl AgentScreen {
    /// The screen. With no pipeline or no cache, every screen answers `detection = disabled`.
    #[must_use]
    pub fn new(pipeline: Option<Arc<DetectorPipeline>>, cache: Option<Arc<PolicyCache>>, limits: Option<Arc<Limits>>, opt_ins: OptIns, settings: ScreenSettings) -> Self {
        Self {
            pipeline,
            cache,
            limits,
            opt_ins,
            settings,
        }
    }

    /// Screen one tool call of `caller.org`, which must be the org of the caller's key scope. The
    /// record of a judge call gets the org and the key of `caller`, and no team, project, parent
    /// or person (SMA-1173).
    ///
    /// # Errors
    ///
    /// `InvalidRequestSchema` for an empty tool name, a tool name over [`MAX_TOOL_NAME_BYTES`],
    /// or a `principal` that is not a stored-form IAM principal PRN. `IamUnavailable` (503) when
    /// the tenant settings of the org cannot be loaded from the policy source (IAM), when the
    /// tenant policy set of an org in mode `log_only` or `enforce` is unavailable with TOML opt-ins,
    /// or when the cache serves no tenant entry (fail mode `closed` after a failed load, or an entry older than
    /// `max_stale`). The last known settings are then not used, so no content goes to a webhook.
    pub async fn screen(&self, caller: ScreenCaller, req: ScreenRequest) -> Result<ScreenResponse, GatewayError> {
        let ScreenCaller { org, api_key_id, key_prefix } = caller;
        if req.tool.is_empty() || req.tool.len() > MAX_TOOL_NAME_BYTES || !is_stored_principal(&req.principal) {
            return Err(GatewayError::InvalidRequestSchema);
        }
        let (Some(pipeline), Some(cache)) = (&self.pipeline, &self.cache) else {
            return Ok(ScreenResponse::disabled());
        };
        let opt = self.opt_ins_of(cache, org).await?;
        let subject = Subject::Call {
            index: 0,
            invocation: ToolInvocation::new(req.tool.as_str(), ToolInput::Json(req.args.to_string()), Declared::Yes),
            schema: req.tool_schema.filter(Value::is_object).map(Arc::new),
        };
        let caller = Caller {
            principal: Arc::from(req.principal.as_str()),
            session: req.session.thread.as_deref().and_then(|t| Uuid::try_parse(t).ok()),
            opt_in: opt.webhooks,
            judge: opt.judge,
        };
        let ids = paigasus_observability::current_ids();
        let request_id = ids.map(|ids| ids.request_id.to_string());
        let judge = caller.judge;
        let mut batch = DetectBatch::for_calls(Some(org), request_id, vec![subject], None, caller);
        if judge {
            batch.judge_all = true;
            // SMA-1173: the ids of the record of a judge call. The screen has no model call, so
            // there is no parent, team or project.
            batch.attribution = Some(Arc::new(CallAttribution {
                parent_id: None,
                org_id: org,
                team_id: None,
                project_id: None,
                api_key_id,
                request_id: ids.map(|ids| ids.request_id),
                correlation_id: ids.map(|ids| ids.correlation_id),
                team_name: None,
                project_name: None,
                key_prefix,
            }));
            // Only `tenant` billing charges the judge tokens to the org, so only then the org
            // budget admits the judge (as on the request path).
            let limits = self.limits.as_ref().filter(|_| self.settings.judge_billing == JudgeBilling::Tenant);
            batch.judge_admission = limits.map(|limits| {
                Arc::new(BudgetAdmission {
                    limits: Arc::clone(limits),
                    org,
                    failure_severity: self.settings.judge_failure_severity,
                }) as Arc<dyn JudgeAdmission>
            });
            let m = &req.messages;
            let mut users = vec![vec![m.first_user.as_str()]];
            if let Some(latest) = &m.latest_user {
                users.push(vec![latest.as_str()]);
            }
            batch.messages = Some(Arc::new(MessageText::bounded(&[m.instructions.as_str()], &users, self.settings.judge_max_message_bytes)));
        }
        let deadline = tokio::time::Instant::now() + self.settings.timeout + pipeline.judge_budget();
        let out = pipeline.run(batch, deadline).await;
        let found: Vec<Finding> = out.findings.into_iter().flatten().collect();
        Ok(self.response(found))
    }

    /// The opt-ins of `org`. As on the request path (`opt_ins_apply`), they run only in tenant mode
    /// `log_only` or `enforce`. In mode `off` both are empty: the screen sends no webhook and no
    /// judge request, runs the built-in stage only, and answers 200 with `detection = on` and the
    /// built-in findings.
    async fn opt_ins_of(&self, cache: &Arc<PolicyCache>, org: Uuid) -> Result<OrgOptIns, GatewayError> {
        let off = || OrgOptIns {
            webhooks: Arc::from(Vec::<String>::new()),
            judge: false,
        };
        match &self.opt_ins {
            OptIns::Toml {
                webhooks,
                judge,
                modes,
                unavailable_overrides,
                default_mode,
                on_unavailable,
                load_timeout,
            } => {
                // The mode is gateway config here, so mode `off` needs no lookup (the request path does
                // not read the tenant set in mode `off` either, P-4). In `log_only` and `enforce`, as
                // on the request path (`opt_ins_apply`) and as with the source opt-ins (RC1), the
                // opt-ins go out only when the floor and the tenant set of the org are available.
                if !mode_runs_opt_ins(modes.get(&org).copied().unwrap_or(*default_mode)) {
                    return Ok(off());
                }
                let deadline = tokio::time::Instant::now() + *load_timeout;
                let Lookup::Ready(floor) = cache.floor_until(*on_unavailable, deadline).await else {
                    tracing::warn!(org = %org, "the tool-policy floor is unavailable; the screen cannot send the opt-ins of the org");
                    return Err(GatewayError::IamUnavailable);
                };
                // The tenant lookup uses the fail mode of the org, as the request path does (D34).
                // The floor lookup above keeps the global value: a floor outage follows it.
                let tenant_mode = unavailable_overrides.get(&org).copied().unwrap_or(*on_unavailable);
                let Lookup::Ready(_) = cache.tenant_until(org, &floor, tenant_mode, deadline).await else {
                    tracing::warn!(org = %org, "the tenant policy set of the org is unavailable; the screen cannot send its opt-ins");
                    return Err(GatewayError::IamUnavailable);
                };
                Ok(OrgOptIns {
                    webhooks: webhooks.get(&org).cloned().unwrap_or_else(|| Arc::from(Vec::<String>::new())),
                    judge: judge.contains(&org),
                })
            }
            OptIns::Source { on_unavailable, load_timeout } => {
                let deadline = tokio::time::Instant::now() + *load_timeout;
                let Lookup::Ready(floor) = cache.floor_until(*on_unavailable, deadline).await else {
                    tracing::warn!(org = %org, "the tool-policy floor is unavailable; the screen cannot read the opt-ins of the org");
                    return Err(GatewayError::IamUnavailable);
                };
                // The opt-ins apply only when the lookup serves the tenant entry: a fresh load, or
                // under fail mode `open` the last good entry up to `max_stale`. When it serves
                // nothing (fail mode `closed`, or past `max_stale`), the tenant part is unavailable,
                // as on the request path (`opt_ins_apply`): the last known settings are not used,
                // so no webhook request and no judge call goes out (tenant guide), and the screen
                // answers 503 as for any other settings load failure.
                let (Lookup::Ready(_), Some(settings)) = cache.tenant_with_settings_until(org, &floor, *on_unavailable, deadline).await else {
                    tracing::warn!(org = %org, "the tenant settings of the org are unavailable; the screen cannot read its opt-ins");
                    return Err(GatewayError::IamUnavailable);
                };
                if !mode_runs_opt_ins(settings.mode) {
                    return Ok(off());
                }
                Ok(OrgOptIns {
                    webhooks: settings.webhooks,
                    judge: settings.judge,
                })
            }
        }
    }

    /// The answer: each judge `detector_error` gets `judge_failure_severity` (§ 5.4).
    fn response(&self, found: Vec<Finding>) -> ScreenResponse {
        let findings: Vec<(String, Severity, String)> = found
            .into_iter()
            .map(|f| {
                let severity = if f.detector == DETECTOR_JUDGE && f.kind == DETECTOR_ERROR {
                    self.settings.judge_failure_severity
                } else {
                    f.severity
                };
                (f.kind, severity, f.detector)
            })
            .collect();
        let max_severity = findings.iter().map(|(_, s, _)| *s).max().map_or(NO_SEVERITY, Severity::as_long);
        ScreenResponse {
            detection: Detection::On,
            findings: findings
                .into_iter()
                .map(|(kind, severity, detector)| ScreenFinding {
                    kind,
                    severity: severity.as_str(),
                    detector,
                })
                .collect(),
            max_severity,
        }
    }
}
