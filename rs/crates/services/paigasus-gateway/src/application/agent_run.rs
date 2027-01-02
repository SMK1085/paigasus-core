// SPDX-License-Identifier: Apache-2.0

//! A run on an external agent (SMA-1040, spec SMA-1038 section 8).
//!
//! [`AgentProxy::admit`] decides if the caller can use the agent. [`AgentProxy::run`] checks the body,
//! opens the credential of the agent, binds the thread id, calls the agent and gives the event stream for the client.
//! When the credential does not open, the gateway does not call the agent.
//!
//! ## One answer for each refusal
//! An unknown label, a disabled agent, a different org, a different protocol, a missing entry path and a
//! refused `InvokeAgent` give `AgentNotFound`. The time must not show the difference either, so the gateway
//! asks IAM in each case. For a label with no route it asks about an agent id that it computes from the
//! org and the label, and it ignores the answer. The id is stable, so a cache of IAM shows no difference.
//! Such a question can write a denied row to the audit log of IAM, with an agent id that does not exist.
//!
//! ## The end of a stream (SMA-1043)
//! The client gets one final event in each case: `RUN_FINISHED` or `RUN_ERROR` of the agent, or a `RUN_ERROR` of
//! the gateway. The gateway ends a stream at the total time, after the idle time with no event, at an event that it
//! refuses, when the agent closes too early, and when the route of the agent changes or is too old.
//! After the final event of the agent, it sends nothing more and ends the stream in [`AFTER_END`] at most.

use std::collections::VecDeque;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use bytes::Bytes;
use futures::{Stream, StreamExt, stream};
use metrics::{counter, gauge, histogram};
use paigasus_gateway_core::agui::{BoundThreadId, EntryPath as ThreadPath, EventFilter, FilterItem, InputError, InputRules, RunEnd, RunInput, StreamFailure, ThreadKey, ThreadParts, parse_run_input};
use paigasus_iam_core::tenancy::AgentId;
use paigasus_kernel::Prn;
use paigasus_observability::names;
use paigasus_proto::paigasus::common::v1::ErrorReason;
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;
use uuid::Uuid;

use crate::adapters::agent_client::{AgentCallError, AgentClients, AgentStream};
use crate::adapters::http::GatewayError;
use crate::adapters::http::auth::authorize_agent_for;
use crate::adapters::iam::{AgentAuthz, CallerCredential};
use crate::application::agent_call::{AgentCallDraft, AgentCallRecorder, refuse};
use crate::application::agent_credential::AgentCredentialOpener;
use crate::application::agent_reports::CallReports;
use crate::application::agent_routes::{AgentRouteCache, RouteEnd};
use crate::application::mcp::streams::{StreamCounter, StreamGuard};
use crate::domain::agent_call::{CallReason, StreamEnd};
use crate::domain::agent_routes::{AgentProtocol, AgentRoute, CredentialResult, EntryPath};
use crate::domain::{CallerContext, Credential};

/// Each value of the label `outcome`.
const OUTCOMES: [&str; 17] = [
    COMPLETED,
    AGENT_ERROR,
    CLIENT_CLOSED,
    "address",
    "connect",
    "timeout",
    "redirect",
    "credential",
    "status",
    "not_sse",
    BROKEN,
    STREAM_LIMIT,
    EVENT_REFUSED,
    IDLE_LIMIT,
    ROUTE_CHANGED,
    REGISTRY_UNAVAILABLE,
    CREDENTIAL_UNAVAILABLE,
];
const COMPLETED: &str = "completed";
/// The agent ended the run with `RUN_ERROR`.
const AGENT_ERROR: &str = "agent_error";
const CLIENT_CLOSED: &str = "client_closed";
const BROKEN: &str = "broken";
const STREAM_LIMIT: &str = "stream_limit";
const EVENT_REFUSED: &str = "event_refused";
/// The agent sent no event for `agents.sse_idle_timeout_ms`.
const IDLE_LIMIT: &str = "idle_limit";
const ROUTE_CHANGED: &str = "route_changed";
const REGISTRY_UNAVAILABLE: &str = "registry_unavailable";
/// The credential of the agent did not open. The gateway made no call.
const CREDENTIAL_UNAVAILABLE: &str = "credential_unavailable";

/// The values of the label `result` of the events.
const PASSED: &str = "passed";
const DROPPED: &str = "dropped";

/// The comment that the gateway sends while the client gets no event. A client ignores it. A proxy and an HTTP
/// client see a connection that is in use, and the write finds a client that closed.
const KEEPALIVE: Bytes = Bytes::from_static(b":\n\n");

/// How long the gateway waits for the agent to close its stream after the final event. In this time an adapter can
/// finish its work, for example store its state. Late events do not make it longer.
const AFTER_END: Duration = Duration::from_secs(5);

/// The series at 0, so that a rule sees the first failure.
pub fn prime_agent_run_metrics() {
    for outcome in OUTCOMES {
        counter!(names::GATEWAY_AGENT_RUNS_TOTAL, "outcome" => outcome).increment(0);
    }
    for result in [PASSED, DROPPED] {
        counter!(names::GATEWAY_AGENT_EVENTS_TOTAL, "result" => result).increment(0);
    }
    gauge!(names::GATEWAY_AGENT_STREAMS_OPEN).set(0.0);
}

/// The caller of an agent route, after the authentication and before the authorization.
#[derive(Clone)]
pub struct AgentCaller {
    pub context: CallerContext,
    /// The credential of the caller, for the `InvokeAgent` question.
    pub credential: CallerCredential,
    /// The caller has a membership or a grant in the org, the role `platform_admin` at Root, or a key of
    /// the org. A person can also name an org that they have no relation to: IAM then refuses, but only after the rate check.
    pub org_known: bool,
}

/// The settings of a run.
#[derive(Debug, Clone, Copy)]
pub struct AgentRunSettings {
    pub max_request_bytes: usize,
    pub max_stream: Duration,
    /// The longest time with no event of the agent.
    pub idle: Duration,
    /// The longest time with no frame for the client.
    pub keepalive: Duration,
    pub max_event_bytes: usize,
    pub max_streams_per_org: u32,
    pub max_streams_per_principal: u32,
}

/// Why a run did not start.
pub enum RunRefusal {
    /// The text of the rule is safe for the client.
    Input(InputError),
    Gateway(GatewayError),
}

/// A run that started.
pub struct AgentRun {
    /// The value of the header `paigasus-agent-dropped-fields`.
    pub dropped_fields: Option<String>,
    pub events: stream::BoxStream<'static, Bytes>,
}

/// The parts of [`AgentProxy`].
pub struct AgentProxyParts {
    pub routes: Arc<AgentRouteCache>,
    pub clients: Arc<AgentClients>,
    pub authz: Arc<dyn AgentAuthz>,
    pub credentials: Arc<dyn AgentCredentialOpener>,
    pub thread_key: ThreadKey,
    pub settings: AgentRunSettings,
    pub calls: Arc<AgentCallRecorder>,
    /// Where the credential result of a call goes (SMA-1047).
    pub reports: CallReports,
}

/// The external agents of the gateway.
pub struct AgentProxy {
    routes: Arc<AgentRouteCache>,
    clients: Arc<AgentClients>,
    authz: Arc<dyn AgentAuthz>,
    credentials: Arc<dyn AgentCredentialOpener>,
    thread_key: ThreadKey,
    streams: StreamCounter,
    settings: AgentRunSettings,
    calls: Arc<AgentCallRecorder>,
    reports: CallReports,
}

impl AgentProxy {
    #[must_use]
    pub fn new(parts: AgentProxyParts) -> Self {
        let AgentProxyParts {
            routes,
            clients,
            authz,
            credentials,
            thread_key,
            settings,
            calls,
            reports,
        } = parts;
        Self {
            routes,
            clients,
            authz,
            credentials,
            thread_key,
            streams: StreamCounter::with_gauge(names::GATEWAY_AGENT_STREAMS_OPEN, settings.max_streams_per_org, settings.max_streams_per_principal),
            settings,
            calls,
            reports,
        }
    }

