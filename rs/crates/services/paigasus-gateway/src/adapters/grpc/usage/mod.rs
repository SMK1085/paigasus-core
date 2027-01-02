// SPDX-License-Identifier: Apache-2.0

//! `paigasus.gateway.v1.UsageService` (SMA-1158). The four calls have one path: a place of the
//! place of the authentication, the authentication, the places of the principal and of the replica,
//! the checks of the request, the authorization, a place at the store, the read and the conversion.
//! So an unknown caller never causes a database query, and a caller with no right causes none
//! either.
//!
//! The metrics and the log of a call hold no tenant value.
//!
//! Each call gives one sample. A client that gives up, or the time limit of the server, drops the
//! future of the call, and its result is `cancelled`. A read of the store runs in its own task and
//! goes on. When it ends with no call that takes its answer, it counts in a second counter, so a
//! slow or a failed store is visible also when each client gives up first.
//!
//! The two export calls (SMA-1179), `GetUsageExportStatus` and `TestUsageExport`, are stubs. They
//! answer `capability-disabled` to each caller, and read no credential, no store and no IAM answer.
//! They write no sample, and they are not in `METHODS`.

pub mod convert;
pub mod request;
pub mod token;

use std::future::Future;
use std::net::IpAddr;
use std::sync::Arc;

use async_trait::async_trait;
use paigasus_observability::names;
use paigasus_proto::paigasus::common::v1::{Capability, ErrorReason};
use paigasus_proto::paigasus::gateway::v1 as pb;
use paigasus_proto::paigasus::gateway::v1::usage_service_server::UsageService;
use tokio::time::{Instant, timeout, timeout_at};
use tonic::metadata::MetadataMap;
use tonic::{Code, Request, Response, Status};
use tonic_types::StatusExt;
use tracing::Instrument;

use crate::adapters::grpc::connections::ConnectionInfo;
use crate::adapters::grpc::status::{capability_disabled, from_gateway_error, from_read_error, invalid_field, usage_status};
use crate::adapters::grpc::usage::request::InvalidField;
use crate::adapters::http::auth::{UsageCaller, authenticate_usage_caller, usage_token};
use crate::adapters::http::error::GatewayError;
use crate::adapters::iam::{Iam, TenancyNodes};
use crate::application::usage_read::access::authorize_usage_read;
use crate::application::usage_read::limits::{CallPermit, IAM_LIMIT, PrincipalPermit, READ_LIMIT, ReadLimits};
use crate::domain::usage_read::{UsageReadError, UsageReader, UsageScope, UsageView, Visibility};

/// The service of the usage reads.
pub struct UsageGrpc {
    iam: Arc<dyn Iam>,
    nodes: Arc<dyn TenancyNodes>,
    reader: Arc<dyn UsageReader>,
    limits: Arc<ReadLimits>,
}

impl UsageGrpc {
    #[must_use]
    pub fn new(iam: Arc<dyn Iam>, nodes: Arc<dyn TenancyNodes>, reader: Arc<dyn UsageReader>, limits: ReadLimits) -> Self {
        Self {
            iam,
            nodes,
            reader,
            limits: Arc::new(limits),
        }
    }
}

const REPORT: &str = "GetUsageReport";
const FACETS: &str = "ListUsageFacets";
const RECORDS: &str = "ListUsageRecords";
const RECORD: &str = "GetUsageRecord";
const METHODS: [&str; 4] = [REPORT, FACETS, RECORDS, RECORD];
const RESULTS: [&str; 9] = ["ok", "denied", "invalid", "limited", "iam_unavailable", "store_unavailable", "too_slow", "error", CANCELLED];
/// The result of a call that ended with no answer.
const CANCELLED: &str = "cancelled";
/// The results of a read of the store whose call is gone.
const ABANDONED: [&str; 5] = ["ok", "invalid", "store_unavailable", "too_slow", "error"];

/// Sets each counter series of the reads to zero, so that the first failed read is not the first
/// sample of its series.
pub fn prime_usage_read_metrics() {
    for method in METHODS {
        for result in RESULTS {
            metrics::counter!(names::GATEWAY_USAGE_READS_TOTAL, "method" => method, "result" => result).increment(0);
        }
        for result in ABANDONED {
            metrics::counter!(names::GATEWAY_USAGE_ABANDONED_READS_TOTAL, "method" => method, "result" => result).increment(0);
        }
    }
}

/// The `result` label of an answer. A record that does not exist is an ordinary answer.
fn result_label(status: &Status) -> &'static str {
    match status.code() {
        Code::Unauthenticated | Code::PermissionDenied => "denied",
        Code::InvalidArgument => "invalid",
        Code::ResourceExhausted => "limited",
        Code::NotFound => "ok",
        Code::Unavailable => {
            let info = status.get_details_error_info();
            let is = |reason: ErrorReason| info.as_ref().is_some_and(|i| Some(i.reason.as_str()) == reason.as_wire_reason().as_deref());
            if is(ErrorReason::IamUnavailable) {
                "iam_unavailable"
            } else if info.as_ref().and_then(|i| i.metadata.get("retryable")).is_some_and(|r| r == "false") {
                "too_slow"
            } else {
                "store_unavailable"
            }
        }
        _ => "error",
    }
}

