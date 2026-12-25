// SPDX-License-Identifier: Apache-2.0

//! SMA-444 Task 21: `authz.enforce_tenancy` is now config-driven (`AppState.enforce_tenancy`,
//! replacing the old hardcoded `ENFORCE_TENANCY` const). This proves the `false` setting
//! actually short-circuits every `if state.enforce_tenancy { .. authorize.check(..) .. }`
//! guard in `organizations.rs`/`teams.rs`/`projects.rs`/`memberships.rs` (and their gRPC
//! mirrors), not just that the field exists on `AppState`: an otherwise-completely-ungranted
//! principal — who every other `is_authorized_*`/`*_is_forbidden` test in this suite proves
//! gets a 403 under the (default) `enforce_tenancy = true` — can still create an organization
//! when the toggle is off.
//!
//! Runs against an ephemeral Postgres in Docker. In CI (`CI` env set) a missing Docker daemon
//! is a HARD FAILURE; on a Docker-less laptop the test skips — same gating pattern as
//! `tests/authz_boot_smoke.rs`/`tests/roundtrip.rs`.

mod support;

use axum::http::StatusCode;
use serde_json::json;
use support::{app_with_config, provision, send, test_config};

#[tokio::test]
async fn enforce_tenancy_false_lets_an_otherwise_ungranted_principal_create_an_organization() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let mut cfg = test_config(&idp);
    cfg.authz.enforce_tenancy = false;
    let (app, state) = app_with_config(db, &cfg).await;

    let token = idp.bearer("no-grants-user", Some("no-grants@example.com"), "paigasus", 3600);
    // JIT-provision the principal but deliberately grant it NOTHING (no `seed_platform_admin`/
    // `seed_org_admin`) — with the default `enforce_tenancy = true` this principal's
    // `CreateOrganization` call would be denied (403 forbidden), mirroring every
    // `is_authorized_*_returns_a_default_deny_*`/`*_is_forbidden` test elsewhere in this
    // suite.
    provision(&state, &token).await;

    let (status, body) = send(&app, "POST", "/v1/organizations", Some(json!({"slug": "no-grant-org", "name": "No Grant Org"})), Some(token.as_str())).await;
    assert_eq!(status, StatusCode::CREATED, "enforce_tenancy = false must bypass the authorization gate entirely: {body}");
}

/// SMA-584: `POST /v1/users` joined the set of `enforce_tenancy`-gated routes, so the `false`
/// setting must short-circuit its `Action::CreateUser` check too. Without this, a guard that
/// ignored `enforce_tenancy` entirely would pass every other test in the suite.
#[tokio::test]
async fn enforce_tenancy_false_lets_an_otherwise_ungranted_principal_create_a_user() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let mut cfg = test_config(&idp);
    cfg.authz.enforce_tenancy = false;
    let (app, state) = app_with_config(db, &cfg).await;

    let token = idp.bearer("no-grants-user", Some("no-grants@example.com"), "paigasus", 3600);
    // JIT-provision the principal but grant it NOTHING — under the default
    // `enforce_tenancy = true` this exact call is a 403 (`tests/http_users.rs`).
    provision(&state, &token).await;

    let (status, body) = send(
        &app,
        "POST",
        "/v1/users",
        Some(json!({"email": "toggle-off@example.com", "display_name": "Toggle Off"})),
        Some(token.as_str()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "enforce_tenancy = false must bypass the CreateUser gate: {body}");
}

/// SMA-712 spec 5.1 (the spec challenge BLOCKER): the identity routes authorize in the
/// application service, NOT behind `enforce_tenancy`. With the toggle off, a principal without
/// the actions still gets 403 on every route. If the check moved into an
/// `if state.enforce_tenancy` block, any principal could link its own identity to an admin.
#[tokio::test]
async fn enforce_tenancy_false_does_not_open_the_identity_routes() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let mut cfg = test_config(&idp);
    cfg.authz.enforce_tenancy = false;
    let (app, state) = app_with_config(db, &cfg).await;
    let token = idp.bearer("no-grants-identity", Some("no-grants-identity@example.com"), "paigasus", 3600);
    provision(&state, &token).await;
    let org = support::seed_org_ref(&state.db).await;

    let missing = uuid::Uuid::from_u128(0xdead);
    for (uri, body) in [
        ("/v1/users/find-by-email".to_string(), json!({"email": "someone@example.com"})),
        ("/v1/users/search".to_string(), json!({"query": "someone"})),
        (
            "/v1/users/batch-get".to_string(),
            json!({"principal_prns": ["prn:pgs:iam:::principal/00000000-0000-0000-0000-000000000042"]}),
        ),
        (
            "/v1/users/lookup-for-membership".to_string(),
            // The org must exist: the node is loaded before the check, so a missing node is 404.
            json!({"node_prn": org.canonical(), "email": "someone@example.com"}),
        ),
        (
            // SMA-930: an invite needs the same permissions with the toggle off.
            "/v1/invitations".to_string(),
            json!({"node_prn": org.canonical(), "email": "someone@example.com", "role_key": "org_member"}),
        ),
        (
            format!("/v1/users/{missing}/external-identities"),
            json!({"issuer": idp.issuer, "subject": "attacker-sub", "reason": "takeover"}),
        ),
        (format!("/v1/users/{missing}/external-identities/{}/unlink", uuid::Uuid::from_u128(1)), json!({"reason": "lockout"})),
        (format!("/v1/users/{missing}/email"), json!({"email": "attacker@example.com", "reason": "takeover"})),
    ] {
        let (status, body) = send(&app, "POST", &uri, Some(body), Some(token.as_str())).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri} must stay closed with enforce_tenancy = false: {body}");
    }
    // SMA-974: a renew of an existing invite needs the same permissions with the toggle off. An
    // unknown id is 404 before any check, so the invite is real.
    let now = chrono::Utc::now();
    let invite = paigasus_iam_core::Invitation {
        id: uuid::Uuid::from_u128(0xfeed),
        email: paigasus_iam_core::Email::parse("renew@example.com").unwrap(),
        node: org.clone(),
        role_key: "org_member".to_string(),
        invited_by: paigasus_iam_core::PrincipalId::from_prn(paigasus_kernel::Prn::build("iam", "", None, "principal", uuid::Uuid::from_u128(77)).unwrap()),
        created_at: now,
        expires_at: now + chrono::TimeDelta::days(14),
        link: None,
    };
    let uow = paigasus_iam::adapters::persistence::SeaOrmUnitOfWork::new(state.db.clone());
    let tx = paigasus_iam_core::UnitOfWork::begin(&uow).await.unwrap();
    paigasus_iam_core::InvitationStore::insert_in(&paigasus_iam::adapters::persistence::PgInvitationStore::new(state.db.clone()), &*tx, &invite)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let (status, body) = send(&app, "POST", &format!("/v1/invitations/{}/link", invite.id), None, Some(token.as_str())).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "a renew must stay closed with enforce_tenancy = false: {body}");
}