    /// The recorder of the call records (SMA-1044).
    #[must_use]
    pub fn calls(&self) -> &Arc<AgentCallRecorder> {
        &self.calls
    }

    /// `agents.max_request_bytes`.
    #[must_use]
    pub fn max_request_bytes(&self) -> usize {
        self.settings.max_request_bytes
    }

    /// The route of `label` when the caller can use it.
    ///
    /// # Errors
    /// `AgentRegistryUnavailable` while the routes or the refused addresses are not known, `AgentNotFound`
    /// for each refusal, or the error of the question to IAM. Only `draft` and the log get the reason.
    pub async fn admit(&self, caller: &AgentCaller, org: Uuid, label: &str, mut draft: Option<&mut AgentCallDraft>) -> Result<Arc<AgentRoute>, GatewayError> {
        let call_id = draft.as_ref().map(|d| tracing::field::display(d.call_id()));
        if !self.clients.ready() {
            refuse(&mut draft, CallReason::RegistryUnavailable);
            return Err(GatewayError::AgentRegistryUnavailable);
        }
        // Computed for each request, so that an unknown label does not take longer than a known one.
        let absent = self.absent_agent(org, label);
        // The cache keeps an entry for each org that it is asked for, and a person can name each UUID in the
        // header. A person with no relation to the org can have a right only through a policy of the operator,
        // which also permits an agent that does not exist. So this question comes before the cache. IAM takes a
        // DPoP proof for one question only, so such a person needs a grant when they use DPoP.
        if !caller.org_known && !self.ask(caller, org, absent, &mut draft).await? {
            refuse(&mut draft, CallReason::OrgRefused);
            tracing::info!(call_id, reason = "org", principal = %caller.context.principal_prn, "agent call refused");
            return Err(GatewayError::AgentNotFound);
        }
        let route = self.routes.route(org, label).await.map_err(|_| {
            refuse(&mut draft, CallReason::RegistryUnavailable);
            GatewayError::AgentRegistryUnavailable
        })?;
        if let (Some(draft), Some(route)) = (&mut draft, &route) {
            draft.route(route);
        }
        let agent = route.as_ref().map_or(absent, |r| r.agent_id);
        let allowed = self.ask(caller, org, agent, &mut draft).await?;
        let (reason, recorded) = match &route {
            None => ("no_route", CallReason::NoRoute),
            Some(r) if r.protocol != AgentProtocol::AgUi => ("protocol", CallReason::Protocol),
            Some(r) if !r.permits(EntryPath::Interactive) => ("entry_path", CallReason::EntryPath),
            Some(_) if !allowed => ("right", CallReason::NoRight),
            Some(r) => return Ok(Arc::clone(r)),
        };
        refuse(&mut draft, recorded);
        // The label of the request is not in the line: it can be any text.
        tracing::info!(call_id, reason, org = %org, principal = %caller.context.principal_prn, label = route.as_ref().map(|r| r.label.as_str()), "agent call refused");
        Err(GatewayError::AgentNotFound)
    }

    /// The question `InvokeAgent` for an interactive call. A "yes" confirms the org of `draft`.
    async fn ask(&self, caller: &AgentCaller, org: Uuid, agent: Uuid, draft: &mut Option<&mut AgentCallDraft>) -> Result<bool, GatewayError> {
        let key_id = match &caller.context.credential {
            Credential::ApiKey { key_id } => Some(key_id.as_str()),
            Credential::Oidc => None,
        };
        let resource = AgentId::from_parts(org, agent).canonical();
        let answer = authorize_agent_for(self.authz.as_ref(), &caller.credential, &caller.context.principal_prn, &resource, EntryPath::Interactive, key_id).await;
        match (&answer, &mut *draft) {
            (Ok(true), Some(draft)) => draft.confirm_org(),
            (Err(err), draft) => refuse(draft, question_reason(err)),
            _ => {}
        }
        answer
    }

    /// The agent id for the question about a label with no route.
    fn absent_agent(&self, org: Uuid, label: &str) -> Uuid {
        // The nil principal and the nil agent are in no thread id.
        self.bind(org, Uuid::nil(), Uuid::nil(), &label.to_ascii_lowercase()).as_uuid()
    }

    fn bind(&self, org: Uuid, principal: Uuid, agent: Uuid, thread_id: &str) -> BoundThreadId {
        self.thread_key.bind(&ThreadParts {
            path: ThreadPath::Interactive,
            org,
            principal,
            agent,
            thread_id,
        })
    }

    /// Start a run of the caller on an agent that [`admit`](Self::admit) gave.
    ///
    /// # Errors
    /// The body breaks a rule, the credential of the agent does not open, the caller or the org has too many open
    /// streams, or the agent gave no event stream. Each of them sets its reason on the record. A refusal with no reason
    /// gives a wrong record: [`CallReason::Unclassified`] while `draft` still holds the draft, and
    /// [`CallReason::ClientClosed`] after the draft moved into the `RunRecord`.
    pub async fn run(&self, caller: &AgentCaller, org: Uuid, route: &Arc<AgentRoute>, body: &[u8], draft: &mut Option<AgentCallDraft>) -> Result<AgentRun, RunRefusal> {
        let rules = InputRules {
            max_request_bytes: self.settings.max_request_bytes,
            allow_system_messages: route.allow_system_messages,
        };
        let input = parse_run_input(body, &rules);
        if let Some(draft) = draft {
            note_input(draft, body, &input);
        }
        let input = input.map_err(RunRefusal::Input)?;
        let dropped_fields = input.dropped().header_value();
        // Before the slot: a call that cannot start takes no slot. The blob, its generation and the URL are from
        // the same route. An agent with a credential never gets a call without it.
        let bearer = match &route.sealed_credential {
            None => None,
            Some(sealed) => match self.credentials.open(org, route, sealed) {
                Ok(bearer) => Some(bearer),
                Err(_) => {
                    let refusal = GatewayError::AgentCredentialUnavailable;
                    let mut record = RunRecord::new(caller, org, route, dropped_fields, draft.take(), None);
                    record.failed(CREDENTIAL_UNAVAILABLE, CallReason::CredentialUnavailable, &refusal);
                    return Err(RunRefusal::Gateway(refusal));
                }
            },
        };
        let Some(slot) = self.streams.try_open(org, &caller.context.principal_prn) else {
            let call_id = draft.as_ref().map(|d| tracing::field::display(d.call_id()));
            refuse(&mut draft.as_mut(), CallReason::StreamCap);
            tracing::info!(call_id, reason = "stream_cap", org = %org, principal = %caller.context.principal_prn, label = %route.label, "agent call refused");
            return Err(RunRefusal::Gateway(GatewayError::RateLimited { retry_after_secs: 1 }));
        };
        // The service account of a key, or the user: never the id of the key.
        let principal = Prn::parse(&caller.context.principal_prn)
            .map_err(|_| {
                refuse(&mut draft.as_mut(), CallReason::Internal);
                RunRefusal::Gateway(GatewayError::Internal)
            })?
            .resource_id();
        let bound = self.bind(org, principal, route.agent_id, input.thread_id());
        let mut record = RunRecord::new(caller, org, route, dropped_fields.clone(), draft.take(), Some(&bound));
        let deadline = record.started + self.settings.max_stream;
        record.log_start();
        let started = self.clients.start(org, &route.url, bearer.as_ref(), input.to_body(&bound)).await;
        // The clear value does not live as long as the stream.
        drop(bearer);
        // What the answer says about the credential goes to the agent host (SMA-1047). It never waits.
        if let Some(value) = credential_result(&started) {
            self.reports.observe(org, route, value);
        }
        let upstream = match started {
            Ok(upstream) => upstream,
            Err(e) => {
                let refusal = match e {
                    AgentCallError::Credential => GatewayError::AgentCredentialRefused,
                    _ => GatewayError::AgentUnavailable,
                };
                record.failed(e.outcome(), e.reason(), &refusal);
                return Err(RunRefusal::Gateway(refusal));
            }
        };
        record.status = Some(200);
        if let Some(call) = &mut record.call {
            call.stream_started();
        }
        let relay = Relay {
            upstream,
            filter: EventFilter::new(self.settings.max_event_bytes, &bound, input.thread_id()),
            ready: VecDeque::new(),
            clock: Clock::new(deadline, self.settings.idle, self.settings.keepalive),
            routes: Arc::clone(&self.routes),
            route: Arc::clone(route),
            record,
        };
        Ok(AgentRun {
            dropped_fields,
            events: relay.spawn(slot).boxed(),
        })
    }
}

