// SPDX-License-Identifier: Apache-2.0

//! Authn HTTP surface: `POST /v1/authn/introspect` plus the dedicated `AuthnError` →
//! response funnel (spec §6.3, D12). This funnel is deliberately SEPARATE from the tenancy
//! `ApiError`/`ErrorClass` machinery — that path expresses 400/404/409/500 plus a single
//! generic 403 (`forbidden`, SMA-444 task-16), while authn needs 401 (+ `WWW-Authenticate`),
//! several DISTINCT 403 subcodes (`identity-not-provisioned`/`provisioning-failed`/
//! `principal-inactive`), and 503. Bodies reuse the same `{"error":{code,message}}`
//! envelope; every message is STATIC per code — no claim values, token fragments, or
//! upstream error text ever reach the response (spec §6.3).

use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Extension, Json, Router};
use paigasus_iam_core::{AuthnError, AuthnPrincipal, TokenDefect};
use serde_json::json;

use super::AppState;
use super::dto::{IntrospectBody, IntrospectResponseDto, WhoAmIResponseDto};
use super::json::EnvelopeJson;
use crate::adapters::auth::AuthContext;

/// The `WWW-Authenticate` challenge attached to every 401 (RFC 6750 §3).
const BEARER_CHALLENGE: &str = "Bearer error=\"invalid_token\"";

/// Wraps an `AuthnError` so handlers can return it via `?` (see `From` below) and axum
/// renders the spec §6.3 mapping. Task 11's middleware reuses this for its own rejects.
pub struct AuthnApiError(pub AuthnError);

impl From<AuthnError> for AuthnApiError {
    fn from(err: AuthnError) -> Self {
        AuthnApiError(err)
    }
}

impl IntoResponse for AuthnApiError {
    fn into_response(self) -> Response {
        let (status, code, message) = match &self.0 {
            AuthnError::InvalidToken(_) => (StatusCode::UNAUTHORIZED, "invalid-token", "invalid bearer token"),
            AuthnError::IdentityNotProvisioned => (StatusCode::FORBIDDEN, "identity-not-provisioned", "identity not provisioned"),
            AuthnError::ProvisioningFailed(_) => (StatusCode::FORBIDDEN, "provisioning-failed", "provisioning failed"),
            AuthnError::PrincipalInactive => (StatusCode::FORBIDDEN, "principal-inactive", "principal inactive"),
            // `authn-unavailable`, NOT a bare `unavailable`: a rename, not a recasing, so it does
            // not read as a generic service-down code alongside the gateway's `iam-unavailable`
            // and `upstream-unavailable`, which name different failures (ADR-0019 A1.3).
            AuthnError::Unavailable => (StatusCode::SERVICE_UNAVAILABLE, "authn-unavailable", "authentication backend unavailable"),
            // SMA-700. No IAM HTTP route produces these today (IAM's own API refuses the DPoP
            // scheme), but the funnel is exhaustive.
            AuthnError::InvalidDpopProof(_) => (StatusCode::UNAUTHORIZED, "invalid-dpop-proof", "invalid DPoP proof"),
            AuthnError::DpopQuotaExceeded { .. } => (StatusCode::TOO_MANY_REQUESTS, "dpop-quota-exceeded", "too many DPoP proofs"),
            AuthnError::Backend(_) => {
                // Debug carries the boxed repository/infra source (never token or claim
                // material by `AuthnError`'s own contract) — logged here, never surfaced.
                tracing::error!(error = ?self.0, "internal error handling an authn request");
                (StatusCode::INTERNAL_SERVER_ERROR, "internal", "internal error")
            }
        };

        let mut response = (status, Json(json!({ "error": { "code": code, "message": message } }))).into_response();
        response.headers_mut().insert(
            paigasus_observability::correlation::RETRYABLE_HEADER,
            HeaderValue::from_static(crate::adapters::retryable::authn_retryable(&self.0).as_wire()),
        );
        if matches!(self.0, AuthnError::InvalidToken(_)) {
            // RFC 6750 §3.1 standardises this value. NOT ours to rename — only the body's code is.
            response.headers_mut().insert(header::WWW_AUTHENTICATE, HeaderValue::from_static(BEARER_CHALLENGE));
        }
        if let AuthnError::DpopQuotaExceeded { retry_after_secs } = self.0 {
            response.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(retry_after_secs.max(1)));
        }
        response
    }
}

