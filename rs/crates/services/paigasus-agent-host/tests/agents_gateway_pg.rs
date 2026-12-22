// SPDX-License-Identifier: Apache-2.0

//! The one-organization rule of the model gateway on the REST routes of the agent API (SMA-851
//! D3). The router runs in process over a real Postgres registry and a stub IAM. The API refuses
//! each write that makes an active agent on a gateway model while an active agent of another
//! organization is on a gateway model.

mod support;

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Method, Request, StatusCode};
use paigasus_agent_host::adapters::http::{AppState, app_router};
use paigasus_agent_host::adapters::id::MintIds;
use paigasus_agent_host::adapters::memory_commit::MemoryCommit;
use paigasus_agent_host::adapters::persistence::agent_registry::PgAgentRegistry;
use paigasus_agent_host::adapters::persistence::memory::PgMemoryStore;
use paigasus_agent_host::application::agents::AgentAdmin;
use paigasus_agent_host_core::ports::{AgentRegistry, RunCapabilities};
use paigasus_agent_host_core::registry::GatewayModels;
use sea_orm::DatabaseConnection;
use serde_json::{Value, json};
use support::inbox::migrated_postgres;
use support::stub_iam::{StubIam, TOKEN, org_prn};
use tower::ServiceExt;
use uuid::Uuid;

/// The gateway models of the tests. `plain` is a model that the host serves without the gateway.
const GATEWAY: [&str; 2] = ["claude", "gpt"];

struct Capabilities;

impl RunCapabilities for Capabilities {
    fn has_model(&self, model: &str) -> bool {
        matches!(model, "claude" | "gpt" | "plain")
    }

    fn has_tool(&self, tool: &str) -> bool {
        tool == "memory"
    }

    fn model_ids(&self) -> Vec<String> {
        vec!["claude".to_owned(), "gpt".to_owned(), "plain".to_owned()]
    }

    fn tool_names(&self) -> Vec<String> {
        vec!["memory".to_owned()]
    }
}

fn org_a() -> Uuid {
    Uuid::from_u128(0xa)
}

fn org_b() -> Uuid {
    Uuid::from_u128(0xb)
}

/// The router of the agent API over `db`. The API key of the stub has the Root scope, and every
/// self-query allows, so the caller may write in each org.
fn router(db: &DatabaseConnection, gateway: GatewayModels) -> Router {
    let iam = Arc::new(StubIam::api_key(Uuid::from_u128(0x10)));
    let admin = Arc::new(AgentAdmin::new(
        Arc::new(PgAgentRegistry::new(db.clone())),
        Arc::new(Capabilities),
        iam,
        // Random ids: two routers on one database must not make the same id.
        Arc::new(MintIds),
        gateway,
    ));
    app_router(
        AppState {
            db: db.clone(),
            inboxes: Arc::new(support::fake_inbox::FakeInbox::empty()),
            ingress: None,
            agents: Some(admin),
            delivery: None,
            approvals: None,
            memory: MemoryCommit::InTransaction(PgMemoryStore::new(db.clone())),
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

/// `POST /v1/agents` in `org` on `model`. It returns the status, the body and, on success, the
/// uuid of the new agent.
async fn create(app: &Router, org: Uuid, name: &str, model: &str) -> (StatusCode, Value, Option<Uuid>) {
    let body = json!({ "org": org_prn(org), "name": name, "model": model, "instructions": "Be brief.", "tools": ["memory"] });
    let (status, answer) = send(app, Method::POST, "/v1/agents", Some(&body)).await;
    let id = answer["agent"].as_str().and_then(|prn| prn.rsplit('/').next()).and_then(|s| Uuid::parse_str(s).ok());
    (status, answer, id)
}

/// `PATCH /v1/agents/{id}` with `version` on `model`.
async fn update(app: &Router, id: Uuid, version: u64, name: &str, model: &str) -> (StatusCode, Value) {
    let body = json!({ "name": name, "model": model, "instructions": "Be brief.", "tools": ["memory"], "version": version });
    send(app, Method::PATCH, &format!("/v1/agents/{id}"), Some(&body)).await
}

fn code(body: &Value) -> &str {
    body["error"]["code"].as_str().unwrap_or_default()
}

/// The refusal: 409 with the reason, a fixed message and no metadata.
fn assert_refused(status: StatusCode, body: &Value, what: &str) {
    assert_eq!((status, code(body)), (StatusCode::CONFLICT, "gateway-org-taken"), "{what}: {body}");
    assert!(body["error"].get("metadata").is_none(), "{what}: the refusal names no other org: {body}");
    let message = body["error"]["message"].as_str().unwrap_or_default();
    assert!(!message.contains(&org_a().to_string()), "{what}: {message}");
}

async fn agents_of(db: &DatabaseConnection, org: Uuid) -> i64 {
    support::scalar_i64(db, &format!("SELECT count(*) AS n FROM agent WHERE org_id = '{org}'")).await
}

async fn model_of(db: &DatabaseConnection, id: Uuid) -> (String, i64) {
    let model = support::scalar_bool(db, &format!("SELECT model = 'plain' AS v FROM agent WHERE id = '{id}'")).await;
    let version = support::scalar_i64(db, &format!("SELECT version AS n FROM agent WHERE id = '{id}'")).await;
    (if model { "plain".to_owned() } else { "other".to_owned() }, version)
}

#[tokio::test]
async fn a_create_on_a_gateway_model_in_a_second_org_is_409_and_writes_nothing() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let app = router(&db, GatewayModels::new(GATEWAY));
    let (status, _, _) = create(&app, org_a(), "first", "claude").await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, body, _) = create(&app, org_b(), "second", "claude").await;
    assert_refused(status, &body, "the same gateway model");
    // Another gateway model counts too: one key serves all of them.
    let (status, body, _) = create(&app, org_b(), "second", "gpt").await;
    assert_refused(status, &body, "another gateway model");
    assert_eq!(agents_of(&db, org_b()).await, 0, "a refused create writes nothing");
}

#[tokio::test]
async fn a_create_in_the_same_org_or_on_a_non_gateway_model_is_201() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let app = router(&db, GatewayModels::new(GATEWAY));
    assert_eq!(create(&app, org_a(), "first", "claude").await.0, StatusCode::CREATED);
    assert_eq!(create(&app, org_a(), "second", "gpt").await.0, StatusCode::CREATED, "the same org");
    assert_eq!(create(&app, org_b(), "third", "plain").await.0, StatusCode::CREATED, "a non-gateway model");
    assert_eq!(agents_of(&db, org_a()).await, 2);
    assert_eq!(agents_of(&db, org_b()).await, 1);
}