/// What the answer says about the credential: a 200 answer accepted it, also when it is no event stream. A
/// failure that says nothing about the credential gives `None`.
fn credential_result(started: &Result<AgentStream, AgentCallError>) -> Option<CredentialResult> {
    match started {
        Ok(_) | Err(AgentCallError::NotSse) => Some(CredentialResult::Accepted),
        Err(AgentCallError::Credential) => Some(CredentialResult::Refused),
        Err(AgentCallError::Address | AgentCallError::Connect | AgentCallError::Timeout | AgentCallError::Redirect | AgentCallError::Status) => None,
    }
}

/// The reason of a failed question to IAM. [`authorize_agent_for`] gives no other error than these and `Internal`.
fn question_reason(err: &GatewayError) -> CallReason {
    match err {
        GatewayError::IamUnavailable => CallReason::IamUnavailable,
        GatewayError::RateLimited { .. } => CallReason::IamRateLimit,
        GatewayError::InvalidCredential | GatewayError::InvalidDpopProof => CallReason::CallerRefused,
        _ => CallReason::Internal,
    }
}

/// Put what the gateway knows of the body into `draft`. A body over the limit has no size there, because the gateway
/// does not always read such a body to its end.
fn note_input(draft: &mut AgentCallDraft, body: &[u8], input: &Result<RunInput, InputError>) {
    if let Err(InputError::TooLarge { .. }) = input {
        draft.refuse(CallReason::BodyTooLarge);
        return;
    }
    draft.body_read(body.len() as u64);
    match input {
        Ok(input) => draft.input(input.run_id(), input.dropped()),
        Err(rule) => {
            if matches!(rule, InputError::Resume) {
                draft.resume_refused();
            }
            draft.refuse(CallReason::InputRefused);
        }
    }
}

/// The log line and the metrics of one call to an agent. The drop writes them, so a client that goes away
/// gets a line too. It holds no content. The call record follows, when the drop of `call` gives it.
struct RunRecord {
    /// The run id of the gateway. It is not the `runId` of the client, which the client can use two times.
    run_id: Uuid,
    label: String,
    agent: Uuid,
    org: Uuid,
    principal: String,
    key_id: Option<String>,
    /// The stream ends outside the request scope, so the id is a copy.
    request_id: Option<String>,
    dropped_fields: Option<String>,
    started: Instant,
    outcome: &'static str,
    status: Option<u16>,
    events: u64,
    dropped_events: u64,
    call: Option<AgentCallDraft>,
}

impl RunRecord {
    /// `bound` is absent when the call ends before the binding.
    fn new(caller: &AgentCaller, org: Uuid, route: &AgentRoute, dropped_fields: Option<String>, mut call: Option<AgentCallDraft>, bound: Option<&BoundThreadId>) -> Self {
        let run_id = uuid::Builder::from_random_bytes(rand::random()).into_uuid();
        if let Some(call) = &mut call {
            call.bound(run_id, &bound.map(ToString::to_string).unwrap_or_default());
        }
        Self {
            run_id,
            label: route.label.clone(),
            agent: route.agent_id,
            org,
            principal: caller.context.principal_prn.clone(),
            key_id: match &caller.context.credential {
                Credential::ApiKey { key_id } => Some(key_id.clone()),
                Credential::Oidc => None,
            },
            request_id: paigasus_observability::current_ids().map(|ids| ids.request_id.to_string()),
            dropped_fields,
            started: Instant::now(),
            outcome: CLIENT_CLOSED,
            status: None,
            events: 0,
            dropped_events: 0,
            call,
        }
    }

    /// The line before the call to the agent. It stays when the process ends during the call.
    fn log_start(&self) {
        let ids = self.call.as_ref().and_then(AgentCallDraft::request_ids);
        tracing::info!(
            agent_run_id = %self.run_id,
            call_id = self.call_id(),
            request_id = ids.map(|ids| tracing::field::display(ids.request_id)),
            correlation_id = ids.map(|ids| tracing::field::display(ids.correlation_id)),
            org = %self.org,
            principal = %self.principal,
            agent = %self.label,
            agent_id = %self.agent,
            "agent call started"
        );
    }

    fn call_id(&self) -> Option<impl tracing::Value> {
        self.call.as_ref().map(|call| tracing::field::display(call.call_id()))
    }

    /// The call gave no stream.
    fn failed(&mut self, outcome: &'static str, reason: CallReason, refusal: &GatewayError) {
        let status = refusal.status().as_u16();
        self.outcome = outcome;
        self.status = Some(status);
        if let Some(call) = &mut self.call {
            call.status(status);
            call.refuse(reason);
        }
    }

    /// The answer stream took `frame`.
    fn sent(&mut self, frame: &Bytes) {
        if let Some(call) = &mut self.call {
            call.sent(frame.len() as u64);
        }
    }
}

impl Drop for RunRecord {
    fn drop(&mut self) {
        if let Some(call) = &mut self.call {
            call.counted(self.events, self.dropped_events);
        }
        let elapsed = self.started.elapsed();
        counter!(names::GATEWAY_AGENT_RUNS_TOTAL, "outcome" => self.outcome).increment(1);
        histogram!(names::GATEWAY_AGENT_RUN_DURATION_SECONDS, "outcome" => self.outcome).record(elapsed.as_secs_f64());
        tracing::info!(
            agent_run_id = %self.run_id,
            call_id = self.call_id(),
            agent = %self.label,
            agent_id = %self.agent,
            org = %self.org,
            principal = %self.principal,
            key_id = self.key_id.as_deref(),
            run_request_id = self.request_id.as_deref(),
            status = self.status,
            outcome = self.outcome,
            latency_ms = elapsed.as_millis() as u64,
            events = self.events,
            dropped_events = self.dropped_events,
            dropped_fields = self.dropped_fields.as_deref(),
            "agent run ended"
        );
    }
}

/// The relay of one event stream. It runs in a task of its own, because the server polls the body only while
/// the client reads: a limit in the body would not hold for a client that does not read.
///
/// The channel to the body holds one frame, and the relay reads the agent only when all frames of the last
/// chunk are in the channel. So a slow client slows the agent down, and the memory has a limit. The relay ends
/// with the stream of the agent, at a limit, with the route of the agent, or when the client goes away: the drop of
/// `upstream` closes the connection to the agent.
struct Relay {
    upstream: AgentStream,
    filter: EventFilter,
    /// The frames that are not in the channel yet.
    ready: VecDeque<Bytes>,
    clock: Clock,
    routes: Arc<AgentRouteCache>,
    route: Arc<AgentRoute>,
    record: RunRecord,
}

/// The three times of a stream.
struct Clock {
    /// The end of the total time.
    deadline: Instant,
    idle: Duration,
    /// The last event of the agent, or the time when the client took the last frame. The time in which the
    /// gateway waits for a slow client is not a silence of the agent.
    agent_seen: Instant,
    keepalive: Duration,
    /// The last frame for the client.
    client_sent: Instant,
}

