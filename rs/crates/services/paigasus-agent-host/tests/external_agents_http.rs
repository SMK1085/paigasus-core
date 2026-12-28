// SPDX-License-Identifier: Apache-2.0

//! The REST routes of the external agents (SMA-1039 spec 6.1), over a real Postgres. The rules have
//! their tests in `external_agents_grpc.rs`. This file tests what the REST form adds.

mod support;

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Method, Request, StatusCode};
use paigasus_agent_host::adapters::http::{AppState, app_router};
use paigasus_agent_host::adapters::memory_commit::MemoryCommit;
use paigasus_agent_host::adapters::persistence::external_agents::PgExternalAgentRegistry;
use paigasus_agent_host::adapters::persistence::memory::PgMemoryStore;
use paigasus_agent_host::application::external_agents::ExternalAgentAdmin;
use sea_orm::DatabaseConnection;
use serde_json::{Value, json};
use support::inbox::migrated_postgres;
use support::memory_registry::CountingIds;
use support::stub_iam::{StubIam, TOKEN, org_prn, principal_prn};
use tower::ServiceExt;
use uuid::Uuid;

fn org() -> Uuid {
    Uuid::from_u128(0x500)
}

fn router(db: &DatabaseConnection, actions: &'static [&'static str], mounted: bool) -> Router {
    let iam = Arc::new(StubIam::api_key(Uuid::from_u128(0x10)).granting(org(), actions));
    let admin = ExternalAgentAdmin::new(Arc::new(PgExternalAgentRegistry::new(db.clone())), iam, Arc::new(CountingIds::default()), 50);
    app_router(
        AppState {
            db: DatabaseConnection::default(),
            inboxes: Arc::new(support::fake_inbox::FakeInbox::empty()),
            ingress: None,
            agents: None,
            external_agents: mounted.then(|| Arc::new(admin)),
            delivery: None,
            approvals: None,
            memory: MemoryCommit::InTransaction(PgMemoryStore::new(DatabaseConnection::default())),
        },
        None,
    )
}

async fn send(app: &Router, method: Method, path: &str, body: Option<Value>, headers: &[(&str, &str)]) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(path).header(AUTHORIZATION, format!("Bearer {TOKEN}"));
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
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

fn body(label: &str) -> Value {
    json!({
        "org": org_prn(org()), "label": label, "url": "https://agent.example.com/run", "protocol": "ag_ui",
        "entry_paths": ["interactive"], "health_path": "/healthz",
    })
}

#[tokio::test]
async fn the_routes_manage_an_agent() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let app = router(&db, &["ManageExternalAgents"], true);
    let (status, made) = send(&app, Method::POST, "/v1/external-agents", Some(body("support")), &[]).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    assert_eq!(
        (&made["label"], &made["url"], &made["protocol"]),
        (&json!("support"), &json!("https://agent.example.com/run"), &json!("ag_ui"))
    );
    assert_eq!((&made["enabled"], &made["entry_paths"], &made["version"]), (&json!(true), &json!(["interactive"]), &json!(1)));
    assert_eq!((&made["address_redacted"], &made["observation"]["reachability"]), (&json!(false), &json!("not_checked")));
    let id = made["agent"].as_str().unwrap().rsplit('/').next().unwrap().to_owned();
    let path = format!("/v1/external-agents/{id}");

    let (status, read) = send(&app, Method::GET, &path, None, &[]).await;
    assert_eq!((status, &read), (StatusCode::OK, &made));
    let (status, list) = send(&app, Method::GET, &format!("/v1/external-agents?org={}", org_prn(org())), None, &[]).await;
    assert_eq!((status, &list["items"]), (StatusCode::OK, &json!([made])), "{list}");

    let (status, changed) = send(&app, Method::PATCH, &path, Some(json!({ "version": 1, "health_path": "", "entry_paths": [] })), &[]).await;
    assert_eq!((status, &changed["health_path"], &changed["entry_paths"]), (StatusCode::OK, &Value::Null, &json!([])), "{changed}");
    assert_eq!((&changed["url"], &changed["version"]), (&made["url"], &json!(2)));
    let (status, off) = send(&app, Method::PUT, &format!("{path}/enabled"), Some(json!({ "enabled": false })), &[]).await;
    assert_eq!((status, &off["enabled"]), (StatusCode::OK, &json!(false)));
    let (status, stale) = send(&app, Method::PUT, &format!("{path}/enabled"), Some(json!({ "enabled": true, "version": 1 })), &[]).await;
    assert_eq!((status, &stale["error"]["code"]), (StatusCode::CONFLICT, &json!("agent-version-mismatch")));
    let (status, gone) = send(&app, Method::DELETE, &path, None, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(gone["archived_at"].is_string());

    let (status, changes) = send(&app, Method::GET, &format!("{path}/changes"), None, &[]).await;
    assert_eq!(status, StatusCode::OK);
    let rows = changes["items"].as_array().unwrap();
    assert_eq!(rows.iter().map(|r| r["action"].as_str().unwrap()).collect::<Vec<_>>(), ["archive", "disable", "update", "register"]);
    assert_eq!((&rows[0]["caller"], &rows[0]["api_key_id"]), (&json!(principal_prn(Uuid::from_u128(0x10))), &json!("key-1")));
    assert_eq!(rows[3]["url_change"]["new_origin"], json!("https://agent.example.com"));
}

