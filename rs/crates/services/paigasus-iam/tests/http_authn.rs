// SPDX-License-Identifier: Apache-2.0

//! End-to-end HTTP coverage for `POST /v1/authn/introspect` (SMA-443 Task 10): the D10
//! read-only guarantee (unknown identity -> 403 `identity-not-provisioned`, never
//! provisions), the happy path after provisioning through `AuthnSvc::resolve(..,
//! Enabled)` — exercising the REAL discovery + JWKS fetch against the HTTPS mock IdP —
//! and the 401 `invalid-token` surfaces including the `WWW-Authenticate` challenge and
//! the oversized-token cap. Drives the real `router(AppState::new(db, &cfg))` via
//! `tower::ServiceExt::oneshot` against an ephemeral Postgres (Docker; see
//! `tests/support/mod.rs`).

mod support;

use axum::body::to_bytes;
use axum::http::StatusCode;
use paigasus_iam::adapters::http::{AppState, router};
use paigasus_iam::application::authenticate_token::Provisioning;
use paigasus_iam_core::authz::model::root_prn;
use serde_json::json;
use support::{app_with_state, seed_platform_admin, send, send_raw, send_raw_parts, start_mock_idp, test_config, test_config_with};
use uuid::Uuid;

#[tokio::test]
async fn introspect_unknown_identity_is_403_and_never_provisions() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, idp) = support::app(db).await;

    // A perfectly valid token (trusted issuer, right audience, live signature) whose
    // (issuer, subject) has never been provisioned: introspect must 403, not JIT (D10).
    let token = idp.bearer("sub-unknown", Some("unknown@example.com"), "paigasus", 3600);
    let (status, body) = send(&app, "POST", "/v1/authn/introspect", Some(json!({ "token": token })), None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "identity-not-provisioned");

    // Introspect again with the same token: still 403 — definitive evidence the first
    // call had no user-creation side effect (D10 read-only guarantee).
    let (status, body) = send(&app, "POST", "/v1/authn/introspect", Some(json!({ "token": token })), None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "identity-not-provisioned");
}

#[tokio::test]
async fn introspect_resolved_identity_returns_full_context() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = start_mock_idp().await;
    let state = AppState::new(db, &test_config(&idp)).await.expect("AppState::new");
    let app = router(state.clone());

    // Provision through the use case with `Enabled` — the JIT path the Task 11
    // middleware will drive. This also exercises the real discovery + JWKS fetch
    // against the HTTPS mock IdP (self-signed cert, `accept_invalid_tls`).
    let token = idp.bearer("sub-alice", Some("alice@example.com"), "paigasus", 3600);
    let principal = state.authn.resolve(&token, Provisioning::Enabled).await.expect("resolve(Enabled) JIT-provisions");
    let principal_prn = principal.principal_id.canonical();
    // SMA-444 Task 20: `POST /v1/organizations`/`POST /v1/memberships` below are now
    // enforced — seed the already-resolved principal a `platform_admin` grant.
    seed_platform_admin(&state, &principal_prn).await;

    // Introspect over HTTP: 200 with the full context; no memberships yet.
    // SMA-633: `seed_platform_admin` above granted `platform_admin` at Root, so introspection
    // reports exactly that grant.
    let (status, body) = send(&app, "POST", "/v1/authn/introspect", Some(json!({ "token": token })), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["principal_prn"], principal_prn);
    assert_eq!(body["status"], "active");
    assert_eq!(body["issuer"], idp.issuer);
    assert_eq!(body["subject"], "sub-alice");
    assert!(body["expires_at"].is_string(), "expires_at must be an RFC3339 string: {body}");
    let grants = body["role_grants"].as_array().expect("role_grants array");
    assert_eq!(grants.len(), 1, "expected exactly the seeded grant: {body}");
    assert_eq!(grants[0]["role_key"], "platform_admin");
    assert_eq!(grants[0]["scope_prn"], root_prn().canonical());
    assert!(body["memberships"].as_array().expect("memberships array").is_empty());

    // Attach an org membership; introspect reflects it (D13: introspect is the one
    // entry point that assembles memberships). These are PROTECTED tenancy routes, so they
    // carry the same bearer token (Task 11 enforcement); introspect itself stays bearer-free.
    let (status, org) = send(&app, "POST", "/v1/organizations", Some(json!({ "slug": "acme", "name": "Acme" })), Some(&token)).await;
    assert_eq!(status, StatusCode::CREATED);
    let org_prn = org["organization"]["prn"].as_str().expect("organization.prn").to_string();
    let (status, membership) = send(&app, "POST", "/v1/memberships", Some(json!({ "principal_prn": principal_prn, "node_prn": org_prn })), Some(&token)).await;
    assert_eq!(status, StatusCode::CREATED, "{membership}");

    let (status, body) = send(&app, "POST", "/v1/authn/introspect", Some(json!({ "token": token })), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let memberships = body["memberships"].as_array().expect("memberships array");
    assert_eq!(memberships.len(), 1);
    assert_eq!(memberships[0]["principal_prn"], principal_prn);
    assert_eq!(memberships[0]["node_prn"], org_prn);
}

