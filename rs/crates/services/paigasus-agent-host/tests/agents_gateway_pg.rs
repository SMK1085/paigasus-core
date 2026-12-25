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
use paigasus_agent_host::adapters::helikon::capabilities::HelikonCapabilities;
use paigasus_agent_host::adapters::helikon::model_catalog::ModelCatalog;
use paigasus_agent_host::adapters::helikon::model_registry::{ModelRegistry, SharedModel};
use paigasus_agent_host::adapters::helikon::scripted::ScriptedModel;
use paigasus_agent_host::adapters::http::{AppState, app_router};
use paigasus_agent_host::adapters::iam::AvailableProvider;
use paigasus_agent_host::adapters::id::MintIds;
use paigasus_agent_host::adapters::memory_commit::MemoryCommit;
use paigasus_agent_host::adapters::persistence::agent_registry::PgAgentRegistry;
use paigasus_agent_host::adapters::persistence::memory::PgMemoryStore;
use paigasus_agent_host::application::agents::AgentAdmin;
use paigasus_agent_host::application::agents::model_admission::ModelAdmission;
use paigasus_agent_host_core::ids::{AgentId, InboxId, PrincipalId};
use paigasus_agent_host_core::ports::{AgentRegistry, RunCapabilities};
use paigasus_agent_host_core::registry::{AgentFields, AgentRecord, AgentWrite, FieldsCheck, GatewayModels, InboxRecord, Page, PageRequest, RegistryError, ServedModels};
use paigasus_iam_core::model_registry::ApiSupport;
use sea_orm::{ConnectionTrait, DatabaseConnection};
use serde_json::{Value, json};
use support::inbox::migrated_postgres;
use support::stub_iam::{StubIam, TOKEN, available, catalog_gateway, org_prn};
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
    let admin = AgentAdmin::new(
        Arc::new(PgAgentRegistry::new(db.clone())),
        Arc::new(Capabilities),
        iam,
        // Random ids: two routers on one database must not make the same id.
        Arc::new(MintIds),
        gateway,
    );
    router_of(db, admin)
}

/// The router of the agent API with the live model catalog of org A (SMA-986). IAM lists `fast`
/// (Anthropic), `gpt-4o` (OpenAI) and `reasoner` (OpenAI, Responses API only). With `refresh`, the
/// catalog has read the list once.
async fn catalog_router(db: &DatabaseConnection, dir: &std::path::Path, refresh: bool) -> Router {
    catalog_router_and_registry(db, dir, refresh).await.0
}

/// [`catalog_router`], and the model registry that the catalog fills.
async fn catalog_router_and_registry(db: &DatabaseConnection, dir: &std::path::Path, refresh: bool) -> (Router, Arc<ModelRegistry>) {
    catalog_router_over(db, dir, refresh, ModelRegistry::default()).await
}

/// [`catalog_router_and_registry`] over `registry`, which can hold a fixed model.
async fn catalog_router_over(db: &DatabaseConnection, dir: &std::path::Path, refresh: bool, registry: ModelRegistry) -> (Router, Arc<ModelRegistry>) {
    let mut reasoner = available("reasoner", AvailableProvider::OpenAi);
    reasoner.api_support = Some(ApiSupport::Responses);
    let models = vec![available("fast", AvailableProvider::Anthropic), available("gpt-4o", AvailableProvider::OpenAi), reasoner];
    let iam = Arc::new(StubIam::api_key(Uuid::from_u128(0x10)).with_catalog(org_a(), models));
    let registry = Arc::new(registry);
    let catalog = Arc::new(ModelCatalog::new(iam.clone(), Arc::clone(&registry), &catalog_gateway(dir)).expect("build the catalog"));
    if refresh {
        catalog.refresh_once().await.expect("the first list");
    }
    let admin = AgentAdmin::new(
        Arc::new(PgAgentRegistry::new(db.clone())),
        Arc::new(HelikonCapabilities::new(Arc::clone(&registry))),
        iam,
        Arc::new(MintIds),
        GatewayModels::from_served(Arc::clone(&catalog) as Arc<dyn ServedModels>),
    )
    .with_catalog(catalog);
    (router_of(db, admin), registry)
}

