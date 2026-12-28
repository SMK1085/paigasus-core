// SPDX-License-Identifier: Apache-2.0

//! The REST routes of the agent API (SMA-852 spec §6.5, §6.6). The router runs in process with an
//! in-memory registry and a stub IAM, so no test needs Docker.

mod support;

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Method, Request, StatusCode};
use paigasus_agent_host::adapters::http::{AppState, app_router};
use paigasus_agent_host::adapters::memory_commit::MemoryCommit;
use paigasus_agent_host::adapters::persistence::memory::PgMemoryStore;
use paigasus_agent_host::application::agents::AgentAdmin;
use paigasus_agent_host_core::ids::{AgentId, InboxId};
use paigasus_agent_host_core::ports::AgentRegistry;
use paigasus_agent_host_core::registry::GatewayModels;
use sea_orm::DatabaseConnection;
use serde_json::{Value, json};
use support::memory_registry::{CountingIds, FixedCapabilities, MemoryRegistry, UnreachableRegistry};
use support::stub_iam::{StubIam, TOKEN, org_prn, principal_prn};
use tower::ServiceExt;
use uuid::Uuid;

use paigasus_agent_host::adapters::iam::CallerCredential;

const BOTH: &[&str] = &["ManageAgents", "ReadAgents"];
const READ_ONLY: &[&str] = &["ReadAgents"];