#[tokio::test]
async fn introspect_invalid_token_is_401_with_www_authenticate() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, _idp) = support::app(db).await;

    let response = send_raw(&app, "POST", "/v1/authn/introspect", Some(json!({ "token": "not-a-jwt" })), None).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let challenge = response.headers().get("www-authenticate").expect("WWW-Authenticate header").to_str().unwrap();
    assert_eq!(challenge, "Bearer error=\"invalid_token\"");
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["error"]["code"], "invalid-token");
    // The static message never echoes the presented token (spec §6.3).
    assert!(!body["error"]["message"].as_str().unwrap().contains("not-a-jwt"), "{body}");
}

#[tokio::test]
async fn introspect_oversized_token_is_401_invalid_token() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, _idp) = support::app(db).await;

    // One byte over `test_config`'s max_token_bytes (16384): 401 `invalid-token` via the
    // validator's own length cap — the handler must NOT pre-filter (D10 note).
    let oversized = "a".repeat(16_385);
    let (status, body) = send(&app, "POST", "/v1/authn/introspect", Some(json!({ "token": oversized })), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(body["error"]["code"], "invalid-token");
}

#[tokio::test]
async fn introspect_oversized_body_is_413_request_too_large() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, _idp) = support::app(db).await;

    // Past max_token_bytes (16384) + the 1024-byte envelope headroom: rejected by the
    // route-level body limit BEFORE JSON parsing, in the standard envelope (H1). The
    // 401 band just above max_token_bytes stays covered by
    // introspect_oversized_token_is_401_invalid_token — the two-tier behavior is by design.
    let huge = format!(r#"{{"token":"{}"}}"#, "a".repeat(20_000));
    let response = send_raw_parts(&app, "POST", "/v1/authn/introspect", None, Some("application/json"), Some(huge.into_bytes())).await;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["error"]["code"], "request-too-large");
    assert_eq!(body["error"]["message"], "request body too large");
}

#[tokio::test]
async fn introspect_malformed_json_is_enveloped() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, _idp) = support::app(db).await;

    // Broken JSON must render the same {"error":{code,message}} envelope as every other
    // authn error — not axum's default plain-text rejection (H1).
    let response = send_raw_parts(&app, "POST", "/v1/authn/introspect", None, Some("application/json"), Some(b"{not json".to_vec())).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["error"]["code"], "invalid-request-body");
    assert_eq!(body["error"]["message"], "invalid request body");
}

