// SPDX-License-Identifier: Apache-2.0

//! A run on an external agent (SMA-1040, spec SMA-1038 section 8).
//!
//! [`AgentProxy::admit`] decides if the caller can use the agent. [`AgentProxy::run`] checks the body,
//! binds the thread id, calls the agent and gives the event stream for the client.
//!
//! ## One answer for each refusal
//! An unknown label, a disabled agent, a different org, a different protocol, a missing entry path and a
//! refused `InvokeAgent` give `AgentNotFound`. The time must not show the difference either, so the gateway
//! asks IAM in each case. For a label with no route it asks about an agent id that it computes from the
//! org and the label, and it ignores the answer. The id is stable, so a cache of IAM shows no difference.
//! Such a question can write a denied row to the audit log of IAM, with an agent id that does not exist.

use std::collections::VecDeque;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use bytes::Bytes;
use futures::{Stream, StreamExt, stream};
use metrics::{counter, histogram};
use paigasus_gateway_core::agui::{BoundThreadId, EntryPath as ThreadPath, EventFilter, FilterItem, InputError, InputRules, RunEnd, StreamFailure, ThreadKey, ThreadParts, parse_run_input};
use paigasus_iam_core::tenancy::AgentId;
use paigasus_kernel::Prn;
use paigasus_observability::names;
use paigasus_proto::paigasus::common::v1::ErrorReason;
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;
use uuid::Uuid;

use crate::adapters::agent_client::{AgentCallError, AgentClients, AgentStream};
use crate::adapters::deny_list::DenyList;
use crate::adapters::http::GatewayError;
use crate::adapters::http::auth::authorize_agent_for;
use crate::adapters::iam::{AgentAuthz, CallerCredential};
use crate::application::agent_routes::AgentRouteCache;
use crate::domain::agent_routes::{AgentProtocol, AgentRoute, EntryPath};
use crate::domain::{CallerContext, Credential};

/// Each value of the label `outcome`.
const OUTCOMES: [&str; 13] = [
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
];
const COMPLETED: &str = "completed";
/// The agent ended the run with `RUN_ERROR`.
const AGENT_ERROR: &str = "agent_error";
const CLIENT_CLOSED: &str = "client_closed";
const BROKEN: &str = "broken";
const STREAM_LIMIT: &str = "stream_limit";
const EVENT_REFUSED: &str = "event_refused";