/// The introspect sub-router. Merged alongside (NOT inside) the tenancy `/v1` sub-router
/// in `super::router` so Task 11's bearer-enforcement layer, which wraps the tenancy
/// sub-router only, never covers this route (middleware-exempt, spec §7.4). `body_limit`
/// (from `AppState::introspect_body_limit`) caps the request body at
/// `max_token_bytes` + envelope headroom — the only legitimate payload is
/// `{"token":"<= max_token_bytes>"}`, so anything larger is rejected before JSON parsing
/// (H1; deliberately far below axum's 2 MB default).
pub fn router(body_limit: usize) -> Router<AppState> {
    Router::new().route("/v1/authn/introspect", post(introspect)).route_layer(DefaultBodyLimit::max(body_limit))
}

/// `POST /v1/authn/introspect` (spec §7.2): the full `PrincipalContext` for a presented
/// token. READ-ONLY (D10): `AuthenticateToken::introspect` resolves with
/// `Provisioning::Disabled`, so an unknown identity is 403 `identity-not-provisioned` and
/// this unauthenticated endpoint never has a user-creation side effect. The body carries
/// the credential itself and is NEVER logged (nothing here logs, and an oversized token is
/// rejected by the validator's own length cap — no pre-filtering, no echo).
async fn introspect(State(state): State<AppState>, EnvelopeJson(body): EnvelopeJson<IntrospectBody>) -> Result<Json<IntrospectResponseDto>, AuthnApiError> {
    let ctx = state.authn.introspect(&body.token).await?;
    Ok(Json(ctx.into()))
}

/// The `whoami` sub-router. Unlike [`router`] above, this one is merged INSIDE `app_routes`'s
/// `protected` group, so `require_bearer` covers it — which is the point: enforcement is what
/// provisions the caller.
///
/// POST, not GET (SMA-632 D7): the call creates a principal row and a user row, and for a
/// configured bootstrap identity it seeds a platform_admin grant. RFC 9110 makes GET a safe
/// method, and browsers, proxies and Next.js prefetch GETs freely.
pub fn whoami_router() -> Router<AppState> {
    Router::new().route("/v1/authn/whoami", post(whoami))
}