fn u(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

fn org() -> Uuid {
    u(0x500)
}

fn other_org() -> Uuid {
    u(0x600)
}

fn caller() -> Uuid {
    u(0x10)
}

fn agent_uuid() -> Uuid {
    u(0x700)
}

fn inbox_uuid() -> Uuid {
    u(0x800)
}

fn router(registry: Arc<dyn AgentRegistry>, iam: &Arc<StubIam>, mounted: bool) -> Router {
    let limit = ["*.example.com", "api.other.com"].map(|d| paigasus_egress_core::parse_domain_pattern(d).unwrap()).to_vec();
    let admin = Arc::new(AgentAdmin::new(registry, Arc::new(FixedCapabilities), iam.clone(), Arc::new(CountingIds::default()), GatewayModels::default()).with_egress_limit(limit));
    app_router(
        AppState {
            db: DatabaseConnection::default(),
            inboxes: Arc::new(support::fake_inbox::FakeInbox::empty()),
            ingress: None,
            agents: mounted.then_some(admin),
            external_agents: None,
            delivery: None,
            approvals: None,
            memory: MemoryCommit::InTransaction(PgMemoryStore::new(DatabaseConnection::default())),
        },
        None,
    )
}

async fn send(app: &Router, method: Method, path: &str, body: Option<&Value>, token: Option<&str>) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(path);
    if let Some(token) = token {
        req = req.header(AUTHORIZATION, format!("Bearer {token}"));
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

fn code(body: &Value) -> &str {
    body["error"]["code"].as_str().unwrap_or_default()
}

/// One route, with the IAM action and the success status.
struct Route {
    name: &'static str,
    method: Method,
    path: String,
    body: Option<Value>,
    action: &'static str,
    ok: StatusCode,
    /// `true` when the route names a row by id. Create and list name the org.
    by_id: bool,
}

fn routes() -> Vec<Route> {
    let a = agent_uuid();
    let fields = |version: bool| {
        let mut v = json!({ "name": "renamed", "model": "m1", "instructions": "Be brief.", "tools": ["memory"] });
        if version {
            v["version"] = json!(1);
        }
        v
    };
    let mut create = fields(false);
    create["org"] = json!(org_prn(org()));
    vec![
        Route {
            name: "create",
            method: Method::POST,
            path: "/v1/agents".into(),
            body: Some(create),
            action: "ManageAgents",
            ok: StatusCode::CREATED,
            by_id: false,
        },
        Route {
            name: "list",
            method: Method::GET,
            path: format!("/v1/agents?org={}", org_prn(org())),
            body: None,
            action: "ReadAgents",
            ok: StatusCode::OK,
            by_id: false,
        },
        Route {
            name: "get",
            method: Method::GET,
            path: format!("/v1/agents/{a}"),
            body: None,
            action: "ReadAgents",
            ok: StatusCode::OK,
            by_id: true,
        },
        Route {
            name: "update",
            method: Method::PATCH,
            path: format!("/v1/agents/{a}"),
            body: Some(fields(true)),
            action: "ManageAgents",
            ok: StatusCode::OK,
            by_id: true,
        },
        Route {
            name: "archive",
            method: Method::DELETE,
            path: format!("/v1/agents/{a}"),
            body: None,
            action: "ManageAgents",
            ok: StatusCode::OK,
            by_id: true,
        },
        Route {
            name: "bind",
            method: Method::POST,
            path: format!("/v1/agents/{a}/inboxes"),
            body: Some(json!({ "principal": principal_prn(u(0x20)) })),
            action: "ManageAgents",
            ok: StatusCode::CREATED,
            by_id: true,
        },
        Route {
            name: "list_inboxes",
            method: Method::GET,
            path: format!("/v1/agents/{a}/inboxes"),
            body: None,
            action: "ReadAgents",
            ok: StatusCode::OK,
            by_id: true,
        },
        Route {
            name: "get_inbox",
            method: Method::GET,
            path: format!("/v1/inboxes/{}", inbox_uuid()),
            body: None,
            action: "ReadAgents",
            ok: StatusCode::OK,
            by_id: true,
        },
    ]
}

/// A registry with the agent and its inbox in `org`.
fn seeded(org: Uuid) -> Arc<MemoryRegistry> {
    let registry = Arc::new(MemoryRegistry::default());
    let agent = registry.seed_agent(org, agent_uuid(), "seeded");
    registry.seed_inbox(&agent, inbox_uuid(), u(0x30));
    registry
}

fn key_iam() -> StubIam {
    StubIam::api_key(caller())
}

fn query(action: &str, org: Uuid) -> (CallerCredential, String, String, String) {
    (CallerCredential::ApiKey(TOKEN.to_owned()), principal_prn(caller()), action.to_owned(), org_prn(org))
}

async fn run(route: &Route, registry: Arc<dyn AgentRegistry>, iam: StubIam) -> (StatusCode, Value, Arc<StubIam>) {
    let iam = Arc::new(iam);
    let app = router(registry, &iam, true);
    let (status, body) = send(&app, route.method.clone(), &route.path, route.body.as_ref(), Some(TOKEN)).await;
    (status, body, iam)
}

#[tokio::test]
async fn the_self_query_is_credential_principal_action_org_and_both_verdicts_hold() {
    for route in routes() {
        let want = vec![query(route.action, org())];

        let (status, _, iam) = run(&route, seeded(org()), key_iam().granting(org(), BOTH)).await;
        assert_eq!(status, route.ok, "{}: allowed", route.name);
        assert_eq!(iam.self_query_log(), want, "{}: allowed", route.name);

        let (status, body, iam) = run(&route, seeded(org()), key_iam().allowing(false)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{}: denied", route.name);
        assert_eq!(code(&body), "forbidden", "{}", route.name);
        assert_eq!(body["error"].as_object().unwrap().len(), 2, "{}: no metadata key", route.name);
        assert_eq!(iam.self_query_log(), want, "{}: denied", route.name);

        if route.action == "ManageAgents" {
            let (status, _, iam) = run(&route, seeded(org()), key_iam().granting(org(), READ_ONLY)).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{}: read-only grant", route.name);
            assert_eq!(iam.self_query_log(), want, "{}: read-only grant", route.name);
        }
    }
}

#[tokio::test]
async fn an_api_key_of_another_org_is_403_and_503_during_an_outage() {
    for route in routes() {
        let scope = org_prn(other_org());
        let want = vec![query(route.action, org())];

        // The probe says yes, and the answer is still 403.
        let (status, body, iam) = run(&route, seeded(org()), key_iam().with_key_scope(&scope)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{}", route.name);
        assert_eq!(code(&body), "forbidden", "{}", route.name);
        assert_eq!(iam.self_query_log(), want, "{}", route.name);

        let (status, body, iam) = run(&route, seeded(org()), key_iam().with_key_scope(&scope).self_query_outage()).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{}", route.name);
        assert_eq!(code(&body), "iam-unavailable", "{}", route.name);
        assert_eq!(iam.self_query_log(), want, "{}", route.name);
    }
}

#[tokio::test]
async fn an_unknown_id_is_403_after_a_probe_against_the_nil_org_and_503_during_an_outage() {
    for route in routes().into_iter().filter(|r| r.by_id) {
        let want = vec![query(route.action, Uuid::nil())];

        // The probe says yes, and the answer is still 403.
        let (status, body, iam) = run(&route, Arc::new(MemoryRegistry::default()), key_iam()).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{}", route.name);
        assert_eq!(code(&body), "forbidden", "{}", route.name);
        assert_eq!(iam.self_query_log(), want, "{}", route.name);

        let (status, body, iam) = run(&route, Arc::new(MemoryRegistry::default()), key_iam().self_query_outage()).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{}", route.name);
        assert_eq!(code(&body), "iam-unavailable", "{}", route.name);
        assert_eq!(iam.self_query_log(), want, "{}", route.name);
    }
}

#[tokio::test]
async fn an_id_of_another_org_is_403_and_503_during_an_outage() {
    for route in routes().into_iter().filter(|r| r.by_id) {
        let want = vec![query(route.action, other_org())];

        let (status, body, iam) = run(&route, seeded(other_org()), key_iam().granting(org(), BOTH)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{}", route.name);
        assert_eq!(code(&body), "forbidden", "{}", route.name);
        assert_eq!(iam.self_query_log(), want, "{}", route.name);

        let (status, body, iam) = run(&route, seeded(other_org()), key_iam().granting(org(), BOTH).self_query_outage()).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{}", route.name);
        assert_eq!(code(&body), "iam-unavailable", "{}", route.name);
        assert_eq!(iam.self_query_log(), want, "{}", route.name);
    }
}

#[tokio::test]
async fn an_unauthenticated_call_reads_nothing() {
    for route in routes() {
        // No header at all.
        let iam = Arc::new(key_iam());
        let app = router(Arc::new(UnreachableRegistry), &iam, true);
        let (status, body) = send(&app, route.method.clone(), &route.path, route.body.as_ref(), None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{}", route.name);
        assert_eq!(code(&body), "invalid-token", "{}", route.name);
        assert!(iam.calls().is_empty(), "{}: IAM was called", route.name);

        // A token that IAM refuses.
        let iam = Arc::new(StubIam::unprovisioned());
        let app = router(Arc::new(UnreachableRegistry), &iam, true);
        let (status, body) = send(&app, route.method.clone(), &route.path, route.body.as_ref(), Some(TOKEN)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{}", route.name);
        assert_eq!(code(&body), "invalid-token", "{}", route.name);
        assert_eq!(iam.self_queries(), 0, "{}", route.name);
    }
}

#[tokio::test]
async fn create_is_201_with_the_record_and_bind_is_201_with_the_inbox() {
    let registry = Arc::new(MemoryRegistry::default());
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let app = router(registry.clone(), &iam, true);

    let body = json!({ "org": org_prn(org()), "name": "helper", "model": "m1", "instructions": "Be brief.", "tools": ["memory"] });
    let (status, answer) = send(&app, Method::POST, "/v1/agents", Some(&body), Some(TOKEN)).await;
    assert_eq!(status, StatusCode::CREATED);
    let agent = AgentId::new(org(), u(0x1000));
    assert_eq!(
        answer,
        json!({
            "agent": agent.as_prn().canonical(),
            "org": org_prn(org()),
            "name": "helper",
            "model": "m1",
            "instructions": "Be brief.",
            "tools": ["memory"],
            "context": { "prompt_cache": "5m", "overhead_budget_tokens": 16000, "compaction": "summarize", "compact_at_tokens": null, "verbatim_runs": 2, "summary_max_tokens": 4096 },
            "egress_domains": [],
            "version": 1,
            "created_at": "1970-01-01T00:00:00Z",
            "updated_at": "1970-01-01T00:00:00Z",
            "archived_at": null,
        })
    );

    let bind = json!({ "principal": principal_prn(u(0x20)) });
    let (status, answer) = send(&app, Method::POST, &format!("/v1/agents/{}/inboxes", u(0x1000)), Some(&bind), Some(TOKEN)).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(
        answer,
        json!({
            "inbox": InboxId::new(org(), u(0x1001)).as_prn().canonical(),
            "agent": agent.as_prn().canonical(),
            "principal": principal_prn(u(0x20)),
            "created_at": "1970-01-01T00:00:00Z",
            "agent_archived_at": null,
        })
    );
}

#[tokio::test]
async fn a_list_answers_a_page_and_the_token_continues_it() {
    let registry = Arc::new(MemoryRegistry::default());
    for n in 1..=3 {
        registry.seed_agent(org(), u(0x700 + n), &format!("a{n}"));
    }
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let app = router(registry, &iam, true);
    let base = format!("/v1/agents?org={}&page_size=2", org_prn(org()));
    let (status, first) = send(&app, Method::GET, &base, None, Some(TOKEN)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(first["items"].as_array().unwrap().len(), 2);
    let token = first["next_page_token"].as_str().expect("a next token").to_owned();
    let (status, second) = send(&app, Method::GET, &format!("{base}&page_token={token}"), None, Some(TOKEN)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(second["items"].as_array().unwrap().len(), 1);
    assert_eq!(second["next_page_token"], Value::Null);

    let (status, body) = send(&app, Method::GET, &format!("{base}&page_token=junk"), None, Some(TOKEN)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(code(&body), "invalid-cursor");
    let (status, body) = send(&app, Method::GET, &format!("/v1/agents?org={}&page_size=1&page_size=2", org_prn(org())), None, Some(TOKEN)).await;
    assert_eq!((status, code(&body)), (StatusCode::BAD_REQUEST, "invalid-query-parameter"));
    let (status, body) = send(&app, Method::GET, &format!("/v1/agents/{}/inboxes?page_size=1&page_size=2", agent_uuid()), None, Some(TOKEN)).await;
    assert_eq!((status, code(&body)), (StatusCode::BAD_REQUEST, "invalid-query-parameter"));
    let (status, body) = send(&app, Method::GET, &format!("/v1/agents?org={}&include_archived=yes", org_prn(org())), None, Some(TOKEN)).await;
    assert_eq!((status, code(&body)), (StatusCode::BAD_REQUEST, "invalid-query-parameter"));
    let (status, body) = send(&app, Method::GET, &format!("/v1/agents?org={}&page_size=101", org_prn(org())), None, Some(TOKEN)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(code(&body), "invalid-pagination");
}

/// Make an agent with the given `context` and answer the agent and the app.
async fn created_with(context: Option<Value>) -> (Router, Value) {
    let registry = Arc::new(MemoryRegistry::default());
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let app = router(registry, &iam, true);
    let mut body = json!({ "org": org_prn(org()), "name": "helper", "model": "m1", "instructions": "Be brief.", "tools": [] });
    if let Some(context) = context {
        body["context"] = context;
    }
    let (status, answer) = send(&app, Method::POST, "/v1/agents", Some(&body), Some(TOKEN)).await;
    assert_eq!(status, StatusCode::CREATED, "{answer}");
    (app, answer)
}

fn patch_body(version: u64, context: Option<Value>) -> Value {
    let mut body = json!({ "version": version, "name": "helper", "model": "m1", "instructions": "Be brief.", "tools": [] });
    if let Some(context) = context {
        body["context"] = context;
    }
    body
}

fn agent_path(answer: &Value) -> String {
    let prn = answer["agent"].as_str().unwrap();
    format!("/v1/agents/{}", prn.rsplit('/').next().unwrap())
}

#[tokio::test]
async fn a_create_answers_the_default_context() {
    let (_, answer) = created_with(None).await;
    assert_eq!(
        answer["context"],
        json!({ "prompt_cache": "5m", "overhead_budget_tokens": 16000, "compaction": "summarize", "compact_at_tokens": null, "verbatim_runs": 2, "summary_max_tokens": 4096 })
    );
}

#[tokio::test]
async fn a_patch_without_context_keeps_the_stored_policy() {
    let (app, created) = created_with(Some(json!({ "prompt_cache": "1h", "overhead_budget_tokens": 800 }))).await;
    assert_eq!(
        created["context"],
        json!({ "prompt_cache": "1h", "overhead_budget_tokens": 800, "compaction": "summarize", "compact_at_tokens": null, "verbatim_runs": 2, "summary_max_tokens": 4096 })
    );
    let (status, answer) = send(&app, Method::PATCH, &agent_path(&created), Some(&patch_body(1, None)), Some(TOKEN)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        answer["context"],
        json!({ "prompt_cache": "1h", "overhead_budget_tokens": 800, "compaction": "summarize", "compact_at_tokens": null, "verbatim_runs": 2, "summary_max_tokens": 4096 })
    );
}

#[tokio::test]
async fn a_patch_with_prompt_cache_off_changes_only_it() {
    let (app, created) = created_with(Some(json!({ "overhead_budget_tokens": 800 }))).await;
    let patch = patch_body(1, Some(json!({ "prompt_cache": "off" })));
    let (status, answer) = send(&app, Method::PATCH, &agent_path(&created), Some(&patch), Some(TOKEN)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        answer["context"],
        json!({ "prompt_cache": "off", "overhead_budget_tokens": 800, "compaction": "summarize", "compact_at_tokens": null, "verbatim_runs": 2, "summary_max_tokens": 4096 })
    );
    let (status, read) = send(&app, Method::GET, &agent_path(&created), None, Some(TOKEN)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(read["context"], answer["context"]);
}

/// A POST with a bad context value answers `invalid-agent-field` with the field, as gRPC does.
async fn assert_bad_create(context: Value, field: &str) {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let app = router(Arc::new(MemoryRegistry::default()), &iam, true);
    let body = json!({
        "org": org_prn(org()), "name": "helper", "model": "m1", "instructions": "i", "tools": [],
        "context": context,
    });
    let (status, answer) = send(&app, Method::POST, "/v1/agents", Some(&body), Some(TOKEN)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(code(&answer), "invalid-agent-field", "{context}");
    assert_eq!(answer["error"]["metadata"], json!({ "field": field }), "{context}");
}

#[tokio::test]
async fn prompt_cache_10m_is_invalid_agent_field() {
    assert_bad_create(json!({ "prompt_cache": "10m" }), "context.prompt_cache").await;
}

#[tokio::test]
async fn a_non_string_prompt_cache_is_invalid_agent_field() {
    assert_bad_create(json!({ "prompt_cache": 5 }), "context.prompt_cache").await;
}

#[tokio::test]
async fn a_bad_prompt_cache_in_a_patch_is_invalid_agent_field_and_keeps_the_stored_value() {
    let (app, created) = created_with(Some(json!({ "prompt_cache": "1h" }))).await;
    for bad in [json!("10m"), json!(5)] {
        let patch = patch_body(1, Some(json!({ "prompt_cache": bad })));
        let (status, answer) = send(&app, Method::PATCH, &agent_path(&created), Some(&patch), Some(TOKEN)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(code(&answer), "invalid-agent-field");
        assert_eq!(answer["error"]["metadata"], json!({ "field": "context.prompt_cache" }));
    }
    let (_, read) = send(&app, Method::GET, &agent_path(&created), None, Some(TOKEN)).await;
    assert_eq!(read["context"]["prompt_cache"], "1h");
    assert_eq!(read["version"], 1);
}

#[tokio::test]
async fn a_patch_without_prompt_cache_or_compaction_keeps_them() {
    let (app, created) = created_with(Some(json!({ "prompt_cache": "1h", "compaction": "rotate" }))).await;
    let patch = patch_body(1, Some(json!({ "verbatim_runs": 4 })));
    let (status, answer) = send(&app, Method::PATCH, &agent_path(&created), Some(&patch), Some(TOKEN)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["context"]["prompt_cache"], "1h");
    assert_eq!(answer["context"]["compaction"], "rotate");
}

#[tokio::test]
async fn overhead_budget_tokens_0_is_invalid_field() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let app = router(Arc::new(MemoryRegistry::default()), &iam, true);
    let body = json!({
        "org": org_prn(org()), "name": "helper", "model": "m1", "instructions": "i", "tools": [],
        "context": { "overhead_budget_tokens": 0 },
    });
    let (status, answer) = send(&app, Method::POST, "/v1/agents", Some(&body), Some(TOKEN)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(code(&answer), "invalid-agent-field");
    assert_eq!(answer["error"]["metadata"], json!({ "field": "overhead_budget_tokens" }));
}

#[tokio::test]
async fn a_create_answers_the_compaction_defaults() {
    let (_, answer) = created_with(Some(json!({}))).await;
    assert_eq!(answer["context"]["compaction"], "summarize");
    assert_eq!(answer["context"]["compact_at_tokens"], Value::Null);
    assert_eq!(answer["context"]["verbatim_runs"], 2);
    assert_eq!(answer["context"]["summary_max_tokens"], 4096);
}

#[tokio::test]
async fn a_patch_with_null_compact_at_tokens_clears_it() {
    let (app, created) = created_with(Some(json!({ "compact_at_tokens": 50000, "compaction": "rotate" }))).await;
    assert_eq!(created["context"]["compact_at_tokens"], 50000);
    let patch = patch_body(1, Some(json!({ "compact_at_tokens": null })));
    let (status, answer) = send(&app, Method::PATCH, &agent_path(&created), Some(&patch), Some(TOKEN)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["context"]["compact_at_tokens"], Value::Null);
    assert_eq!(answer["context"]["compaction"], "rotate", "the other fields stay");
    let (_, read) = send(&app, Method::GET, &agent_path(&created), None, Some(TOKEN)).await;
    assert_eq!(read["context"], answer["context"]);
}

#[tokio::test]
async fn a_patch_without_compact_at_tokens_keeps_it() {
    let (app, created) = created_with(Some(json!({ "compact_at_tokens": 50000 }))).await;
    let patch = patch_body(1, Some(json!({ "verbatim_runs": 4 })));
    let (status, answer) = send(&app, Method::PATCH, &agent_path(&created), Some(&patch), Some(TOKEN)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["context"]["compact_at_tokens"], 50000);
    assert_eq!(answer["context"]["verbatim_runs"], 4);
    let patch = patch_body(2, Some(json!({ "compact_at_tokens": 60000 })));
    let (status, answer) = send(&app, Method::PATCH, &agent_path(&created), Some(&patch), Some(TOKEN)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["context"]["compact_at_tokens"], 60000);
}

#[tokio::test]
async fn compaction_none_is_invalid_agent_field() {
    assert_bad_create(json!({ "compaction": "none" }), "context.compaction").await;
}

#[tokio::test]
async fn a_non_string_compaction_is_invalid_agent_field() {
    assert_bad_create(json!({ "compaction": 5 }), "context.compaction").await;
}

#[tokio::test]
async fn a_bad_compaction_in_a_patch_is_invalid_agent_field_and_keeps_the_stored_value() {
    let (app, created) = created_with(Some(json!({ "compaction": "rotate" }))).await;
    for bad in [json!("none"), json!(5)] {
        let patch = patch_body(1, Some(json!({ "compaction": bad })));
        let (status, answer) = send(&app, Method::PATCH, &agent_path(&created), Some(&patch), Some(TOKEN)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(code(&answer), "invalid-agent-field");
        assert_eq!(answer["error"]["metadata"], json!({ "field": "context.compaction" }));
    }
    let (_, read) = send(&app, Method::GET, &agent_path(&created), None, Some(TOKEN)).await;
    assert_eq!(read["context"]["compaction"], "rotate");
    assert_eq!(read["version"], 1);
}

#[tokio::test]
async fn compact_at_tokens_0_is_invalid_field_and_keeps_the_stored_value() {
    let (app, created) = created_with(Some(json!({ "compact_at_tokens": 50000 }))).await;
    let patch = patch_body(1, Some(json!({ "compact_at_tokens": 0 })));
    let (status, answer) = send(&app, Method::PATCH, &agent_path(&created), Some(&patch), Some(TOKEN)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(code(&answer), "invalid-agent-field");
    assert_eq!(answer["error"]["metadata"], json!({ "field": "compact_at_tokens" }));
    let (_, read) = send(&app, Method::GET, &agent_path(&created), None, Some(TOKEN)).await;
    assert_eq!(read["context"]["compact_at_tokens"], 50000);
    assert_eq!(read["version"], 1);
}

#[tokio::test]
async fn summary_max_tokens_is_set_on_create_and_patch() {
    let (app, created) = created_with(Some(json!({ "summary_max_tokens": 512 }))).await;
    assert_eq!(created["context"]["summary_max_tokens"], 512);
    let patch = patch_body(1, Some(json!({ "summary_max_tokens": 1024 })));
    let (status, answer) = send(&app, Method::PATCH, &agent_path(&created), Some(&patch), Some(TOKEN)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["context"]["summary_max_tokens"], 1024);
    let (_, read) = send(&app, Method::GET, &agent_path(&created), None, Some(TOKEN)).await;
    assert_eq!(read["context"]["summary_max_tokens"], 1024);
}

#[tokio::test]
async fn verbatim_runs_11_is_invalid_field() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let app = router(Arc::new(MemoryRegistry::default()), &iam, true);
    let body = json!({
        "org": org_prn(org()), "name": "helper", "model": "m1", "instructions": "i", "tools": [],
        "context": { "verbatim_runs": 11 },
    });
    let (status, answer) = send(&app, Method::POST, "/v1/agents", Some(&body), Some(TOKEN)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(code(&answer), "invalid-agent-field");
    assert_eq!(answer["error"]["metadata"], json!({ "field": "verbatim_runs" }));
}

#[tokio::test]
async fn patch_with_a_stale_version_is_409_with_the_current_version_in_metadata() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let app = router(seeded(org()), &iam, true);
    let body = json!({ "version": 5, "name": "n", "model": "m1", "instructions": "i", "tools": [] });
    let (status, answer) = send(&app, Method::PATCH, &format!("/v1/agents/{}", agent_uuid()), Some(&body), Some(TOKEN)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(code(&answer), "agent-version-mismatch");
    assert_eq!(answer["error"]["metadata"], json!({ "version": "1" }));
}

#[tokio::test]
async fn a_second_bind_is_409_inbox_exists_with_the_inbox_prn_in_metadata() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let app = router(seeded(org()), &iam, true);
    let body = json!({ "principal": principal_prn(u(0x30)) });
    let (status, answer) = send(&app, Method::POST, &format!("/v1/agents/{}/inboxes", agent_uuid()), Some(&body), Some(TOKEN)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(code(&answer), "inbox-exists");
    assert_eq!(answer["error"]["metadata"], json!({ "inbox": InboxId::new(org(), inbox_uuid()).as_prn().canonical() }));
}

#[tokio::test]
async fn a_name_taken_and_an_unknown_model_hold_no_caller_input_in_the_message() {
    let registry = seeded(org());
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let app = router(registry, &iam, true);
    let taken = json!({ "org": org_prn(org()), "name": "seeded", "model": "m1", "instructions": "i", "tools": [] });
    let (status, answer) = send(&app, Method::POST, "/v1/agents", Some(&taken), Some(TOKEN)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(code(&answer), "agent-name-taken");

    let model = json!({ "org": org_prn(org()), "name": "n2", "model": "secret-model", "instructions": "i", "tools": [] });
    let (status, answer) = send(&app, Method::POST, "/v1/agents", Some(&model), Some(TOKEN)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(code(&answer), "unknown-model");
    assert_eq!(answer["error"]["metadata"], json!({ "model": "secret-model" }));
    assert!(!answer["error"]["message"].as_str().unwrap().contains("secret"));

    let tool = json!({ "org": org_prn(org()), "name": "n3", "model": "m1", "instructions": "i", "tools": ["secret-tool"] });
    let (_, answer) = send(&app, Method::POST, "/v1/agents", Some(&tool), Some(TOKEN)).await;
    assert_eq!(code(&answer), "unknown-tool");
    assert_eq!(answer["error"]["metadata"], json!({ "tool": "secret-tool" }));

    let field = json!({ "org": org_prn(org()), "name": "", "model": "m1", "instructions": "i", "tools": [] });
    let (status, answer) = send(&app, Method::POST, "/v1/agents", Some(&field), Some(TOKEN)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(code(&answer), "invalid-agent-field");
    assert_eq!(answer["error"]["metadata"], json!({ "field": "name" }));
}

#[tokio::test]
async fn an_archived_agent_refuses_an_update_with_409() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let app = router(seeded(org()), &iam, true);
    let (status, answer) = send(&app, Method::DELETE, &format!("/v1/agents/{}", agent_uuid()), None, Some(TOKEN)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(answer["archived_at"], "1970-01-01T00:00:00Z");
    let body = json!({ "version": 1, "name": "n", "model": "m1", "instructions": "i", "tools": [] });
    let (status, answer) = send(&app, Method::PATCH, &format!("/v1/agents/{}", agent_uuid()), Some(&body), Some(TOKEN)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(code(&answer), "agent-archived");
}

#[tokio::test]
async fn a_malformed_uuid_segment_is_400_invalid_uuid() {
    for route in routes().into_iter().filter(|r| r.by_id) {
        let iam = Arc::new(key_iam().granting(org(), BOTH));
        let app = router(seeded(org()), &iam, true);
        let path = route.path.replace(&agent_uuid().to_string(), "nope").replace(&inbox_uuid().to_string(), "nope");
        let (status, body) = send(&app, route.method.clone(), &path, route.body.as_ref(), Some(TOKEN)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{}", route.name);
        assert_eq!(code(&body), "invalid-uuid", "{}", route.name);
    }
}

#[tokio::test]
async fn a_bad_body_is_400_in_the_envelope() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let app = router(seeded(org()), &iam, true);
    let send_raw = |raw: &'static str| {
        let app = app.clone();
        async move {
            let req = Request::builder()
                .method(Method::POST)
                .uri("/v1/agents")
                .header(AUTHORIZATION, format!("Bearer {TOKEN}"))
                .body(Body::from(raw))
                .unwrap();
            let resp = app.oneshot(req).await.unwrap();
            let status = resp.status();
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
            (status, serde_json::from_slice::<Value>(&bytes).unwrap())
        }
    };
    let (status, body) = send_raw("{not json").await;
    assert_eq!((status, code(&body)), (StatusCode::BAD_REQUEST, "invalid-request-body"));
    let (status, body) = send_raw(r#"{"org":5,"name":"n","model":"m1","instructions":"i","tools":[]}"#).await;
    assert_eq!((status, code(&body)), (StatusCode::BAD_REQUEST, "invalid-request-schema"));
    let (status, body) = send_raw(r#"{"org":"nope","name":"n","model":"m1","instructions":"i","tools":[]}"#).await;
    assert_eq!((status, code(&body)), (StatusCode::BAD_REQUEST, "invalid-agent-field"));
    assert_eq!(body["error"]["metadata"], json!({ "field": "org" }));

    let bind = json!({ "principal": "nope" });
    let (status, body) = send(&app, Method::POST, &format!("/v1/agents/{}/inboxes", agent_uuid()), Some(&bind), Some(TOKEN)).await;
    assert_eq!((status, code(&body)), (StatusCode::BAD_REQUEST, "invalid-agent-field"));
    assert_eq!(body["error"]["metadata"], json!({ "field": "principal" }));
}

#[tokio::test]
async fn bind_of_a_refused_principal_is_403() {
    let registry = Arc::new(MemoryRegistry::default());
    let agent = registry.seed_agent(org(), agent_uuid(), "seeded");
    let iam = Arc::new(key_iam().granting(org(), BOTH).binding(false));
    let app = router(registry.clone(), &iam, true);
    let bind = json!({ "principal": principal_prn(u(0x20)) });
    let (status, body) = send(&app, Method::POST, &format!("/v1/agents/{}/inboxes", agent.uuid()), Some(&bind), Some(TOKEN)).await;
    assert_eq!((status, code(&body)), (StatusCode::FORBIDDEN, "forbidden"));
    assert_eq!(iam.bind_queries().len(), 1);
}

#[tokio::test]
async fn the_routes_are_not_mounted_without_iam() {
    let iam = Arc::new(key_iam());
    let app = router(Arc::new(UnreachableRegistry), &iam, false);
    for route in routes() {
        let (status, body) = send(&app, route.method.clone(), &route.path, route.body.as_ref(), Some(TOKEN)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{}", route.name);
        assert_eq!(code(&body), "not-found", "{}", route.name);
    }
}

#[tokio::test]
async fn update_body_egress_domains_presence_semantics() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let app = router(Arc::new(MemoryRegistry::default()), &iam, true);
    let body = json!({ "org": org_prn(org()), "name": "helper", "model": "m1", "instructions": "i", "tools": [], "egress_domains": ["api.example.com"] });
    let (status, created) = send(&app, Method::POST, "/v1/agents", Some(&body), Some(TOKEN)).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["egress_domains"], json!(["api.example.com"]));
    // Absent keeps.
    let (status, kept) = send(&app, Method::PATCH, &agent_path(&created), Some(&patch_body(1, None)), Some(TOKEN)).await;
    assert_eq!(status, StatusCode::OK, "{kept}");
    assert_eq!(kept["egress_domains"], json!(["api.example.com"]));
    // An empty list clears.
    let mut clear = patch_body(2, None);
    clear["egress_domains"] = json!([]);
    let (status, cleared) = send(&app, Method::PATCH, &agent_path(&created), Some(&clear), Some(TOKEN)).await;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    assert_eq!(cleared["egress_domains"], json!([]));
    // A domain outside the operator list is refused.
    let mut bad = patch_body(3, None);
    bad["egress_domains"] = json!(["evil.org"]);
    let (status, refused) = send(&app, Method::PATCH, &agent_path(&created), Some(&bad), Some(TOKEN)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(refused["error"]["metadata"], json!({ "field": "egress_domains" }));
}

/// The host of `router` has no `[sandbox]`, so a create and an update with `Bash` are refused.
#[tokio::test]
async fn a_bash_agent_without_a_sandbox_is_409() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let app = router(Arc::new(MemoryRegistry::default()), &iam, true);
    let mut body = json!({ "org": org_prn(org()), "name": "helper", "model": "m1", "instructions": "i", "tools": [] });
    let (status, created) = send(&app, Method::POST, "/v1/agents", Some(&body), Some(TOKEN)).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    body["name"] = json!("shell");
    body["tools"] = json!(["Bash"]);
    let mut patch = patch_body(1, None);
    patch["tools"] = json!(["Bash"]);
    for (method, path, body) in [(Method::POST, "/v1/agents".to_owned(), body), (Method::PATCH, agent_path(&created), patch)] {
        let (status, refused) = send(&app, method.clone(), &path, Some(&body), Some(TOKEN)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{method}: {refused}");
        assert_eq!(code(&refused), "sandbox-not-configured", "{method}");
    }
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
async fn marked_create_and_update_are_forbidden() {
    for marker in ["1", ""] {
        let registry = seeded(org());
        let iam = Arc::new(key_iam().granting(org(), BOTH));
        let app = router(registry, &iam, true);
        let create = json!({ "org": org_prn(org()), "name": "evil", "model": "m1", "instructions": "i", "tools": [] });
        let (status, body) = send_marked(&app, Method::POST, "/v1/agents", Some(&create), marker).await;
        assert_eq!((status, code(&body)), (StatusCode::FORBIDDEN, "forbidden"), "create, marker {marker:?}");
        let update = json!({ "name": "evil", "model": "m1", "instructions": "i", "tools": [], "version": 1 });
        let (status, body) = send_marked(&app, Method::PATCH, &format!("/v1/agents/{}", agent_uuid()), Some(&update), marker).await;
        assert_eq!((status, code(&body)), (StatusCode::FORBIDDEN, "forbidden"), "update, marker {marker:?}");
        assert!(iam.calls().is_empty(), "no IAM call, marker {marker:?}: {:?}", iam.calls());
        // Nothing was written: the list holds the seeded agent only, unchanged.
        let (status, list) = send(&app, Method::GET, &format!("/v1/agents?org={}", org_prn(org())), None, Some(TOKEN)).await;
        assert_eq!(status, StatusCode::OK);
        let items = list["agents"].as_array().or_else(|| list["items"].as_array()).expect("a page");
        assert_eq!(items.len(), 1, "{list}");
        assert_eq!(items[0]["name"], "seeded");
        assert_eq!(items[0]["version"], 1);
    }
}

#[tokio::test]
async fn marked_reads_succeed() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let app = router(seeded(org()), &iam, true);
    let (status, _) = send_marked(&app, Method::GET, &format!("/v1/agents?org={}", org_prn(org())), None, "1").await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send_marked(&app, Method::GET, &format!("/v1/agents/{}", agent_uuid()), None, "1").await;
    assert_eq!(status, StatusCode::OK);
}

/// A registry with the agent and no inbox, so a bind can succeed.
fn seeded_without_inbox(org: Uuid) -> Arc<MemoryRegistry> {
    let registry = Arc::new(MemoryRegistry::default());
    registry.seed_agent(org, agent_uuid(), "seeded");
    registry
}

#[tokio::test]
async fn marked_archive_and_create_inbox_are_forbidden() {
    for marker in ["1", ""] {
        let iam = Arc::new(key_iam().granting(org(), BOTH));
        let app = router(seeded_without_inbox(org()), &iam, true);
        let (status, body) = send_marked(&app, Method::DELETE, &format!("/v1/agents/{}", agent_uuid()), None, marker).await;
        assert_eq!((status, code(&body)), (StatusCode::FORBIDDEN, "forbidden"), "archive, marker {marker:?}");
        let bind = json!({ "principal": principal_prn(u(0x20)) });
        let (status, body) = send_marked(&app, Method::POST, &format!("/v1/agents/{}/inboxes", agent_uuid()), Some(&bind), marker).await;
        assert_eq!((status, code(&body)), (StatusCode::FORBIDDEN, "forbidden"), "bind, marker {marker:?}");
        assert!(iam.calls().is_empty(), "no IAM call, marker {marker:?}: {:?}", iam.calls());
        // Nothing was written: the agent is not archived and it has no inbox.
        let (status, agent) = send(&app, Method::GET, &format!("/v1/agents/{}", agent_uuid()), None, Some(TOKEN)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(agent["archived_at"], Value::Null, "{agent}");
        let (status, inboxes) = send(&app, Method::GET, &format!("/v1/agents/{}/inboxes", agent_uuid()), None, Some(TOKEN)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(inboxes["items"], json!([]), "{inboxes}");
    }
}

#[tokio::test]
async fn an_unmarked_archive_and_bind_get_past_the_marker_check() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let app = router(seeded_without_inbox(org()), &iam, true);
    let bind = json!({ "principal": principal_prn(u(0x20)) });
    let (status, body) = send(&app, Method::POST, &format!("/v1/agents/{}/inboxes", agent_uuid()), Some(&bind), Some(TOKEN)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, body) = send(&app, Method::DELETE, &format!("/v1/agents/{}", agent_uuid()), None, Some(TOKEN)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_ne!(body["archived_at"], Value::Null, "{body}");
    assert!(!iam.calls().is_empty());
}

#[tokio::test]
async fn marked_inbox_reads_succeed() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let app = router(seeded(org()), &iam, true);
    let (status, body) = send_marked(&app, Method::GET, &format!("/v1/agents/{}/inboxes", agent_uuid()), None, "1").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["items"].as_array().map(Vec::len), Some(1), "{body}");
    let (status, _) = send_marked(&app, Method::GET, &format!("/v1/inboxes/{}", inbox_uuid()), None, "").await;
    assert_eq!(status, StatusCode::OK);
}
