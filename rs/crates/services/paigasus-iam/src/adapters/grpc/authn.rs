// SPDX-License-Identifier: Apache-2.0

//! The gRPC authn surface (spec §7.3/§7.4, D12/D14): `AuthnGrpc` implements the generated
//! `AuthnService.Introspect`/`IntrospectApiKey` (the latter since SMA-445 Task 21), and
//! `AuthLayer` is the bearer-enforcement tower layer wrapping the whole `grpc::router` (health +
//! tenancy + authn + authz + service-accounts + service-info + audit) via
//! `Server::builder().layer(..)`.
//!
//! Interceptors in tonic are sync-only, but `resolve` is async (a JWKS fetch may await), so
//! enforcement is a small tower `Service` rather than an interceptor. The layer wraps ALL
//! services on the server — including health — so the `:path` exemption check
//! (`/grpc.health.v1.Health/`, `/paigasus.iam.v1.AuthnService/Introspect`,
//! `/paigasus.iam.v1.AuthnService/IntrospectApiKey`) runs BEFORE any token extraction. A
//! rejection renders a proper trailers-only gRPC response (HTTP 200, `content-type:
//! application/grpc`, `grpc-status` + ASCII-safe `grpc-message`) via `tonic::Status::into_http`
//! — never a bare HTTP 401, which a gRPC client can't interpret.

use std::future::Future;
use std::pin::Pin;
use std::sync::LazyLock;
use std::task::{Context, Poll};
use std::time::Instant;

use crate::application::dpop::DpopRequest;
use paigasus_iam_core::{AuthnError, AuthnPrincipal, Credential, ProofDefect, TokenDefect};
use paigasus_observability::record_grpc;
use paigasus_proto::paigasus::iam::v1::authn_service_server::AuthnService;
use paigasus_proto::paigasus::iam::v1::authorization_service_server;
use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyRequest, IntrospectApiKeyResponse, IntrospectRequest, IntrospectResponse, WhoAmIRequest, WhoAmIResponse};
use tonic::body::Body;
use tonic::codegen::http;
use tonic::{Request, Response, Status};
use tower::{Layer, Service};

use super::convert;
use crate::adapters::auth::{AuthContext, DpopFollowUp, DpopProofHeader, bearer_from_headers, dpop_proof_from_headers, dpop_token_from_headers, is_agent_egress};
use crate::adapters::http::AppState;
use crate::application::agent_egress;
use crate::application::authenticate_token::{DpopInput, Provisioning};

/// The `AuthnService` gRPC server — a thin adapter over the same `AppState.authn` use case
/// the HTTP `/v1/authn/introspect` handler drives.
pub struct AuthnGrpc {
    state: AppState,
}

impl AuthnGrpc {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }
}

