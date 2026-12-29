// SPDX-License-Identifier: Apache-2.0

//! End-to-end HTTP coverage for `/v1/authz/*` (SMA-444 Task 18): `is-authorized`'s
//! self-query default-deny and its self/admin exposure rule's 403 on an unauthorized
//! non-self query; `POST /v1/authz/policies` forbidden for a non-admin, then succeeding once
//! the actor holds `platform_admin`; and the role-grant grant -> list -> revoke lifecycle.
//! Drives the real `router(AppState::new(db, &cfg))` via `tower::ServiceExt::oneshot` — no
//! listening socket — against an ephemeral Postgres (Docker; see `tests/support/mod.rs`).
//!
//! Every scenario needs the acting principal provisioned and, for the admin-only scenarios,
//! a `platform_admin` grant — `support::provision`/`support::seed_platform_admin` (SMA-444
//! Task 20), bypassing `RoleService::grant`'s anti-escalation check (there is no prior
//! authority to authorize the very first grant against). `self_principal_prn` below resolves
//! the caller directly through `state.authn` rather than by driving a tenancy route (the
//! pre-Task-20 `GET /v1/organizations` trigger is itself enforced now, so its OWN status
//! would depend on a grant that doesn't exist yet at that point).

mod support;

use axum::Router;
use axum::http::StatusCode;
use paigasus_iam::adapters::http::AppState;
use paigasus_iam::adapters::persistence::entities::{audit_log, event_outbox};
use paigasus_iam_core::authz::engine::DEFAULT_DENY_MARKER;
use paigasus_iam_core::authz::model::root_prn;
use paigasus_iam_core::{OrganizationId, PrincipalId};
use paigasus_kernel::Prn;
use sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter};
use serde_json::json;
use support::{app_with_state, provision_platform_admin, seed_platform_admin, send, send_marked};
use uuid::Uuid;

/// Resolves `token`'s principal directly through `state.authn` (SMA-444 Task 20's
/// `support::provision`, inlined here since this file already threads `app`/`state`
/// separately in most scenarios) and reads it back via `POST /v1/authn/introspect`
/// (unauthenticated, but `Provisioning::Disabled` — D10 — so it only succeeds once the
/// principal already exists, which the direct `resolve` call just ensured).
async fn self_principal_prn(app: &Router, state: &AppState, token: &str) -> String {
    support::provision(state, token).await;
    let (status, body) = send(app, "POST", "/v1/authn/introspect", Some(json!({"token": token})), None).await;
    assert_eq!(status, StatusCode::OK, "introspect failed: {body}");
    body["principal_prn"].as_str().expect("principal_prn").to_string()
}

#[tokio::test]
async fn is_authorized_self_query_returns_a_default_deny_decision_for_an_ungranted_principal() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, state, idp) = app_with_state(db).await;
    let token = idp.bearer("alice", Some("alice@example.com"), "paigasus", 3600);
    let principal_prn = self_principal_prn(&app, &state, &token).await;

    let (status, body) = send(
        &app,
        "POST",
        "/v1/authz/is-authorized",
        Some(json!({
            "principal_prn": principal_prn,
            "action": "ListOrganizations",
            "resource_prn": root_prn().canonical(),
        })),
        Some(token.as_str()),
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["allowed"], false);
    assert_eq!(body["reason"], "denied");
    assert_eq!(body["determining_policies"], json!([DEFAULT_DENY_MARKER]));
}

#[tokio::test]
async fn is_authorized_non_self_query_by_an_unauthorized_actor_is_forbidden() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, state, idp) = app_with_state(db).await;
    let actor_token = idp.bearer("bob", Some("bob@example.com"), "paigasus", 3600);
    let other_token = idp.bearer("carol", Some("carol@example.com"), "paigasus", 3600);
    self_principal_prn(&app, &state, &actor_token).await;
    let other_prn = self_principal_prn(&app, &state, &other_token).await;

    let (status, body) = send(
        &app,
        "POST",
        "/v1/authz/is-authorized",
        Some(json!({
            "principal_prn": other_prn,
            "action": "ListOrganizations",
            "resource_prn": root_prn().canonical(),
        })),
        Some(actor_token.as_str()),
    )
    .await;

    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "forbidden");
    // The 403 path never computes (let alone leaks) a decision for the probed principal.
    assert!(body.get("allowed").is_none());
    assert!(body.get("determining_policies").is_none());
}

