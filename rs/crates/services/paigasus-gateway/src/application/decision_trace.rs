// SPDX-License-Identifier: Apache-2.0

//! The use case of the tenant export route (SMA-802 spec 5.7): the order is input, limits, audited
//! authorization, read, export, body. The HTTP adapter only resolves the caller and the query and calls
//! [`DecisionTraceExport::run`].
//!
//! The org slot and the semaphore permit are taken BEFORE the audited authorization, so a flood of calls
//! cannot write unlimited audit rows. The CPU stage (export and serialization) runs in `spawn_blocking`
//! and owns the slot, so a call that is dropped or timed out cannot start a second export while the first
//! still holds its memory (spec A3, ruling P10). A drop during the read releases the slot at once.

use std::collections::{BTreeMap, HashSet};
use std::fmt::{self, Write as _};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use metrics::counter;
use paigasus_gateway_core::decision_log::trace::SkipReason;
use paigasus_observability::names;
use serde::{Serialize, Serializer};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tonic::Code;
use tracing::{error, info};
use uuid::Uuid;

use crate::adapters::decision_log::jetstream::MAX_AGE_SECS;
use crate::adapters::decision_log::reader::ReaderError;
use crate::adapters::http::auth::authz_error;
use crate::adapters::http::error::{GatewayError, RangeRefusal};
use crate::adapters::iam::{CallerCredential, Iam, IamError};
use crate::application::decision_export::{Audience, DEFAULT_MAX_LAG, Export, ExportError, Exported, Filters, ItemKind, RecordStream, TraceQuery, export};
use crate::application::decision_source::DecisionSource;

/// The warning for a range that ends in the last 10 minutes.
pub const RECENT_WARNING: &str = "Decisions of the last 10 minutes can be missing, because the relay to NATS is asynchronous.";

const RECENT_SECS: u64 = 600;
const RETRY_AFTER_SECS: u32 = 10;
const RETENTION_DAYS: u32 = 30;
const ACTION: &str = "ExportToolDecisions";

/// Who asks: the resolved caller of the route.
#[derive(Clone, Debug)]
pub struct ExportCaller {
    pub principal_prn: String,
    pub org: Uuid,
    pub credential: CallerCredential,
    /// The id of the API key, as IAM gives it. `None` for a signed-in person. The screen route
    /// keeps it for the usage record of the judge (SMA-1173).
    pub key_id: Option<String>,
    /// The prefix of the API key. `None` for a signed-in person.
    pub key_prefix: Option<String>,
}

/// The checked query of the route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceRequest {
    pub since: SystemTime,
    pub until: SystemTime,
    pub filters: Filters,
}

/// The limits of one export (from `[decision_log.export]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportLimits {
    pub max_events: usize,
    pub max_range_days: u32,
    pub max_concurrent: usize,
    pub timeout: Duration,
}

/// The org slot and the permit. Dropping it releases both.
#[must_use = "dropping the slot releases the org and the permit"]
pub struct ExportSlot {
    org: Uuid,
    in_flight: Arc<Mutex<HashSet<Uuid>>>,
    _permit: OwnedSemaphorePermit,
}

impl Drop for ExportSlot {
    fn drop(&mut self) {
        self.in_flight.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.org);
    }
}

/// The JSON body and the slot that bounds it. The slot stays with the body until the body is fully sent or
/// dropped (ruling P10, amended): `max_concurrent` then bounds the bodies that are still in flight to slow
/// clients, not only the CPU stage. The fields are private: the only way out is
/// `axum::body::Body::from`, whose stream owns the slot and drops it when the stream ends or the body is dropped.
#[must_use = "dropping the body releases the export slot"]
pub struct ExportBody {
    bytes: Vec<u8>,
    slot: ExportSlot,
}

impl ExportBody {
    /// The length of the body in bytes, for a `Content-Length` header.
    #[must_use]
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// Whether the body has no bytes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
}

impl From<ExportBody> for axum::body::Body {
    fn from(body: ExportBody) -> Self {
        let ExportBody { bytes, slot } = body;
        // The state holds the chunk until the first poll and the slot until the poll that ends the stream.
        let stream = futures::stream::unfold((Some(bytes::Bytes::from(bytes)), Some(slot)), |(chunk, slot)| async move {
            chunk.map(|c| (Ok::<_, std::convert::Infallible>(c), (None, slot)))
        });
        axum::body::Body::from_stream(stream)
    }
}

