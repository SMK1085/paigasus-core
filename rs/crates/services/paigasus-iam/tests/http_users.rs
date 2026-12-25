// SPDX-License-Identifier: Apache-2.0

//! End-to-end HTTP coverage for `POST /v1/users`' AUTHORIZATION (SMA-584). The sibling of
//! `tests/grpc_users.rs`'s `create_user_requires_platform_admin`: this file exists because
//! `http_memberships.rs` authenticates as `platform_admin` throughout, so it cannot express
//! the denied case and would stay green if authorization were added to gRPC only.
//!
//! Drives the real `router(AppState::new(db, &cfg))` via `tower::ServiceExt::oneshot` — no
//! listening socket — against an ephemeral Postgres (Docker; see `tests/support/mod.rs`).

mod support;

use axum::http::StatusCode;
use paigasus_iam::adapters::persistence::entities::principal;
use paigasus_kernel::Prn;
use sea_orm::{EntityTrait, PaginatorTrait};
use serde_json::json;
use support::{app_with_config, app_with_state, principal_uuid, provision, provision_platform_admin, send, test_config};
use uuid::Uuid;

/// The three-outcome pin for `POST /v1/users` (SMA-584 AC-1/AC-2). A mutation that removes the
/// `Action::CreateUser` guard from `adapters::http::users` fails the middle row; a mutation
/// that puts `/v1/users` on an unauthenticated router fails the first.
#[tokio::test]
async fn create_user_requires_platform_admin_over_http() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    // Cloned BEFORE `app_with_state` consumes `db`, so the row-count assertion below can query
    // the same database independently (mirrors `tests/grpc_users.rs`'s identical setup).
    let count_db = db.clone();
    let (app, state, idp) = app_with_state(db).await;

    // An ORDINARY principal: JIT-provisioned, no grant of any kind.
    let plain_token = idp.bearer("http-plain-tester", Some("http-plain@example.com"), "paigasus", 3600);
    provision(&state, &plain_token).await;

    // A platform_admin, seeded at Root.
    let admin_token = idp.bearer("http-admin-tester", Some("http-admin@example.com"), "paigasus", 3600);
    provision_platform_admin(&state, &admin_token).await;

    // 1. No bearer at all -> 401. `/v1/users` sits on the bearer-gated `protected` sub-router.
    let (status, body) = send(&app, "POST", "/v1/users", Some(json!({"email": "no-bearer@example.com", "display_name": "No Bearer"})), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");

    // Baseline taken AFTER both principals are provisioned, so the only thing that could move
    // it is the denied create below.
    let before = principal::Entity::find().count(&count_db).await.unwrap();

    // 2. An ordinary, non-admin principal -> 403 `forbidden`.
    let (status, body) = send(
        &app,
        "POST",
        "/v1/users",
        Some(json!({"email": "denied@example.com", "display_name": "Denied"})),
        Some(plain_token.as_str()),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "forbidden", "{body}");

    // The check must run BEFORE the use case: a denied create must not mint a principal row.
    let after = principal::Entity::find().count(&count_db).await.unwrap();
    assert_eq!(after, before, "a denied create must not mint a principal row");

    // 3. platform_admin -> 201, and the returned PRN parses.
    let (status, body) = send(
        &app,
        "POST",
        "/v1/users",
        Some(json!({"email": "allowed@example.com", "display_name": "Allowed"})),
        Some(admin_token.as_str()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let prn = body["principal_prn"].as_str().expect("principal_prn");
    Prn::parse(prn).unwrap_or_else(|e| panic!("unexpected principal prn {prn}: {e}"));
}

/// **The action-identity pin (SMA-584).** Every other test in this file and in
/// `tests/grpc_users.rs` passes identically if the adapter checks `CreateOrganization` — or any
/// other Root-only action — instead of `CreateUser`, because `platform_admin`'s template has no
/// `action in [...]` clause and no other system role carries `CreateUser`. So no ROLE grant can
/// tell the two apart.
///
/// A narrow STATIC policy can — this seeds one permitting exactly `CreateUser` and asserts a
/// subject holding it can create a user but NOT an organization. The policy is deliberately
/// BROAD on principal and resource (unscoped, matching this repo's other test policies in
/// `tests/authz_acceptance.rs`/`tests/authz_policy_store.rs`) and narrow only on the ACTION —
/// that's the one axis under test, and exact-equality on it is what gives this test its
/// discrimination power regardless of scoping. This is NOT the least-privilege remediation an
/// operator should copy: the design doc's §4.3 lever 1 scopes the grant to a single named
/// principal at Root instead. A mutation that wires any other action into `adapters::http::users`
/// fails here.
#[tokio::test]
async fn the_http_guard_is_bound_to_create_user_specifically() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let mut cfg = test_config(&idp);
    // Mirrors `tests/authz_acceptance.rs`'s AC3 setup: a short cache TTL so the decision made
    // immediately after PutPolicy reflects the new policy.
    cfg.authz.policy_cache_ttl_secs = 1;
    let (app, state) = app_with_config(db, &cfg).await;

    // The admin who authors the policy (`Action::PutPolicy` is Root-only).
    let admin_token = idp.bearer("http-bind-admin", Some("http-bind-admin@example.com"), "paigasus", 3600);
    provision_platform_admin(&state, &admin_token).await;

    // The subject: an ordinary principal with no role grant at all.
    let subject_token = idp.bearer("http-bind-subject", Some("http-bind-subject@example.com"), "paigasus", 3600);
    provision(&state, &subject_token).await;

    // Before the policy: the subject cannot create a user.
    let (status, body) = send(
        &app,
        "POST",
        "/v1/users",
        Some(json!({"email": "before@example.com", "display_name": "Before"})),
        Some(subject_token.as_str()),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    // Seed a static policy permitting EXACTLY CreateUser, and nothing else.
    let policy_body = json!({
        "policy_id": "sma-584-create-user-only",
        "kind": "static",
        "source": r#"permit(principal, action == Pgs::Iam::Action::"CreateUser", resource);"#,
        "description": "SMA-584 action-identity pin: CreateUser only",
    });
    let (status, put) = send(&app, "POST", "/v1/authz/policies", Some(policy_body), Some(admin_token.as_str())).await;
    assert_eq!(status, StatusCode::OK, "{put}");

    // The subject can now create a user...
    let (status, body) = send(
        &app,
        "POST",
        "/v1/users",
        Some(json!({"email": "bound@example.com", "display_name": "Bound"})),
        Some(subject_token.as_str()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "the guard must check CreateUser, not some other Root action: {body}");

    // ...but CONTROL: it still cannot create an organization. This is what proves the seeded
    // policy is genuinely narrow and the subject is not a platform admin by another name.
    let (status, body) = send(&app, "POST", "/v1/organizations", Some(json!({"slug": "bound-org", "name": "Bound Org"})), Some(subject_token.as_str())).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "the CreateUser-only policy must not permit CreateOrganization: {body}");
}

/// HTTP-body-envelope coverage for `POST /v1/users` (SMA-587 Task 5), mirroring
/// `tests/http_tenancy.rs::a_refused_body_answers_in_the_error_envelope`'s shape exactly: a
/// malformed body still answers inside the `{"error":{code,message}}` envelope rather than
/// axum's plain-text rejection.
#[tokio::test]
async fn a_refused_body_answers_in_the_error_envelope() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, state, idp) = app_with_state(db).await;
    let token = idp.bearer("envelope-user", Some("envelope-user@example.com"), "paigasus", 3600);
    provision_platform_admin(&state, &token).await;

    // 400: not JSON at all.
    let (status, err) = support::send_bytes(&app, "POST", "/v1/users", Some("application/json"), b"{not json", Some(token.as_str())).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{err}");
    assert_eq!(err["error"]["code"], "invalid-request-body", "{err}");

    // 422: valid JSON, wrong shape. `CreateUserBody::email`/`display_name` are required
    // `String`s (unlike `locale`/`timezone`, which are `Option`), so a number in either slot
    // is a genuine type mismatch that reaches `JsonDataError` rather than a missing-field one.
    let (status, err) = support::send_bytes(&app, "POST", "/v1/users", Some("application/json"), br#"{"email": 1, "display_name": 2}"#, Some(token.as_str())).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    assert_eq!(err["error"]["code"], "invalid-request-schema", "{err}");

    // A well-formed body on the same route still reaches the handler — the row above is an
    // assertion about the BODY's shape, not about the route being broken.
    let (status, body) = send(
        &app,
        "POST",
        "/v1/users",
        Some(json!({"email": "still-works@example.com", "display_name": "Still Works"})),
        Some(token.as_str()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

// --- SMA-712: the operator identity routes --------------------------------------------------

/// The four identity routes as `(action, uri, body)`, aimed at a principal that does not exist.
/// A caller that passes the check gets 404. A caller that fails it gets 403.
fn identity_calls(issuer: &str) -> Vec<(&'static str, String, serde_json::Value)> {
    let missing = Uuid::from_u128(0xdead);
    let identity = Uuid::from_u128(0xbeef);
    vec![
        ("GetUser", "/v1/users/find-by-email".to_string(), json!({"email": "nobody-http@example.com"})),
        (
            "LinkExternalIdentity",
            format!("/v1/users/{missing}/external-identities"),
            json!({"issuer": issuer, "subject": "matrix-sub", "reason": "matrix"}),
        ),
        (
            "UnlinkExternalIdentity",
            format!("/v1/users/{missing}/external-identities/{identity}/unlink"),
            json!({"reason": "matrix"}),
        ),
        ("ChangeUserEmail", format!("/v1/users/{missing}/email"), json!({"email": "matrix-http@example.com", "reason": "matrix"})),
    ]
}

/// SMA-712 spec 11: 401 without a token, 403 without the action, and the full platform_admin
/// cycle: find, link (201, then 200 on a retry), change the email, unlink (204, then 404), and
/// the own-identity refusal (409).
#[tokio::test]
async fn identity_routes_need_a_bearer_and_their_action_and_work_for_platform_admin() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, state, idp) = app_with_state(db).await;
    let plain = idp.bearer("http-id-plain", Some("http-id-plain@example.com"), "paigasus", 3600);
    provision(&state, &plain).await;
    let admin = idp.bearer("http-id-admin", Some("http-id-admin@example.com"), "paigasus", 3600);
    provision_platform_admin(&state, &admin).await;

    for (action, uri, body) in identity_calls(&idp.issuer) {
        let (status, err) = send(&app, "POST", &uri, Some(body.clone()), None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{action} without a bearer: {err}");
        let (status, err) = send(&app, "POST", &uri, Some(body), Some(plain.as_str())).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{action} without the action: {err}");
        assert_eq!(err["error"]["code"], "forbidden");
    }

    let (status, created) = send(
        &app,
        "POST",
        "/v1/users",
        Some(json!({"email": "http-id-target@example.com", "display_name": "Target"})),
        Some(admin.as_str()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let target_prn = created["principal_prn"].as_str().unwrap().to_string();
    let target = principal_uuid(&target_prn);

    let (status, user) = send(&app, "POST", "/v1/users/find-by-email", Some(json!({"email": "http-id-target@example.com"})), Some(admin.as_str())).await;
    assert_eq!(status, StatusCode::OK, "{user}");
    assert_eq!(user["prn"], target_prn);
    assert_eq!(user["status"], "active");
    assert_eq!(user["external_identities"], json!([]));

    let link_body = json!({"issuer": idp.issuer, "subject": "http-linked-sub", "reason": "INC-1: same person"});
    let (status, linked) = send(&app, "POST", &format!("/v1/users/{target}/external-identities"), Some(link_body.clone()), Some(admin.as_str())).await;
    assert_eq!(status, StatusCode::CREATED, "{linked}");
    assert_eq!(linked["subject"], "http-linked-sub");
    let (status, again) = send(&app, "POST", &format!("/v1/users/{target}/external-identities"), Some(link_body), Some(admin.as_str())).await;
    assert_eq!(status, StatusCode::OK, "a same-user link answers 200: {again}");
    assert_eq!(again["id"], linked["id"]);

    let (status, moved) = send(
        &app,
        "POST",
        &format!("/v1/users/{target}/email"),
        Some(json!({"email": "http-id-moved@example.com", "reason": "INC-2: moved"})),
        Some(admin.as_str()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{moved}");
    assert_eq!(moved["email"], "http-id-moved@example.com");
    assert_eq!(moved["external_identities"].as_array().unwrap().len(), 1);

    let identity_id = linked["id"].as_str().unwrap();
    let unlink_uri = format!("/v1/users/{target}/external-identities/{identity_id}/unlink");
    let (status, body) = send(&app, "POST", &unlink_uri, Some(json!({"reason": "INC-3: undo"})), Some(admin.as_str())).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let (status, err) = send(&app, "POST", &unlink_uri, Some(json!({"reason": "INC-3: undo"})), Some(admin.as_str())).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "a repeated unlink is not found: {err}");
    assert_eq!(err["error"]["code"], "not-found");

    let (status, me) = send(&app, "POST", "/v1/users/find-by-email", Some(json!({"email": "http-id-admin@example.com"})), Some(admin.as_str())).await;
    assert_eq!(status, StatusCode::OK, "{me}");
    let my_user = principal_uuid(me["prn"].as_str().unwrap());
    let my_identity = me["external_identities"][0]["id"].as_str().unwrap();
    let (status, err) = send(
        &app,
        "POST",
        &format!("/v1/users/{my_user}/external-identities/{my_identity}/unlink"),
        Some(json!({"reason": "lock myself out"})),
        Some(admin.as_str()),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{err}");
    assert_eq!(err["error"]["code"], "cannot-unlink-own-identity");
}

/// SMA-712 spec 11, action identity end to end, the HTTP half of
/// `tests/grpc_users.rs::each_identity_rpc_checks_its_own_action`.
#[tokio::test]
async fn each_identity_route_checks_its_own_action() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let mut cfg = test_config(&idp);
    cfg.authz.policy_cache_ttl_secs = 1;
    let (app, state) = app_with_config(db, &cfg).await;
    let admin = idp.bearer("http-matrix-admin", Some("http-matrix-admin@example.com"), "paigasus", 3600);
    provision_platform_admin(&state, &admin).await;

    let calls = identity_calls(&idp.issuer);
    let mut tokens = Vec::new();
    for (index, (action, _, _)) in calls.iter().enumerate() {
        let token = idp.bearer(&format!("http-matrix-{index}"), Some(format!("http-matrix-{index}@example.com").as_str()), "paigasus", 3600);
        let uuid = principal_uuid(&provision(&state, &token).await);
        let policy = json!({
            "policy_id": format!("sma-712-http-matrix-{index}"),
            "kind": "static",
            "source": format!(r#"permit(principal == Pgs::Iam::Principal::"{uuid}", action == Pgs::Iam::Action::"{action}", resource);"#),
            "description": format!("SMA-712 action-identity pin: {action} only"),
        });
        let (status, put) = send(&app, "POST", "/v1/authz/policies", Some(policy), Some(admin.as_str())).await;
        assert_eq!(status, StatusCode::OK, "{put}");
        tokens.push(token);
    }

    for (holder, token) in tokens.iter().enumerate() {
        for (called, (action, uri, body)) in calls.iter().enumerate() {
            let (status, err) = send(&app, "POST", uri, Some(body.clone()), Some(token.as_str())).await;
            let want = if holder == called { StatusCode::NOT_FOUND } else { StatusCode::FORBIDDEN };
            assert_eq!(status, want, "a subject that holds only {} calls {action}: {err}", calls[holder].0);
        }
    }
}

/// SMA-712 spec 5.1 and 11: a denied caller with a well-formed body of bad values gets 403, not
/// 400, so the routes are not a validation oracle.
#[tokio::test]
async fn a_denied_caller_with_bad_values_gets_403_not_400() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, state, idp) = app_with_state(db).await;
    let plain = idp.bearer("http-bad-plain", Some("http-bad-plain@example.com"), "paigasus", 3600);
    provision(&state, &plain).await;
    let target = Uuid::from_u128(0xdead);
    for (uri, body) in [
        ("/v1/users/find-by-email".to_string(), json!({"email": "not-an-email"})),
        (
            format!("/v1/users/{target}/external-identities"),
            json!({"issuer": "https://unknown.example.com/", "subject": " padded", "reason": ""}),
        ),
        (format!("/v1/users/{target}/external-identities/{}/unlink", Uuid::from_u128(1)), json!({"reason": "   "})),
        (format!("/v1/users/{target}/email"), json!({"email": "@", "reason": ""})),
    ] {
        let (status, err) = send(&app, "POST", &uri, Some(body), Some(plain.as_str())).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}: {err}");
        assert_eq!(err["error"]["code"], "forbidden");
    }
}

/// SMA-712 spec 4.3: every DTO field is optional with a default, so a missing field reaches the
/// service as an empty value and gets the same code as an empty gRPC field. A body of the wrong
/// type still gets the extractor's 422, and a bad path uuid gets `invalid-uuid`.
#[tokio::test]
async fn a_missing_body_field_gets_the_same_code_as_an_empty_grpc_field() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, state, idp) = app_with_state(db).await;
    let admin = idp.bearer("http-empty-admin", Some("http-empty-admin@example.com"), "paigasus", 3600);
    provision_platform_admin(&state, &admin).await;
    let (status, created) = send(
        &app,
        "POST",
        "/v1/users",
        Some(json!({"email": "http-empty-target@example.com", "display_name": "T"})),
        Some(admin.as_str()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let target = principal_uuid(created["principal_prn"].as_str().unwrap());

    for (uri, code) in [
        ("/v1/users/find-by-email".to_string(), "invalid-email"),
        (format!("/v1/users/{target}/external-identities"), "unknown-issuer"),
        (format!("/v1/users/{target}/external-identities/{}/unlink", Uuid::from_u128(1)), "invalid-reason"),
        (format!("/v1/users/{target}/email"), "invalid-email"),
    ] {
        let (status, err) = send(&app, "POST", &uri, Some(json!({})), Some(admin.as_str())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {err}");
        assert_eq!(err["error"]["code"], code, "{uri}");
    }

    let (status, err) = support::send_bytes(
        &app,
        "POST",
        &format!("/v1/users/{target}/external-identities"),
        Some("application/json"),
        br#"{"reason": 5}"#,
        Some(admin.as_str()),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    assert_eq!(err["error"]["code"], "invalid-request-schema");

    let (status, err) = send(&app, "POST", "/v1/users/not-a-uuid/email", Some(json!({"email": "a@example.com", "reason": "r"})), Some(admin.as_str())).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{err}");
    assert_eq!(err["error"]["code"], "invalid-uuid");
    assert_eq!(err["error"]["message"], "user_id must be a uuid");
}

// --- SMA-712: the four cases of spec 1, end to end through the mock IdP ----------------------

type Login = Result<String, (StatusCode, String)>;

/// Logs in with `token` through `POST /v1/authn/whoami`, which JIT-provisions an unknown
/// identity. `Ok(principal_prn)` on 200; the status and error code otherwise.
async fn login(app: &axum::Router, token: &str) -> Login {
    let (status, body) = send(app, "POST", "/v1/authn/whoami", None, Some(token)).await;
    if status == StatusCode::OK {
        Ok(body["principal_prn"].as_str().expect("principal_prn").to_string())
    } else {
        Err((status, body["error"]["code"].as_str().unwrap_or_default().to_string()))
    }
}

/// A JIT login that IAM refused. With an email claim present, the defect is `email_conflict`.
fn refused() -> Login {
    Err((StatusCode::FORBIDDEN, "provisioning-failed".to_string()))
}

/// C1: `CreateUser` makes a user with no identity. Its first login fails with `email_conflict`.
/// The operator links `(issuer, subject)`. The next login resolves to the same principal.
#[tokio::test]
async fn c1_a_create_user_user_logs_in_after_the_operator_links_its_identity() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, state, idp) = app_with_state(db).await;
    let admin = idp.bearer("c1-admin", Some("c1-admin@example.com"), "paigasus", 3600);
    provision_platform_admin(&state, &admin).await;
    let (status, created) = send(&app, "POST", "/v1/users", Some(json!({"email": "c1-person@example.com", "display_name": "C1"})), Some(admin.as_str())).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let prn = created["principal_prn"].as_str().unwrap().to_string();

    let person = idp.bearer("c1-person-sub", Some("c1-person@example.com"), "paigasus", 3600);
    assert_eq!(login(&app, &person).await, refused(), "the first login of a CreateUser user fails");

    let (status, body) = send(
        &app,
        "POST",
        &format!("/v1/users/{}/external-identities", principal_uuid(&prn)),
        Some(json!({"issuer": idp.issuer, "subject": "c1-person-sub", "reason": "C1: confirmed by phone"})),
        Some(admin.as_str()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(login(&app, &person).await, Ok(prn));
}

/// C2: the same person signs in through a second issuer. The operator links the second
/// issuer's identity. Both logins resolve to one principal.
#[tokio::test]
async fn c2_a_second_issuer_resolves_to_the_same_principal_after_a_link() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp_a = support::start_mock_idp().await;
    let idp_b = support::start_mock_idp().await;
    let cfg = support::test_config_with(&[(&idp_a, true), (&idp_b, true)], 30);
    let (app, state) = app_with_config(db, &cfg).await;
    let admin = idp_a.bearer("c2-admin", Some("c2-admin@example.com"), "paigasus", 3600);
    provision_platform_admin(&state, &admin).await;

    let via_a = idp_a.bearer("c2-sub-a", Some("c2@example.com"), "paigasus", 3600);
    let prn = login(&app, &via_a).await.expect("JIT makes the user at the first issuer");
    let via_b = idp_b.bearer("c2-sub-b", Some("c2@example.com"), "paigasus", 3600);
    assert_eq!(login(&app, &via_b).await, refused(), "the second issuer's first login fails");

    let (status, body) = send(
        &app,
        "POST",
        &format!("/v1/users/{}/external-identities", principal_uuid(&prn)),
        Some(json!({"issuer": idp_b.issuer, "subject": "c2-sub-b", "reason": "C2: same person, second issuer"})),
        Some(admin.as_str()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(login(&app, &via_b).await, Ok(prn.clone()));
    assert_eq!(login(&app, &via_a).await, Ok(prn));
}

/// C3: the IdP gave the person a new `sub`. The operator links the new `sub`, then unlinks the
/// old one. The new `sub` resolves to the same principal. The old `sub` now fails with
/// `email_conflict`, because the email still belongs to the user.
#[tokio::test]
async fn c3_a_new_sub_is_linked_and_the_old_sub_is_unlinked() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, state, idp) = app_with_state(db).await;
    let admin = idp.bearer("c3-admin", Some("c3-admin@example.com"), "paigasus", 3600);
    provision_platform_admin(&state, &admin).await;

    let old = idp.bearer("c3-old-sub", Some("c3@example.com"), "paigasus", 3600);
    let prn = login(&app, &old).await.expect("JIT makes the user with the old sub");
    let new = idp.bearer("c3-new-sub", Some("c3@example.com"), "paigasus", 3600);
    assert_eq!(login(&app, &new).await, refused());

    let user = principal_uuid(&prn);
    let (status, body) = send(
        &app,
        "POST",
        &format!("/v1/users/{user}/external-identities"),
        Some(json!({"issuer": idp.issuer, "subject": "c3-new-sub", "reason": "C3: realm import gave a new sub"})),
        Some(admin.as_str()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(login(&app, &new).await, Ok(prn.clone()));

    let (status, found) = send(&app, "POST", "/v1/users/find-by-email", Some(json!({"email": "c3@example.com"})), Some(admin.as_str())).await;
    assert_eq!(status, StatusCode::OK, "{found}");
    let old_id = found["external_identities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["subject"] == "c3-old-sub")
        .expect("the old identity is listed")["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, body) = send(
        &app,
        "POST",
        &format!("/v1/users/{user}/external-identities/{old_id}/unlink"),
        Some(json!({"reason": "C3: the old sub is dead"})),
        Some(admin.as_str()),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

    assert_eq!(login(&app, &new).await, Ok(prn));
    assert_eq!(login(&app, &old).await, refused(), "the old sub now gets email_conflict");
}

/// C4: the email moved to another person at the IdP. The operator changes the old user's email
/// to an address that can never be delivered. The new person's login makes a different
/// principal. The old `sub` still resolves to the old principal.
#[tokio::test]
async fn c4_an_email_that_moved_to_another_person_makes_a_new_user() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, state, idp) = app_with_state(db).await;
    let admin = idp.bearer("c4-admin", Some("c4-admin@example.com"), "paigasus", 3600);
    provision_platform_admin(&state, &admin).await;

    let old_person = idp.bearer("c4-old-sub", Some("c4@example.com"), "paigasus", 3600);
    let old_prn = login(&app, &old_person).await.expect("JIT makes the old person's user");
    let old_user = principal_uuid(&old_prn);

    let (status, body) = send(
        &app,
        "POST",
        &format!("/v1/users/{old_user}/email"),
        Some(json!({"email": format!("{old_user}@example.invalid"), "reason": "C4: the IdP moved the email to another person"})),
        Some(admin.as_str()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let new_person = idp.bearer("c4-new-sub", Some("c4@example.com"), "paigasus", 3600);
    let new_prn = login(&app, &new_person).await.expect("JIT makes a new user for the new person");
    assert_ne!(new_prn, old_prn);
    assert_eq!(login(&app, &old_person).await, Ok(old_prn));
}

// --- SMA-928: POST /v1/users/search and POST /v1/users/lookup-for-membership ---------------

/// An unscoped search is Root-only: 200 for a `platform_admin`, 403 for a principal with no grant.
#[tokio::test]
async fn search_is_root_only_without_a_scope_over_http() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, state, idp) = app_with_state(db).await;
    let plain = idp.bearer("http-search-plain", Some("http-search-plain@example.com"), "paigasus", 3600);
    provision(&state, &plain).await;
    let admin = idp.bearer("http-search-admin", Some("http-search-admin@example.com"), "paigasus", 3600);
    provision_platform_admin(&state, &admin).await;

    let (status, body) = send(&app, "POST", "/v1/users/search", Some(json!({"query": "http-search"})), Some(plain.as_str())).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    let (status, body) = send(&app, "POST", "/v1/users/search", Some(json!({"query": "http-search"})), Some(admin.as_str())).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let emails: Vec<&str> = body["users"].as_array().unwrap().iter().map(|u| u["email"].as_str().unwrap()).collect();
    assert_eq!(emails, vec!["http-search-admin@example.com", "http-search-plain@example.com"]);
    assert!(body.get("next_cursor").is_none(), "a short page has no next_cursor key: {body}");
    assert_eq!(body["users"][0]["status"], "active");
}

/// R2: the caller is NOT Root. It holds `org_admin` on org A only. Its scoped search works, the
/// same caller gets 403 for an unscoped search, and a member of org B is not in its result.
#[tokio::test]
async fn search_with_an_org_scope_works_for_the_org_admin_over_http() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let member_db = db.clone();
    let (app, state, idp) = app_with_state(db).await;
    let admin = idp.bearer("http-scope-root", Some("http-scope-root@example.com"), "paigasus", 3600);
    provision_platform_admin(&state, &admin).await;
    let org_a = support::seed_org_ref(&state.db).await;
    let org_b = support::seed_org_ref(&state.db).await;
    let actor = idp.bearer("http-scope-actor", Some("http-scope-actor@example.com"), "paigasus", 3600);
    let actor_prn = provision(&state, &actor).await;
    support::seed_org_admin(&state, &actor_prn, &org_a.canonical()).await;

    let mut prns = Vec::new();
    for email in ["http-in-a@example.com", "http-in-b@example.com"] {
        let (status, body) = send(&app, "POST", "/v1/users", Some(json!({"email": email, "display_name": "U"})), Some(admin.as_str())).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        prns.push(body["principal_prn"].as_str().unwrap().to_string());
    }
    support::seed_member(&member_db, &prns[0], &org_a).await;
    support::seed_member(&member_db, &prns[1], &org_b).await;

    let (status, body) = send(&app, "POST", "/v1/users/search", Some(json!({"scope_prn": org_a.canonical()})), Some(actor.as_str())).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut found: Vec<&str> = body["users"].as_array().unwrap().iter().map(|u| u["prn"].as_str().unwrap()).collect();
    found.sort_unstable();
    let mut expected = vec![actor_prn.as_str(), prns[0].as_str()];
    expected.sort_unstable();
    assert_eq!(found, expected, "the member of org A and the org_admin grantee, never the member of org B");

    let (status, body) = send(&app, "POST", "/v1/users/search", Some(json!({})), Some(actor.as_str())).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "an org admin cannot search the whole directory: {body}");
    let (status, body) = send(&app, "POST", "/v1/users/search", Some(json!({"scope_prn": org_b.canonical()})), Some(actor.as_str())).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "an org admin cannot search another org: {body}");

    let (status, body) = send(&app, "POST", "/v1/users/search", Some(json!({"cursor": "!!bad!!"})), Some(admin.as_str())).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], "invalid-cursor", "{body}");
}

/// The org admin finds a user by exact email (200 with the four summary fields), a miss is 404,
/// and a node the caller holds no grant on is 403.
#[tokio::test]
async fn lookup_for_membership_finds_by_exact_email_for_the_org_admin_over_http() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, state, idp) = app_with_state(db).await;
    let admin = idp.bearer("http-lookup-root", Some("http-lookup-root@example.com"), "paigasus", 3600);
    provision_platform_admin(&state, &admin).await;
    let org_a = support::seed_org_ref(&state.db).await;
    let org_b = support::seed_org_ref(&state.db).await;
    let actor = idp.bearer("http-lookup-actor", Some("http-lookup-actor@example.com"), "paigasus", 3600);
    let actor_prn = provision(&state, &actor).await;
    support::seed_org_admin(&state, &actor_prn, &org_a.canonical()).await;

    let (status, created) = send(
        &app,
        "POST",
        "/v1/users",
        Some(json!({"email": "http-lookup-target@example.com", "display_name": "Target"})),
        Some(admin.as_str()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    support::seed_member(&state.db, created["principal_prn"].as_str().unwrap(), &org_a).await;

    let uri = "/v1/users/lookup-for-membership";
    let (status, body) = send(
        &app,
        "POST",
        uri,
        Some(json!({"node_prn": org_a.canonical(), "email": "http-lookup-target@example.com"})),
        Some(actor.as_str()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({"prn": created["principal_prn"], "email": "http-lookup-target@example.com", "display_name": "Target", "status": "active"})
    );

    let (status, body) = send(&app, "POST", uri, Some(json!({"node_prn": org_a.canonical(), "email": "nobody@example.com"})), Some(actor.as_str())).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, body) = send(
        &app,
        "POST",
        uri,
        Some(json!({"node_prn": org_b.canonical(), "email": "http-lookup-target@example.com"})),
        Some(actor.as_str()),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    // SMA-974: the platform admin may look up from org B. The user is a member of org A only, so
    // the answer is the 404 of an email with no account.
    let (status, body) = send(
        &app,
        "POST",
        uri,
        Some(json!({"node_prn": org_b.canonical(), "email": "http-lookup-target@example.com"})),
        Some(admin.as_str()),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (_, unknown) = send(&app, "POST", uri, Some(json!({"node_prn": org_b.canonical(), "email": "nobody@example.com"})), Some(admin.as_str())).await;
    assert_eq!(body, unknown, "a user of another organization has the body of an unknown email");
}

// --- SMA-933: POST /v1/users/batch-get -------------------------------------------------------

/// An unscoped batch read is Root-only: 403 for a principal with no grant, 200 for a `platform_admin`.
#[tokio::test]
async fn batch_get_is_root_only_without_a_scope_over_http() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, state, idp) = app_with_state(db).await;
    let plain = idp.bearer("http-batch-plain", Some("http-batch-plain@example.com"), "paigasus", 3600);
    let plain_prn = provision(&state, &plain).await;
    let admin = idp.bearer("http-batch-admin", Some("http-batch-admin@example.com"), "paigasus", 3600);
    let admin_prn = provision_platform_admin(&state, &admin).await;

    let body = json!({"principal_prns": [plain_prn, admin_prn]});
    let (status, resp) = send(&app, "POST", "/v1/users/batch-get", Some(body.clone()), Some(plain.as_str())).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{resp}");

    let (status, resp) = send(&app, "POST", "/v1/users/batch-get", Some(body), Some(admin.as_str())).await;
    assert_eq!(status, StatusCode::OK, "{resp}");
    let mut found: Vec<&str> = resp["users"].as_array().unwrap().iter().map(|u| u["prn"].as_str().unwrap()).collect();
    found.sort_unstable();
    let mut expected = vec![plain_prn.as_str(), admin_prn.as_str()];
    expected.sort_unstable();
    assert_eq!(found, expected, "{resp}");
}

/// The caller holds `org_admin` on org A only. Scope A returns the member and the grant holder,
/// never the member of org B. Scope B is 403.
#[tokio::test]
async fn batch_get_with_an_org_scope_returns_members_and_grant_holders_over_http() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let member_db = db.clone();
    let (app, state, idp) = app_with_state(db).await;
    let admin = idp.bearer("http-batch-root", Some("http-batch-root@example.com"), "paigasus", 3600);
    provision_platform_admin(&state, &admin).await;
    let org_a = support::seed_org_ref(&state.db).await;
    let org_b = support::seed_org_ref(&state.db).await;
    let actor = idp.bearer("http-batch-actor", Some("http-batch-actor@example.com"), "paigasus", 3600);
    let actor_prn = provision(&state, &actor).await;
    support::seed_org_admin(&state, &actor_prn, &org_a.canonical()).await;

    let mut prns = Vec::new();
    for email in ["http-batch-in-a@example.com", "http-batch-in-b@example.com"] {
        let (status, body) = send(&app, "POST", "/v1/users", Some(json!({"email": email, "display_name": "U"})), Some(admin.as_str())).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        prns.push(body["principal_prn"].as_str().unwrap().to_string());
    }
    support::seed_member(&member_db, &prns[0], &org_a).await;
    support::seed_member(&member_db, &prns[1], &org_b).await;

    let asked = json!({"scope_prn": org_a.canonical(), "principal_prns": [prns[0], prns[1], actor_prn]});
    let (status, body) = send(&app, "POST", "/v1/users/batch-get", Some(asked), Some(actor.as_str())).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut found: Vec<&str> = body["users"].as_array().unwrap().iter().map(|u| u["prn"].as_str().unwrap()).collect();
    found.sort_unstable();
    let mut expected = vec![actor_prn.as_str(), prns[0].as_str()];
    expected.sort_unstable();
    assert_eq!(found, expected, "the member of org A and the org_admin grantee, never the member of org B");

    let asked = json!({"scope_prn": org_b.canonical(), "principal_prns": [prns[1]]});
    let (status, body) = send(&app, "POST", "/v1/users/batch-get", Some(asked), Some(actor.as_str())).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "an org admin cannot read another org: {body}");
}