#[tokio::test]
async fn introspect_wrong_content_type_is_enveloped() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, _idp) = support::app(db).await;

    let response = send_raw_parts(&app, "POST", "/v1/authn/introspect", None, Some("text/plain"), Some(br#"{"token":"x"}"#.to_vec())).await;
    assert_eq!(response.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    // SMA-587 split this out of `invalid-request-body`: a wrong content type means the body was
    // never read, which is not the same failure as a body that could not be parsed.
    assert_eq!(body["error"]["code"], "unsupported-content-type");
}

// --- Task 11: bearer enforcement on the protected `/v1` surface (D14, spec §7.4) ---

#[tokio::test]
async fn protected_route_without_token_is_401() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, _idp) = support::app(db).await;

    // No `Authorization` header at all on a protected tenancy route: 401 with the same
    // `invalid-token` body as any rejected credential, but a BARE `Bearer` challenge —
    // RFC 6750 §3.1 says a request with no authentication information gets a challenge
    // without an error attribute (H3). Only the header distinguishes the cases.
    let response = send_raw(&app, "POST", "/v1/organizations", Some(json!({ "slug": "acme", "name": "Acme" })), None).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let challenge = response.headers().get("www-authenticate").expect("WWW-Authenticate header").to_str().unwrap();
    assert_eq!(challenge, "Bearer");
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["error"]["code"], "invalid-token");
}

#[tokio::test]
async fn present_but_malformed_authorization_keeps_error_challenge() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, _idp) = support::app(db).await;

    // A PRESENT-but-unusable header (foreign scheme) is NOT "missing credentials": the
    // client did attempt authentication, so the challenge keeps the error attribute
    // (H3 differentiates only the fully-absent case).
    let response = send_raw_parts(&app, "GET", "/v1/organizations", Some("Basic dXNlcjpwdw=="), None, None).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let challenge = response.headers().get("www-authenticate").expect("WWW-Authenticate header").to_str().unwrap();
    assert_eq!(challenge, "Bearer error=\"invalid_token\"");
}

#[tokio::test]
async fn the_dpop_scheme_is_still_refused_on_http_with_dpop_on() {
    // SMA-700 § 4.8: IAM's own HTTP API keeps refusing the DPoP scheme; only the gRPC
    // IsAuthorized follow-up accepts it.
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = start_mock_idp().await;
    let (app, state) = support::app_with_config(db, &support::test_config_dpop(&idp)).await;
    support::provision_platform_admin(&state, &idp.bearer("http-dpop", Some("http-dpop@example.com"), "paigasus", 3600)).await;
    let token = idp.bound_bearer("http-dpop", Some("http-dpop@example.com"), "paigasus", 3600, &support::DpopKey::generate().jkt());
    let response = send_raw_parts(&app, "GET", "/v1/organizations", Some(&format!("DPoP {token}")), None, None).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let challenge = response.headers().get("www-authenticate").expect("WWW-Authenticate header").to_str().unwrap();
    assert_eq!(challenge, "Bearer error=\"invalid_token\"");
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["error"]["code"], "invalid-token");
}

#[tokio::test]
async fn protected_route_with_invalid_token_is_401_with_www_authenticate() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, _idp) = support::app(db).await;

    // A syntactically-broken bearer token on a protected GET: the validator rejects it and
    // the middleware funnels that through the same 401 `invalid-token` + challenge path.
    let response = send_raw(&app, "GET", "/v1/organizations", None, Some("not-a-jwt")).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let challenge = response.headers().get("www-authenticate").expect("WWW-Authenticate header").to_str().unwrap();
    assert_eq!(challenge, "Bearer error=\"invalid_token\"");
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["error"]["code"], "invalid-token");
}

#[tokio::test]
async fn fused_bearer_scheme_is_401() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, idp) = support::app(db).await;

    // A perfectly VALID token, but the scheme is fused with the credential ("Bearer<jwt>",
    // no space): header parsing requires `<scheme> <credential>`, so this must 401 without
    // the token ever reaching the validator.
    let token = idp.bearer("fused-scheme", Some("fused@example.com"), "paigasus", 3600);
    let response = send_raw_parts(&app, "GET", "/v1/organizations", Some(&format!("Bearer{token}")), None, None).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["error"]["code"], "invalid-token");
}