fn not_found() -> Status {
    usage_status(ErrorReason::UsageRecordNotFound, Code::NotFound, None, false)
}

fn limited() -> Status {
    usage_status(ErrorReason::RateLimited, Code::ResourceExhausted, None, true)
}

/// An admitted call: the caller, its two places and the end of the time of its IAM steps.
struct Call {
    caller: UsageCaller,
    iam_deadline: Instant,
    _places: (PrincipalPermit, CallPermit),
}

/// The sample and the log line of one call. The drop writes them, so a call whose future is
/// dropped also counts.
struct CallRecord {
    method: &'static str,
    started: Instant,
    /// `(result, visibility)`. It stays `cancelled` when the call gives no answer.
    outcome: (&'static str, &'static str),
}

impl CallRecord {
    fn new(method: &'static str) -> Self {
        Self {
            method,
            started: Instant::now(),
            outcome: (CANCELLED, "none"),
        }
    }
}

impl Drop for CallRecord {
    fn drop(&mut self) {
        let (method, (result, visibility)) = (self.method, self.outcome);
        let duration = self.started.elapsed();
        metrics::counter!(names::GATEWAY_USAGE_READS_TOTAL, "method" => method, "result" => result).increment(1);
        metrics::histogram!(names::GATEWAY_USAGE_READ_DURATION_SECONDS, "method" => method).record(duration.as_secs_f64());
        tracing::info!(method, result, visibility, duration_ms = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX), "usage read");
    }
}

/// The answer of a read of the store, on its way from the task of the read to its call. Its drop
/// with the answer still in it means that the call is gone.
struct Answer<T> {
    method: &'static str,
    answer: Option<Result<T, UsageReadError>>,
    span: tracing::Span,
}

impl<T> Drop for Answer<T> {
    fn drop(&mut self) {
        let Some(answer) = self.answer.take() else { return };
        let (method, result) = (self.method, answer.map_or_else(|error| result_label(&from_read_error(&error)), |_| "ok"));
        metrics::counter!(names::GATEWAY_USAGE_ABANDONED_READS_TOTAL, "method" => method, "result" => result).increment(1);
        tracing::info!(parent: &self.span, method, result, "a usage read ended after its call");
    }
}

impl UsageGrpc {
    /// The checks with no IAM call, the authentication in its own bound, then the places of the
    /// read. So a call with no valid credential never takes a place of a read.
    async fn admit(&self, metadata: MetadataMap, peer: Option<IpAddr>) -> Result<Call, Status> {
        let headers = metadata.into_headers();
        usage_token(&headers).map_err(|error| from_gateway_error(&error))?;
        let iam_deadline = Instant::now() + IAM_LIMIT;
        let caller = {
            let _place = self.limits.authentication(peer).ok_or_else(limited)?;
            self.within_iam(iam_deadline, authenticate_usage_caller(self.iam.as_ref(), &headers)).await?
        };
        let principal = self.limits.principal(&caller.principal_prn).ok_or_else(limited)?;
        let call = self.limits.enter().ok_or_else(limited)?;
        Ok(Call {
            caller,
            iam_deadline,
            _places: (principal, call),
        })
    }

    /// An IAM step. The end of the time of the IAM steps gives the answer of an IAM outage.
    async fn within_iam<T>(&self, deadline: Instant, step: impl Future<Output = Result<T, GatewayError>>) -> Result<T, Status> {
        let answer = timeout_at(deadline, step).await.unwrap_or_else(|_| {
            tracing::warn!("the IAM steps of a usage read did not end within their time limit");
            Err(GatewayError::IamUnavailable)
        });
        answer.map_err(|error| from_gateway_error(&error))
    }

    async fn view(&self, call: &Call, scope: UsageScope) -> Result<UsageView, Status> {
        self.within_iam(call.iam_deadline, authorize_usage_read(self.iam.as_ref(), self.nodes.as_ref(), &call.caller, scope))
            .await
    }

    /// A read of the store, in its own task with a place at the store. So the place is free when
    /// the read ended, not when the caller went away: the connection of a dropped read stays busy.
    async fn read<T: Send + 'static>(&self, method: &'static str, call: &Call, read: impl Future<Output = Result<T, UsageReadError>> + Send + 'static) -> Result<T, Status> {
        let Some(place) = self.limits.store(&call.caller.principal_prn).await else {
            tracing::warn!("a usage read got no place at the store in time");
            return Err(limited());
        };
        let span = tracing::Span::current();
        let task = async move {
            let _place = place;
            let answer = timeout(READ_LIMIT, read).await.unwrap_or(Err(UsageReadError::TooSlow));
            Answer { method, answer: Some(answer), span }
        };
        match tokio::spawn(task.in_current_span()).await.ok().and_then(|mut done| done.answer.take()) {
            Some(answer) => answer.map_err(|error| from_read_error(&error)),
            None => Err(from_gateway_error(&GatewayError::Internal)),
        }
    }

    /// Runs one call, and writes its metrics and its log line. Neither holds a tenant value.
    async fn serve<T>(method: &'static str, call: impl Future<Output = Result<(T, Visibility), Status>>) -> Result<Response<T>, Status> {
        let mut record = CallRecord::new(method);
        let answer = call.await;
        record.outcome = match &answer {
            Ok((_, Visibility::Scope)) => ("ok", "scope"),
            Ok((_, Visibility::Own)) => ("ok", "own"),
            Err(status) => (result_label(status), "none"),
        };
        answer.map(|(message, _)| Response::new(message))
    }
}