/// Authorization comes before input checks: a caller with no right gets 403 for every bad input.
#[tokio::test]
async fn batch_get_denied_caller_with_bad_input_gets_403_over_http() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, state, idp) = app_with_state(db).await;
    let org_a = support::seed_org_ref(&state.db).await;
    let org_b = support::seed_org_ref(&state.db).await;
    let actor = idp.bearer("http-batch-deny", Some("http-batch-deny@example.com"), "paigasus", 3600);
    let actor_prn = provision(&state, &actor).await;
    support::seed_org_admin(&state, &actor_prn, &org_a.canonical()).await;

    let scope = org_b.canonical();
    let too_many: Vec<String> = (0..201).map(|_| actor_prn.clone()).collect();
    for body in [
        json!({"scope_prn": scope, "principal_prns": []}),
        json!({"scope_prn": scope, "principal_prns": too_many}),
        json!({"scope_prn": scope}),
        json!({}),
    ] {
        let (status, resp) = send(&app, "POST", "/v1/users/batch-get", Some(body.clone()), Some(actor.as_str())).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body} -> {resp}");
    }
}

/// A caller with the right gets 400 and the reason for bad input.
#[tokio::test]
async fn batch_get_bad_input_gets_400_with_the_reason_over_http() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let (app, state, idp) = app_with_state(db).await;
    let admin = idp.bearer("http-batch-bad", Some("http-batch-bad@example.com"), "paigasus", 3600);
    let admin_prn = provision_platform_admin(&state, &admin).await;

    let too_many: Vec<String> = (0..201).map(|_| admin_prn.clone()).collect();
    for (body, code) in [
        (json!({}), "invalid-pagination"),
        (json!({"principal_prns": too_many}), "invalid-pagination"),
        (json!({"principal_prns": ["nope"]}), "invalid-prn"),
    ] {
        let (status, resp) = send(&app, "POST", "/v1/users/batch-get", Some(body.clone()), Some(admin.as_str())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body} -> {resp}");
        assert_eq!(resp["error"]["code"], code, "{body} -> {resp}");
    }
}