impl fmt::Debug for ExportSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ExportSlot")
    }
}

impl fmt::Debug for ExportBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ExportBody({} bytes)", self.bytes.len())
    }
}

/// The export use case.
pub struct DecisionTraceExport {
    source: Arc<dyn DecisionSource>,
    iam: Arc<dyn Iam>,
    semaphore: Arc<Semaphore>,
    in_flight: Arc<Mutex<HashSet<Uuid>>>,
    limits: ExportLimits,
    clock: Arc<dyn Fn() -> SystemTime + Send + Sync>,
    cpu_hook: Option<Arc<dyn Fn() + Send + Sync>>,
}

pub(crate) struct Failure {
    pub(crate) err: GatewayError,
    pub(crate) outcome: &'static str,
}

pub(crate) fn fail(err: GatewayError, outcome: &'static str) -> Failure {
    Failure { err, outcome }
}

fn busy() -> Failure {
    fail(GatewayError::RateLimited { retry_after_secs: RETRY_AFTER_SECS }, "busy")
}

pub(crate) fn rfc3339(t: SystemTime) -> String {
    OffsetDateTime::from(t).format(&Rfc3339).unwrap_or_else(|_| "?".to_owned())
}

/// The failure of the CPU stage.
pub(crate) enum Blocking {
    Export(ExportError),
    Json,
}

/// The CPU stage of one export: it gets the query, the events, the time bound that ended the read, and whether
/// the range ends in the last 10 minutes. It returns the body bytes and the number of lines.
pub(crate) type Build = Box<dyn FnOnce(&TraceQuery, Vec<Exported>, Option<SystemTime>, bool) -> Result<(Vec<u8>, usize), Blocking> + Send>;

/// What differs between the exports that share the steps of [`DecisionTraceExport::run_plan`].
pub(crate) struct Plan {
    pub(crate) records: RecordStream,
    pub(crate) since: SystemTime,
    pub(crate) until: SystemTime,
    pub(crate) filters: Filters,
    /// Audit detail that the filters do not hold.
    pub(crate) extra_detail: BTreeMap<String, String>,
    pub(crate) build: Build,
}

impl DecisionTraceExport {
    #[must_use]
    pub fn new(source: Arc<dyn DecisionSource>, iam: Arc<dyn Iam>, limits: ExportLimits, clock: Arc<dyn Fn() -> SystemTime + Send + Sync>) -> Self {
        Self {
            source,
            iam,
            semaphore: Arc::new(Semaphore::new(limits.max_concurrent)),
            in_flight: Arc::new(Mutex::new(HashSet::new())),
            limits,
            clock,
            cpu_hook: None,
        }
    }

    /// Test seam: `hook` runs in the blocking stage before `export()`, while the closure owns the slot.
    #[doc(hidden)]
    #[must_use]
    pub fn with_cpu_hook(mut self, hook: Arc<dyn Fn() + Send + Sync>) -> Self {
        self.cpu_hook = Some(hook);
        self
    }

    /// The number of orgs with an export in flight (the slot is held).
    #[must_use]
    pub fn in_flight(&self) -> usize {
        self.in_flight.lock().unwrap_or_else(PoisonError::into_inner).len()
    }

    /// Run one export and return the JSON body.
    ///
    /// # Errors
    ///
    /// The [`GatewayError`] that the route answers with.
    pub async fn run(&self, caller: &ExportCaller, req: TraceRequest) -> Result<ExportBody, GatewayError> {
        let started = Instant::now();
        let (since_in, until_in) = (rfc3339(req.since), rfc3339(req.until));
        let plan = Plan {
            records: RecordStream::Gateway,
            since: req.since,
            until: req.until,
            filters: req.filters,
            extra_detail: BTreeMap::new(),
            build: Box::new(|query, events, stopped_at, recent| {
                let mut out = export(query, events).map_err(Blocking::Export)?;
                out.summary.read_stopped_at = stopped_at;
                let lines = out.lines.len();
                build_body(&out, recent).map(|bytes| (bytes, lines)).map_err(|()| Blocking::Json)
            }),
        };
        let result = self.run_plan(caller, plan).await;
        let (outcome, lines) = match &result {
            Ok((_, lines)) => ("ok", *lines),
            Err(f) => (f.outcome, 0),
        };
        counter!(names::GATEWAY_DECISION_TRACE_EXPORTS_TOTAL, "outcome" => outcome).increment(1);
        let correlation_id = paigasus_observability::current_ids().map(|ids| ids.correlation_id.to_string());
        info!(
            org = %caller.org,
            since = %since_in,
            until = %until_in,
            lines,
            outcome,
            duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            correlation_id = correlation_id.as_deref().unwrap_or("-"),
            "decision trace export finished"
        );
        result.map(|(body, _)| body).map_err(|f| f.err)
    }