#[tokio::test]
async fn with_no_gateway_models_no_write_is_checked() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let app = router(&db, GatewayModels::default());
    assert_eq!(create(&app, org_a(), "first", "claude").await.0, StatusCode::CREATED);
    let (status, _, id) = create(&app, org_b(), "second", "plain").await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(create(&app, org_b(), "third", "claude").await.0, StatusCode::CREATED, "a create");
    let (status, body) = update(&app, id.expect("id"), 1, "second", "claude").await;
    assert_eq!(status, StatusCode::OK, "an update: {body}");
}

#[tokio::test]
async fn an_update_to_a_gateway_model_in_a_second_org_is_409_and_changes_nothing() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let app = router(&db, GatewayModels::new(GATEWAY));
    assert_eq!(create(&app, org_a(), "first", "claude").await.0, StatusCode::CREATED);
    let (status, _, id) = create(&app, org_b(), "second", "plain").await;
    assert_eq!(status, StatusCode::CREATED);
    let id = id.expect("id");

    let (status, body) = update(&app, id, 1, "second", "gpt").await;
    assert_refused(status, &body, "an update");
    assert_eq!(model_of(&db, id).await, ("plain".to_owned(), 1), "a refused update changes nothing");

    // An update that keeps a non-gateway model passes.
    let (status, body) = update(&app, id, 1, "renamed", "plain").await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn an_update_in_the_org_of_the_gateway_agents_is_200() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let app = router(&db, GatewayModels::new(GATEWAY));
    let (_, _, first) = create(&app, org_a(), "first", "claude").await;
    let (_, _, second) = create(&app, org_a(), "second", "plain").await;
    let (status, body) = update(&app, first.expect("id"), 1, "first", "gpt").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = update(&app, second.expect("id"), 1, "second", "claude").await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn an_archived_gateway_agent_does_not_hold_the_gateway() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let app = router(&db, GatewayModels::new(GATEWAY));
    let (_, _, first) = create(&app, org_a(), "first", "claude").await;
    let (status, _) = send(&app, Method::DELETE, &format!("/v1/agents/{}", first.expect("id")), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(create(&app, org_b(), "second", "claude").await.0, StatusCode::CREATED);
}

#[tokio::test]
async fn two_concurrent_creates_in_two_orgs_give_one_201_and_one_409() {
    let Some((_node, url, db)) = migrated_postgres().await else { return };
    let app_a = router(&support::connect_pinned(&url).await, GatewayModels::new(GATEWAY));
    let app_b = router(&support::connect_pinned(&url).await, GatewayModels::new(GATEWAY));
    let ((status_a, body_a, _), (status_b, body_b, _)) = tokio::join!(create(&app_a, org_a(), "a", "claude"), create(&app_b, org_b(), "b", "claude"));
    let mut statuses = [status_a, status_b];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::CREATED, StatusCode::CONFLICT], "{body_a} / {body_b}");
    assert_eq!(support::scalar_i64(&db, "SELECT count(*) AS n FROM agent").await, 1);
}

#[tokio::test]
async fn gateway_org_taken_reads_only_active_agents_of_other_orgs() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let gateway = GatewayModels::new(GATEWAY);
    let app = router(&db, gateway.clone());
    let registry = PgAgentRegistry::new(db.clone());
    let taken = |org: Uuid| registry.gateway_org_taken(org, &gateway);

    assert_eq!(create(&app, org_b(), "plain", "plain").await.0, StatusCode::CREATED);
    assert!(!taken(org_a()).await.expect("read"), "a non-gateway model");

    let (status, _, id) = create(&app, org_a(), "first", "gpt").await;
    assert_eq!(status, StatusCode::CREATED);
    assert!(taken(org_b()).await.expect("read"), "an active agent of another org");
    assert!(!taken(org_a()).await.expect("read"), "the same org");

    let (status, _) = send(&app, Method::DELETE, &format!("/v1/agents/{}", id.expect("id")), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!taken(org_b()).await.expect("read"), "an archived agent");
}