#[tonic::async_trait]
impl AuthnService for AuthnGrpc {
    /// `Introspect` (spec §7.2): the full `PrincipalContext` for a presented token. READ-ONLY
    /// (D10) — `AuthenticateToken::introspect` resolves with `Provisioning::Disabled`, so an
    /// unknown identity is `PermissionDenied` and this exempt RPC never has a user-creation
    /// side effect. SMA-700: a `dpop` context runs the DPoP scheme (`introspect_dpop`). The token IS the credential (in the request body, never the metadata):
    /// nothing here logs it, and errors funnel through `authn_status` (static messages only).
    async fn introspect(&self, request: Request<IntrospectRequest>) -> Result<Response<IntrospectResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<IntrospectResponse>, Status> = async {
            let request = request.into_inner();
            // SMA-700 § 4.8: no `dpop` context is the Bearer scheme, as before (D7). A context
            // is the DPoP scheme; with DPoP off it is refused as a malformed token (D11).
            let resolved = match request.dpop {
                None => self.state.authn.introspect(&request.token).await,
                Some(dpop) => {
                    let context = DpopRequest {
                        proof: dpop.proof,
                        method: dpop.method,
                        path: dpop.path,
                    };
                    self.state.authn.introspect_dpop(&request.token, context).await
                }
            };
            let ctx = resolved.map_err(|e| convert::authn_status(&e))?;
            Ok(Response::new(convert::to_introspect_response(&ctx)))
        }
        .await;
        record_grpc("Authentication", "Introspect", started, &result);
        result
    }

    /// `IntrospectApiKey` (spec §10.1, SMA-445 Task 21): API-key introspection, the peer of
    /// `Introspect` on `AuthnService`. Unauthenticated by design (the credential travels in
    /// the request body, never a bearer header) — mirrors `introspect` field-for-field, but
    /// delegates to `AppState.api_key_auth` (the `AuthenticateApiKey` use case, Task 18)
    /// instead of `AppState.authn`. Never logs the token; errors funnel through the same
    /// `authn_status` (static messages only).
    async fn introspect_api_key(&self, request: Request<IntrospectApiKeyRequest>) -> Result<Response<IntrospectApiKeyResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<IntrospectApiKeyResponse>, Status> = async {
            let token = request.into_inner().token;
            let ctx = self.state.api_key_auth.introspect(&token).await.map_err(|e| convert::authn_status(&e))?;
            Ok(Response::new(convert::to_introspect_api_key_response(&ctx)))
        }
        .await;
        record_grpc("Authentication", "IntrospectApiKey", started, &result);
        result
    }

    /// `WhoAmI` (SMA-632): the caller's own principal.
    ///
    /// BEARER-ENFORCED BY OMISSION. This RPC is deliberately absent from `is_exempt` below, so
    /// `AuthEnforce` has already verified the bearer, JIT-provisioned an unknown identity (when
    /// the issuer's JIT flag allows it) and seeded the bootstrap platform_admin grant before
    /// this runs. That omission is the whole feature — `who_am_i_is_not_exempt` pins it.
    ///
    /// The handler never sees a token. It reads the `AuthContext` the middleware inserted and
    /// asks for the memberships and the role grants, so it repeats no verification work.
    async fn who_am_i(&self, request: Request<WhoAmIRequest>) -> Result<Response<WhoAmIResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<WhoAmIResponse>, Status> = async {
            let actor = actor_context(&request)?;
            let principal = AuthnPrincipal {
                principal_id: actor.principal_id,
                kind: actor.kind,
                status: actor.status,
                credential: actor.credential,
            };
            let ctx = self.state.authn.context_for(principal).await.map_err(|e| convert::authn_status(&e))?;
            let email = self.state.authn.email_of(&ctx.principal.principal_id).await.map_err(|e| convert::authn_status(&e))?;
            Ok(Response::new(convert::to_who_am_i_response(&ctx, email.as_deref())))
        }
        .await;
        record_grpc("Authentication", "WhoAmI", started, &result);
        result
    }
}

/// Extracts the bearer-resolved [`AuthContext`] from a gRPC request's extensions — mirrors
/// the identical private helper in `grpc::tenancy`/`grpc::users`/`grpc::authz`/`grpc::audit`/
/// `grpc::service_accounts`/`grpc::dead_letters`. `WhoAmI` is the first bearer-enforced RPC on
/// this service, which is why this module did not need one before SMA-632.
fn actor_context<T>(request: &Request<T>) -> Result<AuthContext, Status> {
    request.extensions().get::<AuthContext>().cloned().ok_or_else(convert::missing_auth_context)
}

/// The bearer-enforcement tower `Layer`, applied to the whole gRPC server via
/// `Server::builder().layer(AuthLayer::new(state))` (D14 — wrapping the router is where the
/// integration tests exercise it). Clones cheaply (`AppState` is `Clone`).
#[derive(Clone)]
pub struct AuthLayer {
    state: AppState,
}

impl AuthLayer {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }
}

impl<S> Layer<S> for AuthLayer {
    type Service = AuthEnforce<S>;

    fn layer(&self, inner: S) -> Self::Service {
        AuthEnforce { inner, state: self.state.clone() }
    }
}

/// The `Service` `AuthLayer` produces: on every request it runs the `:path` exemption check,
/// then (for a protected path) extracts the bearer, `resolve`s it with `Provisioning::Enabled`
/// (JIT-provisioning an unknown identity, mirroring the HTTP middleware), and either forwards
/// with an [`AuthContext`] extension attached or short-circuits with a trailers-only gRPC
/// error WITHOUT calling the inner service.
///
/// SMA-700: with DPoP on, `IsAuthorized` alone also accepts the one-time follow-up
/// (`authorization: DPoP <token>` plus `dpop: <proof>`), resolved with
/// `resolve_dpop(.., FollowUp, Disabled)` and marked with a `DpopFollowUp` extension.
#[derive(Clone)]
pub struct AuthEnforce<S> {
    inner: S,
    state: AppState,
}