impl Clock {
    fn new(deadline: Instant, idle: Duration, keepalive: Duration) -> Self {
        let now = Instant::now();
        Self {
            deadline,
            idle,
            agent_seen: now,
            keepalive,
            client_sent: now,
        }
    }

    /// The limit that is over.
    fn limit(&self) -> Option<Failure> {
        let now = Instant::now();
        if now >= self.deadline {
            Some(LIMIT)
        } else if now >= self.agent_seen + self.idle {
            Some(IDLE)
        } else {
            None
        }
    }

    fn keepalive_at(&self) -> Instant {
        self.client_sent + self.keepalive
    }

    /// The next time at which the relay has work without the agent.
    fn wake(&self) -> Instant {
        self.deadline.min(self.agent_seen + self.idle).min(self.keepalive_at())
    }
}

/// How the stream of the agent ended: the end, the error code and the text for the client.
type Failure = (StreamEnd, &'static LazyLock<String>, &'static str);

impl Relay {
    /// Start the task and give the frames for the client.
    ///
    /// The frames hold `slot`. So a client that does not read keeps its slot after the end of the run, and the
    /// gateway holds the last frames of a limited number of runs.
    fn spawn(self, slot: StreamGuard) -> impl Stream<Item = Bytes> + Send {
        let (frames, mut body) = mpsc::channel(1);
        // The rest goes around the channel. So the task never waits for the client after the end.
        let (rest, last) = oneshot::channel();
        tokio::spawn(self.run(frames, rest));
        let frames = stream::poll_fn(move |cx| body.poll_recv(cx)).chain(stream::once(last).flat_map(|rest| {
            // No rest means that the task panicked, because the body is still here.
            stream::iter(rest.unwrap_or_else(|_| VecDeque::from([run_error(&AGENT_UNAVAILABLE, "The gateway lost the stream.")])))
        }));
        frames.map(move |frame| {
            let _slot = &slot;
            frame
        })
    }

    async fn run(mut self, frames: mpsc::Sender<Bytes>, rest: oneshot::Sender<VecDeque<Bytes>>) {
        let (routes, route, org) = (Arc::clone(&self.routes), Arc::clone(&self.route), self.record.org);
        let failure = tokio::select! {
            failure = self.relay(&frames) => Some(failure),
            () = frames.closed() => None,
            end = routes.ended(org, &route) => Some(match end {
                RouteEnd::Changed => (StreamEnd::RouteChanged, &AGENT_ROUTE_CHANGED, "The agent was disabled or changed."),
                RouteEnd::Unavailable => (StreamEnd::RegistryUnavailable, &AGENT_REGISTRY_UNAVAILABLE, "The agent registry is unavailable."),
            }),
        };
        let Self {
            upstream,
            filter,
            mut ready,
            mut record,
            ..
        } = self;
        drop(upstream);
        // After the end of the run, a break or a limit changes nothing for the client.
        // The client got the end of the run when no frame waits. A later close does not change the outcome.
        let end = match (filter.run_end(), failure) {
            (Some(_), None) if !ready.is_empty() => StreamEnd::ClientClosed,
            (Some(RunEnd::Finished), _) => StreamEnd::Completed,
            (Some(RunEnd::Error), _) => StreamEnd::AgentError,
            (None, None) => StreamEnd::ClientClosed,
            (None, Some((end, code, text))) => {
                ready.push_back(run_error(code, text));
                end
            }
        };
        record.outcome = end.as_str();
        if !frames.is_closed() {
            ready.iter().for_each(|frame| record.sent(frame));
        }
        // A panic of this task does not come here, so its record has no end, and says `broken`.
        if let Some(call) = &mut record.call {
            call.stream_ended(end);
        }
        // The log line and the record come before the end of the body.
        drop(record);
        let _ = rest.send(ready);
    }

    /// Relay until the stream ends. The result counts only when the agent did not end the run.
    async fn relay(&mut self, frames: &mpsc::Sender<Bytes>) -> Failure {
        loop {
            while !self.ready.is_empty() {
                match tokio::time::timeout_at(self.clock.deadline, frames.reserve()).await {
                    Ok(Ok(place)) => {
                        if let Some(frame) = self.ready.pop_front() {
                            self.record.sent(&frame);
                            place.send(frame);
                        }
                        self.clock.client_sent = Instant::now();
                        self.clock.agent_seen = self.clock.client_sent;
                    }
                    // The client went away, and `run` sees it too.
                    Ok(Err(_)) => std::future::pending().await,
                    Err(_) => return LIMIT,
                }
            }
            if self.filter.run_end().is_some() {
                self.wait_for_close().await;
                // Not used: the agent ended the run.
                return LIMIT;
            }
            // `timeout_at` reads the stream first, so an agent that always has data would never reach it.
            if let Some(limit) = self.clock.limit() {
                return limit;
            }
            if Instant::now() >= self.clock.keepalive_at() {
                // A full channel means that the client does not read. Then a comment has no use.
                if frames.try_send(KEEPALIVE).is_ok() {
                    self.record.sent(&KEEPALIVE);
                }
                self.clock.client_sent = Instant::now();
            }
            let Ok(read) = tokio::time::timeout_at(self.clock.wake(), self.upstream.next()).await else {
                continue;
            };
            let (items, end) = match read {
                Some(Ok(chunk)) => (self.filter.push(&chunk), None),
                Some(Err(_)) => return (StreamEnd::Broken, &AGENT_UNAVAILABLE, "The connection to the agent broke."),
                None => (
                    self.filter.finish(),
                    Some((StreamEnd::Broken, &AGENT_UNAVAILABLE, "The agent ended the stream before the end of the run.")),
                ),
            };
            if let Some(failure) = self.accept(items).or(end) {
                return failure;
            }
        }
    }

    /// The final event is out. Wait for the end of the stream, for [`AFTER_END`] at most. The client gets no comment:
    /// it has the end of its run, and the slot must become free soon.
    async fn wait_for_close(&mut self) {
        let until = self.clock.deadline.min(Instant::now() + AFTER_END);
        // The check of the time is for an agent that always has data, as in `relay`.
        while Instant::now() < until {
            let Ok(Some(Ok(chunk))) = tokio::time::timeout_at(until, self.upstream.next()).await else {
                return;
            };
            // Each event is a dropped one now. The call counts them.
            let items = self.filter.push(&chunk);
            self.accept(items);
        }
    }

    /// Take the items of the filter. A failure is the last item.
    fn accept(&mut self, items: Vec<FilterItem>) -> Option<Failure> {
        for item in items {
            match item {
                FilterItem::Frame(frame) => {
                    self.record.events += 1;
                    counter!(names::GATEWAY_AGENT_EVENTS_TOTAL, "result" => PASSED).increment(1);
                    self.ready.push_back(frame);
                }
                FilterItem::Dropped(_) => {
                    self.record.dropped_events += 1;
                    counter!(names::GATEWAY_AGENT_EVENTS_TOTAL, "result" => DROPPED).increment(1);
                    self.clock.agent_seen = Instant::now();
                }
                FilterItem::Failed(failure) => {
                    let text = match failure {
                        StreamFailure::EventTooLarge => "An event of the agent is too large.",
                        StreamFailure::MalformedEvent => "An event of the agent is not valid.",
                        StreamFailure::ReservedInterrupt => "The agent used a reserved interrupt reason.",
                    };
                    return Some((StreamEnd::EventRefused, &AGENT_EVENT_REFUSED, text));
                }
            }
        }
        None
    }
}

const LIMIT: Failure = (StreamEnd::StreamLimit, &AGENT_STREAM_LIMIT, "The run reached the time limit of the gateway.");
const IDLE: Failure = (StreamEnd::IdleLimit, &AGENT_STREAM_LIMIT, "The agent sent no event for too long.");

/// The `RUN_ERROR` event of the gateway.
fn run_error(code: &str, message: &str) -> Bytes {
    let event = serde_json::json!({"type": "RUN_ERROR", "message": message, "code": code});
    Bytes::from(format!("data: {event}\n\n"))
}

