// SPDX-License-Identifier: Apache-2.0

//! The gRPC `ApprovalService` (spec 6.10): `GetApproval` and `DecideApproval`. It is the
//! counterpart of the REST routes, and both call `ApprovalDesk`, which owns every check.
//!
//! The token is in the request message, not in a path. The reason and the message of a refusal
//! are those of the REST side ([`reply_parts`]); this module only chooses the gRPC code. No log
//! line here holds the token.

use std::sync::Arc;
use std::time::Instant;

use paigasus_agent_host_core::deferral::{Decision, PendingToolCallState};
use paigasus_proto::paigasus::agents::v1 as pb;
use paigasus_proto::paigasus::agents::v1::approval_service_server::{ApprovalService, ApprovalServiceServer};
use tonic::{Code, Request, Response, Status};

use super::slot::{GrpcAdmin, GrpcSlot};
use super::status::status;
use crate::adapters::http::approvals::reply_parts;
use crate::adapters::http::auth::bearer_token;
use crate::adapters::iam::Iam;
use crate::application::approvals::{ApprovalDesk, ApprovalView, ReplyError};

impl GrpcAdmin for ApprovalDesk {
    const SERVICE: &'static str = "ApprovalService";

    fn iam(&self) -> &Arc<dyn Iam> {
        ApprovalDesk::iam(self)
    }
}

/// The slot of the `ApprovalService`.
pub type ApprovalGrpcSlot = GrpcSlot<ApprovalDesk>;

/// The service, when `[approvals]` is set. With no `[approvals]` the service is not mounted, so
/// both RPCs answer `UNIMPLEMENTED`, as the REST routes answer 404.
#[must_use]
pub fn mount_approval_service(approvals_set: bool, slot: &ApprovalGrpcSlot) -> Option<ApprovalServiceServer<ApprovalGrpcSlot>> {
    approvals_set.then(|| ApprovalServiceServer::new(slot.clone()))
}

/// The gRPC code of a refusal (the table of spec 6.10).
#[must_use]
pub fn code_of(error: ReplyError) -> Code {
    match error {
        ReplyError::Unauthenticated => Code::Unauthenticated,
        ReplyError::IamUnavailable | ReplyError::StoreUnavailable => Code::Unavailable,
        ReplyError::Forbidden => Code::PermissionDenied,
        ReplyError::NotFound => Code::NotFound,
        ReplyError::Closed | ReplyError::Expired => Code::FailedPrecondition,
        ReplyError::BadRequest => Code::InvalidArgument,
        ReplyError::Internal => Code::Internal,
    }
}

/// The `Status` of a refusal, with the `ErrorInfo` of the agents domain.
fn to_status(error: ReplyError) -> Status {
    let (_http, reason, message) = reply_parts(error);
    status(code_of(error), reason, message, std::collections::HashMap::new())
}

fn timestamp(time: jiff::Timestamp) -> prost_types::Timestamp {
    prost_types::Timestamp {
        seconds: time.as_second(),
        nanos: time.subsec_nanosecond(),
    }
}

fn state_number(state: PendingToolCallState) -> pb::ApprovalState {
    match state {
        PendingToolCallState::Open => pb::ApprovalState::Open,
        PendingToolCallState::Decided => pb::ApprovalState::Decided,
        PendingToolCallState::Expired => pb::ApprovalState::Expired,
        PendingToolCallState::Superseded => pb::ApprovalState::Superseded,
        PendingToolCallState::Executing => pb::ApprovalState::Executing,
        PendingToolCallState::Resolved => pb::ApprovalState::Resolved,
    }
}

fn decision_number(decision: Option<Decision>) -> pb::ApprovalDecisionKind {
    match decision {
        None => pb::ApprovalDecisionKind::Unspecified,
        Some(Decision::Approve) => pb::ApprovalDecisionKind::Approve,
        Some(Decision::Deny) => pb::ApprovalDecisionKind::Deny,
    }
}

/// The decision of a request. `UNSPECIFIED` and a number outside the enum are `None` (step 5).
fn decision_of(number: i32) -> Option<Decision> {
    match pb::ApprovalDecisionKind::try_from(number) {
        Ok(pb::ApprovalDecisionKind::Approve) => Some(Decision::Approve),
        Ok(pb::ApprovalDecisionKind::Deny) => Some(Decision::Deny),
        Ok(pb::ApprovalDecisionKind::Unspecified) | Err(_) => None,
    }
}

