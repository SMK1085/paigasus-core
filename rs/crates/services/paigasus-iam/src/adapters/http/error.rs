// SPDX-License-Identifier: Apache-2.0

//! Maps `TenancyError` into the HTTP surface's stable error contract: a status code by
//! `ErrorClass` and a `{"error": {"code", "message"}}` JSON body. `Internal` never leaks
//! its source — it logs and returns a generic message (D-per brief: never leak details).

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::application::error::{ErrorClass, TenancyError};

/// Wraps a `TenancyError` so handlers can return it directly via `?` (see the blanket
/// `From` impl below) and axum turns it into a JSON error response.
pub struct ApiError(pub TenancyError);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = match self.0.class() {
            ErrorClass::Validation => StatusCode::BAD_REQUEST,
            ErrorClass::NotFound => StatusCode::NOT_FOUND,
            ErrorClass::Conflict | ErrorClass::Precondition => StatusCode::CONFLICT,
            ErrorClass::Forbidden => StatusCode::FORBIDDEN,
            // SMA-774: a version conflict is a 409 like the other conflicts (spec section 7).
            ErrorClass::Aborted => StatusCode::CONFLICT,
            ErrorClass::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
            ErrorClass::Exhausted => StatusCode::TOO_MANY_REQUESTS,
            // SMA-974: an expired invite is gone for good.
            ErrorClass::Gone => StatusCode::GONE,
            ErrorClass::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        };

        let message = if matches!(self.0.class(), ErrorClass::Internal) {
            tracing::error!(error = %self.0, code = self.0.code(), "internal error handling HTTP request");
            "internal error".to_string()
        } else {
            self.0.to_string()
        };

        let mut error = json!({ "code": self.0.code(), "message": message });
        // SMA-986: the model names of a vendor key that models still use ride in the error
        // object as a list, as the gRPC metadata carries them. The message never holds them.
        if let (TenancyError::ModelCredentialInUse { models }, Some(object)) = (&self.0, error.as_object_mut()) {
            object.insert("models".to_owned(), json!(models));
        }
        let mut response = (status, Json(json!({ "error": error }))).into_response();
        response.headers_mut().insert(
            paigasus_observability::correlation::RETRYABLE_HEADER,
            axum::http::HeaderValue::from_static(crate::adapters::retryable::tenancy_retryable(&self.0).as_wire()),
        );
        if let Some(delay) = self.0.retry_after() {
            response.headers_mut().insert(axum::http::header::RETRY_AFTER, axum::http::HeaderValue::from(delay.as_secs().max(1)));
        }
        response
    }
}

