// SPDX-License-Identifier: Apache-2.0

//! `paigasus.gateway.v1.UsageService` (SMA-1158). The four calls have one path: a place of the
//! replica, the authentication, a place of the principal, the checks of the request, the
//! authorization, the read and the conversion. So an unknown caller never causes a database query,
//! and a caller with no right causes none either.
//!
//! The metrics and the log of a call hold no tenant value.

pub mod convert;
pub mod request;
pub mod token;

use std::future::Future;
use std::sync::Arc;

use async_trait::async_trait;
use paigasus_observability::names;
use paigasus_proto::paigasus::common::v1::ErrorReason;
use paigasus_proto::paigasus::gateway::v1 as pb;
use paigasus_proto::paigasus::gateway::v1::usage_service_server::UsageService;
use tokio::time::{Instant, timeout_at};
use tonic::metadata::MetadataMap;
use tonic::{Code, Request, Response, Status};
use tonic_types::StatusExt;

use crate::adapters::grpc::status::{from_gateway_error, from_read_error, invalid_field, usage_status};
use crate::adapters::grpc::usage::request::InvalidField;
use crate::adapters::http::auth::{UsageCaller, authenticate_usage_caller, usage_token};
use crate::adapters::http::error::GatewayError;
use crate::adapters::iam::{Iam, TenancyNodes};
use crate::application::usage_read::access::authorize_usage_read;
use crate::application::usage_read::limits::{CALL_LIMIT, CallPermit, PrincipalPermit, ReadLimits};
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
const RESULTS: [&str; 8] = ["ok", "denied", "invalid", "limited", "iam_unavailable", "store_unavailable", "too_slow", "error"];

