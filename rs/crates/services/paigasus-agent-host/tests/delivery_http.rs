// SPDX-License-Identifier: Apache-2.0

//! The REST delivery settings routes (SMA-792 spec §5.4). The router runs in process over a real
//! Postgres (Docker) and a stub IAM.

mod support;

use axum::Router;
use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Method, Request, StatusCode};
use paigasus_agent_host::adapters::http::{AppState, app_router};
use paigasus_agent_host::adapters::memory_commit::MemoryCommit;
use paigasus_agent_host::adapters::persistence::memory::PgMemoryStore;
use sea_orm::DatabaseConnection;
use serde_json::{Value, json};
use std::sync::Arc;
use support::delivery::{CALLER, Fixture, ORG, OTHER, fixture, fixture_with, prn, seed_dead_delivery, snapshot, u};
use support::stub_iam::{StubIam, TOKEN};
use tower::ServiceExt;

const WEBHOOK: &str = "https://hooks.example.com/services/T000/B000/secret-path?token=abc";

fn admin_iam() -> StubIam {
    StubIam::api_key(u(CALLER)).granting(u(ORG), &["ManageAgents"]).with_email("me@example.com")
}

fn plain_iam() -> StubIam {
    StubIam::api_key(u(CALLER)).allowing(false).with_email("me@example.com")
}

fn router(f: &Fixture) -> Router {
    app_router(
        AppState {
            db: DatabaseConnection::default(),
            inboxes: std::sync::Arc::new(support::fake_inbox::FakeInbox::empty()),
            ingress: None,
            agents: None,
            external_agents: None,
            delivery: Some(std::sync::Arc::clone(&f.admin)),
            approvals: None,
            memory: MemoryCommit::InTransaction(PgMemoryStore::new(DatabaseConnection::default())),
        },
        None,
    )
}