    /// The steps that every export shares: input, limits, audited authorization, read, CPU stage.
    pub(crate) async fn run_plan(&self, caller: &ExportCaller, req: Plan) -> Result<(ExportBody, usize), Failure> {
        // 1. Input.
        let now = (self.clock)();
        let until = req.until.min(now);
        let bad = |refusal: RangeRefusal, param: &'static str| fail(GatewayError::DecisionRangeInvalid { refusal, param }, "bad_request");
        if req.since > now {
            return Err(bad(RangeRefusal::SinceInFuture, "since"));
        }
        if req.since >= until {
            return Err(bad(RangeRefusal::SinceNotBeforeUntil, "since"));
        }
        let max_span = Duration::from_secs(u64::from(self.limits.max_range_days) * 86_400);
        if until.duration_since(req.since).is_ok_and(|d| d > max_span) {
            return Err(bad(RangeRefusal::SpanTooLong { max_days: self.limits.max_range_days }, "since"));
        }
        if now.duration_since(req.since).is_ok_and(|d| d > Duration::from_secs(MAX_AGE_SECS)) {
            return Err(bad(RangeRefusal::BeforeRetention { retention_days: RETENTION_DAYS }, "since"));
        }
        let recent = now.duration_since(until).is_ok_and(|d| d < Duration::from_secs(RECENT_SECS));

        let mut detail = req.extra_detail;
        detail.insert("since".to_owned(), rfc3339(req.since));
        detail.insert("until".to_owned(), rfc3339(until));
        if let Some(p) = &req.filters.principal {
            detail.insert("principal".to_owned(), p.clone());
        }
        if let Some(k) = &req.filters.api_key {
            detail.insert("api_key".to_owned(), k.clone());
        }

        // 2. Limits, before IAM.
        if !self.in_flight.lock().unwrap_or_else(PoisonError::into_inner).insert(caller.org) {
            return Err(busy());
        }
        let Ok(permit) = Arc::clone(&self.semaphore).try_acquire_owned() else {
            self.in_flight.lock().unwrap_or_else(PoisonError::into_inner).remove(&caller.org);
            return Err(busy());
        };
        let slot = ExportSlot {
            org: caller.org,
            in_flight: Arc::clone(&self.in_flight),
            _permit: permit,
        };

        // 3. The audited authorization. The time limit starts here, so a stalled IAM call ends
        // with the same timeout as the read. The slot and the permit drop with this future.
        let deadline = tokio::time::Instant::now() + self.limits.timeout;
        let org_prn = format!("prn:pgs:iam:::organization/{}", caller.org.hyphenated());
        let authorized = match tokio::time::timeout_at(deadline, self.iam.authorize_audited(&caller.credential, &caller.principal_prn, ACTION, &org_prn, &detail)).await {
            Ok(result) => result,
            Err(_) => return Err(fail(GatewayError::DecisionExportUnavailable, "timeout")),
        };
        match authorized {
            Ok(true) => {}
            Ok(false) => return Err(fail(GatewayError::AuthzDenied, "denied")),
            Err(IamError::Connect(_)) => return Err(fail(GatewayError::IamUnavailable, "unavailable")),
            Err(IamError::Rpc(status)) => {
                let err = match status.code() {
                    Code::Unavailable | Code::DeadlineExceeded | Code::Unimplemented => GatewayError::IamUnavailable,
                    Code::InvalidArgument => {
                        error!(org = %caller.org, "IAM refused the export audit request as invalid: gateway defect");
                        GatewayError::Internal
                    }
                    _ => authz_error(IamError::Rpc(status)),
                };
                let outcome = if matches!(err, GatewayError::IamUnavailable | GatewayError::Internal) {
                    "unavailable"
                } else {
                    "denied"
                };
                return Err(fail(err, outcome));
            }
        }

        // 4. Read, export, serialize, all under the time limit.
        let max_events = u32::try_from(self.limits.max_events).unwrap_or(u32::MAX);
        let too_many = move || fail(GatewayError::DecisionExportTooLarge { max_events }, "too_many");
        let query = TraceQuery {
            records: req.records,
            org: caller.org,
            since: req.since,
            until,
            principal: req.filters.principal,
            api_key: req.filters.api_key,
            max_lag: DEFAULT_MAX_LAG,
            max_events: self.limits.max_events,
        };
        let source = Arc::clone(&self.source);
        let cpu_hook = self.cpu_hook.clone();
        let build = req.build;
        let work = async move {
            let read = source.read(&query).await.map_err(|e| match e {
                ReaderError::TooMany => too_many(),
                ReaderError::ConsumerLimit => busy(),
                _ => fail(GatewayError::DecisionExportUnavailable, "unavailable"),
            })?;
            let stopped_at = read.stopped_at;
            let events = read.events;
            let caller_org = query.org;
            let hook = cpu_hook;
            let joined = tokio::task::spawn_blocking(move || {
                // The closure owns the slot until it ends. On success the slot moves into the body.
                let slot = slot;
                if let Some(h) = &hook {
                    h();
                }
                build(&query, events, stopped_at, recent).map(|(bytes, lines)| (ExportBody { bytes, slot }, lines))
            })
            .await;
            match joined {
                Ok(Ok(done)) => Ok(done),
                Ok(Err(Blocking::Export(ExportError::TooMany))) => Err(too_many()),
                Ok(Err(Blocking::Export(ExportError::WrongOrg(what)))) => {
                    error!(caller_org = %caller_org, event = %what, "the decision stream holds an event of another org for this export");
                    Err(fail(GatewayError::Internal, "wrong_org"))
                }
                Ok(Err(Blocking::Json)) | Err(_) => Err(fail(GatewayError::DecisionExportUnavailable, "unavailable")),
            }
        };
        match tokio::time::timeout_at(deadline, work).await {
            Ok(result) => result,
            Err(_) => Err(fail(GatewayError::DecisionExportUnavailable, "timeout")),
        }
    }
}