/// `POST /v1/authn/whoami`: the caller's own principal, the HTTP twin of the WhoAmI RPC.
///
/// `require_bearer` has already resolved, provisioned and seeded by the time this runs, and it
/// inserted the `AuthContext` this reads. The extension cannot be absent inside `protected`, but
/// the `Option` keeps the failure inside the `{"error":{code,message}}` envelope instead of
/// axum's plain-text extension rejection.
async fn whoami(State(state): State<AppState>, actor: Option<Extension<AuthContext>>) -> Result<Json<WhoAmIResponseDto>, AuthnApiError> {
    let Some(Extension(actor)) = actor else {
        return Err(AuthnApiError(AuthnError::InvalidToken(TokenDefect::Malformed)));
    };
    let principal = AuthnPrincipal {
        principal_id: actor.principal_id,
        kind: actor.kind,
        status: actor.status,
        credential: actor.credential,
    };
    let ctx = state.authn.context_for(principal).await?;
    let email = state.authn.email_of(&ctx.principal.principal_id).await?;
    Ok(Json(WhoAmIResponseDto::from(ctx).with_email(email)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use paigasus_iam_core::{ProvisioningDefect, TokenDefect};

    /// Renders the funnel and returns `(status, WWW-Authenticate header, json body)`.
    async fn rendered(err: AuthnError) -> (StatusCode, Option<String>, serde_json::Value) {
        let response = AuthnApiError(err).into_response();
        let status = response.status();
        let challenge = response.headers().get(header::WWW_AUTHENTICATE).map(|v| v.to_str().unwrap().to_string());
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, challenge, serde_json::from_slice(&bytes).unwrap())
    }

    #[tokio::test]
    async fn invalid_token_is_401_with_bearer_challenge() {
        for defect in [
            TokenDefect::Malformed,
            TokenDefect::Expired,
            TokenDefect::Oversized,
            TokenDefect::BadSignature,
            TokenDefect::NotAnAccessToken,
            TokenDefect::SenderConstrained,
            TokenDefect::NotKeyBound,
        ] {
            let (status, challenge, body) = rendered(AuthnError::InvalidToken(defect)).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
            // AC 7: RFC 6750 §3.1 standardises `invalid_token` in the CHALLENGE. It is not ours
            // to rename — only the JSON body's code becomes canonical.
            assert_eq!(challenge.as_deref(), Some("Bearer error=\"invalid_token\""));
            assert_eq!(body["error"]["code"], "invalid-token");
            assert_eq!(body["error"]["message"], "invalid bearer token");
        }
    }

    #[tokio::test]
    async fn forbidden_family_is_403_with_stable_codes_and_no_challenge() {
        let cases = [
            (AuthnError::IdentityNotProvisioned, "identity-not-provisioned", "identity not provisioned"),
            (AuthnError::ProvisioningFailed(ProvisioningDefect::MissingEmail), "provisioning-failed", "provisioning failed"),
            (AuthnError::ProvisioningFailed(ProvisioningDefect::EmailConflict), "provisioning-failed", "provisioning failed"),
            (AuthnError::PrincipalInactive, "principal-inactive", "principal inactive"),
        ];
        for (err, code, message) in cases {
            let (status, challenge, body) = rendered(err).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
            assert_eq!(challenge, None, "403s carry no WWW-Authenticate challenge");
            assert_eq!(body["error"]["code"], code);
            assert_eq!(body["error"]["message"], message);
        }
    }

    #[tokio::test]
    async fn unavailable_is_503() {
        let (status, challenge, body) = rendered(AuthnError::Unavailable).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(challenge, None);
        assert_eq!(body["error"]["code"], "authn-unavailable");
        assert_eq!(body["error"]["message"], "authentication backend unavailable");
    }

    #[tokio::test]
    async fn an_invalid_dpop_proof_is_401_with_no_bearer_challenge() {
        // SMA-700: no IAM HTTP route accepts the DPoP scheme, but the funnel is exhaustive. The
        // Bearer challenge belongs to `invalid-token` only.
        let (status, challenge, body) = rendered(AuthnError::InvalidDpopProof(paigasus_iam_core::ProofDefect::Signature)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(challenge, None);
        assert_eq!(body["error"]["code"], "invalid-dpop-proof");
        assert_eq!(body["error"]["message"], "invalid DPoP proof");
    }

    #[tokio::test]
    async fn a_dpop_quota_refusal_is_429_with_retry_after() {
        let response = AuthnApiError(AuthnError::DpopQuotaExceeded { retry_after_secs: 9 }).into_response();
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers()[header::RETRY_AFTER], "9");
        assert_eq!(response.headers()["paigasus-retryable"], "true");
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["error"]["code"], "dpop-quota-exceeded");
        assert_eq!(body["error"]["message"], "too many DPoP proofs");
    }

    /// AC 1: every code this funnel can emit is in the canonical registry.
    ///
    /// Driven off `all_authn_errors()`, so a new `AuthnError` variant is covered automatically.
    /// The extractor's own codes (`RejectionKind` in `adapters::http::json`, SMA-587) are no
    /// longer this test's concern — they moved out with the extractor and are covered by
    /// `json::tests::every_request_extractor_code_is_in_the_registry` instead.
    #[tokio::test]
    async fn every_authn_http_code_is_in_the_registry() {
        use paigasus_proto::paigasus::common::v1::ErrorReason;

        let mut codes: Vec<String> = Vec::new();
        for err in crate::adapters::retryable::tests_support::all_authn_errors() {
            let (_, _, body) = rendered(err).await;
            codes.push(body["error"]["code"].as_str().expect("a code").to_owned());
        }
        for code in &codes {
            assert!(ErrorReason::from_wire_reason(code).is_some(), "{code} is not declared in common/v1/error.proto");
        }
        assert!(!codes.is_empty(), "all_authn_errors() must yield at least one code, or this test asserts nothing");
    }

    /// D4: the header is present on EVERY error response, carrying the literal `false` where the
    /// error is not retryable — a client must never have to read absence as `false`.
    #[tokio::test]
    async fn every_authn_error_carries_a_retryable_header() {
        let cases = [
            (AuthnError::InvalidToken(TokenDefect::Malformed), "false"),
            (AuthnError::Unavailable, "true"),
            (AuthnError::Backend("x".into()), "unknown"),
        ];
        for (err, want) in cases {
            let response = AuthnApiError(err).into_response();
            assert_eq!(response.headers()["paigasus-retryable"], want);
        }
    }

    #[tokio::test]
    async fn backend_is_500_and_never_leaks_details() {
        let (status, challenge, body) = rendered(AuthnError::Backend("secret db detail".into())).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(challenge, None);
        assert_eq!(body["error"]["code"], "internal");
        assert_eq!(body["error"]["message"], "internal error");
        assert!(!body.to_string().contains("secret db detail"), "backend detail must never reach the response");
    }
}