fn router_of(db: &DatabaseConnection, admin: AgentAdmin) -> Router {
    let admin = Arc::new(admin);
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

/// The `model` and the `version` of the agent `id`.
async fn model_of(db: &DatabaseConnection, id: Uuid) -> (String, i64) {
    let sql = format!("SELECT model, version FROM agent WHERE id = '{id}'");
    let row = db
        .query_one_raw(sea_orm::Statement::from_string(sea_orm::DatabaseBackend::Postgres, sql))
        .await
        .expect("query the agent")
        .expect("the agent row");
    (row.try_get("", "model").expect("model"), row.try_get("", "version").expect("version"))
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

/// SMA-996: an agent can use a model of the OpenAI family that supports Chat Completions.
#[tokio::test]
async fn create_agent_with_an_openai_model_is_accepted() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let app = catalog_router(&db, dir.path(), true).await;
    let (status, body, _) = create(&app, org_a(), "openai", "gpt-4o").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(agents_of(&db, org_a()).await, 1);
}

/// SMA-996 D9: agents use Chat Completions, so a write on a model that supports only the
/// Responses API is refused with `model-api-unsupported`.
#[tokio::test]
async fn create_and_update_agent_with_a_responses_only_model_give_model_api_unsupported() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let app = catalog_router(&db, dir.path(), true).await;
    let assert_unsupported = |status: StatusCode, body: &Value, what: &str| {
        assert_eq!((status, code(body)), (StatusCode::BAD_REQUEST, "model-api-unsupported"), "{what}: {body}");
        assert_eq!(body["error"]["metadata"], json!({ "model": "reasoner", "api_support": "responses" }), "{what}: {body}");
    };
    let (status, body, _) = create(&app, org_a(), "responses", "reasoner").await;
    assert_unsupported(status, &body, "create");
    assert_eq!(agents_of(&db, org_a()).await, 0, "the refused create writes nothing");

    let (status, body, id) = create(&app, org_a(), "own", "fast").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id = id.expect("id");
    let (status, body) = update(&app, id, 1, "own", "reasoner").await;
    assert_unsupported(status, &body, "update");
    assert_eq!(model_of(&db, id).await, ("fast".to_owned(), 1), "a refused update changes nothing");
}

/// SMA-986 C13: the gateway key fixes the org of the host. An agent of another org on a catalog
/// model gets the existing `unknown-model` refusal.
#[tokio::test]
async fn create_agent_in_another_org_is_refused_with_unknown_model() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let app = catalog_router(&db, dir.path(), true).await;
    let (status, body, _) = create(&app, org_b(), "other", "fast").await;
    assert_eq!((status, code(&body)), (StatusCode::BAD_REQUEST, "unknown-model"), "{body}");
    assert_eq!(agents_of(&db, org_b()).await, 0);
    assert_eq!(create(&app, org_a(), "own", "fast").await.0, StatusCode::CREATED, "the host org is accepted");
}

/// SMA-986 C13: the run refuses every model of an agent outside the host org once the catalog is
/// ready, a fixed model too. So admission refuses a fixed model (the test model `scripted`) in
/// another org with `unknown-model`, as for a catalog model. Before the first list, the run does
/// not check the org, so admission accepts the fixed model in any org.
#[tokio::test]
async fn create_agent_on_a_fixed_model_in_another_org_is_refused_with_unknown_model() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let fixed = || {
        let mut registry = ModelRegistry::default();
        registry.register("scripted", SharedModel::new(ScriptedModel::new(vec![])));
        registry
    };
    let (app, _) = catalog_router_over(&db, dir.path(), true, fixed()).await;
    let (status, body, _) = create(&app, org_b(), "other", "scripted").await;
    assert_eq!((status, code(&body)), (StatusCode::BAD_REQUEST, "unknown-model"), "{body}");
    assert_eq!(agents_of(&db, org_b()).await, 0, "the refused create writes nothing");
    assert_eq!(create(&app, org_a(), "own", "scripted").await.0, StatusCode::CREATED, "the host org is accepted");

    let (early, _) = catalog_router_over(&db, dir.path(), false, fixed()).await;
    assert_eq!(create(&early, org_b(), "early", "scripted").await.0, StatusCode::CREATED, "no list yet: no org check");
}

/// SMA-986 C13: before the first list, the host cannot say which models it serves, so a create
/// is refused with `model-registry-unavailable` (503), not with `unknown-model`.
#[tokio::test]
async fn create_agent_before_the_first_list_is_refused_with_model_registry_unavailable() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let app = catalog_router(&db, dir.path(), false).await;
    let (status, body, _) = create(&app, org_a(), "early", "fast").await;
    assert_eq!((status, code(&body)), (StatusCode::SERVICE_UNAVAILABLE, "model-registry-unavailable"), "{body}");
}

/// A refresh publishes the served names before the registry limits. A create in that time is
/// refused with `model-registry-unavailable`, because the policy check has no limits to bound the
/// summary tokens. Once the registry holds the limits, the create is accepted.
#[tokio::test]
async fn create_agent_on_a_served_model_without_limits_is_refused_with_model_registry_unavailable() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let (app, registry) = catalog_router_and_registry(&db, dir.path(), true).await;
    let limits = registry.limits("fast").expect("the first list sets the limits");
    let model = registry.model("fast").expect("the first list registers the model");
    // The state between the two writes of a refresh: the name is served, the registry is empty.
    registry.replace(std::collections::HashMap::new());
    let (status, body, _) = create(&app, org_a(), "window", "fast").await;
    assert_eq!((status, code(&body)), (StatusCode::SERVICE_UNAVAILABLE, "model-registry-unavailable"), "{body}");
    registry.replace(std::collections::HashMap::from([("fast".to_owned(), (model, limits))]));
    assert_eq!(create(&app, org_a(), "window", "fast").await.0, StatusCode::CREATED);
}