/// The proto `Approval`. It holds no token and no raw argument.
#[must_use]
pub fn approval_message(view: &ApprovalView) -> pb::Approval {
    pb::Approval {
        deferral_id: view.deferral_id.clone(),
        tool: view.tool.clone(),
        prompt: view.prompt.clone(),
        display_args: view.display_args.clone(),
        display_args_truncated: view.display_args_truncated,
        args_hash: view.args_hash.clone(),
        expires_at: Some(timestamp(view.expires_at)),
        state: state_number(view.state).into(),
        agent_name: view.agent_name.clone(),
        inbox_prn: view.inbox_prn.clone(),
        decision: decision_number(view.decision).into(),
        decided_at: view.decided_at.map(timestamp),
    }
}

/// The bearer credential of the request metadata, or `None`.
fn bearer_of<T>(request: &Request<T>) -> Option<String> {
    bearer_token(&request.metadata().clone().into_headers()).ok()
}

impl ApprovalGrpcSlot {
    /// The slot, then `f` with the desk. It records the call in the metrics.
    async fn serve<R, F, Fut>(&self, method: &'static str, f: F) -> Result<Response<R>, Status>
    where
        F: FnOnce(Arc<ApprovalDesk>) -> Fut,
        Fut: Future<Output = Result<R, ReplyError>>,
    {
        let started = Instant::now();
        let result = match self.admin() {
            Ok(desk) => f(desk).await.map(Response::new).map_err(to_status),
            Err(status) => Err(status),
        };
        paigasus_observability::record_grpc(ApprovalDesk::SERVICE, method, started, &result);
        result
    }
}

#[tonic::async_trait]
impl ApprovalService for ApprovalGrpcSlot {
    async fn get_approval(&self, request: Request<pb::GetApprovalRequest>) -> Result<Response<pb::GetApprovalResponse>, Status> {
        let bearer = bearer_of(&request);
        let marked = paigasus_egress_core::is_marked(&request.metadata().clone().into_headers());
        let m = request.into_inner();
        self.serve("GetApproval", |desk| async move {
            let view = desk.get(bearer.as_deref(), &m.token, marked).await?;
            Ok(pb::GetApprovalResponse {
                approval: Some(approval_message(&view)),
            })
        })
        .await
    }

    async fn decide_approval(&self, request: Request<pb::DecideApprovalRequest>) -> Result<Response<pb::DecideApprovalResponse>, Status> {
        let bearer = bearer_of(&request);
        let marked = paigasus_egress_core::is_marked(&request.metadata().clone().into_headers());
        let m = request.into_inner();
        self.serve("DecideApproval", |desk| async move {
            let view = desk.decide(bearer.as_deref(), &m.token, decision_of(m.decision), marked).await?;
            Ok(pb::DecideApprovalResponse {
                approval: Some(approval_message(&view)),
            })
        })
        .await
    }

    // Task 6 of SMA-799 replaces both methods below.
    async fn list_pending_approvals(&self, _request: Request<pb::ListPendingApprovalsRequest>) -> Result<Response<pb::ListPendingApprovalsResponse>, Status> {
        Err(Status::unimplemented("ListPendingApprovals is not implemented yet"))
    }

    async fn decide_pending_approval(&self, _request: Request<pb::DecidePendingApprovalRequest>) -> Result<Response<pb::DecidePendingApprovalResponse>, Status> {
        Err(Status::unimplemented("DecidePendingApproval is not implemented yet"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unspecified_or_unknown_decision_is_none() {
        assert_eq!(decision_of(pb::ApprovalDecisionKind::Approve.into()), Some(Decision::Approve));
        assert_eq!(decision_of(pb::ApprovalDecisionKind::Deny.into()), Some(Decision::Deny));
        assert_eq!(decision_of(pb::ApprovalDecisionKind::Unspecified.into()), None);
        assert_eq!(decision_of(99), None);
    }

    #[test]
    fn a_refusal_has_the_reason_and_the_text_of_the_rest_side() {
        use tonic_types::StatusExt;
        for error in [ReplyError::NotFound, ReplyError::Forbidden, ReplyError::Expired, ReplyError::Closed] {
            let (_http, reason, message) = reply_parts(error);
            let s = to_status(error);
            assert_eq!(s.message(), message);
            let details = s.get_error_details();
            let info = details.error_info().expect("an ErrorInfo");
            assert_eq!(info.reason, reason);
            assert_eq!(info.domain, *paigasus_proto::error::AGENTS_DOMAIN);
        }
    }
}
