// SPDX-License-Identifier: Apache-2.0

//! End-to-end HTTP coverage for `POST/GET /v1/invitations`, `DELETE /v1/invitations/{id}` and
//! `POST /v1/invitations/{id}/link`
//! (SMA-930, SMA-974). `tests/grpc_invitations.rs` is the twin. The router is the real
//! `router(AppState::new(db, &cfg))`, driven with `tower::ServiceExt::oneshot`, against an
//! ephemeral Postgres (Docker; see `tests/support/mod.rs`).

mod support;

use axum::Router;
use axum::http::StatusCode;
use paigasus_iam::adapters::http::AppState;
use paigasus_iam::config::IamConfig;
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use serde_json::{Value, json};
use support::{MockIdp, provision, provision_platform_admin, send};
use uuid::Uuid;

struct Harness {
    _node: testcontainers::ContainerAsync<testcontainers_modules::postgres::Postgres>,
    app: Router,
    state: AppState,
    idp: MockIdp,
    admin: String,
    org_prn: String,
}

/// A router over a fresh database, a platform admin and one organization made through the API.
async fn harness_with(enforce_tenancy: bool) -> Option<Harness> {
    harness_with_config(|cfg| cfg.authz.enforce_tenancy = enforce_tenancy).await
}

/// [`harness_with`], with the change of the test to the default config.
async fn harness_with_config(change: impl FnOnce(&mut IamConfig)) -> Option<Harness> {
    let (node, db) = support::start_migrated_postgres().await?;
    let idp = support::start_mock_idp().await;
    let mut cfg: IamConfig = support::test_config(&idp);
    change(&mut cfg);
    let (app, state) = support::app_with_config(db, &cfg).await;
    let admin = idp.bearer("http-invite-admin", Some("http-invite-admin@example.com"), "paigasus", 3600);
    provision_platform_admin(&state, &admin).await;
    let (status, org) = send(&app, "POST", "/v1/organizations", Some(json!({"slug": "invite-org", "name": "Invite Org"})), Some(&admin)).await;
    assert_eq!(status, StatusCode::CREATED, "{org}");
    let org_prn = org["organization"]["prn"].as_str().unwrap().to_string();
    Some(Harness {
        _node: node,
        app,
        state,
        idp,
        admin,
        org_prn,
    })
}

async fn harness() -> Option<Harness> {
    harness_with(true).await
}

impl Harness {
    async fn create(&self, email: &str, token: Option<&str>) -> (StatusCode, Value) {
        let body = json!({"node_prn": self.org_prn, "email": email, "role_key": "org_member"});
        send(&self.app, "POST", "/v1/invitations", Some(body), token).await
    }

    async fn list(&self, token: Option<&str>) -> (StatusCode, Value) {
        send(&self.app, "GET", &format!("/v1/invitations?node_prn={}", self.org_prn), None, token).await
    }

    async fn renew(&self, id: &str, token: Option<&str>) -> (StatusCode, Value) {
        send(&self.app, "POST", &format!("/v1/invitations/{id}/link"), None, token).await
    }

    async fn cancel(&self, id: &str, token: Option<&str>) -> (StatusCode, Value) {
        send(&self.app, "DELETE", &format!("/v1/invitations/{id}"), None, token).await
    }

