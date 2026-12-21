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