#[tokio::test]
async fn a_read_only_caller_reads_no_path_and_writes_nothing() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let (_, made) = send(&router(&db, &["ManageExternalAgents"], true), Method::POST, "/v1/external-agents", Some(body("support")), &[]).await;
    let path = format!("/v1/external-agents/{}", made["agent"].as_str().unwrap().rsplit('/').next().unwrap());
    let app = router(&db, &["ReadAgents"], true);
    let (status, read) = send(&app, Method::GET, &path, None, &[]).await;
    assert_eq!((status, &read["url"], &read["health_path"]), (StatusCode::OK, &json!("https://agent.example.com"), &Value::Null));
    assert_eq!(read["address_redacted"], json!(true));
    for (method, path, body) in [
        (Method::POST, "/v1/external-agents".to_owned(), Some(body("b"))),
        (Method::PATCH, path.clone(), Some(json!({ "version": 1 }))),
        (Method::PUT, format!("{path}/enabled"), Some(json!({ "enabled": false }))),
        (Method::DELETE, path.clone(), None),
    ] {
        let (status, answer) = send(&app, method.clone(), &path, body, &[]).await;
        assert_eq!((status, &answer["error"]["code"]), (StatusCode::FORBIDDEN, &json!("forbidden")), "{method} {path}");
    }
}

/// A call that comes from the sandbox of an agent cannot write (spec 6.1). A read passes.
#[tokio::test]
async fn a_marked_write_is_refused() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let app = router(&db, &["ManageExternalAgents"], true);
    let marker = [("paigasus-agent-egress", "1")];
    let (status, _) = send(&app, Method::POST, "/v1/external-agents", Some(body("support")), &marker).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// Spec 6.3 refuses `ManageExternalAgents` for agent egress. So a marked read counts only
/// `ReadAgents`, and its view is the reduced one.
#[tokio::test]
async fn a_marked_read_uses_only_read_agents() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let app = router(&db, &["ManageExternalAgents", "ReadAgents"], true);
    let marker = [("paigasus-agent-egress", "1")];
    let (status, made) = send(&app, Method::POST, "/v1/external-agents", Some(body("support")), &[]).await;
    assert_eq!((status, &made["address_redacted"]), (StatusCode::CREATED, &json!(false)), "{made}");
    let one = format!("/v1/external-agents/{}", made["agent"].as_str().and_then(|prn| prn.rsplit('/').next()).expect("the id"));
    let all = format!("/v1/external-agents?org={}", org_prn(org()));
    let changes = format!("{one}/changes");

    let (status, read) = send(&app, Method::GET, &one, None, &marker).await;
    assert_eq!((status, &read["url"], &read["address_redacted"]), (StatusCode::OK, &json!("https://agent.example.com"), &json!(true)));
    let (status, list) = send(&app, Method::GET, &all, None, &marker).await;
    assert_eq!((status, &list["items"]), (StatusCode::OK, &json!([read])));
    for answer in [&read, &list] {
        assert!(!answer.to_string().contains("healthz"), "{answer}");
    }
    let digest = |page: &Value| page["items"][0]["url_change"]["new_url_sha256"].as_str().map(str::len);
    let (_, full) = send(&app, Method::GET, &changes, None, &[]).await;
    assert_eq!(digest(&full), Some(64), "{full}");
    let (status, page) = send(&app, Method::GET, &changes, None, &marker).await;
    assert_eq!((status, digest(&page).unwrap_or(0)), (StatusCode::OK, 0), "{page}");

    let app = router(&db, &["ManageExternalAgents"], true);
    for path in [&one, &all, &changes] {
        let (status, _) = send(&app, Method::GET, path, None, &marker).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
    }
}

#[tokio::test]
async fn a_bad_body_names_its_field() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let app = router(&db, &["ManageExternalAgents"], true);
    for (field, value) in [
        ("url", json!("https://agent.example.com/?a=b")),
        ("protocol", json!("a2a")),
        ("entry_paths", json!(["inbox"])),
        ("label", json!("mcp")),
    ] {
        let mut bad = body("support");
        bad[field] = value;
        let (status, answer) = send(&app, Method::POST, "/v1/external-agents", Some(bad), &[]).await;
        assert_eq!((status, &answer["error"]["code"]), (StatusCode::BAD_REQUEST, &json!("invalid-agent-field")), "{field}: {answer}");
        assert!(answer.to_string().contains(field), "{answer}");
    }
    let mut unknown = body("support");
    unknown["instructions"] = json!("x");
    let (status, _) = send(&app, Method::POST, "/v1/external-agents", Some(unknown), &[]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "an unknown field is refused");
}

#[tokio::test]
async fn with_no_iam_there_is_no_route() {
    let app = router(&DatabaseConnection::default(), &[], false);
    let (status, _) = send(&app, Method::GET, "/v1/external-agents", None, &[]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