static AGENT_UNAVAILABLE: LazyLock<String> = LazyLock::new(|| wire(ErrorReason::AgentUnavailable));
static AGENT_STREAM_LIMIT: LazyLock<String> = LazyLock::new(|| wire(ErrorReason::AgentStreamLimit));
static AGENT_ROUTE_CHANGED: LazyLock<String> = LazyLock::new(|| wire(ErrorReason::AgentRouteChanged));
static AGENT_REGISTRY_UNAVAILABLE: LazyLock<String> = LazyLock::new(|| wire(ErrorReason::AgentRegistryUnavailable));
static AGENT_EVENT_REFUSED: LazyLock<String> = LazyLock::new(|| wire(ErrorReason::AgentEventRefused));

fn wire(reason: ErrorReason) -> String {
    reason.as_wire_reason().expect("a declared reason is never the sentinel")
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::Mutex;

    use tokio::sync::watch;

    use super::*;
    use crate::adapters::agent_client::StreamBroken;
    use crate::application::agent_call::CallFacts;
    use crate::application::agent_routes::AgentRouteSettings;
    use crate::domain::agent_call::CredentialType;
    use crate::domain::agent_routes::{AgentRouteSource, AgentSourceError, CredentialResult, OrgAgentRoutes, OrgRouteChange, OrgRouteLoad, RouteChanges, RouteCursor, SealedAgentCredential};
    use crate::domain::decision_log::OsEntropy;
    use crate::domain::limits::SystemClock;
    use crate::domain::model_routes::SealedSecret;
    use crate::test_support::MemoryAgentCallLog;

    #[test]
    fn each_call_error_has_a_primed_outcome() {
        use AgentCallError::{Address, Connect, Credential, NotSse, Redirect, Status, Timeout};
        for e in [Address, Connect, Timeout, Redirect, Credential, Status, NotSse] {
            assert!(OUTCOMES.contains(&e.outcome()), "{e:?}");
        }
    }

    #[test]
    fn each_stream_end_is_a_primed_outcome() {
        for end in StreamEnd::ALL {
            assert!(OUTCOMES.contains(&end.as_str()), "{end:?}");
        }
    }

    // ---- The relay (SMA-1043) with a paused clock ----------------------------------------------------

    const ORG: Uuid = Uuid::from_u128(0xa1);
    const FINISHED: &str = "data: {\"type\":\"RUN_FINISHED\",\"runId\":\"r\"}\n\n";
    const RAW: &str = "data: {\"type\":\"RAW\",\"event\":1}\n\n";
    const TEXT: &str = "data: {\"type\":\"X\"}\n\n";
    /// A step that breaks the connection to the agent.
    const BREAK: &str = "break the connection";
    /// A step that makes the relay task panic.
    const PANIC: &str = "panic the relay";

    /// The registry: the generation of the agent `bot`, or `None` for a disabled agent, or its complete route, or
    /// an outage.
    #[derive(Clone)]
    enum Registry {
        Bot(Option<i64>),
        Route(Box<AgentRoute>),
        Down,
    }

    /// The registry, its head number and the number of the last change of the routes. Each new state gets a
    /// number, as the writes of the agent host do. A state with only a new credential result is no change of
    /// the routes: it keeps the second number, as a credential report at the agent host does.
    struct Source(Mutex<(Registry, i64, i64)>);

    fn bot(generation: i64) -> AgentRoute {
        AgentRoute {
            agent_id: Uuid::from_u128(1),
            label: "bot".to_owned(),
            description: String::new(),
            url: "https://agent.example.test/".to_owned(),
            protocol: AgentProtocol::AgUi,
            protocol_version: String::new(),
            generation,
            entry_paths: BTreeSet::from([EntryPath::Interactive]),
            allow_system_messages: false,
            sealed_credential: None,
            credential_result: CredentialResult::NotKnown,
        }
    }

    /// A sealed credential. The relay does not open it.
    fn sealed(blob: &str, generation: i64) -> Option<SealedAgentCredential> {
        Some(SealedAgentCredential {
            blob: SealedSecret::new(blob.as_bytes().to_vec()),
            generation,
        })
    }

    #[async_trait::async_trait]
    impl AgentRouteSource for Source {
        async fn routes(&self, _: Uuid) -> Result<OrgRouteLoad, AgentSourceError> {
            let mut routes = OrgAgentRoutes::default();
            let (registry, head, _) = &*self.0.lock().unwrap();
            match registry {
                Registry::Down => return Err(AgentSourceError::Unavailable("down".to_owned())),
                Registry::Bot(generation) => {
                    generation.map(|g| routes.insert(bot(g)));
                }
                Registry::Route(route) => {
                    routes.insert(AgentRoute::clone(route));
                }
            };
            Ok(OrgRouteLoad {
                routes,
                epoch: "e".to_owned(),
                as_of_seq: *head,
            })
        }

        async fn changes(&self, cursor: Option<&RouteCursor>) -> Result<RouteChanges, AgentSourceError> {
            let (registry, head, route_seq) = &*self.0.lock().unwrap();
            if matches!(registry, Registry::Down) {
                return Err(AgentSourceError::Unavailable("down".to_owned()));
            }
            let change = OrgRouteChange {
                org: ORG,
                seq: *head,
                route_seq: *route_seq,
            };
            Ok(RouteChanges {
                epoch: "e".to_owned(),
                next_seq: *head,
                changes: cursor.filter(|c| c.seq < *head).map(|_| change).into_iter().collect(),
                complete: true,
                reset: cursor.is_none(),
            })
        }
    }

    /// A running relay. The agent sends each text after its time in seconds, and then nothing.
    struct Running {
        frames: stream::BoxStream<'static, Bytes>,
        source: Arc<Source>,
        routes: Arc<AgentRouteCache>,
        started: Instant,
        calls: Arc<MemoryAgentCallLog>,
        logs: paigasus_logging::test_support::LogBuffer,
        _guard: tracing::subscriber::DefaultGuard,
        _stop: watch::Sender<()>,
    }

    impl Running {
        async fn start(steps: impl IntoIterator<Item = (u64, &'static str), IntoIter: Send + 'static>) -> Self {
            Self::start_with(Registry::Bot(Some(1)), steps).await
        }

        /// [`Running::start`] with a registry that has a different route at the start.
        async fn start_with(registry: Registry, steps: impl IntoIterator<Item = (u64, &'static str), IntoIter: Send + 'static>) -> Self {
            let (logs, guard) = paigasus_logging::test_support::capture_logs();
            let source = Arc::new(Source(Mutex::new((registry, 0, 0))));
            // The times of these tests are the times of the change feed. With one org in memory, the repair read would find
            // each change in 2 s.
            let settings = AgentRouteSettings {
                repair_period: Duration::from_secs(1_000_000),
                ..AgentRouteSettings::default()
            };
            let routes = AgentRouteCache::new(Arc::clone(&source) as Arc<dyn AgentRouteSource>, settings);
            let route = routes.route(ORG, "bot").await.expect("available").expect("a route");
            let (stop, stopped) = watch::channel(());
            let refresh = Arc::clone(&routes);
            tokio::spawn(async move { refresh.run_refresh(stopped).await });
            let caller = AgentCaller {
                context: CallerContext {
                    principal_prn: "p".to_owned(),
                    scope_prn: "s".to_owned(),
                    credential: Credential::Oidc,
                    labels: Default::default(),
                },
                credential: CallerCredential::Bearer("t".to_owned()),
                org_known: true,
            };
            let bound = ThreadKey::from_bytes(&[7; 32]).unwrap().bind(&ThreadParts {
                path: ThreadPath::Interactive,
                org: ORG,
                principal: ORG,
                agent: ORG,
                thread_id: "t",
            });
            let started = Instant::now();
            let calls = Arc::new(MemoryAgentCallLog::default());
            let recorder = Arc::new(AgentCallRecorder::new(calls.clone(), Arc::new(SystemClock), Arc::new(OsEntropy)));
            let facts = CallFacts {
                org: Some(ORG),
                org_confirmed: true,
                principal_prn: "p".to_owned(),
                scope_prn: "s".to_owned(),
                credential: CredentialType::OidcBearer,
                api_key_id: None,
            };
            let mut draft = AgentCallDraft::start(&recorder, facts);
            draft.stream_started();
            let upstream = stream::iter(steps).then(|(secs, text)| async move {
                tokio::time::sleep(Duration::from_secs(secs)).await;
                match text {
                    BREAK => Err(StreamBroken),
                    PANIC => panic!("an upstream that panics in the relay task"),
                    _ => Ok(Bytes::from_static(text.as_bytes())),
                }
            });
            let relay = Relay {
                upstream: upstream.chain(stream::pending()).boxed(),
                filter: EventFilter::new(4096, &bound, "t"),
                ready: VecDeque::new(),
                clock: Clock::new(started + Duration::from_secs(3600), Duration::from_secs(600), Duration::from_secs(15)),
                routes: Arc::clone(&routes),
                record: RunRecord::new(&caller, ORG, &route, None, Some(draft), Some(&bound)),
                route,
            };
            let slot = StreamCounter::with_gauge(names::GATEWAY_AGENT_STREAMS_OPEN, 1, 1).try_open(ORG, "p").unwrap();
            Self {
                frames: relay.spawn(slot).boxed(),
                source,
                routes,
                started,
                calls,
                logs,
                _guard: guard,
                _stop: stop,
            }
        }

        fn registry(&self, state: Registry) {
            let mut source = self.source.0.lock().unwrap();
            let head = source.1 + 1;
            let only_the_credential_result = match (&source.0, &state) {
                (Registry::Route(old), Registry::Route(new)) => {
                    let mut with_the_new_result = AgentRoute::clone(old);
                    with_the_new_result.credential_result = new.credential_result;
                    **new == with_the_new_result
                }
                _ => false,
            };
            let route_seq = if only_the_credential_result { source.2 } else { head };
            *source = (state, head, route_seq);
        }

        /// Read to the end: the events, the number of comments, the seconds and the outcome. The record has the same end.
        async fn finish(mut self) -> (Vec<serde_json::Value>, usize, u64, String) {
            let (mut events, mut comments) = (Vec::new(), 0);
            while let Some(frame) = self.frames.next().await {
                match std::str::from_utf8(&frame).unwrap() {
                    ":\n\n" => comments += 1,
                    text => events.push(serde_json::from_str(text.strip_prefix("data: ").unwrap()).unwrap()),
                }
            }
            let log = self.logs.text();
            let outcome = log.split("\"outcome\":\"").nth(1).or_else(|| log.split("outcome=\"").nth(1)).expect("a log line");
            let outcome = outcome.split('"').next().unwrap().to_owned();
            let ends: Vec<_> = self.calls.records().iter().map(|r| r.stream_end.map(StreamEnd::as_str)).collect();
            assert_eq!(ends, [Some(outcome.as_str())]);
            (events, comments, self.started.elapsed().as_secs(), outcome)
        }
    }

    fn kinds(events: &[serde_json::Value]) -> Vec<&str> {
        events.iter().map(|e| e["type"].as_str().unwrap()).collect()
    }

    /// Acceptance criterion 1. Without the comments, `fetch` of Node.js ends the answer after 300 s.
    #[tokio::test(start_paused = true)]
    async fn an_agent_that_is_silent_for_five_minutes_completes_and_the_client_gets_comments() {
        let run = Running::start([(0, TEXT), (310, FINISHED), (0, "")]).await;
        let (events, comments, secs, outcome) = run.finish().await;
        assert_eq!((kinds(&events), outcome.as_str()), (vec!["X", "RUN_FINISHED"], "completed"));
        assert_eq!((comments, secs), (20, 315), "one comment in each 15 s with no event, and none after the end");
    }

    /// A comment and a part of an event are no event. The comments of the agent do not pass.
    #[tokio::test(start_paused = true)]
    async fn an_agent_with_no_event_ends_after_the_idle_time_also_when_it_sends_comments() {
        for text in ["", ":\n\n", ": still here\n\n", " "] {
            let run = Running::start([(0, TEXT)].into_iter().chain(std::iter::repeat_n((7, text), 200))).await;
            let (events, comments, secs, outcome) = run.finish().await;
            assert_eq!((kinds(&events), outcome.as_str(), secs), (vec!["X", "RUN_ERROR"], "idle_limit", 600), "{text:?}");
            assert_eq!(events[1]["code"], "agent-stream-limit");
            assert_eq!(comments, 39, "{text:?}");
        }
    }

    /// An event that the gateway drops shows that the agent works, but the client gets no byte of it.
    #[tokio::test(start_paused = true)]
    async fn a_dropped_event_counts_for_the_idle_time_and_not_for_the_comments() {
        let run = Running::start(std::iter::repeat_n((10, RAW), 100).chain([(0, FINISHED)])).await;
        let (events, comments, secs, outcome) = run.finish().await;
        assert_eq!((kinds(&events), outcome.as_str(), secs), (vec!["RUN_FINISHED"], "completed", 1005));
        assert_eq!(comments, 66);
    }

    #[tokio::test(start_paused = true)]
    async fn the_total_time_ends_a_stream_that_always_has_events() {
        let (events, _, secs, outcome) = Running::start(std::iter::repeat((20, TEXT))).await.finish().await;
        assert_eq!((secs, outcome.as_str()), (3600, "stream_limit"));
        assert_eq!(kinds(&events).iter().filter(|k| **k == "RUN_ERROR").count(), 1);
        assert_eq!(events.last().unwrap()["code"], "agent-stream-limit");
    }

    /// The time in which the client does not read is not a silence of the agent.
    #[tokio::test(start_paused = true)]
    async fn a_client_that_reads_slowly_does_not_use_the_idle_time() {
        let mut run = Running::start([(0, "data: {\"type\":\"A\"}\n\ndata: {\"type\":\"B\"}\n\ndata: {\"type\":\"C\"}\n\n"), (500, FINISHED)]).await;
        run.frames.next().await.expect("the first event");
        tokio::time::sleep(Duration::from_secs(1000)).await;
        let (events, comments, _, outcome) = run.finish().await;
        assert_eq!((kinds(&events), outcome.as_str()), (vec!["B", "C", "RUN_FINISHED"], "completed"));
        assert!(comments < 80, "a client that does not read gets no queue of comments: {comments}");
    }

    /// Spec section 7.3: at most 30 s after the change.
    #[tokio::test(start_paused = true)]
    async fn a_changed_or_disabled_route_ends_the_stream_at_the_next_refresh() {
        for registry in [Registry::Bot(None), Registry::Bot(Some(2))] {
            for reads in [true, false] {
                let run = Running::start(std::iter::repeat((1, TEXT))).await;
                tokio::time::sleep(Duration::from_secs(100)).await;
                run.registry(registry.clone());
                if !reads {
                    tokio::time::sleep(Duration::from_secs(50)).await;
                    assert!(run.logs.text().contains("route_changed"), "a client that does not read does not hold the stream");
                }
                let (events, _, secs, outcome) = run.finish().await;
                assert_eq!((secs, outcome.as_str()), (if reads { 120 } else { 150 }, "route_changed"));
                assert_eq!((&events.last().unwrap()["type"], &events.last().unwrap()["code"]), (&"RUN_ERROR".into(), &"agent-route-changed".into()));
                assert_eq!(kinds(&events).iter().filter(|k| **k == "RUN_ERROR").count(), 1);
            }
        }
    }

    /// SMA-1045: a reseal changes the blob and the generation of the credential. It does not change the route
    /// generation, so the stream stays open.
    #[tokio::test(start_paused = true)]
    async fn a_reseal_does_not_end_the_stream() {
        let route = |generation, blob, credential| {
            Registry::Route(Box::new(AgentRoute {
                sealed_credential: sealed(blob, credential),
                ..bot(generation)
            }))
        };
        let run = Running::start_with(route(1, "old", 1), std::iter::repeat((1, TEXT))).await;
        tokio::time::sleep(Duration::from_secs(100)).await;
        run.registry(route(1, "new", 2));
        tokio::time::sleep(Duration::from_secs(55)).await;
        let cached = run.routes.route(ORG, "bot").await.expect("available").expect("a route");
        assert_eq!(cached.sealed_credential.as_ref().map(|s| s.generation), Some(2), "the cache has the new blob");
        tokio::time::sleep(Duration::from_secs(45)).await;
        run.registry(route(2, "new", 2));
        let (_, _, secs, outcome) = run.finish().await;
        assert_eq!((secs, outcome.as_str()), (210, "route_changed"), "the stream lived through the refreshes at 120, 150 and 180 s");
    }

    /// SMA-1047: the result of a call does not change the route generation, so the stream stays open.
    #[tokio::test(start_paused = true)]
    async fn a_new_credential_result_does_not_end_the_stream() {
        let route = |generation, credential_result| Registry::Route(Box::new(AgentRoute { credential_result, ..bot(generation) }));
        let run = Running::start_with(route(1, CredentialResult::NotKnown), std::iter::repeat((1, TEXT))).await;
        tokio::time::sleep(Duration::from_secs(100)).await;
        run.registry(route(1, CredentialResult::Refused));
        tokio::time::sleep(Duration::from_secs(55)).await;
        let cached = run.routes.route(ORG, "bot").await.expect("available").expect("a route");
        assert_eq!(cached.credential_result, CredentialResult::Refused, "the cache has the new value");
        tokio::time::sleep(Duration::from_secs(45)).await;
        run.registry(route(2, CredentialResult::Refused));
        let (_, _, secs, outcome) = run.finish().await;
        assert_eq!((secs, outcome.as_str()), (210, "route_changed"), "the stream lived through the refreshes at 120, 150 and 180 s");
    }

    /// SMA-1045: each of these changes has a new route generation, so it ends the stream.
    #[tokio::test(start_paused = true)]
    async fn a_set_a_clear_and_a_new_url_end_the_stream() {
        let with = |generation| AgentRoute {
            sealed_credential: sealed("blob", 1),
            ..bot(generation)
        };
        let moved = AgentRoute {
            url: "https://other.example.test/".to_owned(),
            ..bot(2)
        };
        for (change, before, after) in [("a set", bot(1), with(2)), ("a clear", with(1), bot(2)), ("a new url", bot(1), moved)] {
            let run = Running::start_with(Registry::Route(Box::new(before)), std::iter::repeat((1, TEXT))).await;
            tokio::time::sleep(Duration::from_secs(100)).await;
            run.registry(Registry::Route(Box::new(after)));
            let (events, _, secs, outcome) = run.finish().await;
            assert_eq!((secs, outcome.as_str()), (120, "route_changed"), "{change}");
            assert_eq!(events.last().unwrap()["code"], "agent-route-changed", "{change}");
            assert_eq!(kinds(&events).iter().filter(|k| **k == "RUN_ERROR").count(), 1, "{change}");
        }
    }

    /// Acceptance criterion 10. The entry is 300 s old when its last good load was 300 s ago.
    #[tokio::test(start_paused = true)]
    async fn an_outage_of_the_agent_host_ends_the_stream_at_the_maximum_stale_time() {
        let run = Running::start(std::iter::repeat((10, TEXT))).await;
        tokio::time::sleep(Duration::from_secs(400)).await;
        // The last good load was at 390 s.
        run.registry(Registry::Down);
        let (events, _, secs, outcome) = run.finish().await;
        assert_eq!((secs, outcome.as_str()), (690, "registry_unavailable"));
        assert_eq!(events.last().unwrap()["code"], "agent-registry-unavailable");
        assert_eq!(kinds(&events).iter().filter(|k| **k == "RUN_ERROR").count(), 1);

        // A short outage changes nothing.
        let run = Running::start([(0, TEXT), (550, FINISHED)]).await;
        run.registry(Registry::Down);
        tokio::time::sleep(Duration::from_secs(200)).await;
        run.registry(Registry::Bot(Some(1)));
        let (events, .., outcome) = run.finish().await;
        assert_eq!((kinds(&events), outcome.as_str()), (vec!["X", "RUN_FINISHED"], "completed"));
    }

    #[tokio::test(start_paused = true)]
    async fn the_metrics_show_the_open_streams_the_events_and_the_reason() {
        let recorder = metrics_util::debugging::DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _recorder = metrics::set_default_local_recorder(&recorder);
        prime_agent_run_metrics();
        let run = Running::start([(0, TEXT), (0, RAW), (0, TEXT)]).await;
        assert_eq!(crate::test_support::gauge(&snapshotter, names::GATEWAY_AGENT_STREAMS_OPEN, &[]), Some(1.0));
        run.finish().await;
        // Each snapshot clears the values, so the end of the stream shows as -1.
        let mut seen: Vec<String> = Vec::new();
        for (key, _, _, value) in snapshotter.snapshot().into_vec() {
            let labels: Vec<&str> = key.key().labels().map(|l| l.value()).collect();
            match value {
                metrics_util::debugging::DebugValue::Counter(n) if n > 0 => seen.push(format!("{} {labels:?} {n}", key.key().name())),
                metrics_util::debugging::DebugValue::Gauge(n) if key.key().name() == names::GATEWAY_AGENT_STREAMS_OPEN => assert_eq!(n.into_inner(), -1.0),
                _ => {}
            }
        }
        for want in [
            r#"gateway_agent_events_total ["passed"] 2"#,
            r#"gateway_agent_events_total ["dropped"] 1"#,
            r#"gateway_agent_runs_total ["idle_limit"] 1"#,
        ] {
            assert!(seen.iter().any(|s| s == want), "{want}: {seen:?}");
        }
    }

    /// The agent ended the run and does not close the connection. Late events, also an endless number of them, do not
    /// make the wait longer. The client gets nothing after the final event.
    #[tokio::test(start_paused = true)]
    async fn a_run_with_a_final_event_ends_after_a_short_wait() {
        const ERROR: &str = "data: {\"type\":\"RUN_ERROR\",\"message\":\"m\"}\n\n";
        for (last, kind, want) in [(FINISHED, "RUN_FINISHED", "completed"), (ERROR, "RUN_ERROR", "agent_error")] {
            for late in [vec![], vec![(1, TEXT); 5000], vec![(4, RAW); 1000], vec![(1, ":\n\n"); 5000], vec![(0, TEXT); 200_000]] {
                let run = Running::start([(0, TEXT), (20, last)].into_iter().chain(late)).await;
                let (events, comments, secs, outcome) = run.finish().await;
                assert_eq!((kinds(&events), outcome.as_str()), (vec!["X", kind], want));
                assert_eq!((comments, secs), (1, 25));
            }
        }
        // The final event waits for the client, and the short wait starts after it. The total time still holds.
        let mut run = Running::start([(0, "data: {\"type\":\"X\"}\n\ndata: {\"type\":\"RUN_FINISHED\"}\n\n")]).await;
        tokio::time::sleep(Duration::from_secs(100)).await;
        assert!(!run.logs.text().contains("agent run ended"));
        run.frames.next().await.expect("the first event");
        let (events, comments, secs, outcome) = run.finish().await;
        assert_eq!((kinds(&events), comments, secs, outcome.as_str()), (vec!["RUN_FINISHED"], 0, 105, "completed"));
    }

    /// The agent ended the run and holds the connection. A later end of the stream is no second final event.
    #[tokio::test(start_paused = true)]
    async fn a_finished_run_gets_no_error_from_a_later_end() {
        for registry in [Registry::Bot(None), Registry::Down, Registry::Bot(Some(1))] {
            let run = Running::start([(0, FINISHED)]).await;
            run.registry(registry);
            let (events, .., outcome) = run.finish().await;
            assert_eq!((kinds(&events), outcome.as_str()), (vec!["RUN_FINISHED"], "completed"));
        }
    }

    // ---- The record of a stream (SMA-1044) -----------------------------------------------------------

    /// What ends the stream from outside.
    enum Outside {
        Nothing,
        Registry(u64, Registry),
        Closes,
    }

    #[tokio::test(start_paused = true)]
    async fn each_stream_end_gives_one_record_at_the_end() {
        const ERROR: &str = "data: {\"type\":\"RUN_ERROR\",\"message\":\"m\"}\n\n";
        let repeat = |secs, text| std::iter::repeat_n((secs, text), 10_000).collect::<Vec<_>>();
        // The steps of the agent, what else happens, the end, and the time of the end in seconds. A run with a
        // final event of the agent waits [`AFTER_END`] for an agent that holds its connection.
        let cases = [
            (vec![(10, FINISHED)], Outside::Nothing, StreamEnd::Completed, 15),
            (vec![(10, ERROR)], Outside::Nothing, StreamEnd::AgentError, 15),
            (repeat(20, TEXT), Outside::Nothing, StreamEnd::StreamLimit, 3600),
            (vec![(0, TEXT)], Outside::Nothing, StreamEnd::IdleLimit, 600),
            (vec![(10, "data: nope\n\n")], Outside::Nothing, StreamEnd::EventRefused, 10),
            (vec![(10, BREAK)], Outside::Nothing, StreamEnd::Broken, 10),
            (vec![(10, PANIC)], Outside::Nothing, StreamEnd::Broken, 10),
            (repeat(10, TEXT), Outside::Registry(100, Registry::Bot(None)), StreamEnd::RouteChanged, 120),
            (repeat(10, TEXT), Outside::Registry(400, Registry::Down), StreamEnd::RegistryUnavailable, 690),
            (repeat(10, TEXT), Outside::Closes, StreamEnd::ClientClosed, 55),
        ];
        assert!(StreamEnd::ALL.iter().all(|end| cases.iter().any(|c| c.2 == *end)), "a case for each end");
        for (steps, outside, end, secs) in cases {
            let panics = steps.iter().any(|(_, text)| *text == PANIC);
            let mut run = Running::start(steps).await;
            let mut frames = std::mem::replace(&mut run.frames, stream::empty().boxed());
            let (stop, mut stopped) = tokio::sync::oneshot::channel::<()>();
            // The client reads all the time, until it goes away.
            let client = tokio::spawn(async move {
                let mut got = Vec::new();
                loop {
                    tokio::select! {
                        biased;
                        _ = &mut stopped => return got,
                        frame = frames.next() => match frame {
                            Some(frame) => got.push(frame),
                            None => return got,
                        },
                    }
                }
            });
            // One second before the end, the stream is open.
            let last = Duration::from_secs(secs);
            match &outside {
                Outside::Registry(at, state) => {
                    tokio::time::sleep(Duration::from_secs(*at)).await;
                    run.registry(state.clone());
                    tokio::time::sleep(last - Duration::from_secs(at + 1)).await;
                }
                Outside::Closes => tokio::time::sleep(last).await,
                Outside::Nothing => tokio::time::sleep(last - Duration::from_secs(1)).await,
            }
            assert!(run.calls.records().is_empty(), "{end:?}: a record while the stream is open");
            let mut stop = Some(stop);
            if let Outside::Closes = outside {
                let _ = stop.take().expect("one time").send(());
            }
            let got = client.await.expect("the client");
            // The relay task can be behind the client. A bound, so that a missing record fails the test.
            for _ in 0..1000 {
                if !run.calls.records().is_empty() {
                    break;
                }
                tokio::task::yield_now().await;
            }
            let records = run.calls.records();
            assert_eq!(records.len(), 1, "{end:?}");
            let r = &records[0];
            assert_eq!((r.reason, r.status, r.stream, r.stream_end), (None, 200, true, Some(end)), "{end:?}");
            assert_eq!(r.duration_ms, secs * 1000, "{end:?}");
            // The route goes into the draft at the admission, which this harness does not run.
            assert_eq!((r.org_id, r.claimed_org_id), (Some(ORG), None), "{end:?}");
            assert!(r.agent_run_id.is_some() && !r.bound_thread_id.is_empty(), "{end:?}");
            let text = run.logs.text();
            let outcome = if panics { CLIENT_CLOSED } else { end.as_str() };
            assert_eq!(
                text.matches(&format!("outcome=\"{outcome}\"")).count() + text.matches(&format!("\"outcome\":\"{outcome}\"")).count(),
                1,
                "{end:?}: {text}"
            );
            if panics {
                let last = got.last().expect("a frame of the gateway");
                assert!(std::str::from_utf8(last).unwrap().contains("The gateway lost the stream."), "{last:?}");
            }
            // The record does not change later.
            tokio::time::sleep(Duration::from_secs(1000)).await;
            assert_eq!(run.calls.records().len(), 1, "{end:?}");
        }
    }

    /// The client goes away while a frame waits for its place in the channel. The gateway did not give this frame
    /// to the answer stream, so it does not count its bytes. A run that the agent finished is `client_closed` too.
    #[tokio::test(start_paused = true)]
    async fn a_frame_that_waits_when_the_client_goes_away_is_not_in_the_bytes() {
        for chunk in [
            "data: {\"type\":\"A\"}\n\ndata: {\"type\":\"B\"}\n\ndata: {\"type\":\"C\"}\n\n",
            "data: {\"type\":\"A\"}\n\ndata: {\"type\":\"B\"}\n\ndata: {\"type\":\"RUN_FINISHED\"}\n\n",
        ] {
            let mut run = Running::start([(0, chunk)]).await;
            let first = run.frames.next().await.expect("the first event");
            // The relay puts the second frame into the channel, and the third one waits.
            tokio::time::sleep(Duration::from_secs(1)).await;
            assert!(run.calls.records().is_empty());
            run.frames = stream::empty().boxed();
            tokio::time::sleep(Duration::from_secs(1)).await;
            let records = run.calls.records();
            assert_eq!(records.len(), 1, "{chunk}");
            let r = &records[0];
            assert_eq!((r.stream_end, r.events), (Some(StreamEnd::ClientClosed), 3), "{chunk}");
            // The first two frames have the same length.
            assert_eq!(r.response_bytes, 2 * first.len() as u64, "{chunk}");
        }
    }

    /// The comments and the final error frame of the gateway are bytes of the answer.
    #[tokio::test(start_paused = true)]
    async fn the_bytes_are_the_bytes_of_the_answer() {
        // The steps, the number of comments, and whether the gateway ends the run.
        for (steps, want_comments, ended_by_gateway) in [
            (vec![(0, TEXT)], 39, true),
            (vec![(0, TEXT), (100, FINISHED), (0, "")], 6, false),
            (vec![(10, "data: nope\n\n")], 0, true),
        ] {
            let mut run = Running::start(steps).await;
            let (mut bytes, mut comments, mut last) = (0, 0, Bytes::new());
            while let Some(frame) = run.frames.next().await {
                bytes += frame.len() as u64;
                comments += usize::from(frame == KEEPALIVE);
                last = frame;
            }
            assert_eq!(comments, want_comments);
            let last = std::str::from_utf8(&last).unwrap();
            assert_eq!(last.contains("RUN_ERROR"), ended_by_gateway, "{last}");
            let records = run.calls.records();
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].response_bytes, bytes, "{want_comments} {ended_by_gateway}");
        }
    }
}