    /// An invite for `email` with `role_key` on the org. Returns the id and the link token.
    async fn invite(&self, email: &str, role_key: &str) -> (String, String) {
        let body = json!({"node_prn": self.org_prn, "email": email, "role_key": role_key});
        let (status, created) = send(&self.app, "POST", "/v1/invitations", Some(body), Some(&self.admin)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        (created["id"].as_str().unwrap().to_string(), created["link_token"].as_str().unwrap().to_string())
    }

    async fn preview(&self, link_token: &str, bearer: Option<&str>) -> (StatusCode, Value) {
        send(&self.app, "POST", "/v1/invitations/preview", Some(json!({"link_token": link_token})), bearer).await
    }

    async fn accept(&self, link_token: &str, bearer: Option<&str>) -> (StatusCode, Value) {
        send(&self.app, "POST", "/v1/invitations/accept", Some(json!({"link_token": link_token})), bearer).await
    }

    /// A user with the token email `email`, provisioned.
    async fn person(&self, sub: &str, email: &str) -> String {
        let token = self.idp.bearer(sub, Some(email), "paigasus", 3600);
        provision(&self.state, &token).await;
        token
    }

    /// The API key of a new service account of the org.
    async fn api_key(&self) -> String {
        let (status, created) = send(
            &self.app,
            "POST",
            "/v1/service-accounts",
            Some(json!({"owner_prn": self.org_prn, "name": "invite-bot"})),
            Some(&self.admin),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let sa_id = created["prn"].as_str().unwrap().rsplit('/').next().unwrap().to_string();
        let (status, issued) = send(
            &self.app,
            "POST",
            &format!("/v1/service-accounts/{sa_id}/api-keys"),
            Some(json!({"scope_prn": self.org_prn})),
            Some(&self.admin),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{issued}");
        issued["token"].as_str().unwrap().to_string()
    }

    async fn text(&self, sql: &str) -> String {
        let row = self.state.db.query_one_raw(Statement::from_string(DbBackend::Postgres, sql.to_string())).await.unwrap().unwrap();
        row.try_get_by_index::<String>(0).unwrap()
    }

    /// A principal that was provisioned and holds no grant.
    async fn plain_token(&self) -> String {
        let token = self.idp.bearer("http-invite-plain", Some("http-invite-plain@example.com"), "paigasus", 3600);
        provision(&self.state, &token).await;
        token
    }
}

#[tokio::test]
async fn create_renew_list_cancel_round_trip() {
    let Some(h) = harness().await else { return };
    let (status, created) = h.create("Anna@Example.com", Some(&h.admin)).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["email"], "Anna@Example.com");
    assert_eq!(created["node_prn"], h.org_prn);
    assert_eq!(created["role_key"], "org_member");
    assert_eq!(created["state"], "pending");
    assert!(created.get("failure").is_none(), "{created}");
    assert_eq!(created["has_link"], true);
    assert!(created["link_created_at"].is_string(), "{created}");
    let token = created["link_token"].as_str().unwrap().to_string();
    assert_eq!(token.len(), 43, "{created}");
    let id = created["id"].as_str().unwrap().to_string();

    let (status, listed) = h.list(Some(&h.admin)).await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed.as_array().unwrap().len(), 1, "{listed}");
    assert_eq!(listed[0]["id"], id);
    assert_eq!(listed[0]["state"], "pending");
    assert_eq!(listed[0]["has_link"], true);
    assert!(listed[0].get("link_token").is_none(), "a list never holds a token: {listed}");

    let (status, renewed) = h.renew(&id, Some(&h.admin)).await;
    assert_eq!(status, StatusCode::OK, "{renewed}");
    assert_eq!(renewed["id"], id);
    assert_eq!(renewed["link_token"].as_str().unwrap().len(), 43, "{renewed}");
    assert_ne!(renewed["link_token"], created["link_token"], "a renew gives a new token");
    assert_eq!(renewed["state"], "pending");

    let (status, body) = h.cancel(&id, Some(&h.admin)).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let (_, listed) = h.list(Some(&h.admin)).await;
    assert!(listed.as_array().unwrap().is_empty(), "{listed}");
}

#[tokio::test]
async fn no_bearer_is_unauthenticated() {
    let Some(h) = harness().await else { return };
    let (status, _) = h.create("a@example.com", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = h.list(None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = h.cancel(&Uuid::nil().to_string(), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn renew_needs_a_bearer_and_the_rights() {
    let Some(h) = harness().await else { return };
    let (_, created) = h.create("someone@example.com", Some(&h.admin)).await;
    let id = created["id"].as_str().unwrap().to_string();
    let (status, _) = h.renew(&id, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let plain = h.plain_token().await;
    let (status, body) = h.renew(&id, Some(&plain)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
}

async fn each_missing_permission_is_forbidden(enforce_tenancy: bool) {
    let Some(h) = harness_with(enforce_tenancy).await else { return };
    let (status, created) = h.create("someone@example.com", Some(&h.admin)).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap().to_string();
    let plain = h.plain_token().await;

    let (status, body) = h.create("other@example.com", Some(&plain)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "create, enforce_tenancy={enforce_tenancy}: {body}");
    let (status, body) = h.list(Some(&plain)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "list, enforce_tenancy={enforce_tenancy}: {body}");
    let (status, body) = h.cancel(&id, Some(&plain)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "cancel, enforce_tenancy={enforce_tenancy}: {body}");
    let (status, body) = h.renew(&id, Some(&plain)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "renew, enforce_tenancy={enforce_tenancy}: {body}");

    // Nothing changed.
    let (_, listed) = h.list(Some(&h.admin)).await;
    assert_eq!(listed.as_array().unwrap().len(), 1, "{listed}");
}

#[tokio::test]
async fn each_missing_permission_is_forbidden_with_enforcement_on() {
    each_missing_permission_is_forbidden(true).await;
}

#[tokio::test]
async fn each_missing_permission_is_forbidden_with_enforcement_off() {
    each_missing_permission_is_forbidden(false).await;
}

#[tokio::test]
async fn an_archived_node_is_forbidden() {
    let Some(h) = harness().await else { return };
    let (_, created) = h.create("archived@example.com", Some(&h.admin)).await;
    let id = created["id"].as_str().unwrap().to_string();
    let org_id = h.org_prn.rsplit('/').next().unwrap().to_string();
    let (status, body) = send(&h.app, "POST", &format!("/v1/organizations/{org_id}/archive"), None, Some(&h.admin)).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, body) = h.create("late@example.com", Some(&h.admin)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, body) = h.cancel(&id, Some(&h.admin)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
}

#[tokio::test]
async fn an_unknown_invite_is_not_found() {
    let Some(h) = harness().await else { return };
    let (status, body) = h.cancel(&Uuid::from_u128(0xabc).to_string(), Some(&h.admin)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, body) = h.renew(&Uuid::from_u128(0xabc).to_string(), Some(&h.admin)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, body) = h.cancel("not-a-uuid", Some(&h.admin)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body) = h.renew("not-a-uuid", Some(&h.admin)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

/// A person who already has an account gets an invite too: a create answers the same for every email.
#[tokio::test]
async fn a_known_email_gets_an_invite() {
    let Some(h) = harness().await else { return };
    let (status, body) = send(&h.app, "POST", "/v1/users", Some(json!({"email": "taken@example.com", "display_name": "Taken"})), Some(&h.admin)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, body) = h.create("TAKEN@example.com", Some(&h.admin)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["link_token"].as_str().unwrap().len(), 43, "{body}");
    let (_, listed) = h.list(Some(&h.admin)).await;
    assert_eq!(listed[0]["state"], "pending", "an account with the email does not change the state: {listed}");
}

#[tokio::test]
async fn the_error_reasons_are_on_the_wire() {
    let Some(h) = harness().await else { return };
    let (status, _) = h.create("twice@example.com", Some(&h.admin)).await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, body) = h.create("Twice@example.com", Some(&h.admin)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "invitation-already-exists");

    let (status, body) = h.create("a b@example.com", Some(&h.admin)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], "invalid-email");
}

/// SMA-974: the preview and the accept need a bearer.
#[tokio::test]
async fn preview_and_accept_need_a_bearer() {
    let Some(h) = harness().await else { return };
    let (status, _) = h.preview("whatever", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = h.accept("whatever", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

/// Only a human user may preview or accept. A service account and its API key get 403, and the
/// invite stays.
#[tokio::test]
async fn a_service_account_and_an_api_key_get_forbidden() {
    let Some(h) = harness().await else { return };
    let (_, token) = h.invite("anna@example.com", "org_member").await;
    let key = h.api_key().await;
    for (what, bearer) in [("api key", key.as_str())] {
        let (status, body) = h.preview(&token, Some(bearer)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "preview, {what}: {body}");
        assert_eq!(body["error"]["code"], "forbidden", "{body}");
        let (status, body) = h.accept(&token, Some(bearer)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "accept, {what}: {body}");
        assert_eq!(body["error"]["code"], "forbidden", "{body}");
    }
    let (_, listed) = h.list(Some(&h.admin)).await;
    assert_eq!(listed.as_array().unwrap().len(), 1, "{listed}");
}

/// Authentication refuses a disabled user before a handler runs: 403 `principal-inactive`. The
/// invite stays.
#[tokio::test]
async fn a_disabled_user_is_refused_before_the_handlers() {
    let Some(h) = harness().await else { return };
    let (_, token) = h.invite("dora@example.com", "org_member").await;
    let dora = h.idp.bearer("dora-sub", Some("dora@example.com"), "paigasus", 3600);
    let prn = provision(&h.state, &dora).await;
    let id = support::principal_uuid(&prn);
    h.state
        .db
        .execute_raw(Statement::from_string(DbBackend::Postgres, format!("UPDATE principal SET status = 'disabled' WHERE id = '{id}'")))
        .await
        .unwrap();
    let (status, body) = h.preview(&token, Some(&dora)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "principal-inactive", "{body}");
    let (status, body) = h.accept(&token, Some(&dora)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "principal-inactive", "{body}");
    let (_, listed) = h.list(Some(&h.admin)).await;
    assert_eq!(listed.as_array().unwrap().len(), 1, "{listed}");
}

#[tokio::test]
async fn preview_then_accept_round_trip() {
    let Some(h) = harness().await else { return };
    let (_, token) = h.invite("Anna@Example.com", "org_member").await;
    let anna = h.person("anna-sub", "anna@example.com").await;

    let (status, preview) = h.preview(&token, Some(&anna)).await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["node_prn"], h.org_prn);
    assert_eq!(preview["node_name"], "Invite Org");
    assert!(preview.get("org_name").is_none_or(Value::is_null), "an org invite has no org name: {preview}");
    assert_eq!(preview["role_key"], "org_member");
    assert_eq!(preview["email"], "Anna@Example.com");
    assert_eq!(preview["email_matches"], true);
    assert!(preview["expires_at"].is_string(), "{preview}");
    assert!(preview["inviter_name"].is_string(), "{preview}");
    // A preview changes nothing.
    let (_, listed) = h.list(Some(&h.admin)).await;
    assert_eq!(listed.as_array().unwrap().len(), 1, "{listed}");

    let (status, accepted) = h.accept(&token, Some(&anna)).await;
    assert_eq!(status, StatusCode::OK, "{accepted}");
    assert_eq!(accepted["node_prn"], h.org_prn);
    let (_, listed) = h.list(Some(&h.admin)).await;
    assert!(listed.as_array().unwrap().is_empty(), "{listed}");

    // The token is used.
    let (status, body) = h.accept(&token, Some(&anna)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

#[tokio::test]
async fn a_preview_for_the_wrong_person_says_email_matches_false() {
    let Some(h) = harness().await else { return };
    let (_, token) = h.invite("anna@example.com", "org_member").await;
    let bob = h.person("bob-sub", "bob@example.com").await;
    let (status, preview) = h.preview(&token, Some(&bob)).await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["email_matches"], false);
}

#[tokio::test]
async fn the_reasons_are_on_the_wire() {
    let Some(h) = harness().await else { return };
    let anna = h.person("anna-sub", "anna@example.com").await;

    // Invalid: a malformed token, and an unknown token of the right shape.
    let (status, body) = h.preview("short", Some(&anna)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"]["code"], "invitation-invalid");
    let (status, body) = h.accept(&"A".repeat(43), Some(&anna)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"]["code"], "invitation-invalid");

    // Mismatch: the invite of another person.
    let (_, other) = h.invite("someone-else@example.com", "org_member").await;
    let (status, body) = h.accept(&other, Some(&anna)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "invitation-email-mismatch");

    // Expired.
    let (id, token) = h.invite("anna@example.com", "org_member").await;
    h.state
        .db
        .execute_raw(Statement::from_string(
            DbBackend::Postgres,
            format!("UPDATE invitation SET expires_at = now() - interval '1 day' WHERE id = '{id}'"),
        ))
        .await
        .unwrap();
    let (status, body) = h.accept(&token, Some(&anna)).await;
    assert_eq!(status, StatusCode::GONE, "{body}");
    assert_eq!(body["error"]["code"], "invitation-expired");
    let (status, body) = h.preview(&token, Some(&anna)).await;
    assert_eq!(status, StatusCode::GONE, "{body}");

    // Archived node.
    let (_, fresh) = h.invite("anna2@example.com", "org_member").await;
    let anna2 = h.person("anna2-sub", "anna2@example.com").await;
    let org_id = h.org_prn.rsplit('/').next().unwrap().to_string();
    let (status, body) = send(&h.app, "POST", &format!("/v1/organizations/{org_id}/archive"), None, Some(&h.admin)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = h.accept(&fresh, Some(&anna2)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "invitation-node-archived");
}

/// The person who accepts an `org_admin` invite is authorized on the very next request. The first
/// request, before the accept, warms the policy snapshot, so only the generation bump can change
/// the answer.
#[tokio::test]
async fn the_next_request_of_the_person_is_authorized() {
    let Some(h) = harness().await else { return };
    let (_, token) = h.invite("carla@example.com", "org_admin").await;
    let carla = h.person("carla-sub", "carla@example.com").await;
    let uri = format!("/v1/memberships?node={}", h.org_prn);

    let (status, body) = send(&h.app, "GET", &uri, None, Some(&carla)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "before the accept: {body}");
    let (status, body) = h.accept(&token, Some(&carla)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = send(&h.app, "GET", &uri, None, Some(&carla)).await;
    assert_eq!(status, StatusCode::OK, "after the accept: {body}");
}

/// No log line and no audit record or event holds the token or its hash.
#[tokio::test]
async fn the_token_is_not_in_any_log_line_or_audit_record() {
    let Some(h) = harness().await else { return };
    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    let (id, created_token) = h.invite("anna@example.com", "org_member").await;
    let (status, renewed) = h.renew(&id, Some(&h.admin)).await;
    assert_eq!(status, StatusCode::OK, "{renewed}");
    let token = renewed["link_token"].as_str().unwrap().to_string();
    let anna = h.person("anna-sub", "anna@example.com").await;
    let bob = h.person("bob-sub", "bob@example.com").await;

    let hash_hex = h.text(&format!("SELECT encode(link_hash, 'hex') FROM invitation WHERE id = '{id}'")).await;
    assert!(!hash_hex.is_empty());

    let (status, body) = h.preview(&token, Some(&anna)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = h.accept(&token, Some(&bob)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "a refused accept: {body}");
    let (status, body) = h.accept(&token, Some(&anna)).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let log_text = logs.text();
    assert!(!log_text.is_empty(), "the log capture recorded nothing, so the absence of the token proves nothing");
    let audit = h.text("SELECT coalesce(string_agg(row_to_json(a)::text, E'\\n'), '') FROM audit_log a").await;
    let events = h.text("SELECT coalesce(string_agg(row_to_json(e)::text, E'\\n'), '') FROM event_outbox e").await;
    assert!(audit.contains("AcceptInvitation") || audit.contains("invitation"), "the audit rows exist: {audit}");
    for (what, text) in [("log", &log_text), ("audit_log", &audit), ("event_outbox", &events)] {
        for secret in [&token, &created_token, &hash_hex] {
            assert!(!text.contains(secret.as_str()), "the {what} holds a secret");
        }
    }
}

/// The token claim decides, not the stored email: the wire shows both refusals (SMA-974, rule A).
#[tokio::test]
async fn the_claims_of_the_token_decide_the_email_rules() {
    let Some(h) = harness().await else { return };
    let (_, token) = h.invite("dora@example.com", "org_member").await;
    // The stored email is the invite email.
    let _ = h.person("dora-sub", "dora@example.com").await;

    let unverified = h.idp.bearer_with("dora-sub", Some("dora@example.com"), "paigasus", 3600, json!({"email_verified": false}));
    let (status, body) = h.accept(&token, Some(&unverified)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "invitation-email-not-verified");

    let other_claim = h.idp.bearer_with("dora-sub", Some("other@example.com"), "paigasus", 3600, json!({"email_verified": true}));
    let (status, body) = h.accept(&token, Some(&other_claim)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "invitation-email-mismatch");

    // Neither refusal consumed the invite.
    let ok = h.idp.bearer_with("dora-sub", Some("dora@example.com"), "paigasus", 3600, json!({"email_verified": true}));
    let (status, body) = h.accept(&token, Some(&ok)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}