#[tokio::test]
async fn put_policy_is_forbidden_for_a_non_admin_then_succeeds_once_platform_admin() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, state, idp) = app_with_state(db).await;
    let token = idp.bearer("dave", Some("dave@example.com"), "paigasus", 3600);
    let principal_prn = self_principal_prn(&app, &state, &token).await;

    let policy_body = json!({
        "policy_id": "http-authz-test-policy",
        "kind": "static",
        "source": r#"permit(principal, action == Pgs::Iam::Action::"GetOrganization", resource);"#,
        "description": "test policy",
    });

    let (status, body) = send(&app, "POST", "/v1/authz/policies", Some(policy_body.clone()), Some(token.as_str())).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    seed_platform_admin(&state, &principal_prn).await;

    let (status, body) = send(&app, "POST", "/v1/authz/policies", Some(policy_body), Some(token.as_str())).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["policy_id"], "http-authz-test-policy");
    assert_eq!(body["kind"], "static");
    assert_eq!(body["system"], false);

    let (status, listed) = send(&app, "GET", "/v1/authz/policies", None, Some(token.as_str())).await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert!(listed.as_array().unwrap().iter().any(|p| p["policy_id"] == "http-authz-test-policy"));

    let (status, _) = send(&app, "DELETE", "/v1/authz/policies/http-authz-test-policy", None, Some(token.as_str())).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