#[tokio::test]
async fn lowercase_bearer_scheme_is_accepted() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, state, idp) = app_with_state(db).await;

    // RFC 7235 §2.1: the auth-scheme is case-insensitive, so `bearer <jwt>` must
    // authenticate exactly like `Bearer <jwt>` (and JIT-provision on the way in).
    // `GET /v1/organizations` (ListOrganizations) is now itself authorization-enforced
    // (SMA-444 Task 20), so the already-resolved principal is seeded a `platform_admin`
    // grant up front, mirroring `introspect_resolved_identity_returns_full_context`'s
    // posture — that lets this test assert the precise `OK` the route actually returns,
    // not merely `!= UNAUTHORIZED`.
    let token = idp.bearer("lowercase-bearer", Some("lower@example.com"), "paigasus", 3600);
    let principal = state.authn.resolve(&token, Provisioning::Enabled).await.expect("resolve(Enabled) JIT-provisions");
    seed_platform_admin(&state, &principal.principal_id.canonical()).await;
    let response = send_raw_parts(&app, "GET", "/v1/organizations", Some(&format!("bearer {token}")), None, None).await;
    assert_eq!(response.status(), StatusCode::OK, "a lowercase bearer scheme must be accepted by authentication");
}

#[tokio::test]
async fn protected_route_with_valid_token_succeeds_and_jit_provisions() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, state, idp) = app_with_state(db).await;

    // A valid token for a brand-new (issuer, subject): the middleware's resolve(.., Enabled)
    // JIT-provisions the principal on the way in (AC 2) — proven below by the introspect,
    // exactly as `introspect_resolved_identity_returns_full_context` above already resolves
    // directly through `state.authn` ahead of a protected call. SMA-444 Task 20: the
    // protected write ALSO now requires authorization, so a `platform_admin` grant is seeded
    // for this same (issuer, subject) up front — `provision`'s `state.authn.resolve` is the
    // exact JIT path `require_bearer` itself runs, so this doesn't change what AC 2 proves.
    let token = idp.bearer("jit-newcomer", Some("newcomer@example.com"), "paigasus", 3600);
    support::provision_platform_admin(&state, &token).await;
    let (status, created) = send(&app, "POST", "/v1/organizations", Some(json!({ "slug": "acme", "name": "Acme" })), Some(&token)).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");

    // Introspect the SAME token (bearer-free — introspect is exempt): the identity now
    // resolves to a real principal. Since introspect never provisions (D10), a 200 here is
    // only possible because the middleware already ran JIT on the write above — the AC 2 proof.
    let (status, body) = send(&app, "POST", "/v1/authn/introspect", Some(json!({ "token": token })), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["subject"], "jit-newcomer");
    assert_eq!(body["issuer"], idp.issuer);
    assert!(body["principal_prn"].as_str().is_some_and(|prn| prn.starts_with("prn:pgs:iam:::principal/")), "{body}");
}

#[tokio::test]
async fn readyz_and_introspect_do_not_require_bearer() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, idp) = support::app(db).await;

    // `/readyz` is exempt: reachable (200) with no `Authorization` header at all.
    let (status, body) = send(&app, "GET", "/readyz", None, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "ready");

    // `POST /v1/authn/introspect` is exempt too: a bearer-free request reaches the handler.
    // The token (in the body, not the header) is a valid but never-provisioned identity, so
    // the handler's own D10 read-only path answers 403 `identity-not-provisioned` — crucially
    // NOT the middleware's 401 `invalid-token`, the tell-tale of an enforced route.
    let token = idp.bearer("introspect-exempt", Some("exempt@example.com"), "paigasus", 3600);
    let (status, body) = send(&app, "POST", "/v1/authn/introspect", Some(json!({ "token": token })), None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "identity-not-provisioned");
}