/// Requests whose `:path` bypasses bearer enforcement (spec §7.4): the well-known health
/// service (all its methods, hence the prefix) and the unauthenticated `Introspect`/
/// `IntrospectApiKey` RPCs (SMA-445 Task 21 adds the latter — both credential-introspection
/// RPCs carry their token in the request body, not a bearer header, so neither can require
/// one). Every `ServiceAccountService` management RPC is deliberately NOT here — proven by
/// `tests/api_keys_grpc.rs::management_rpcs_not_exempt`. Nor is `UserService` (SMA-501) or
/// `OutboxService` (SMA-501): `UserService` is bearer-enforced here AND authorizes
/// `Action::CreateUser` in its own handler (SMA-584, see its module doc) — this exemption list
/// is unrelated to that check, since it governs bearer enforcement, not authorization, and an
/// actor must already be resolved from the bearer before `UserService.CreateUser` can
/// authorize it; `OutboxService`'s four RPCs enforce Root internally, same as their HTTP
/// mirror, and depend on this layer for the same reason.
///
/// **The health-prefix arm is dead in *production* since SMA-571** (spec §4.4): `boot_grpc_routes`
/// mounts the health service as a matched route on the boot-time router, so a
/// `/grpc.health.v1.Health/*` request never reaches `AuthEnforce` there at all — `Serving.grpc`
/// only ever sees requests the outer boot routes' fallback forwarded to it. The arm stays live for
/// the eleven Docker-gated suites that drive `grpc::router` directly (`AuthLayer` still wraps the
/// WHOLE `Server` there, health included), which is why it is kept rather than deleted.
///
/// `WhoAmI` is deliberately ABSENT from this list, and that absence is a feature, not an
/// oversight. It is the RPC the consoles call to get provisioned: being enforced is what makes
/// `AuthEnforce` resolve its bearer with `Provisioning::Enabled` and seed the bootstrap grant.
/// Adding it here would silently break console login. `who_am_i_is_not_exempt` fails if anyone
/// does, and `who_am_i_provisions_a_new_identity` (tests/grpc_whoami.rs) fails for a second,
/// independent reason.
fn is_exempt(path: &str) -> bool {
    path.starts_with("/grpc.health.v1.Health/") || path == "/paigasus.iam.v1.AuthnService/Introspect" || path == "/paigasus.iam.v1.AuthnService/IntrospectApiKey"
}

/// The one gRPC path that accepts the DPoP follow-up (SMA-700 § 4.8). tonic generates only the
/// service name, so the method is appended here; `the_is_authorized_path_is_pinned` pins it.
pub static IS_AUTHORIZED_PATH: LazyLock<String> = LazyLock::new(|| format!("/{}/IsAuthorized", authorization_service_server::SERVICE_NAME));