/// Any error the application layer can hand back (`TenancyError` itself, or anything that
/// converts into one) becomes an `ApiError` — lets handlers use `?` against
/// `Result<_, TenancyError>` service calls directly.
impl<E: Into<TenancyError>> From<E> for ApiError {
    fn from(err: E) -> Self {
        ApiError(err.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;

    async fn body_json(resp: Response) -> serde_json::Value {
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn maps_classes_to_status_and_body() {
        let resp = ApiError(TenancyError::SlugConflict).into_response();
        assert_eq!(resp.status(), StatusCode::CONFLICT);
        let body = body_json(resp).await;
        assert_eq!(body["error"]["code"], "slug-conflict");

        let resp = ApiError(TenancyError::NotFound).into_response();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);

        let resp = ApiError(TenancyError::NothingToRename).into_response();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

        let resp = ApiError(TenancyError::ParentArchived).into_response();
        assert_eq!(resp.status(), StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn gone_is_410() {
        let resp = ApiError(TenancyError::InvitationExpired).into_response();
        assert_eq!(resp.status(), StatusCode::GONE);
        let body = body_json(resp).await;
        assert_eq!(body["error"]["code"], "invitation-expired");
    }

    #[tokio::test]
    async fn forbidden_maps_to_403_with_generic_body_and_no_challenge() {
        let resp = ApiError(TenancyError::Forbidden).into_response();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        assert!(
            resp.headers().get(axum::http::header::WWW_AUTHENTICATE).is_none(),
            "403 forbidden must not carry a WWW-Authenticate challenge (that's a 401 concern)"
        );
        let body = body_json(resp).await;
        assert_eq!(body["error"]["code"], "forbidden");
        assert_eq!(body["error"]["message"], "access denied");
    }

    #[tokio::test]
    async fn internal_errors_never_leak_details() {
        let resp = ApiError(TenancyError::Internal).into_response();
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body = body_json(resp).await;
        assert_eq!(body["error"]["code"], "internal");
        assert_eq!(body["error"]["message"], "internal error");
    }

    /// AC 3: the `error` object's key set is EXACTLY code+message — a positive assertion, so a
    /// stray added field fails rather than passing unnoticed. Scoped to the `error` object, not
    /// the whole body: `system_retirement::conflict` deliberately emits sibling keys beside it.
    #[tokio::test]
    async fn the_error_object_key_set_is_unchanged() {
        let body = body_json(ApiError(TenancyError::SlugConflict).into_response()).await;
        let keys: std::collections::BTreeSet<&str> = body["error"].as_object().expect("an object").keys().map(String::as_str).collect();
        assert_eq!(keys, ["code", "message"].into_iter().collect::<std::collections::BTreeSet<_>>());
    }

    /// SMA-774: the three new classes have their HTTP status and retryable header (spec section 7).
    #[tokio::test]
    async fn the_tool_policy_errors_map_to_their_http_status() {
        for (err, status, retryable) in [
            (TenancyError::ToolCatalogConflict, StatusCode::CONFLICT, "false"),
            (TenancyError::ToolPolicyVersionConflict, StatusCode::CONFLICT, "false"),
            (TenancyError::ToolPolicyRecompilePending, StatusCode::CONFLICT, "false"),
            (TenancyError::ToolPolicyHeldNotAcceptable, StatusCode::CONFLICT, "false"),
            (TenancyError::ToolPolicyCompilerUnavailable, StatusCode::SERVICE_UNAVAILABLE, "unknown"),
            (TenancyError::ToolPolicyCompilerBusy, StatusCode::TOO_MANY_REQUESTS, "true"),
            (TenancyError::ToolPolicyVersionNotFound, StatusCode::NOT_FOUND, "false"),
            (TenancyError::ToolPolicyModeTransitionInvalid, StatusCode::CONFLICT, "false"),
        ] {
            let code = err.code();
            let resp = ApiError(err).into_response();
            assert_eq!(resp.status(), status, "{code}");
            assert_eq!(resp.headers()["paigasus-retryable"], retryable, "{code}");
            assert_eq!(body_json(resp).await["error"]["code"], code);
        }
    }

    #[tokio::test]
    async fn tenancy_errors_carry_a_retryable_header() {
        let resp = ApiError(TenancyError::SlugConflict).into_response();
        assert_eq!(resp.headers()["paigasus-retryable"], "false");
        let resp = ApiError(TenancyError::Internal).into_response();
        assert_eq!(resp.headers()["paigasus-retryable"], "unknown", "an internal error erases whether its source was transient");
    }

    /// SMA-1120: a policy change that waited too long for a lock.
    #[tokio::test]
    async fn a_platform_access_lock_timeout_is_503_with_retry_after() {
        let resp = ApiError(TenancyError::PlatformAccessBusy).into_response();
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(resp.headers()[axum::http::header::RETRY_AFTER], "5");
        assert_eq!(resp.headers()[paigasus_observability::correlation::RETRYABLE_HEADER], "true");
        assert_eq!(body_json(resp).await["error"]["code"], "store-unavailable");
        assert!(ApiError(TenancyError::LastPlatformAdmin).into_response().headers().get(axum::http::header::RETRY_AFTER).is_none());
    }
}