/// A valid token from a JIT-disabled issuer for an unknown identity is 403
/// `identity-not-provisioned`. SMA-707 T1: IAM also writes one `info` line that names the issuer,
/// and not the subject or the email.
#[tokio::test]
async fn jit_disabled_unknown_identity_is_403() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    // Installed before `AppState::new`, which writes its own `accept_invalid_tls` warn line; the
    // filter on `JIT_DISABLED_LINE` below skips it.
    let (logs, _logs_guard) = paigasus_logging::test_support::capture_logs();
    let jit_enabled = start_mock_idp().await;
    let jit_disabled = start_mock_idp().await;
    // Two configured issuers; the second has jit_provisioning = false.
    let state = AppState::new(db, &test_config_with(&[(&jit_enabled, true), (&jit_disabled, false)], 30)).await.expect("AppState::new");
    let app = router(state);

    // A valid token from the JIT-disabled issuer for an unknown identity: the middleware
    // verifies the signature but refuses to provision (per-issuer flag, D5), so the request
    // is 403 `identity-not-provisioned` instead of a JIT success.
    let token = jit_disabled.bearer("t1-jd-subject-5e2c", Some("t1-jd-mail-5e2c@example.com"), "paigasus", 3600);
    let (status, body) = send(&app, "POST", "/v1/organizations", Some(json!({ "slug": "acme", "name": "Acme" })), Some(&token)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "identity-not-provisioned");

    let text = logs.text();
    let lines: Vec<&str> = text.lines().filter(|line| line.contains(support::JIT_DISABLED_LINE)).collect();
    assert_eq!(lines.len(), 1, "exactly one JIT-disabled line expected:\n{text}");
    let line = lines[0];
    assert!(line.contains("INFO"), "the line is at info: {line}");
    assert!(line.contains(&format!("issuer=\"{}\"", jit_disabled.issuer)), "the line names the JIT-disabled issuer: {line}");
    assert!(!text.contains("t1-jd-subject-5e2c"), "the log must not contain the subject:\n{text}");
    assert!(!text.contains("t1-jd-mail-5e2c"), "the log must not contain the email:\n{text}");
}