impl<S> Service<http::Request<Body>> for AuthEnforce<S>
where
    S: Service<http::Request<Body>, Response = http::Response<Body>> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    type Response = http::Response<Body>;
    type Error = S::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, mut req: http::Request<Body>) -> Self::Future {
        // Swap the `poll_ready`-readied inner out and leave a clone behind, so the instance
        // moved into the boxed future is exactly the one that was readied (the canonical tower
        // middleware pattern). The clone will be readied on the next `poll_ready`.
        let clone = self.inner.clone();
        let mut inner = std::mem::replace(&mut self.inner, clone);
        let state = self.state.clone();
        // SMA-954 §6.9: read the agent marker first, and run the whole call inside the scope,
        // so `Authorize::check` (the one refusal site) sees the flag in every handler.
        let marked = is_agent_egress(req.headers());
        Box::pin(agent_egress::scope(marked, async move {
            if is_exempt(req.uri().path()) {
                return inner.call(req).await;
            }
            let Some(token) = bearer_from_headers(req.headers()) else {
                // SMA-700 § 4.8: the DPoP scheme only for the IsAuthorized follow-up while DPoP is
                // on. It never reaches the API-key branch or the bootstrap seeder, and it resolves
                // with Provisioning::Disabled: Introspect required the identity on the chat path.
                if state.authn.dpop_enabled()
                    && req.uri().path() == IS_AUTHORIZED_PATH.as_str()
                    && let Some(token) = dpop_token_from_headers(req.headers())
                {
                    let proof = match dpop_proof_from_headers(req.headers()) {
                        DpopProofHeader::One(proof) => proof,
                        DpopProofHeader::Missing => return Ok(reject(&AuthnError::InvalidDpopProof(ProofDefect::Missing))),
                        DpopProofHeader::Invalid => return Ok(reject(&AuthnError::InvalidDpopProof(ProofDefect::Malformed))),
                    };
                    return match state.authn.resolve_dpop(&token, DpopInput::FollowUp(proof), Provisioning::Disabled).await {
                        Ok(principal) => {
                            req.extensions_mut().insert(AuthContext {
                                principal_id: principal.principal_id,
                                kind: principal.kind,
                                status: principal.status,
                                credential: principal.credential,
                            });
                            req.extensions_mut().insert(DpopFollowUp);
                            inner.call(req).await
                        }
                        Err(err) => Ok(reject(&err)),
                    };
                }
                // A missing or malformed `authorization` header is treated exactly like a rejected
                // token (D12): both are `Unauthenticated`. The DPoP scheme on any other path, or
                // with DPoP off, lands here too (§ 4.8, D11).
                return Ok(reject(&AuthnError::InvalidToken(TokenDefect::Malformed)));
            };
            // Credential router (SMA-445 Task 19), mirroring the HTTP `require_bearer`
            // middleware's identical branch: a token carrying the configured API-key prefix
            // resolves through the API-key authenticator; everything else is an OIDC bearer.
            let resolved = if token.starts_with(&state.api_key_prefix) {
                state.api_key_auth.resolve(&token).await
            } else {
                state.authn.resolve(&token, Provisioning::Enabled).await
            };
            match resolved {
                Ok(principal) => {
                    // Cold-start bootstrap-admin seeding (SMA-444 Task 21b, D9/M4): mirrors
                    // the HTTP `require_bearer` middleware's call site exactly — only ever a
                    // no-op HashSet lookup for a non-bootstrap identity, and never reached by
                    // the exempt `Introspect` RPC (D10, `is_exempt` above). KEPT INSIDE THE
                    // OIDC ARM ONLY (SMA-445 Task 19): a service account has no
                    // (issuer, subject) pair and must never be JIT-granted platform_admin.
                    if let Credential::Oidc { issuer, subject, .. } = &principal.credential {
                        state.bootstrap_seeder.ensure_platform_admin(&principal.principal_id, issuer, subject).await;
                    }
                    req.extensions_mut().insert(AuthContext {
                        principal_id: principal.principal_id,
                        kind: principal.kind,
                        status: principal.status,
                        credential: principal.credential,
                    });
                    inner.call(req).await
                }
                Err(err) => Ok(reject(&err)),
            }
        }))
    }
}

/// Renders an `AuthnError` as a trailers-only gRPC error response (HTTP 200,
/// `content-type: application/grpc`, `grpc-status` + ASCII-safe `grpc-message`) via
/// `Status::into_http` — never a bare HTTP 401, which a gRPC client can't interpret.
fn reject(err: &AuthnError) -> http::Response<Body> {
    convert::authn_status(err).into_http()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SMA-700 § 4.8: tonic generates only the service name, so the path is built once and pinned
    /// here. A rename of the service or the RPC reds this test, not the follow-up in production.
    #[test]
    fn the_is_authorized_path_is_pinned() {
        assert_eq!(IS_AUTHORIZED_PATH.as_str(), "/paigasus.iam.v1.AuthorizationService/IsAuthorized");
    }

    /// SMA-632's mechanism, asserted directly. WhoAmI provisions its caller ONLY because
    /// enforcement covers it; adding it to `is_exempt` would make console login fail with
    /// `identity-not-provisioned` for every new user.
    #[test]
    fn who_am_i_is_not_exempt() {
        assert!(!is_exempt("/paigasus.iam.v1.AuthnService/WhoAmI"));
    }

    /// Guards against a future edit that REMOVES an exemption from `Introspect` or
    /// `IntrospectApiKey` — for example a predicate rewrite that narrows the match by accident.
    /// It does not guard against `WhoAmI` being wrongly added to `is_exempt`: both assertions
    /// here stay true either way. That protection comes from `who_am_i_is_not_exempt` above,
    /// and from `tests/grpc_whoami.rs`.
    #[test]
    fn the_two_introspection_rpcs_are_still_exempt() {
        assert!(is_exempt("/paigasus.iam.v1.AuthnService/Introspect"));
        assert!(is_exempt("/paigasus.iam.v1.AuthnService/IntrospectApiKey"));
    }
}