/// The trace text: each line, then `\n`. Written through `collect_str`, so no joined `String` exists.
struct TraceText<'a>(&'a [String]);

impl fmt::Display for TraceText<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for line in self.0 {
            f.write_str(line)?;
            f.write_char('\n')?;
        }
        Ok(())
    }
}

impl Serialize for TraceText<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

/// `skipped` as a map in the order of the summary.
struct Skipped<'a>(&'a [(SkipReason, usize)]);

impl Serialize for Skipped<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = s.serialize_map(Some(self.0.len()))?;
        for (reason, n) in self.0 {
            map.serialize_entry(reason.as_str(), n)?;
        }
        map.end()
    }
}

#[derive(Serialize)]
struct Body<'a> {
    org: String,
    since: String,
    until: String,
    lines: usize,
    skipped: Skipped<'a>,
    summary: Vec<String>,
    warnings: Vec<String>,
    trace: TraceText<'a>,
}

/// Build the JSON body. Public for `tests/export_budget.rs`, which measures this exact builder.
///
/// # Errors
///
/// `()` when the serializer fails (it does not, for these types).
#[allow(clippy::result_unit_err)]
pub fn build_body(out: &Export, recent: bool) -> Result<Vec<u8>, ()> {
    let mut summary = Vec::new();
    let mut warnings = Vec::new();
    if recent {
        warnings.push(RECENT_WARNING.to_owned());
    }
    for item in out.summary.items(Audience::Console) {
        let text = item.lines.join(" ");
        match item.kind {
            ItemKind::Count => summary.push(text),
            ItemKind::Warning => warnings.push(text),
        }
    }
    let trace_bytes: usize = out.lines.iter().map(|l| l.len() + 1).sum();
    let body = Body {
        org: out.summary.org.to_string(),
        since: rfc3339(out.summary.since),
        until: rfc3339(out.summary.until),
        lines: out.lines.len(),
        skipped: Skipped(&out.summary.skipped),
        summary,
        warnings,
        trace: TraceText(&out.lines),
    };
    let mut buf = Vec::with_capacity(trace_bytes + 4096);
    serde_json::to_writer(&mut buf, &body).map_err(|_| ())?;
    Ok(buf)
}