#[tokio::test]
async fn key_rotation_validates_tokens_signed_with_the_new_key() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let mut idp = start_mock_idp().await;
    // Cooldown 0 so the kid-miss refetch triggered by the post-swap token isn't suppressed
    // by the cooldown from the first fetch. The default-cooldown suppression path is already
    // unit-tested in the JWKS provider (spec §4.3), so this test targets the swap-then-succeed
    // path only.
    let state = AppState::new(db, &test_config_with(&[(&idp, true)], 0)).await.expect("AppState::new");

    // 1. A token under the ORIGINAL key validates (and warms the per-issuer JWKS cache).
    let before = idp.bearer("rotating-user", Some("rotate@example.com"), "paigasus", 3600);
    // SMA-444 Task 20: `POST /v1/organizations` is now enforced — seed a `platform_admin`
    // grant for this (issuer, subject) up front. `before`/`after` (post-rotation) share the
    // same subject, just a different signing key, so one seed covers both calls below.
    support::provision_platform_admin(&state, &before).await;
    let app = router(state);

    let (status, body) = send(&app, "POST", "/v1/organizations", Some(json!({ "slug": "pre", "name": "Pre" })), Some(&before)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    // 2. Rotate the IdP's signing key: the served JWKS now carries only the NEW kid, while
    // the validator's cache still holds the old one.
    idp.rotate();

    // 3. A token under the NEW key: its unknown kid forces a single refetch (cooldown 0), the
    // IdP serves the rotated JWKS, the signature verifies against the fresh key, and the
    // protected write succeeds.
    let after = idp.bearer("rotating-user", Some("rotate@example.com"), "paigasus", 3600);
    let (status, body) = send(&app, "POST", "/v1/organizations", Some(json!({ "slug": "post", "name": "Post" })), Some(&after)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

/// Every `/v1` route the tenancy + authz + dead-letter sub-routers expose (organizations/
/// teams/projects/memberships/users/authz/dead-letters), paired with its method — the
/// enumeration mirrors `src/adapters/http/{organizations,teams,projects,memberships,users,
/// authz,dead_letters}.rs` route tables. When adding a new /v1 route, it must appear here —
/// this test converts default-open HTTP routing into a tested invariant (final-review
/// Important 3). NOTE (SMA-469 Task 15): this `Vec` is hand-maintained, NOT a generic
/// route-table enumeration — `/v1/audit`, `/v1/service-accounts`, and `/v1/authn/api-keys/...`
/// are already absent from it. Only the dead-letter routes were added here (Task 14's review
/// carry-over); the pre-existing gaps for audit/service-accounts/api-keys are untouched.
#[tokio::test]
async fn every_protected_v1_route_requires_bearer() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, idp) = support::app(db).await;

    let id = Uuid::nil();
    let protected_routes: Vec<(&str, String)> = vec![
        // organizations.rs
        ("POST", "/v1/organizations".to_string()),
        ("GET", "/v1/organizations".to_string()),
        ("GET", format!("/v1/organizations/{id}")),
        ("PATCH", format!("/v1/organizations/{id}")),
        ("POST", format!("/v1/organizations/{id}/archive")),
        ("POST", format!("/v1/organizations/{id}/restore")),
        ("POST", format!("/v1/organizations/{id}/teams")),
        ("GET", format!("/v1/organizations/{id}/teams")),
        // teams.rs
        ("GET", format!("/v1/teams/{id}")),
        ("PATCH", format!("/v1/teams/{id}")),
        ("POST", format!("/v1/teams/{id}/archive")),
        ("POST", format!("/v1/teams/{id}/restore")),
        ("POST", format!("/v1/teams/{id}/projects")),
        ("GET", format!("/v1/teams/{id}/projects")),
        // projects.rs
        ("GET", format!("/v1/projects/{id}")),
        ("PATCH", format!("/v1/projects/{id}")),
        ("POST", format!("/v1/projects/{id}/archive")),
        ("POST", format!("/v1/projects/{id}/restore")),
        // memberships.rs
        ("POST", "/v1/memberships".to_string()),
        ("GET", "/v1/memberships".to_string()),
        ("DELETE", format!("/v1/memberships/{id}")),
        // invitations.rs (SMA-930, SMA-974)
        ("POST", "/v1/invitations".to_string()),
        ("GET", "/v1/invitations".to_string()),
        ("DELETE", format!("/v1/invitations/{id}")),
        ("POST", format!("/v1/invitations/{id}/link")),
        ("POST", "/v1/invitations/preview".to_string()),
        ("POST", "/v1/invitations/accept".to_string()),
        // users.rs
        ("POST", "/v1/users".to_string()),
        // users.rs (SMA-712)
        ("POST", "/v1/users/find-by-email".to_string()),
        // users.rs (SMA-928)
        ("POST", "/v1/users/search".to_string()),
        ("POST", "/v1/users/lookup-for-membership".to_string()),
        // users.rs (SMA-933)
        ("POST", "/v1/users/batch-get".to_string()),
        ("POST", format!("/v1/users/{id}/external-identities")),
        ("POST", format!("/v1/users/{id}/external-identities/{id}/unlink")),
        ("POST", format!("/v1/users/{id}/email")),
        // authz.rs
        ("POST", "/v1/authz/is-authorized".to_string()),
        ("POST", "/v1/authz/policies".to_string()),
        ("GET", "/v1/authz/policies".to_string()),
        ("DELETE", "/v1/authz/policies/some-policy-id".to_string()),
        ("POST", "/v1/authz/role-grants".to_string()),
        ("GET", "/v1/authz/role-grants".to_string()),
        ("DELETE", format!("/v1/authz/role-grants/{id}")),
        // dead_letters.rs (SMA-469 Task 15 — Gap A: these four were absent, false claim
        // corrected)
        ("GET", "/v1/outbox/dead-letters".to_string()),
        ("POST", "/v1/outbox/dead-letters/replay".to_string()),
        ("POST", format!("/v1/outbox/dead-letters/{id}/replay")),
        ("POST", format!("/v1/outbox/dead-letters/{id}/discard")),
    ];

    for (method, path) in &protected_routes {
        let response = send_raw(&app, method, path, None, None).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "route {method} {path} must be 401 without a bearer token");
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["error"]["code"], "invalid-token", "route {method} {path}: unexpected body {body}");
    }

    // Expected-200-without-token: liveness/readiness stay reachable with no bearer at all.
    let (status, body) = send(&app, "GET", "/healthz", None, None).await;
    assert_eq!(status, StatusCode::OK, "/healthz must be reachable without a bearer: {body}");
    let (status, body) = send(&app, "GET", "/readyz", None, None).await;
    assert_eq!(status, StatusCode::OK, "/readyz must be reachable without a bearer: {body}");

    // Exception: POST /v1/authn/introspect is deliberately bearer-free (D10) — the credential
    // travels in the body, not the header. Proof it's NOT enforced: an unprovisioned-but-valid
    // token reaches the handler and gets the handler's OWN 403 (identity-not-provisioned), not
    // the middleware's 401 invalid-token that every route above returns when bearer-free.
    let token = idp.bearer("sweep-exempt", Some("sweep@example.com"), "paigasus", 3600);
    let (status, body) = send(&app, "POST", "/v1/authn/introspect", Some(json!({ "token": token })), None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "/v1/authn/introspect must stay exempt from bearer enforcement: {body}");
    assert_eq!(body["error"]["code"], "identity-not-provisioned");
}