/// Waits until the denial drain persists a deny of `actor` for `action`, then asserts exactly one
/// such row, with the reason `agent_egress` (SMA-954 §6.9).
async fn assert_one_egress_deny(db: &sea_orm::DatabaseConnection, actor: &str, action: &str) {
    let mut denied = Vec::new();
    for _ in 0..50 {
        denied = audit_log::Entity::find()
            .filter(audit_log::Column::ActorPrn.eq(actor))
            .filter(audit_log::Column::Action.eq(action))
            .filter(audit_log::Column::Outcome.eq("denied"))
            .all(db)
            .await
            .unwrap();
        if !denied.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(denied.len(), 1, "one persisted deny for the marked {action}: {denied:?}");
    assert!(denied[0].determining_policies.as_deref().unwrap_or_default().contains("agent_egress"), "{:?}", denied[0]);
}

/// SMA-954 §6.9: a `PutPolicy` or `DeletePolicy` that carries the agent marker gets 403 and
/// writes nothing, even for a `platform_admin`; the same request without the marker succeeds.
/// The refusal lands in `audit_log` as a deny with the reason `agent_egress`, which proves the
/// composition root wires `Authorize::with_egress_audit`.
#[tokio::test]
async fn a_marked_put_policy_and_delete_policy_are_forbidden() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, state, idp) = app_with_state(db.clone()).await;
    // The denial buffer drain, as `main.rs` runs it. Without it a buffered denial never lands.
    let drain = state.take_denial_drain().expect("the drain is available once");
    let sink = state.audit_sink();
    tokio::spawn(async move { drain.run(sink, std::future::pending::<()>()).await });
    let token = idp.bearer("erin", Some("erin@example.com"), "paigasus", 3600);
    let actor = provision_platform_admin(&state, &token).await;
    let policy_body = json!({
        "policy_id": "marked-policy",
        "kind": "static",
        "source": r#"permit(principal, action == Pgs::Iam::Action::"GetOrganization", resource);"#,
        "description": "marked test policy",
    });
    let listed = |listed: &serde_json::Value| listed.as_array().unwrap().iter().any(|p| p["policy_id"] == "marked-policy");

    let (status, body) = send_marked(&app, "POST", "/v1/authz/policies", Some(policy_body.clone()), Some(token.as_str()), "1").await;
    assert_eq!((status, body["error"]["code"].as_str()), (StatusCode::FORBIDDEN, Some("forbidden")), "{body}");
    let (_, all) = send(&app, "GET", "/v1/authz/policies", None, Some(token.as_str())).await;
    assert!(!listed(&all), "a marked PutPolicy wrote the policy");

    let (status, body) = send(&app, "POST", "/v1/authz/policies", Some(policy_body), Some(token.as_str())).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    assert_one_egress_deny(&db, &actor, "PutPolicy").await;

    let (status, body) = send_marked(&app, "DELETE", "/v1/authz/policies/marked-policy", None, Some(token.as_str()), "").await;
    assert_eq!((status, body["error"]["code"].as_str()), (StatusCode::FORBIDDEN, Some("forbidden")), "{body}");
    let (_, all) = send(&app, "GET", "/v1/authz/policies", None, Some(token.as_str())).await;
    assert!(listed(&all), "a marked DeletePolicy deleted the policy");
    assert_one_egress_deny(&db, &actor, "DeletePolicy").await;

    let (status, _) = send(&app, "DELETE", "/v1/authz/policies/marked-policy", None, Some(token.as_str())).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn role_grant_lifecycle_over_http() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, state, idp) = app_with_state(db).await;

    let admin_token = idp.bearer("erin", Some("erin@example.com"), "paigasus", 3600);
    let admin_prn = self_principal_prn(&app, &state, &admin_token).await;
    seed_platform_admin(&state, &admin_prn).await;

    let member_token = idp.bearer("frank", Some("frank@example.com"), "paigasus", 3600);
    let member_prn = self_principal_prn(&app, &state, &member_token).await;

    // Grant: platform_admin at Root can grant anywhere, including Root itself.
    let (status, granted) = send(
        &app,
        "POST",
        "/v1/authz/role-grants",
        Some(json!({
            "principal_prn": member_prn,
            "role_key": "platform_admin",
            "scope_prn": root_prn().canonical(),
        })),
        Some(admin_token.as_str()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{granted}");
    assert_eq!(granted["principal_prn"], member_prn);
    assert_eq!(granted["role_key"], "platform_admin");
    assert_eq!(granted["scope_prn"], root_prn().canonical());
    let grant_id = granted["id"].as_str().expect("id").to_string();

    // List: the member's own grant is visible to the admin querying it.
    let (status, listed) = send(&app, "GET", &format!("/v1/authz/role-grants?principal_prn={member_prn}"), None, Some(admin_token.as_str())).await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let listed = listed.as_array().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["id"], grant_id);

    // Revoke.
    let (status, body) = send(&app, "DELETE", &format!("/v1/authz/role-grants/{grant_id}"), None, Some(admin_token.as_str())).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

    let (status, listed_after) = send(&app, "GET", &format!("/v1/authz/role-grants?principal_prn={member_prn}"), None, Some(admin_token.as_str())).await;
    assert_eq!(status, StatusCode::OK, "{listed_after}");
    assert!(listed_after.as_array().unwrap().is_empty());
}

/// SMA-932: the creator of an organization holds its only `org_admin` grant and cannot revoke it.
#[tokio::test]
async fn revoke_of_the_last_org_admin_over_http_is_a_conflict() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, state, idp) = app_with_state(db).await;
    let token = idp.bearer("last-admin-http", Some("last-admin-http@example.com"), "paigasus", 3600);
    provision_platform_admin(&state, &token).await;
    let (status, created) = send(&app, "POST", "/v1/organizations", Some(json!({"slug": "last-admin", "name": "Last Admin"})), Some(token.as_str())).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let org_prn = created["organization"]["prn"].as_str().expect("organization.prn");
    let grants_of_org = format!("/v1/authz/role-grants?scope_prn={}", q(org_prn));
    let (status, before) = send(&app, "GET", &grants_of_org, None, Some(token.as_str())).await;
    assert_eq!(status, StatusCode::OK, "{before}");
    assert_eq!(before.as_array().unwrap().len(), 1, "{before}");
    assert_eq!(before[0]["role_key"], "org_admin");
    let grant_id = before[0]["id"].as_str().expect("id");

    let (status, body) = send(&app, "DELETE", &format!("/v1/authz/role-grants/{grant_id}"), None, Some(token.as_str())).await;

    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "last-admin");
    let (status, after) = send(&app, "GET", &grants_of_org, None, Some(token.as_str())).await;
    assert_eq!(status, StatusCode::OK, "{after}");
    assert_eq!(after, before);
}