/// A Postgres registry whose `update` empties the model registry before it writes. This is a
/// catalog refresh that runs while the update waits for the row lock, after admission.
struct RefreshDuringUpdate {
    inner: PgAgentRegistry,
    models: Arc<ModelRegistry>,
}

#[async_trait::async_trait]
impl AgentRegistry for RefreshDuringUpdate {
    async fn create(&self, id: &AgentId, fields: &AgentFields, gateway: Option<&GatewayModels>) -> Result<AgentRecord, RegistryError> {
        self.inner.create(id, fields, gateway).await
    }

    async fn get(&self, id: Uuid) -> Result<Option<AgentRecord>, RegistryError> {
        self.inner.get(id).await
    }

    async fn list(&self, org: Uuid, include_archived: bool, page: PageRequest) -> Result<Page<AgentRecord>, RegistryError> {
        self.inner.list(org, include_archived, page).await
    }

    async fn update(&self, id: &AgentId, version: u64, write: &AgentWrite, gateway: Option<&GatewayModels>, check: FieldsCheck<'_>) -> Result<AgentRecord, RegistryError> {
        self.models.replace(std::collections::HashMap::new());
        self.inner.update(id, version, write, gateway, check).await
    }

    async fn gateway_org_taken(&self, org: Uuid, gateway: &GatewayModels) -> Result<bool, RegistryError> {
        self.inner.gateway_org_taken(org, gateway).await
    }

    async fn archive(&self, id: &AgentId) -> Result<AgentRecord, RegistryError> {
        self.inner.archive(id).await
    }

    async fn create_inbox(&self, id: &InboxId, agent: &AgentId, principal: &PrincipalId) -> Result<InboxRecord, RegistryError> {
        self.inner.create_inbox(id, agent, principal).await
    }

    async fn get_inbox(&self, id: Uuid) -> Result<Option<InboxRecord>, RegistryError> {
        self.inner.get_inbox(id).await
    }

    async fn list_inboxes(&self, agent: &AgentId, page: PageRequest) -> Result<Page<InboxRecord>, RegistryError> {
        self.inner.list_inboxes(agent, page).await
    }
}

/// CodeRabbit round 3: the policy rule of an update uses the limits that admission read. A
/// catalog refresh after admission can leave the model with no limits in the registry. A second
/// read would then skip the bound of the summary tokens, and the update would store a
/// `summary_max_tokens` above the output limit of the model (16000 for `fast`).
#[tokio::test]
async fn an_update_keeps_the_summary_bound_when_a_refresh_drops_the_limits_after_admission() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let iam = Arc::new(StubIam::api_key(Uuid::from_u128(0x10)).with_catalog(org_a(), vec![available("fast", AvailableProvider::Anthropic)]));
    let models = Arc::new(ModelRegistry::default());
    let catalog = Arc::new(ModelCatalog::new(iam.clone(), Arc::clone(&models), &catalog_gateway(dir.path())).expect("build the catalog"));
    catalog.refresh_once().await.expect("the first list");
    let admin = AgentAdmin::new(
        Arc::new(RefreshDuringUpdate {
            inner: PgAgentRegistry::new(db.clone()),
            models: Arc::clone(&models),
        }),
        Arc::new(HelikonCapabilities::new(Arc::clone(&models))),
        iam,
        Arc::new(MintIds),
        GatewayModels::from_served(Arc::clone(&catalog) as Arc<dyn ServedModels>),
    )
    .with_catalog(Arc::clone(&catalog) as Arc<dyn ModelAdmission>);
    let app = router_of(&db, admin);
    let (status, body, id) = create(&app, org_a(), "bound", "fast").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id = id.expect("id");
    let too_large = json!({
        "name": "bound", "model": "fast", "instructions": "Be brief.", "tools": ["memory"], "version": 1,
        "context": { "compaction": "summarize", "summary_max_tokens": 20_000 },
    });
    let (status, body) = send(&app, Method::PATCH, &format!("/v1/agents/{id}"), Some(&too_large)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["metadata"]["field"], "summary_max_tokens", "{body}");
    let stored = support::scalar_i64(&db, &format!("SELECT summary_max_tokens::bigint AS n FROM agent WHERE id = '{id}'")).await;
    assert!(stored <= 16_000, "the refused update stored {stored}");
    // Positive control: a bound under the limit of admission is accepted in the same window.
    catalog.refresh_once().await.expect("the limits come back");
    let within = json!({
        "name": "bound", "model": "fast", "instructions": "Be brief.", "tools": ["memory"], "version": 1,
        "context": { "compaction": "summarize", "summary_max_tokens": 8_000 },
    });
    let (status, body) = send(&app, Method::PATCH, &format!("/v1/agents/{id}"), Some(&within)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}