/// The connection of a call. A test that calls the service with no listener has none.
fn connection_of(extensions: &tonic::Extensions) -> Option<ConnectionInfo> {
    extensions.get::<ConnectionInfo>().cloned()
}

#[async_trait]
impl UsageService for UsageGrpc {
    async fn get_usage_report(&self, request: Request<pb::GetUsageReportRequest>) -> Result<Response<pb::GetUsageReportResponse>, Status> {
        Self::serve(REPORT, async {
            let connection = connection_of(request.extensions());
            let _running = connection.as_ref().map(ConnectionInfo::start_call);
            let (metadata, _, message) = request.into_parts();
            let call = self.admit(metadata, connection.and_then(|c| c.peer)).await?;
            let (scope, query) = request::report_query(&message).map_err(invalid_field)?;
            let view = self.view(&call, scope).await?;
            let (reader, asked) = (Arc::clone(&self.reader), view.clone());
            let report = self.read(REPORT, &call, async move { reader.report(&asked, &query).await }).await?;
            Ok((convert::report(&view, report), view.visibility()))
        })
        .await
    }

    async fn list_usage_facets(&self, request: Request<pb::ListUsageFacetsRequest>) -> Result<Response<pb::ListUsageFacetsResponse>, Status> {
        Self::serve(FACETS, async {
            let connection = connection_of(request.extensions());
            let _running = connection.as_ref().map(ConnectionInfo::start_call);
            let (metadata, _, message) = request.into_parts();
            let call = self.admit(metadata, connection.and_then(|c| c.peer)).await?;
            let (scope, query) = request::facets_query(&message).map_err(invalid_field)?;
            let view = self.view(&call, scope).await?;
            let (reader, asked) = (Arc::clone(&self.reader), view.clone());
            let facets = self.read(FACETS, &call, async move { reader.facets(&asked, &query).await }).await?;
            Ok((convert::facets(&view, facets), view.visibility()))
        })
        .await
    }

    async fn list_usage_records(&self, request: Request<pb::ListUsageRecordsRequest>) -> Result<Response<pb::ListUsageRecordsResponse>, Status> {
        Self::serve(RECORDS, async {
            let connection = connection_of(request.extensions());
            let _running = connection.as_ref().map(ConnectionInfo::start_call);
            let (metadata, _, message) = request.into_parts();
            let call = self.admit(metadata, connection.and_then(|c| c.peer)).await?;
            let (scope, mut query) = request::records_query(&message).map_err(invalid_field)?;
            let view = self.view(&call, scope).await?;
            // The token belongs to the view, so it is read after the authorization.
            if !message.page_token.is_empty() {
                query.before = Some(token::decode_token(&view, &query, &message.page_token).ok_or_else(|| invalid_field(InvalidField("page_token")))?);
            }
            let (reader, asked, page_query) = (Arc::clone(&self.reader), view.clone(), query.clone());
            let page = self.read(RECORDS, &call, async move { reader.records(&asked, &page_query).await }).await?;
            Ok((convert::records(&view, &query, page), view.visibility()))
        })
        .await
    }

    async fn get_usage_record(&self, request: Request<pb::GetUsageRecordRequest>) -> Result<Response<pb::GetUsageRecordResponse>, Status> {
        Self::serve(RECORD, async {
            let connection = connection_of(request.extensions());
            let _running = connection.as_ref().map(ConnectionInfo::start_call);
            let (metadata, _, message) = request.into_parts();
            let call = self.admit(metadata, connection.and_then(|c| c.peer)).await?;
            let (scope, id) = request::record_id(&message).map_err(invalid_field)?;
            let view = self.view(&call, scope).await?;
            let id = id.ok_or_else(not_found)?;
            let (reader, asked) = (Arc::clone(&self.reader), view.clone());
            let record = self.read(RECORD, &call, async move { reader.record(&asked, id).await }).await?.ok_or_else(not_found)?;
            Ok((convert::one_record(&view, record), view.visibility()))
        })
        .await
    }

    async fn get_usage_export_status(&self, _: Request<pb::GetUsageExportStatusRequest>) -> Result<Response<pb::GetUsageExportStatusResponse>, Status> {
        Err(capability_disabled(Capability::GatewayUsageExport))
    }

    async fn test_usage_export(&self, _: Request<pb::TestUsageExportRequest>) -> Result<Response<pb::TestUsageExportResponse>, Status> {
        Err(capability_disabled(Capability::GatewayUsageExport))
    }
}

#[cfg(test)]
pub(crate) mod tests;