/// SMA-1120: the policy guards and the last-platform-administrator guard on the wire. A refusal changes
/// nothing, so the caller can do each request after the other.
#[tokio::test]
async fn the_policy_guards_over_http_have_their_status_and_code() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, state, idp) = app_with_state(db).await;
    let admin = idp.bearer("guards-admin", Some("guards-admin@example.com"), "paigasus", 3600);
    let admin_prn = provision_platform_admin(&state, &admin).await;
    let delegate = idp.bearer("guards-delegate", Some("guards-delegate@example.com"), "paigasus", 3600);
    let delegate_prn = self_principal_prn(&app, &state, &delegate).await;
    let policy = |id: &str, source: &str| Some(json!({"policy_id": id, "kind": "static", "source": source, "description": ""}));
    let one = r#"permit(principal, action == Pgs::Iam::Action::"GetTeam", resource);"#;

    let (status, body) = send(&app, "POST", "/v1/authz/policies", policy("wide", "forbid(principal, action, resource);"), Some(&admin)).await;
    assert_eq!((status, &body["error"]["code"]), (StatusCode::CONFLICT, &json!("policy-self-lockout")), "{body}");

    let (status, body) = send(&app, "POST", "/v1/authz/policies", policy("two", &format!("{one}\n{one}")), Some(&admin)).await;
    assert_eq!((status, &body["error"]["code"]), (StatusCode::BAD_REQUEST, &json!("policy-invalid")), "{body}");

    let delegate_id = Prn::parse(&delegate_prn).unwrap().resource_id();
    let only_permit = format!(r#"permit(principal == Pgs::Iam::Principal::"{delegate_id}", action in [Pgs::Iam::Action::"PutPolicy", Pgs::Iam::Action::"DeletePolicy"], resource);"#);
    let (status, body) = send(&app, "POST", "/v1/authz/policies", policy("delegate", &only_permit), Some(&admin)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = send(&app, "DELETE", "/v1/authz/policies/delegate", None, Some(&delegate)).await;
    assert_eq!((status, &body["error"]["code"]), (StatusCode::CONFLICT, &json!("policy-self-lockout")), "{body}");

    let (status, grants) = send(&app, "GET", &format!("/v1/authz/role-grants?principal_prn={}", q(&admin_prn)), None, Some(&admin)).await;
    assert_eq!(status, StatusCode::OK, "{grants}");
    let grant_id = grants[0]["id"].as_str().expect("id");
    let (status, body) = send(&app, "DELETE", &format!("/v1/authz/role-grants/{grant_id}"), None, Some(&admin)).await;
    assert_eq!((status, &body["error"]["code"]), (StatusCode::CONFLICT, &json!("last-admin")), "{body}");
    assert!(body.to_string().contains("no other active user with a linked identity holds platform_admin"), "{body}");
}

#[tokio::test]
async fn is_authorized_rejects_an_unknown_action_and_a_malformed_prn() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, state, idp) = app_with_state(db).await;
    let token = idp.bearer("grace", Some("grace@example.com"), "paigasus", 3600);
    let principal_prn = self_principal_prn(&app, &state, &token).await;

    let (status, err) = send(
        &app,
        "POST",
        "/v1/authz/is-authorized",
        Some(json!({
            "principal_prn": principal_prn,
            "action": "NotARealAction",
            "resource_prn": root_prn().canonical(),
        })),
        Some(token.as_str()),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{err}");
    assert_eq!(err["error"]["code"], "invalid-action");

    let (status, err) = send(
        &app,
        "POST",
        "/v1/authz/is-authorized",
        Some(json!({
            "principal_prn": "not-a-prn",
            "action": "ListOrganizations",
            "resource_prn": root_prn().canonical(),
        })),
        Some(token.as_str()),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{err}");
    assert_eq!(err["error"]["code"], "invalid-prn");
}

/// SMA-444 review fix: unlike the enforced tenancy routes (which fetch-first and 404 on a
/// nonexistent resource before authz is ever consulted), the direct
/// `POST /v1/authz/is-authorized` API is reachable with an arbitrary, well-formed but
/// nonexistent `resource_prn`. A missing tenancy node must fail CLOSED as a `Deny`, never a
/// 500 — and never distinguishable from an ordinary access denial (no existence oracle).
#[tokio::test]
async fn is_authorized_self_query_against_a_nonexistent_resource_denies_not_500() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, state, idp) = app_with_state(db).await;
    let token = idp.bearer("henry", Some("henry@example.com"), "paigasus", 3600);
    let principal_prn = self_principal_prn(&app, &state, &token).await;

    // A well-formed organization PRN that was never created.
    let bogus_org = OrganizationId::from_uuid(Uuid::from_u128(0xDEAD_BEEF));

    let (status, body) = send(
        &app,
        "POST",
        "/v1/authz/is-authorized",
        Some(json!({
            "principal_prn": principal_prn,
            "action": "GetOrganization",
            "resource_prn": bogus_org.prn().canonical(),
        })),
        Some(token.as_str()),
    )
    .await;

    assert_eq!(status, StatusCode::OK, "a missing resource must deny, never 500: {body}");
    assert_eq!(body["allowed"], false);
    assert_eq!(body["reason"], "denied");
    assert_eq!(body["determining_policies"], json!(["resource-not-found"]));
}