/// Sets each counter series of the reads to zero, so that the first failed read is not the first
/// sample of its series.
pub fn prime_usage_read_metrics() {
    for method in METHODS {
        for result in RESULTS {
            metrics::counter!(names::GATEWAY_USAGE_READS_TOTAL, "method" => method, "result" => result).increment(0);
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

/// An admitted call: the caller, its two places and the end of its time.
struct Call {
    caller: UsageCaller,
    deadline: Instant,
    _places: (PrincipalPermit, CallPermit),
}

impl UsageGrpc {
    /// The checks with no IAM call, the authentication in its own bound, then the places of the
    /// read. So a call with no valid credential never takes a place of a read.
    async fn admit(&self, metadata: MetadataMap) -> Result<Call, Status> {
        let headers = metadata.into_headers();
        usage_token(&headers).map_err(|error| from_gateway_error(&error))?;
        let deadline = Instant::now() + CALL_LIMIT;
        let caller = {
            let (_place, ended) = self.limits.authentication();
            tokio::select! {
                biased;
                caller = self.within_iam(deadline, authenticate_usage_caller(self.iam.as_ref(), &headers)) => caller?,
                _ = ended => return Err(limited()),
            }
        };
        let principal = self.limits.principal(&caller.principal_prn).ok_or_else(limited)?;
        let call = self.limits.enter().ok_or_else(limited)?;
        Ok(Call {
            caller,
            deadline,
            _places: (principal, call),
        })
    }

    /// An IAM step. The end of the time gives the answer of an IAM outage.
    async fn within_iam<T>(&self, deadline: Instant, step: impl Future<Output = Result<T, GatewayError>>) -> Result<T, Status> {
        let answer = timeout_at(deadline, step).await.unwrap_or(Err(GatewayError::IamUnavailable));
        answer.map_err(|error| from_gateway_error(&error))
    }

    async fn view(&self, call: &Call, scope: UsageScope) -> Result<UsageView, Status> {
        self.within_iam(call.deadline, authorize_usage_read(self.iam.as_ref(), self.nodes.as_ref(), &call.caller, scope)).await
    }

    /// A read of the store. The end of the time gives the answer of a query that took too long.
    async fn read<T>(call: &Call, read: impl Future<Output = Result<T, UsageReadError>>) -> Result<T, Status> {
        let answer = timeout_at(call.deadline, read).await.unwrap_or(Err(UsageReadError::TooSlow));
        answer.map_err(|error| from_read_error(&error))
    }

    /// Runs one call, and writes its metrics and its log line. Neither holds a tenant value.
    async fn serve<T>(method: &'static str, call: impl Future<Output = Result<(T, Visibility), Status>>) -> Result<Response<T>, Status> {
        let started = Instant::now();
        let answer = call.await;
        let (result, visibility) = match &answer {
            Ok((_, Visibility::Scope)) => ("ok", "scope"),
            Ok((_, Visibility::Own)) => ("ok", "own"),
            Err(status) => (result_label(status), "none"),
        };
        let duration = started.elapsed();
        metrics::counter!(names::GATEWAY_USAGE_READS_TOTAL, "method" => method, "result" => result).increment(1);
        metrics::histogram!(names::GATEWAY_USAGE_READ_DURATION_SECONDS, "method" => method).record(duration.as_secs_f64());
        tracing::info!(method, result, visibility, duration_ms = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX), "usage read");
        answer.map(|(message, _)| Response::new(message))
    }
}

#[async_trait]
impl UsageService for UsageGrpc {
    async fn get_usage_report(&self, request: Request<pb::GetUsageReportRequest>) -> Result<Response<pb::GetUsageReportResponse>, Status> {
        Self::serve(REPORT, async {
            let (metadata, _, message) = request.into_parts();
            let call = self.admit(metadata).await?;
            let (scope, query) = request::report_query(&message).map_err(invalid_field)?;
            let view = self.view(&call, scope).await?;
            let report = Self::read(&call, self.reader.report(&view, &query)).await?;
            Ok((convert::report(&view, report), view.visibility()))
        })
        .await
    }

    async fn list_usage_facets(&self, request: Request<pb::ListUsageFacetsRequest>) -> Result<Response<pb::ListUsageFacetsResponse>, Status> {
        Self::serve(FACETS, async {
            let (metadata, _, message) = request.into_parts();
            let call = self.admit(metadata).await?;
            let (scope, query) = request::facets_query(&message).map_err(invalid_field)?;
            let view = self.view(&call, scope).await?;
            let facets = Self::read(&call, self.reader.facets(&view, &query)).await?;
            Ok((convert::facets(&view, facets), view.visibility()))
        })
        .await
    }

    async fn list_usage_records(&self, request: Request<pb::ListUsageRecordsRequest>) -> Result<Response<pb::ListUsageRecordsResponse>, Status> {
        Self::serve(RECORDS, async {
            let (metadata, _, message) = request.into_parts();
            let call = self.admit(metadata).await?;
            let (scope, mut query) = request::records_query(&message).map_err(invalid_field)?;
            let view = self.view(&call, scope).await?;
            // The token belongs to the view, so it is read after the authorization.
            if !message.page_token.is_empty() {
                query.before = Some(token::decode_token(&view, &query, &message.page_token).ok_or_else(|| invalid_field(InvalidField("page_token")))?);
            }
            let page = Self::read(&call, self.reader.records(&view, &query)).await?;
            Ok((convert::records(&view, &query, page), view.visibility()))
        })
        .await
    }

    async fn get_usage_record(&self, request: Request<pb::GetUsageRecordRequest>) -> Result<Response<pb::GetUsageRecordResponse>, Status> {
        Self::serve(RECORD, async {
            let (metadata, _, message) = request.into_parts();
            let call = self.admit(metadata).await?;
            let (scope, id) = request::record_id(&message).map_err(invalid_field)?;
            let view = self.view(&call, scope).await?;
            let id = id.ok_or_else(not_found)?;
            let record = Self::read(&call, self.reader.record(&view, id)).await?.ok_or_else(not_found)?;
            Ok((convert::one_record(&view, record), view.visibility()))
        })
        .await
    }
}

#[cfg(test)]
mod tests;
