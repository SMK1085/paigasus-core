// SPDX-License-Identifier: Apache-2.0

//! The REST routes of the reply endpoint (spec 6.10): `GET /v1/approvals/{token}` and
//! `POST /v1/approvals/{token}` with the body `{"decision": "approve" | "deny"}`.
//!
//! The route is a wildcard (`{*token}`), so a token with a trailing `/` or an extra segment
//! reaches the handler and gets the same `approval-not-found` answer as every other bad token.
//! The handler reads the token from the raw path, not from the `Path` extractor: the extractor
//! decodes `%2E` to `.`, and the raw path gives a token exactly one text form.
//!
//! `ApprovalDesk` owns every check and their order. This module reads the request and maps the
//! answer. No log line, span or error text here holds the token or the path of the route. The
//! request metrics record the route template (`MatchedPath`), never the path.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use paigasus_agent_host_core::deferral::Decision;
use serde::Deserialize;
use serde_json::{Value, json};

use super::auth::bearer_token;
use super::error::{ApiError, envelope};
use crate::adapters::outbox::event::proto_timestamp;
use crate::application::approvals::{ApprovalDesk, ApprovalView, ReplyError};

/// The route of both methods.
pub const ROUTE: &str = "/v1/approvals/{*token}";

/// The path before the token.
const PREFIX: &str = "/v1/approvals/";

/// The largest body of a decision. A larger body is not a valid decision (step 5).
const MAX_BODY_BYTES: usize = 1024;

/// The routes of the reply endpoint.
pub fn approval_routes(desk: Arc<ApprovalDesk>) -> Router {
    Router::new().route(ROUTE, get(get_approval).post(post_decision)).with_state(desk)
}

/// The status, the registered code and the message of a refusal. The four approval codes are
/// spelled here; the others are those of [`ApiError`]. No message names caller input.
#[must_use]
pub fn reply_parts(error: ReplyError) -> (StatusCode, &'static str, &'static str) {
    match error {
        ReplyError::NotFound => (StatusCode::NOT_FOUND, "approval-not-found", "no approval matches this link"),
        ReplyError::Forbidden => (StatusCode::FORBIDDEN, "approval-forbidden", "only the inbox principal, signed in as a user, can decide this approval"),
        ReplyError::Expired => (StatusCode::GONE, "approval-expired", "the approval expired"),
        ReplyError::Closed => (StatusCode::CONFLICT, "approval-closed", "the approval has another decision, or it ended"),
        ReplyError::Unauthenticated => ApiError::InvalidToken.parts(),
        ReplyError::IamUnavailable => ApiError::IamUnavailable.parts(),
        ReplyError::BadRequest => (
            StatusCode::BAD_REQUEST,
            ApiError::BadRequestBody.parts().1,
            "the body must be {\"decision\": \"approve\"} or {\"decision\": \"deny\"}",
        ),
        ReplyError::StoreUnavailable => ApiError::StoreUnavailable.parts(),
        ReplyError::Internal => ApiError::Internal.parts(),
    }
}

/// The JSON answer of an approval. It holds no token and no raw argument.
#[must_use]
pub fn approval_json(view: &ApprovalView) -> Value {
    json!({
        "deferral_id": view.deferral_id,
        "tool": view.tool,
        "prompt": view.prompt,
        "display_args": view.display_args,
        "display_args_truncated": view.display_args_truncated,
        "args_hash": view.args_hash,
        "expires_at": proto_timestamp(view.expires_at),
        "state": view.state.as_str(),
        "agent_name": view.agent_name,
        "inbox_prn": view.inbox_prn,
        "decision": view.decision.map(Decision::as_str),
        "decided_at": view.decided_at.map(proto_timestamp),
    })
}

/// The body of a decision.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DecideBody {
    decision: Decision,
}

/// The token: the raw path after the prefix. A path outside the prefix gives an empty token,
/// which does not parse.
fn token_of(uri: &Uri) -> &str {
    uri.path().strip_prefix(PREFIX).unwrap_or_default()
}

/// The bearer credential, or `None`. A wrong scheme is the same as no credential.
fn bearer_of(headers: &HeaderMap) -> Option<String> {
    bearer_token(headers).ok()
}

fn answer(result: Result<ApprovalView, ReplyError>) -> Response {
    match result {
        Ok(view) => (StatusCode::OK, Json(approval_json(&view))).into_response(),
        Err(error) => {
            let (status, code, message) = reply_parts(error);
            envelope(status, code, message)
        }
    }
}

async fn get_approval(State(desk): State<Arc<ApprovalDesk>>, headers: HeaderMap, uri: Uri) -> Response {
    answer(desk.get(bearer_of(&headers).as_deref(), token_of(&uri), paigasus_egress_core::is_marked(&headers)).await)
}

/// The body is read here, but it is judged only at step 5, after the checks of the caller and
/// the token. A body that cannot be read, is too large or is not a decision is `None`.
async fn post_decision(State(desk): State<Arc<ApprovalDesk>>, headers: HeaderMap, uri: Uri, body: Body) -> Response {
    let decision = axum::body::to_bytes(body, MAX_BODY_BYTES)
        .await
        .ok()
        .and_then(|bytes| serde_json::from_slice::<DecideBody>(&bytes).ok())
        .map(|b| b.decision);
    answer(desk.decide(bearer_of(&headers).as_deref(), token_of(&uri), decision, paigasus_egress_core::is_marked(&headers)).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [ReplyError; 9] = [
        ReplyError::Unauthenticated,
        ReplyError::IamUnavailable,
        ReplyError::Forbidden,
        ReplyError::NotFound,
        ReplyError::Closed,
        ReplyError::Expired,
        ReplyError::BadRequest,
        ReplyError::StoreUnavailable,
        ReplyError::Internal,
    ];

    #[test]
    fn every_approval_reply_code_is_in_the_registry() {
        use paigasus_proto::paigasus::common::v1::ErrorReason;

        let expected = [
            ErrorReason::InvalidToken,
            ErrorReason::IamUnavailable,
            ErrorReason::ApprovalForbidden,
            ErrorReason::ApprovalNotFound,
            ErrorReason::ApprovalClosed,
            ErrorReason::ApprovalExpired,
            ErrorReason::InvalidRequestBody,
            ErrorReason::StoreUnavailable,
            ErrorReason::Internal,
        ];
        for (error, reason) in ALL.into_iter().zip(expected) {
            let (_status, code, _message) = reply_parts(error);
            assert_eq!(ErrorReason::from_wire_reason(code), Some(reason), "{code} is not declared in common/v1/error.proto");
        }
    }

    #[test]
    fn the_statuses_are_those_of_the_spec() {
        let expected = [401, 503, 403, 404, 409, 410, 400, 503, 500];
        for (error, status) in ALL.into_iter().zip(expected) {
            assert_eq!(reply_parts(error).0.as_u16(), status, "{error:?}");
        }
    }

    #[test]
    fn the_token_is_the_raw_path_after_the_prefix() {
        let uri: Uri = "/v1/approvals/v1%2Eabc/?x=1".parse().unwrap();
        assert_eq!(token_of(&uri), "v1%2Eabc/");
        let uri: Uri = "/v1/other".parse().unwrap();
        assert_eq!(token_of(&uri), "");
    }
}