/// SMA-698 T1: a token with no `email` claim on a protected route is 403 `provisioning-failed`,
/// and IAM writes one `warn` line that names the defect and the issuer, and not the subject.
#[tokio::test]
async fn protected_route_with_a_token_without_email_logs_the_provisioning_failure() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    // Installed before `AppState::new`, which writes its own `accept_invalid_tls` warn line; the
    // filter on `JIT_FAILURE_LINE` below skips it.
    let (logs, _logs_guard) = paigasus_logging::test_support::capture_logs();
    let (app, idp) = support::app(db).await;
    let token = idp.bearer("t1-no-email-subject", None, "paigasus", 3600);

    let (status, body) = send(&app, "GET", "/v1/organizations", None, Some(&token)).await;

    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "provisioning-failed");
    let text = logs.text();
    let lines: Vec<&str> = text.lines().filter(|line| line.contains(support::JIT_FAILURE_LINE)).collect();
    assert_eq!(lines.len(), 1, "exactly one JIT failure line expected:\n{text}");
    let line = lines[0];
    assert!(line.contains("WARN"), "the line is at warn: {line}");
    assert!(line.contains("missing_email"), "the line names the defect: {line}");
    assert!(line.contains(&idp.issuer), "the line names the issuer: {line}");
    assert!(!text.contains("t1-no-email-subject"), "the log must not contain the subject:\n{text}");
}

/// SMA-707 T3: `POST /v1/authn/introspect` for an unknown identity of a JIT-disabled issuer is
/// 403 and writes no JIT-disabled line (D10). The issuer must be JIT-disabled: with JIT on, a
/// misplaced line would not appear either, so `introspect_unknown_identity_is_403_and_never_provisions`
/// cannot detect it. Control in the same test: a protected request with the same token then writes
/// exactly one line, so the capture can see the line on every run.
#[tokio::test]
async fn introspect_on_a_jit_disabled_issuer_writes_no_jit_disabled_line() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (logs, _logs_guard) = paigasus_logging::test_support::capture_logs();
    let idp = start_mock_idp().await;
    let state = AppState::new(db, &test_config_with(&[(&idp, false)], 30)).await.expect("AppState::new");
    let app = router(state);
    let token = idp.bearer("t3-jd-subject-8b4d", Some("t3-jd-mail-8b4d@example.com"), "paigasus", 3600);

    let (status, body) = send(&app, "POST", "/v1/authn/introspect", Some(json!({ "token": token })), None).await;

    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "identity-not-provisioned");
    let text = logs.text();
    let lines: Vec<&str> = text.lines().filter(|line| line.contains(support::JIT_DISABLED_LINE)).collect();
    assert!(lines.is_empty(), "introspect must not write the JIT-disabled line:\n{text}");

    let (status, body) = send(&app, "GET", "/v1/organizations", None, Some(&token)).await;

    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "identity-not-provisioned");
    let text = logs.text();
    let lines: Vec<&str> = text.lines().filter(|line| line.contains(support::JIT_DISABLED_LINE)).collect();
    assert_eq!(lines.len(), 1, "control: the protected request writes exactly one line:\n{text}");
    let line = lines[0];
    assert!(line.contains("INFO"), "the line is at info: {line}");
    assert!(line.contains(&format!("issuer=\"{}\"", idp.issuer)), "the line names the issuer: {line}");
    assert!(!text.contains("t3-jd-subject-8b4d"), "the log must not contain the subject:\n{text}");
    assert!(!text.contains("t3-jd-mail-8b4d"), "the log must not contain the email:\n{text}");
}