/// HTTP-body-envelope coverage for the three `/v1/authz/*` routes that take a body (SMA-587
/// Task 5), mirroring `tests/http_tenancy.rs::a_refused_body_answers_in_the_error_envelope`'s
/// shape. `PUT /v1/authz/policies` from the task-5 brief's route table does NOT match the
/// real router (`authz::admin_router` mounts `POST .../policies`, not `PUT`) — verified against
/// `src/adapters/http/authz.rs`'s `admin_router` directly rather than trusted on sight.
/// `put_policy`/`create_role_grant` live behind `authz::admin_router`, mounted only when
/// `caps.authz_admin` — `test_config`'s `AuthzConfig::default()` has `admin_enabled: true`, so
/// `app_with_state` already mounts it (this file's other tests exercise both routes with plain
/// `app_with_state`, confirming the capability is on by default here).
#[tokio::test]
async fn a_refused_body_answers_in_the_error_envelope() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, state, idp) = app_with_state(db).await;
    let token = idp.bearer("envelope-authz-admin", Some("envelope-authz-admin@example.com"), "paigasus", 3600);
    let principal_prn = provision_platform_admin(&state, &token).await;

    // (method, uri, malformed-schema body) for every authz route that takes a body.
    let cases: Vec<(&str, &str, &[u8])> = vec![
        ("POST", "/v1/authz/is-authorized", br#"{"principal_prn": 1, "action": 2, "resource_prn": 3}"#),
        ("POST", "/v1/authz/policies", br#"{"policy_id": 1, "kind": 2, "source": 3, "description": 4}"#),
        ("POST", "/v1/authz/role-grants", br#"{"principal_prn": 1, "role_key": 2, "scope_prn": 3}"#),
    ];

    for (method, uri, schema_body) in &cases {
        // 400: not JSON at all.
        let (status, err) = support::send_bytes(&app, method, uri, Some("application/json"), b"{not json", Some(token.as_str())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{method} {uri}: {err}");
        assert_eq!(err["error"]["code"], "invalid-request-body", "{method} {uri}: {err}");

        // 422: valid JSON, wrong shape — every field on all three body DTOs is a required
        // `String`, so a number in any slot is a genuine type mismatch.
        let (status, err) = support::send_bytes(&app, method, uri, Some("application/json"), schema_body, Some(token.as_str())).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{method} {uri}: {err}");
        assert_eq!(err["error"]["code"], "invalid-request-schema", "{method} {uri}: {err}");
    }

    // A well-formed body on the same route still reaches the handler.
    let (status, body) = send(
        &app,
        "POST",
        "/v1/authz/is-authorized",
        Some(json!({
            "principal_prn": principal_prn,
            "action": "ListOrganizations",
            "resource_prn": root_prn().canonical(),
        })),
        Some(token.as_str()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// Replaces the region and the organization slot of a canonical principal PRN.
fn principal_with(prn: &str, region: &str, org: &str) -> String {
    let uuid = prn.rsplit('/').next().expect("a principal prn ends in /<uuid>");
    format!("prn:pgs:iam:{region}:{org}:principal/{uuid}")
}

/// SMA-649 T6 (HTTP), AC11–AC13: `POST /v1/authz/role-grants` with a forged region or
/// organization slot answers 400 `prn-mismatch`, with an unknown uuid 404 `not-found`, and no
/// refusal writes a grant, an event or a `GrantRole` audit row. Control: the canonical PRN
/// grants, and the body carries the stored canonical PRN.
#[tokio::test]
async fn grant_role_over_http_confirms_the_principal_prn_against_storage() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, state, idp) = app_with_state(db.clone()).await;
    let admin_token = idp.bearer("t6-http-admin", Some("t6-http-admin@example.com"), "paigasus", 3600);
    let admin_prn = self_principal_prn(&app, &state, &admin_token).await;
    seed_platform_admin(&state, &admin_prn).await;
    let member_token = idp.bearer("t6-http-member", Some("t6-http-member@example.com"), "paigasus", 3600);
    let member_prn = self_principal_prn(&app, &state, &member_token).await;
    let member = PrincipalId::from_prn(Prn::parse(&member_prn).unwrap());

    let outbox_before = event_outbox::Entity::find().count(&db).await.unwrap();
    let audit_before = audit_log::Entity::find().filter(audit_log::Column::Action.eq("GrantRole")).count(&db).await.unwrap();
    let unknown = format!("prn:pgs:iam:::principal/{}", Uuid::from_u128(0x0f4a));

    for (label, prn, status, code) in [
        ("forged region", principal_with(&member_prn, "eu-west-1", ""), StatusCode::BAD_REQUEST, "prn-mismatch"),
        (
            "forged org slot",
            principal_with(&member_prn, "", &Uuid::from_u128(0x0f49).to_string()),
            StatusCode::BAD_REQUEST,
            "prn-mismatch",
        ),
        ("unknown principal", unknown, StatusCode::NOT_FOUND, "not-found"),
    ] {
        let (got, body) = send(
            &app,
            "POST",
            "/v1/authz/role-grants",
            Some(json!({"principal_prn": prn, "role_key": "platform_admin", "scope_prn": root_prn().canonical()})),
            Some(admin_token.as_str()),
        )
        .await;
        assert_eq!(got, status, "{label}: {body}");
        assert_eq!(body["error"]["code"], code, "{label}");
        assert!(
            state.role_grant_store.list_by_principal(&member).await.unwrap().is_empty(),
            "{label}: no grant row for the real principal"
        );
    }
    assert_eq!(event_outbox::Entity::find().count(&db).await.unwrap(), outbox_before, "a refused grant enqueues no event");
    assert_eq!(
        audit_log::Entity::find().filter(audit_log::Column::Action.eq("GrantRole")).count(&db).await.unwrap(),
        audit_before,
        "a refused grant records no GrantRole audit row"
    );

    let (got, granted) = send(
        &app,
        "POST",
        "/v1/authz/role-grants",
        Some(json!({"principal_prn": member_prn, "role_key": "platform_admin", "scope_prn": root_prn().canonical()})),
        Some(admin_token.as_str()),
    )
    .await;
    assert_eq!(got, StatusCode::CREATED, "{granted}");
    assert_eq!(granted["principal_prn"], member_prn);
}

/// Percent-encodes the two PRN characters that are reserved in a URL. A colon is legal in a
/// query value, but the test must not depend on that.
fn q(prn: &str) -> String {
    prn.replace(':', "%3A").replace('/', "%2F")
}

/// SMA-649 T7 (HTTP), AC15–AC18: `GET /v1/authz/role-grants` with a principal filter. A forged
/// region or organization slot answers 400 `prn-mismatch`, an unknown uuid 404 `not-found`, on
/// the principal-only path and with `scope_prn` = Root. Control: the canonical PRN lists the
/// member's grant. An ungranted caller gets 403 `forbidden` for the member's PRN in every shape
/// and for its OWN uuid with a forged region, and its own canonical PRN lists.
#[tokio::test]
async fn list_role_grants_over_http_confirms_the_principal_prn_against_storage() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, state, idp) = app_with_state(db).await;
    let admin_token = idp.bearer("t7-http-admin", Some("t7-http-admin@example.com"), "paigasus", 3600);
    let admin_prn = self_principal_prn(&app, &state, &admin_token).await;
    seed_platform_admin(&state, &admin_prn).await;
    let member_token = idp.bearer("t7-http-member", Some("t7-http-member@example.com"), "paigasus", 3600);
    let member_prn = self_principal_prn(&app, &state, &member_token).await;
    let stranger_token = idp.bearer("t7-http-stranger", Some("t7-http-stranger@example.com"), "paigasus", 3600);
    let stranger_prn = self_principal_prn(&app, &state, &stranger_token).await;

    let (status, body) = send(
        &app,
        "POST",
        "/v1/authz/role-grants",
        Some(json!({"principal_prn": member_prn, "role_key": "platform_admin", "scope_prn": root_prn().canonical()})),
        Some(admin_token.as_str()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "seed: {body}");

    let url = |prn: &str, scoped: bool| {
        if scoped {
            format!("/v1/authz/role-grants?principal_prn={}&scope_prn={}", q(prn), q(&root_prn().canonical()))
        } else {
            format!("/v1/authz/role-grants?principal_prn={}", q(prn))
        }
    };
    let unknown = format!("prn:pgs:iam:::principal/{}", Uuid::from_u128(0x0f4a));
    let forged_region = principal_with(&member_prn, "eu-west-1", "");

    for (path, scoped) in [("principal-only", false), ("principal + Root scope", true)] {
        for (shape, prn, want, code) in [
            ("forged region", forged_region.clone(), StatusCode::BAD_REQUEST, "prn-mismatch"),
            (
                "forged org slot",
                principal_with(&member_prn, "", &Uuid::from_u128(0x0f49).to_string()),
                StatusCode::BAD_REQUEST,
                "prn-mismatch",
            ),
            ("unknown principal", unknown.clone(), StatusCode::NOT_FOUND, "not-found"),
        ] {
            let (got, body) = send(&app, "GET", &url(&prn, scoped), None, Some(admin_token.as_str())).await;
            assert_eq!(got, want, "{path}, {shape}: {body}");
            assert_eq!(body["error"]["code"], code, "{path}, {shape}");
        }
        let (got, listed) = send(&app, "GET", &url(&member_prn, scoped), None, Some(admin_token.as_str())).await;
        assert_eq!(got, StatusCode::OK, "{path}, control: {listed}");
        assert!(
            listed
                .as_array()
                .unwrap()
                .iter()
                .any(|g| g["principal_prn"] == member_prn.as_str() && g["role_key"] == "platform_admin"),
            "{path}: {listed}"
        );
    }

    for (label, prn) in [
        ("member, canonical", member_prn.clone()),
        ("member, forged region", forged_region),
        ("unknown principal", unknown),
        ("own uuid, forged region", principal_with(&stranger_prn, "eu-west-1", "")),
    ] {
        let (got, body) = send(&app, "GET", &url(&prn, false), None, Some(stranger_token.as_str())).await;
        assert_eq!(got, StatusCode::FORBIDDEN, "ungranted caller, {label}: {body}");
        assert_eq!(body["error"]["code"], "forbidden", "ungranted caller, {label}");
    }
    let (got, own) = send(&app, "GET", &url(&stranger_prn, false), None, Some(stranger_token.as_str())).await;
    assert_eq!(got, StatusCode::OK, "self listing: {own}");
    assert!(own.as_array().unwrap().is_empty(), "the stranger holds no grant: {own}");
}