async fn send(app: &Router, method: Method, path: &str, body: Option<&Value>) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(path).header(AUTHORIZATION, format!("Bearer {TOKEN}"));
    let body = match body {
        Some(v) => {
            req = req.header(CONTENT_TYPE, "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let resp = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn base(principal: u128) -> String {
    format!("/v1/orgs/{}/principals/{}/delivery", u(ORG), u(principal))
}

#[tokio::test]
async fn http_routes_mirror_grpc() {
    let Some(f) = fixture(admin_iam(), true).await else { return };
    let app = router(&f);
    // Admin path: the caller is not OTHER.
    let (status, body) = send(
        &app,
        Method::PUT,
        &base(OTHER),
        Some(&json!({ "time_zone": "Europe/Berlin", "quiet_hours": { "start": "22:00", "end": "07:00" } })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["settings"]["quiet_hours"], json!({ "start": "22:00", "end": "07:00" }));
    assert_eq!(body["settings"]["updated_by"], prn(CALLER));

    let (status, body) = send(
        &app,
        Method::PUT,
        &format!("{}/channels/email", base(OTHER)),
        Some(&json!({ "target": "other@example.com", "enabled": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["channel"]["target"], "other@example.com");
    assert_eq!(body["channel"]["rate_limit_per_hour"], 10);
    assert_eq!(body["secret"], Value::Null);

    // F5: the admin sees a webhook target as scheme and host only.
    let (status, body) = send(&app, Method::PUT, &format!("{}/channels/webhook", base(OTHER)), Some(&json!({ "target": WEBHOOK, "enabled": true }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["channel"]["target"], "https://hooks.example.com");
    assert!(body["secret"].as_str().is_some_and(|s| s.starts_with("whsec_")));
    let (status, body) = send(&app, Method::GET, &base(OTHER), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!body.to_string().contains("secret-path"), "{body}");

    let (status, body) = send(&app, Method::POST, &format!("{}/channels/webhook/rotate-secret", base(OTHER)), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["secret"].as_str().is_some_and(|s| s.starts_with("whsec_")));

    let (status, body) = send(&app, Method::GET, &format!("{}/dead", base(OTHER)), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"], json!([]));

    let (status, _) = send(&app, Method::DELETE, &format!("{}/channels/email", base(OTHER)), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, body) = send(&app, Method::DELETE, &format!("{}/channels/email", base(OTHER)), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"]["code"], "not-found");

    let (status, body) = send(&app, Method::POST, &format!("{}/dead/{}/redrive", base(OTHER), u(1)), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

#[tokio::test]
async fn http_unknown_kind_is_400() {
    let Some(f) = fixture(plain_iam(), true).await else { return };
    let app = router(&f);
    let (status, body) = send(&app, Method::PUT, &format!("{}/channels/sms", base(CALLER)), Some(&json!({ "enabled": true }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], "invalid-agent-field");
    assert_eq!(body["error"]["metadata"]["field"], "kind");
}

#[tokio::test]
async fn http_private_target_has_the_generic_text() {
    let Some(f) = fixture(plain_iam(), true).await else { return };
    let app = router(&f);
    let (status, body) = send(
        &app,
        Method::PUT,
        &format!("{}/channels/webhook", base(CALLER)),
        Some(&json!({ "target": "https://127.0.0.1/hook", "enabled": true })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], "target-not-allowed");
    assert_eq!(body["error"]["message"], "target not allowed or not reachable");
}

#[tokio::test]
async fn http_empty_target_and_zero_limit_are_unset_on_the_self_email_path() {
    let Some(f) = fixture(plain_iam(), true).await else { return };
    let app = router(&f);
    let (status, body) = send(
        &app,
        Method::PUT,
        &format!("{}/channels/email", base(CALLER)),
        Some(&json!({ "target": "", "enabled": true, "rate_limit_per_hour": 0 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["channel"]["target"], "me@example.com");
    assert_eq!(body["channel"]["rate_limit_per_hour"], 10);
}

#[tokio::test]
async fn http_a_service_account_disables_its_own_email_channel() {
    // A service account key: IAM has no email for it.
    let Some(f) = fixture(StubIam::api_key(u(CALLER)).allowing(false), true).await else { return };
    let app = router(&f);
    support::outbox::insert_channel(&f.db, u(ORG), u(CALLER), "email", true).await;
    let (status, body) = send(&app, Method::PUT, &format!("{}/channels/email", base(CALLER)), Some(&json!({ "enabled": false }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["channel"]["enabled"], false);
    assert_eq!(body["channel"]["target"], "a@example.com", "the stored address stays");
    // With no channel, the same call still has no address to use.
    let (status, body) = send(&app, Method::DELETE, &format!("{}/channels/email", base(CALLER)), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let (status, body) = send(&app, Method::PUT, &format!("{}/channels/email", base(CALLER)), Some(&json!({ "enabled": true }))).await;
    assert_eq!(status, StatusCode::PRECONDITION_FAILED, "{body}");
}

#[tokio::test]
async fn http_another_principal_is_403_and_a_bad_uuid_is_400() {
    let Some(f) = fixture(plain_iam(), true).await else { return };
    let app = router(&f);
    let (status, body) = send(&app, Method::GET, &base(OTHER), None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, body) = send(&app, Method::GET, &format!("/v1/orgs/{}/principals/nope/delivery", u(ORG)), None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], "invalid-uuid");
}

/// A request that carries the agent marker. The value may be empty.
async fn send_marked(app: &Router, method: Method, path: &str, body: Option<&Value>, marker: &str) -> (StatusCode, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header(AUTHORIZATION, format!("Bearer {TOKEN}"))
        .header("paigasus-agent-egress", marker);
    let body = match body {
        Some(v) => {
            req = req.header(CONTENT_TYPE, "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let resp = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn http_marked_delivery_writes_are_forbidden() {
    for marker in ["1", ""] {
        let iam = Arc::new(admin_iam());
        let Some(f) = fixture_with(Arc::clone(&iam), true).await else { return };
        let seeded = seed_dead_delivery(&f).await;
        let app = router(&f);
        let before = snapshot(&f, &seeded).await;
        let me = base(CALLER);
        let settings = json!({ "time_zone": "Europe/Berlin", "quiet_hours": { "start": "22:00", "end": "07:00" } });
        let channel = json!({ "target": "me@example.com", "enabled": true });
        let calls: [(&str, Method, String, Option<&Value>); 5] = [
            ("put settings", Method::PUT, me.clone(), Some(&settings)),
            ("put channel", Method::PUT, format!("{me}/channels/email"), Some(&channel)),
            ("delete channel", Method::DELETE, format!("{me}/channels/webhook"), None),
            ("rotate secret", Method::POST, format!("{me}/channels/webhook/rotate-secret"), None),
            ("redrive", Method::POST, format!("{me}/dead/{}/redrive", seeded.delivery), None),
        ];
        for (name, method, path, body) in calls {
            let (status, answer) = send_marked(&app, method, &path, body, marker).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{name}, marker {marker:?}: {answer}");
            assert_eq!(answer["error"]["code"], "forbidden", "{name}, marker {marker:?}");
        }
        assert!(iam.calls().is_empty(), "no IAM call, marker {marker:?}: {:?}", iam.calls());
        assert_eq!(snapshot(&f, &seeded).await, before, "nothing written, marker {marker:?}");
    }
}

#[tokio::test]
async fn http_marked_delivery_reads_succeed_and_an_unmarked_write_gets_past_the_marker_check() {
    let iam = Arc::new(admin_iam());
    let Some(f) = fixture_with(Arc::clone(&iam), true).await else { return };
    let seeded = seed_dead_delivery(&f).await;
    let app = router(&f);
    let me = base(CALLER);
    let (status, body) = send_marked(&app, Method::GET, &me, None, "1").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = send_marked(&app, Method::GET, &format!("{me}/dead"), None, "").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["items"].as_array().map(Vec::len), Some(1), "{body}");
    // The control: the same redrive without the marker passes the check and changes the row.
    let (status, body) = send(&app, Method::POST, &format!("{me}/dead/{}/redrive", seeded.delivery), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert_eq!(snapshot(&f, &seeded).await.3, "pending");
    assert!(!iam.calls().is_empty());
}