/// The counter series at 0, so that a rule sees the first failure.
pub fn prime_agent_run_metrics() {
    for outcome in OUTCOMES {
        counter!(names::GATEWAY_AGENT_RUNS_TOTAL, "outcome" => outcome).increment(0);
    }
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
    pub max_event_bytes: usize,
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

/// The external agents of the gateway.
pub struct AgentProxy {
    routes: Arc<AgentRouteCache>,
    clients: AgentClients,
    denied: Arc<DenyList>,
    authz: Arc<dyn AgentAuthz>,
    thread_key: ThreadKey,
    settings: AgentRunSettings,
}

impl AgentProxy {
    #[must_use]
    pub fn new(routes: Arc<AgentRouteCache>, clients: AgentClients, denied: Arc<DenyList>, authz: Arc<dyn AgentAuthz>, thread_key: ThreadKey, settings: AgentRunSettings) -> Self {
        Self {
            routes,
            clients,
            denied,
            authz,
            thread_key,
            settings,
        }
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
    /// for each refusal, or the error of the question to IAM.
    pub async fn admit(&self, caller: &AgentCaller, org: Uuid, label: &str) -> Result<Arc<AgentRoute>, GatewayError> {
        if !self.denied.ready() {
            return Err(GatewayError::AgentRegistryUnavailable);
        }
        // Computed for each request, so that an unknown label does not take longer than a known one.
        let absent = self.absent_agent(org, label);
        // The cache keeps an entry for each org that it is asked for, and a person can name each UUID in the
        // header. A person with no relation to the org can have a right only through a policy of the operator,
        // which also permits an agent that does not exist. So this question comes before the cache. IAM takes a
        // DPoP proof for one question only, so such a person needs a grant when they use DPoP.
        if !caller.org_known && !self.ask(caller, org, absent).await? {
            tracing::info!(reason = "org", principal = %caller.context.principal_prn, "agent call refused");
            return Err(GatewayError::AgentNotFound);
        }
        let route = self.routes.route(org, label).await.map_err(|_| GatewayError::AgentRegistryUnavailable)?;
        let agent = route.as_ref().map_or(absent, |r| r.agent_id);
        let allowed = self.ask(caller, org, agent).await?;
        let reason = match &route {
            None => "no_route",
            Some(r) if r.protocol != AgentProtocol::AgUi => "protocol",
            Some(r) if !r.permits(EntryPath::Interactive) => "entry_path",
            Some(_) if !allowed => "right",
            Some(r) => return Ok(Arc::clone(r)),
        };
        // The label of the request is not in the line: it can be any text.
        tracing::info!(reason, org = %org, principal = %caller.context.principal_prn, label = route.as_ref().map(|r| r.label.as_str()), "agent call refused");
        Err(GatewayError::AgentNotFound)
    }

    /// The question `InvokeAgent` for an interactive call.
    async fn ask(&self, caller: &AgentCaller, org: Uuid, agent: Uuid) -> Result<bool, GatewayError> {
        let key_id = match &caller.context.credential {
            Credential::ApiKey { key_id } => Some(key_id.as_str()),
            Credential::Oidc => None,
        };
        let resource = AgentId::from_parts(org, agent).canonical();
        authorize_agent_for(self.authz.as_ref(), &caller.credential, &caller.context.principal_prn, &resource, EntryPath::Interactive, key_id).await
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
    /// The body breaks a rule, or the agent gave no event stream.
    pub async fn run(&self, caller: &AgentCaller, org: Uuid, route: &AgentRoute, body: &[u8]) -> Result<AgentRun, RunRefusal> {
        let rules = InputRules {
            max_request_bytes: self.settings.max_request_bytes,
            allow_system_messages: route.allow_system_messages,
        };
        let input = parse_run_input(body, &rules).map_err(RunRefusal::Input)?;
        // The service account of a key, or the user: never the id of the key.
        let principal = Prn::parse(&caller.context.principal_prn).map_err(|_| RunRefusal::Gateway(GatewayError::Internal))?.resource_id();
        let bound = self.bind(org, principal, route.agent_id, input.thread_id());
        let dropped_fields = input.dropped().header_value();
        let mut record = RunRecord::new(caller, org, route, dropped_fields.clone());
        let deadline = record.started + self.settings.max_stream;
        let upstream = match self.clients.start(org, &route.url, input.to_body(&bound)).await {
            Ok(upstream) => upstream,
            Err(e) => {
                let refusal = match e {
                    AgentCallError::Credential => GatewayError::AgentCredentialRefused,
                    _ => GatewayError::AgentUnavailable,
                };
                record.outcome = e.outcome();
                record.status = Some(refusal.status().as_u16());
                return Err(RunRefusal::Gateway(refusal));
            }
        };
        record.status = Some(200);
        let relay = Relay {
            upstream,
            filter: EventFilter::new(self.settings.max_event_bytes, &bound, input.thread_id()),
            ready: VecDeque::new(),
            deadline,
            record,
        };
        Ok(AgentRun {
            dropped_fields,
            events: relay.spawn().boxed(),
        })
    }
}

/// The log line and the metrics of one call to an agent. The drop writes them, so a client that goes away
/// gets a line too. It holds no content.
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
}

impl RunRecord {
    fn new(caller: &AgentCaller, org: Uuid, route: &AgentRoute, dropped_fields: Option<String>) -> Self {
        Self {
            run_id: uuid::Builder::from_random_bytes(rand::random()).into_uuid(),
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
        }
    }
}

impl Drop for RunRecord {
    fn drop(&mut self) {
        let elapsed = self.started.elapsed();
        counter!(names::GATEWAY_AGENT_RUNS_TOTAL, "outcome" => self.outcome).increment(1);
        histogram!(names::GATEWAY_AGENT_RUN_DURATION_SECONDS, "outcome" => self.outcome).record(elapsed.as_secs_f64());
        tracing::info!(
            agent_run_id = %self.run_id,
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
/// with the stream of the agent, at the deadline, or when the client goes away: the drop of `upstream` closes the
/// connection to the agent.
struct Relay {
    upstream: AgentStream,
    filter: EventFilter,
    /// The frames that are not in the channel yet.
    ready: VecDeque<Bytes>,
    deadline: Instant,
    record: RunRecord,
}

/// How the stream of the agent ended: the outcome, the error code and the text for the client.
type Failure = (&'static str, &'static LazyLock<String>, &'static str);

impl Relay {
    /// Start the task and give the frames for the client.
    fn spawn(self) -> impl Stream<Item = Bytes> + Send {
        let (frames, mut body) = mpsc::channel(1);
        // The rest goes around the channel. So the task never waits for the client after the end.
        let (rest, last) = oneshot::channel();
        tokio::spawn(self.run(frames, rest));
        stream::poll_fn(move |cx| body.poll_recv(cx)).chain(stream::once(last).flat_map(|rest| {
            // No rest means that the task panicked, because the body is still here.
            stream::iter(rest.unwrap_or_else(|_| VecDeque::from([run_error(&AGENT_UNAVAILABLE, "The gateway lost the stream.")])))
        }))
    }

    async fn run(mut self, frames: mpsc::Sender<Bytes>, rest: oneshot::Sender<VecDeque<Bytes>>) {
        let failure = tokio::select! {
            failure = self.relay(&frames) => Some(failure),
            () = frames.closed() => None,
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
        // The client got the end of the run when only comments wait. A later close does not change the outcome.
        let sent = ready.iter().all(|frame| frame.starts_with(b":"));
        record.outcome = match (filter.run_end(), failure) {
            (Some(_), None) if !sent => CLIENT_CLOSED,
            (Some(RunEnd::Finished), _) => COMPLETED,
            (Some(RunEnd::Error), _) => AGENT_ERROR,
            (None, None) => CLIENT_CLOSED,
            (None, Some((outcome, code, text))) => {
                ready.push_back(run_error(code, text));
                outcome
            }
        };
        // The log line comes before the end of the body.
        drop(record);
        let _ = rest.send(ready);
    }

    /// Relay until the stream ends. The result counts only when the agent did not end the run.
    async fn relay(&mut self, frames: &mpsc::Sender<Bytes>) -> Failure {
        loop {
            while !self.ready.is_empty() {
                match tokio::time::timeout_at(self.deadline, frames.reserve()).await {
                    Ok(Ok(place)) => {
                        if let Some(frame) = self.ready.pop_front() {
                            place.send(frame);
                        }
                    }
                    // The client went away, and `run` sees it too.
                    Ok(Err(_)) => std::future::pending().await,
                    Err(_) => return LIMIT,
                }
            }
            // `timeout_at` reads the stream first, so an agent that always has data would never reach it.
            if Instant::now() >= self.deadline {
                return LIMIT;
            }
            let Ok(read) = tokio::time::timeout_at(self.deadline, self.upstream.next()).await else {
                return LIMIT;
            };
            let (items, end) = match read {
                Some(Ok(chunk)) => (self.filter.push(&chunk), None),
                Some(Err(_)) => return (BROKEN, &AGENT_UNAVAILABLE, "The connection to the agent broke."),
                None => (self.filter.finish(), Some((BROKEN, &AGENT_UNAVAILABLE, "The agent ended the stream before the end of the run."))),
            };
            if let Some(failure) = self.accept(items).or(end) {
                return failure;
            }
        }
    }

    /// Take the items of the filter. A failure is the last item.
    fn accept(&mut self, items: Vec<FilterItem>) -> Option<Failure> {
        for item in items {
            match item {
                FilterItem::Frame(frame) => {
                    self.record.events += 1;
                    self.ready.push_back(frame);
                }
                FilterItem::Comment(frame) => self.ready.push_back(frame),
                FilterItem::Dropped(_) => self.record.dropped_events += 1,
                FilterItem::Failed(failure) => {
                    let text = match failure {
                        StreamFailure::EventTooLarge => "An event of the agent is too large.",
                        StreamFailure::MalformedEvent => "An event of the agent is not valid.",
                        StreamFailure::ReservedInterrupt => "The agent used a reserved interrupt reason.",
                    };
                    return Some((EVENT_REFUSED, &AGENT_EVENT_REFUSED, text));
                }
            }
        }
        None
    }
}

const LIMIT: Failure = (STREAM_LIMIT, &AGENT_STREAM_LIMIT, "The run reached the time limit of the gateway.");

/// The `RUN_ERROR` event of the gateway.
fn run_error(code: &str, message: &str) -> Bytes {
    let event = serde_json::json!({"type": "RUN_ERROR", "message": message, "code": code});
    Bytes::from(format!("data: {event}\n\n"))
}

static AGENT_UNAVAILABLE: LazyLock<String> = LazyLock::new(|| wire(ErrorReason::AgentUnavailable));
static AGENT_STREAM_LIMIT: LazyLock<String> = LazyLock::new(|| wire(ErrorReason::AgentStreamLimit));
static AGENT_EVENT_REFUSED: LazyLock<String> = LazyLock::new(|| wire(ErrorReason::AgentEventRefused));

fn wire(reason: ErrorReason) -> String {
    reason.as_wire_reason().expect("a declared reason is never the sentinel")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_call_error_has_a_primed_outcome() {
        use AgentCallError::{Address, Connect, Credential, NotSse, Redirect, Status, Timeout};
        for e in [Address, Connect, Timeout, Redirect, Credential, Status, NotSse] {
            assert!(OUTCOMES.contains(&e.outcome()), "{e:?}");
        }
    }
}
