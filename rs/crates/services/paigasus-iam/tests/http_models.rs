// SPDX-License-Identifier: Apache-2.0

//! The model registry HTTP routes (SMA-986 Task 13, spec C18): the JSON twin of `grpc_models.rs`.
//! Docker-gated. The tests cover each owner level, a name with a slash, A1 (no secret and no
//! sealed blob in a response, an error or a log) and the capability.

mod support;

use std::fmt::Write as _;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use base64::Engine as _;
use paigasus_iam::adapters::grpc;
use paigasus_iam::adapters::http::{AppState, router, traced_app_routes};
use paigasus_iam_core::PrincipalId;
use paigasus_kernel::Prn;
use paigasus_proto::paigasus::iam::v1 as pb;
use paigasus_proto::paigasus::iam::v1::model_service_client::ModelServiceClient;
use serde_json::{Value, json};
use support::model_reseal::{NEW_PK, NEW_SK, OLD_SK, Sealed, new_key_id, old_key_id, ring};
use support::{MockIdp, send};
use tempfile::TempDir;

const SECRET: &str = "sk-ant-TOPSECRET-0123456789-WXYZ";
// RFC 7748 section 6.1 public key (Alice).
const PK1: [u8; 32] = [
    0x85, 0x20, 0xf0, 0x09, 0x89, 0x30, 0xa7, 0x54, 0x74, 0x8b, 0x7d, 0xdc, 0xb4, 0x3e, 0xf7, 0x5a, 0x0d, 0xbf, 0x3a, 0x0d, 0x26, 0x38, 0x1a, 0xf4, 0xeb, 0xa4, 0xa9, 0x8e, 0xaa, 0x9b, 0x4e, 0x6a,
];

struct Env {
    _node: support::TestPostgres,
    _dir: TempDir,
    app: Router,
    state: AppState,
    idp: MockIdp,
    admin: String,
    admin_prn: String,
    org: String,
}

async fn setup(with_key: bool) -> Option<Env> {
    let (node, db) = support::start_migrated_postgres().await?;
    let dir = TempDir::new().expect("tempdir");
    let idp = support::start_mock_idp().await;
    let mut cfg = support::test_config(&idp);
    if with_key {
        let path = dir.path().join("model.pub");
        std::fs::write(&path, PK1).unwrap();
        cfg.model_credentials.recipient_public_key_file = Some(path);
    }
    let state = AppState::new(db, &cfg).await.expect("AppState::new").with_models(&cfg.model_credentials, &cfg.models);
    let app = router(state.clone());
    let admin = idp.bearer("model-admin", Some("model-admin@example.com"), "paigasus", 3600);
    let admin_prn = support::provision_platform_admin(&state, &admin).await;
    let out = state
        .orgs
        .create(&PrincipalId::from_prn(Prn::parse(&admin_prn).unwrap()), "acme", "Acme")
        .await
        .expect("create the organization");
    let org = out.organization.id.uuid().to_string();
    Some(Env {
        _node: node,
        _dir: dir,
        app,
        state,
        idp,
        admin,
        admin_prn,
        org,
    })
}

impl Env {
    fn actor(&self) -> PrincipalId {
        PrincipalId::from_prn(Prn::parse(&self.admin_prn).unwrap())
    }

    /// `(level, id)` for the organization, a new team and a new project of it.
    async fn levels(&self) -> Vec<(&'static str, String)> {
        let org = uuid::Uuid::parse_str(&self.org).unwrap();
        let team = self.state.teams.create(org, "core", "Core", &self.actor()).await.expect("team");
        let project = self.state.projects.create(team.node.id.uuid(), "app", "App", &self.actor()).await.expect("project");
        vec![
            ("organizations", self.org.clone()),
            ("teams", team.node.id.uuid().to_string()),
            ("projects", project.node.id.uuid().to_string()),
        ]
    }

    async fn call(&self, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
        send(&self.app, method, uri, body, Some(&self.admin)).await
    }
}

fn cred_body(secret: Option<&str>) -> Value {
    let mut body = json!({"provider": "anthropic", "state": "active"});
    if let Some(secret) = secret {
        body["secret"] = json!(secret);
    }
    body
}

fn model_body(credential_id: &str) -> Value {
    json!({"credential_id": credential_id, "vendor_model": "claude-test", "state": "active", "max_output_tokens": 1024, "context_window_tokens": 8192})
}

const CREDENTIAL_KEYS: [&str; 11] = [
    "base_url",
    "created_at",
    "generation",
    "id",
    "name",
    "provider",
    "scope_prn",
    "secret_hint",
    "source_kind",
    "state",
    "updated_at",
];

fn keys(v: &Value) -> Vec<&str> {
    let mut keys: Vec<&str> = v.as_object().expect("an object").keys().map(String::as_str).collect();
    keys.sort_unstable();
    keys
}

#[tokio::test]
async fn put_list_delete_round_trip_at_each_level() {
    let Some(env) = setup(true).await else { return };
    for (level, id) in env.levels().await {
        let base = format!("/v1/{level}/{id}");
        let (status, put) = env.call("PUT", &format!("{base}/model-credentials/main"), Some(cred_body(Some(SECRET)))).await;
        assert_eq!(status, StatusCode::OK, "{level}: {put}");
        assert_eq!(put["created"], true);
        assert_eq!(put["credential"]["secret_hint"], "WXYZ");
        let cred_id = put["credential"]["id"].as_str().unwrap().to_owned();

        let (status, list) = env.call("GET", &format!("{base}/model-credentials"), None).await;
        assert_eq!(status, StatusCode::OK, "{level}: {list}");
        assert_eq!(list["credentials"].as_array().unwrap().len(), 1);

        let (status, model) = env.call("PUT", &format!("{base}/models/claude"), Some(model_body(&cred_id))).await;
        assert_eq!(status, StatusCode::OK, "{level}: {model}");
        assert_eq!(model["model"]["name"], "claude");
        assert_eq!(model["model"]["prices"]["input"], Value::Null, "an absent price stays absent");
        let (_, models) = env.call("GET", &format!("{base}/models"), None).await;
        assert_eq!(models["models"].as_array().unwrap().len(), 1);
        let (status, available) = env.call("GET", &format!("{base}/available-models"), None).await;
        assert_eq!(status, StatusCode::OK, "{level}: {available}");
        assert_eq!(available["models"].as_array().unwrap().len(), 1, "{level}: {available}");

        let (status, del) = env.call("DELETE", &format!("{base}/models/claude"), None).await;
        assert_eq!((status, &del["deleted"]), (StatusCode::OK, &json!(true)), "{level}: {del}");
        let (status, del) = env.call("DELETE", &format!("{base}/model-credentials/main"), None).await;
        assert_eq!((status, &del["deleted"]), (StatusCode::OK, &json!(true)), "{level}: {del}");
        let (_, list) = env.call("GET", &format!("{base}/model-credentials"), None).await;
        assert!(list["credentials"].as_array().unwrap().is_empty());
    }
}

#[tokio::test]
async fn a_name_with_a_slash_round_trips_percent_encoded() {
    let Some(env) = setup(true).await else { return };
    let base = format!("/v1/organizations/{}", env.org);
    let (_, put) = env.call("PUT", &format!("{base}/model-credentials/main"), Some(cred_body(Some(SECRET)))).await;
    let cred_id = put["credential"]["id"].as_str().unwrap().to_owned();
    let (status, model) = env.call("PUT", &format!("{base}/models/openai%2Fgpt-4o"), Some(model_body(&cred_id))).await;
    assert_eq!(status, StatusCode::OK, "{model}");
    assert_eq!(model["model"]["name"], "openai/gpt-4o");
    let (status, model) = env.call("PUT", &format!("{base}/models/claude%3Alatest"), Some(model_body(&cred_id))).await;
    assert_eq!((status, model["model"]["name"].as_str()), (StatusCode::OK, Some("claude:latest")), "{model}");
    let (_, models) = env.call("GET", &format!("{base}/models"), None).await;
    let mut names: Vec<&str> = models["models"].as_array().unwrap().iter().map(|m| m["name"].as_str().unwrap()).collect();
    names.sort_unstable();
    assert_eq!(names, ["claude:latest", "openai/gpt-4o"]);
    let (status, del) = env.call("DELETE", &format!("{base}/models/openai%2Fgpt-4o"), None).await;
    assert_eq!((status, &del["deleted"]), (StatusCode::OK, &json!(true)));
}

#[tokio::test]
async fn the_list_response_has_no_secret_field() {
    let Some(env) = setup(true).await else { return };
    let base = format!("/v1/organizations/{}", env.org);
    let (status, put) = env.call("PUT", &format!("{base}/model-credentials/main"), Some(cred_body(Some(SECRET)))).await;
    assert_eq!(status, StatusCode::OK, "{put}");
    let (_, list) = env.call("GET", &format!("{base}/model-credentials"), None).await;
    for credential in list["credentials"].as_array().unwrap() {
        assert_eq!(keys(credential), CREDENTIAL_KEYS);
    }
    assert_eq!(keys(&put["credential"]), CREDENTIAL_KEYS);

    // The sealed blob, as the gateway reads it, in base64. No other response holds it.
    let (status, routes) = env.call("GET", &format!("{base}/model-routes"), None).await;
    assert_eq!(status, StatusCode::OK, "{routes}");
    let blob_text = routes["credentials"][0]["sealed"]["blob"].as_str().expect("an active credential carries its blob");
    let blob = base64::engine::general_purpose::STANDARD.decode(blob_text).expect("base64");
    assert_eq!(blob[0], 1, "blob version");
    assert!(!String::from_utf8_lossy(&blob).contains(SECRET));
    for body in [put.to_string(), list.to_string(), routes.to_string()] {
        assert!(!body.contains(SECRET), "no clear key in a response");
    }
    for body in [put.to_string(), list.to_string()] {
        assert!(!body.contains(blob_text), "no sealed blob in a put or a list");
        assert!(!body.contains(&blob_text[..16]), "no part of the sealed blob");
    }
}

/// A disabled model stays in the route set, where it shadows the lower levels. The route JSON
/// carries its state, as the gRPC `RouteModel` does.
#[tokio::test]
async fn the_routes_carry_the_state_of_each_model() {
    let Some(env) = setup(true).await else { return };
    let base = format!("/v1/organizations/{}", env.org);
    let (_, put) = env.call("PUT", &format!("{base}/model-credentials/main"), Some(cred_body(Some(SECRET)))).await;
    let cred_id = put["credential"]["id"].as_str().unwrap().to_owned();
    let (status, model) = env.call("PUT", &format!("{base}/models/on"), Some(model_body(&cred_id))).await;
    assert_eq!(status, StatusCode::OK, "{model}");
    let mut off = model_body(&cred_id);
    off["state"] = json!("disabled");
    let (status, model) = env.call("PUT", &format!("{base}/models/off"), Some(off)).await;
    assert_eq!(status, StatusCode::OK, "{model}");
    let (status, routes) = env.call("GET", &format!("{base}/model-routes"), None).await;
    assert_eq!(status, StatusCode::OK, "{routes}");
    let mut states: Vec<(&str, &str)> = routes["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| (m["name"].as_str().unwrap(), m["state"].as_str().unwrap()))
        .collect();
    states.sort_unstable();
    assert_eq!(states, [("off", "disabled"), ("on", "active")], "{routes}");
}

#[tokio::test]
async fn an_error_has_the_registry_code() {
    let Some(env) = setup(true).await else { return };
    let base = format!("/v1/organizations/{}", env.org);
    let (_, put) = env.call("PUT", &format!("{base}/model-credentials/main"), Some(cred_body(Some(SECRET)))).await;
    let cred_id = put["credential"]["id"].as_str().unwrap().to_owned();
    for name in ["alpha", "beta"] {
        let (status, _) = env.call("PUT", &format!("{base}/models/{name}"), Some(model_body(&cred_id))).await;
        assert_eq!(status, StatusCode::OK);
    }
    let (status, body) = env.call("DELETE", &format!("{base}/model-credentials/main"), None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "model-credential-in-use");
    let mut names: Vec<&str> = body["error"]["models"].as_array().expect("the model names").iter().map(|m| m.as_str().unwrap()).collect();
    names.sort_unstable();
    assert_eq!(names, ["alpha", "beta"]);
    assert!(!body["error"]["message"].as_str().unwrap().contains("alpha"), "the message holds no model name");
}

#[tokio::test]
async fn a_rename_by_id_and_a_secret_replace_work() {
    let Some(env) = setup(true).await else { return };
    let base = format!("/v1/organizations/{}", env.org);
    let (_, put) = env.call("PUT", &format!("{base}/model-credentials/main"), Some(cred_body(Some(SECRET)))).await;
    let id = put["credential"]["id"].as_str().unwrap().to_owned();
    let mut rename = cred_body(None);
    rename["id"] = json!(id);
    let (status, renamed) = env.call("PUT", &format!("{base}/model-credentials/primary"), Some(rename)).await;
    assert_eq!(status, StatusCode::OK, "{renamed}");
    assert_eq!(
        (renamed["created"].clone(), renamed["credential"]["name"].clone(), renamed["credential"]["id"].clone()),
        (json!(false), json!("primary"), json!(id))
    );
    let (status, replaced) = env
        .call("PUT", &format!("{base}/model-credentials/primary/secret"), Some(json!({"secret": "sk-ant-NEWSECRET-9999-ABCD"})))
        .await;
    assert_eq!(status, StatusCode::OK, "{replaced}");
    assert_eq!(replaced["credential"]["secret_hint"], "ABCD");
    assert_eq!(replaced["credential"]["generation"], 2);
    assert!(!replaced.to_string().contains("NEWSECRET"));
}

#[tokio::test]
async fn the_routes_answer_capability_disabled_without_the_key_file() {
    let Some(env) = setup(false).await else { return };
    assert!(!env.state.capabilities.models);
    let base = format!("/v1/organizations/{}", env.org);
    for (method, uri, body) in [
        ("PUT", format!("{base}/model-credentials/main"), Some(cred_body(Some(SECRET)))),
        ("GET", format!("{base}/model-credentials"), None),
        ("GET", format!("{base}/models"), None),
        ("GET", format!("{base}/model-routes"), None),
        ("GET", format!("{base}/scope-model-routes"), None),
        ("GET", format!("{base}/route-credentials/00000000-0000-0000-0000-000000000005"), None),
        ("GET", format!("{base}/model-grants/given"), None),
        ("GET", "/v1/model-credentials/reseal-candidates".to_owned(), None),
        (
            "PUT",
            "/v1/model-credentials/00000000-0000-0000-0000-000000000005/sealed-secret".to_owned(),
            Some(json!({"scope_prn": "", "expected_generation": 1, "expected_key_id": "", "sealed_blob": ""})),
        ),
    ] {
        let (status, body) = env.call(method, &uri, body).await;
        assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{uri}: {body}");
        assert_eq!(body["error"]["code"], "capability-disabled");
        assert_eq!(body["error"]["capability"], "iam.models");
        assert!(!body.to_string().contains(SECRET));
    }
}

#[tokio::test]
async fn a_refused_body_does_not_echo_the_secret() {
    let Some(env) = setup(true).await else { return };
    let base = format!("/v1/organizations/{}", env.org);
    // A wrong type for another field, and an unknown field, both with the secret in the body.
    for body in [
        json!({"provider": 7, "state": "active", "secret": SECRET}),
        json!({"provider": "anthropic", "state": "active", "secret": SECRET, "extra": 1}),
    ] {
        let (status, answer) = env.call("PUT", &format!("{base}/model-credentials/main"), Some(body)).await;
        assert!(status.is_client_error(), "{status} {answer}");
        assert!(!answer.to_string().contains(SECRET));
    }
    let (_, list) = env.call("GET", &format!("{base}/model-credentials"), None).await;
    assert!(list["credentials"].as_array().unwrap().is_empty(), "nothing was stored");
}

/// A `tracing` subscriber that keeps every event, with its field values, as text.
///
/// This test does not use `paigasus_logging::test_support` on purpose. That helper captures the
/// formatted log lines, and a span adds its fields to a line only when an event occurs in it. This
/// subscriber records the fields of each span when the span starts and when it records a value,
/// also when the span emits no event. So the no-secret check also covers the span fields.
#[derive(Clone, Default)]
struct Capture(Arc<Mutex<String>>);

struct FieldWriter<'a>(&'a mut String);

impl tracing::field::Visit for FieldWriter<'_> {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        let _ = write!(self.0, "{}={value:?} ", field.name());
    }
}

impl tracing::Subscriber for Capture {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, attrs: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        let mut text = String::new();
        attrs.record(&mut FieldWriter(&mut text));
        self.0.lock().unwrap().push_str(&text);
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, values: &tracing::span::Record<'_>) {
        let mut text = String::new();
        values.record(&mut FieldWriter(&mut text));
        self.0.lock().unwrap().push_str(&text);
    }
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        let mut text = String::new();
        event.record(&mut FieldWriter(&mut text));
        let mut log = self.0.lock().unwrap();
        log.push_str(&text);
        log.push('\n');
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

/// The production layers (`TraceLayer` and the timeout) log no request body and no `secret` field.
#[tokio::test(flavor = "current_thread")]
async fn no_log_line_holds_the_secret_of_a_request_body() {
    let Some(env) = setup(true).await else { return };
    let app = traced_app_routes(env.state.clone(), Duration::from_secs(10));
    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());
    let base = format!("/v1/organizations/{}", env.org);
    let (status, _) = send(&app, "PUT", &format!("{base}/model-credentials/main"), Some(cred_body(Some(SECRET))), Some(&env.admin)).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(&app, "PUT", &format!("{base}/model-credentials/main/secret"), Some(json!({"secret": SECRET})), Some(&env.admin)).await;
    assert_eq!(status, StatusCode::OK);
    // A refused body and a failing call log too.
    let _ = send(&app, "PUT", &format!("{base}/model-credentials/main"), Some(json!({"provider": 7, "secret": SECRET})), Some(&env.admin)).await;
    let log = capture.0.lock().unwrap().clone();
    assert!(!log.is_empty(), "the capture saw the request events");
    assert!(!log.contains(SECRET), "a log line holds the clear key: {log}");
    assert!(!log.contains("TOPSECRET"));
}

#[tokio::test]
async fn grants_of_a_model_and_of_a_grantee_round_trip() {
    let Some(env) = setup(true).await else { return };
    let levels = env.levels().await;
    let (_, team) = levels[1].clone();
    let (_, project) = levels[2].clone();
    let base = format!("/v1/organizations/{}", env.org);
    let (_, put) = env.call("PUT", &format!("{base}/model-credentials/main"), Some(cred_body(Some(SECRET)))).await;
    let cred_id = put["credential"]["id"].as_str().unwrap().to_owned();
    let (_, model) = env.call("PUT", &format!("{base}/models/claude"), Some(model_body(&cred_id))).await;
    let model_id = model["model"]["id"].as_str().unwrap().to_owned();

    for (level, id) in [("teams", &team), ("projects", &project)] {
        let (status, grant) = env.call("PUT", &format!("/v1/models/{model_id}/grants/{level}/{id}"), None).await;
        assert_eq!(status, StatusCode::OK, "{level}: {grant}");
        assert_eq!(grant["created"], true);
        let (_, by_grantee) = env.call("GET", &format!("/v1/{level}/{id}/model-grants"), None).await;
        assert_eq!(by_grantee["grants"].as_array().unwrap().len(), 1, "{level}");
    }
    let (_, by_model) = env.call("GET", &format!("/v1/models/{model_id}/grants"), None).await;
    assert_eq!(by_model["grants"].as_array().unwrap().len(), 2);
    let (status, del) = env.call("DELETE", &format!("/v1/models/{model_id}/grants/teams/{team}"), None).await;
    assert_eq!((status, &del["deleted"]), (StatusCode::OK, &json!(true)), "{del}");
    let (_, by_model) = env.call("GET", &format!("/v1/models/{model_id}/grants"), None).await;
    assert_eq!(by_model["grants"].as_array().unwrap().len(), 1);
    // A bad uuid is an envelope error, not a plain-text rejection.
    let (status, bad) = env.call("GET", "/v1/models/not-a-uuid/grants", None).await;
    assert_eq!((status, bad["error"]["code"].clone()), (StatusCode::BAD_REQUEST, json!("invalid-uuid")), "{bad}");
}

/// `GetScopeModelRoutes` over gRPC, served from the same state as the HTTP routes.
async fn grpc_scope_routes(env: &Env, scope_prn: &str) -> pb::GetScopeModelRoutesResponse {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let incoming = tokio_stream::wrappers::TcpListenerStream::new(listener);
    let router = grpc::router(env.state.clone(), Duration::from_secs(10)).await;
    let server = tokio::spawn(async move { router.serve_with_incoming(incoming).await.unwrap() });
    let channel = tonic::transport::Endpoint::new(format!("http://{addr}")).unwrap().connect().await.unwrap();
    let mut request = tonic::Request::new(pb::GetScopeModelRoutesRequest { scope_prn: scope_prn.to_owned() });
    support::grpc_bearer(&mut request, &env.admin);
    let routes = ModelServiceClient::new(channel).get_scope_model_routes(request).await.expect("the gRPC read").into_inner();
    server.abort();
    routes
}

/// `(id, scope_prn, name, credential_id, state)` of each model and
/// `(id, scope_prn, generation, blob)` of each credential.
type RouteIds = (Vec<(String, String, String, String, String)>, Vec<(String, String, i64, Option<String>)>);

fn json_ids(v: &Value) -> RouteIds {
    let text = |v: &Value| v.as_str().expect("a text field").to_owned();
    (
        v["models"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| (text(&m["id"]), text(&m["scope_prn"]), text(&m["name"]), text(&m["credential_id"]), text(&m["state"])))
            .collect(),
        v["credentials"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| {
                (
                    text(&c["id"]),
                    text(&c["scope_prn"]),
                    c["generation"].as_i64().unwrap(),
                    c["sealed"]["blob"].as_str().map(str::to_owned),
                )
            })
            .collect(),
    )
}

fn pb_ids(r: &pb::GetScopeModelRoutesResponse) -> RouteIds {
    let state = |raw: i32| match pb::ModelState::try_from(raw) {
        Ok(pb::ModelState::Active) => "active".to_owned(),
        Ok(pb::ModelState::Disabled) => "disabled".to_owned(),
        other => panic!("no state: {other:?}"),
    };
    (
        r.models
            .iter()
            .map(|m| (m.id.clone(), m.scope_prn.clone(), m.name.clone(), m.credential_id.clone(), state(m.state)))
            .collect(),
        r.credentials
            .iter()
            .map(|c| {
                let blob = c
                    .source
                    .as_ref()
                    .map(|pb::route_credential::Source::Sealed(s)| base64::engine::general_purpose::STANDARD.encode(&s.blob));
                (c.id.clone(), c.scope_prn.clone(), c.generation, blob)
            })
            .collect(),
    )
}

#[tokio::test]
async fn the_scope_routes_of_each_level_are_those_of_grpc() {
    let Some(env) = setup(true).await else { return };
    let levels = env.levels().await;
    for (level, id) in &levels {
        let base = format!("/v1/{level}/{id}");
        let (_, put) = env.call("PUT", &format!("{base}/model-credentials/main"), Some(cred_body(Some(SECRET)))).await;
        let cred_id = put["credential"]["id"].as_str().unwrap().to_owned();
        let (status, model) = env.call("PUT", &format!("{base}/models/own-{level}"), Some(model_body(&cred_id))).await;
        assert_eq!(status, StatusCode::OK, "{model}");
    }
    // The project level also holds a disabled model and a model with a disabled credential.
    let base = format!("/v1/projects/{}", levels[2].1);
    let mut off = cred_body(Some(SECRET));
    off["state"] = json!("disabled");
    let (status, put) = env.call("PUT", &format!("{base}/model-credentials/off"), Some(off)).await;
    assert_eq!(status, StatusCode::OK, "{put}");
    let off_cred = put["credential"]["id"].as_str().unwrap().to_owned();
    let (status, model) = env.call("PUT", &format!("{base}/models/cred-off"), Some(model_body(&off_cred))).await;
    assert_eq!(status, StatusCode::OK, "{model}");
    let (_, list) = env.call("GET", &format!("{base}/model-credentials"), None).await;
    let main_cred = list["credentials"].as_array().unwrap().iter().find(|c| c["name"] == "main").unwrap()["id"].as_str().unwrap().to_owned();
    let mut disabled = model_body(&main_cred);
    disabled["state"] = json!("disabled");
    let (status, model) = env.call("PUT", &format!("{base}/models/model-off"), Some(disabled)).await;
    assert_eq!(status, StatusCode::OK, "{model}");
    let team_prn = env.state.teams.get(uuid::Uuid::parse_str(&levels[1].1).unwrap()).await.unwrap().node.id.canonical();
    let project_prn = env.state.projects.get(uuid::Uuid::parse_str(&levels[2].1).unwrap()).await.unwrap().node.id.canonical();
    let org_prn = paigasus_iam_core::OrganizationId::from_uuid(uuid::Uuid::parse_str(&env.org).unwrap()).canonical();
    for ((level, id), prn) in levels.iter().zip([org_prn, team_prn, project_prn]) {
        let (status, routes) = env.call("GET", &format!("/v1/{level}/{id}/scope-model-routes"), None).await;
        assert_eq!(status, StatusCode::OK, "{level}: {routes}");
        // The team and the names of the scope (SMA-1121). A key is absent when it does not apply.
        let expected: &[&str] = match *level {
            "projects" => &["credentials", "models", "project_name", "team_id", "team_name"],
            "teams" => &["credentials", "models", "team_id", "team_name"],
            _ => &["credentials", "models"],
        };
        assert_eq!(keys(&routes), expected, "{level}");
        let grpc = grpc_scope_routes(&env, &prn).await;
        for (key, value) in [("team_id", &grpc.team_id), ("team_name", &grpc.team_name), ("project_name", &grpc.project_name)] {
            assert_eq!(routes[key].as_str().unwrap_or_default(), value, "{level}: {key}");
            assert_eq!(value.is_empty(), !expected.contains(&key), "{level}: {key}");
        }
        let want = pb_ids(&grpc);
        assert_eq!(json_ids(&routes), want, "{level}");
        let project = *level == "projects";
        assert_eq!(want.0.len(), if project { 3 } else { 1 }, "{level}");
        assert_eq!(want.1.len(), if project { 2 } else { 1 }, "{level}");
        for credential in routes["credentials"].as_array().unwrap() {
            if credential["id"] == off_cred.as_str() {
                assert_eq!(credential.get("sealed"), Some(&Value::Null), "{level}: a disabled credential has no blob");
            } else {
                assert!(credential["sealed"]["blob"].is_string(), "{level}: an active credential carries its blob");
            }
        }
        if project {
            assert!(want.0.iter().any(|m| m.2 == "model-off" && m.4 == "disabled"), "{level}: {want:?}");
            assert!(want.1.iter().any(|c| c.0 == off_cred && c.3.is_none()), "{level}: {want:?}");
        }
        assert!(!routes.to_string().contains(SECRET), "no clear key in a response");
    }
}

#[tokio::test]
async fn the_scope_routes_refuse_an_org_admin_and_answer_404_for_an_unknown_node() {
    let Some(env) = setup(true).await else { return };
    let levels = env.levels().await;
    let org_prn = paigasus_iam_core::OrganizationId::from_uuid(uuid::Uuid::parse_str(&env.org).unwrap()).canonical();
    let org_admin = env.idp.bearer("model-org-admin", Some("model-org-admin@example.com"), "paigasus", 3600);
    let org_admin_prn = support::provision(&env.state, &org_admin).await;
    support::seed_org_role(&env.state, &org_admin_prn, &org_prn, "org_admin").await;
    for (level, id) in &levels {
        let (status, body) = send(&env.app, "GET", &format!("/v1/{level}/{id}/scope-model-routes"), None, Some(&org_admin)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{level}: {body}");
    }
    // An unknown team or project is 404 before the authorization check. An unknown organization has
    // no such lookup, so the check refuses the caller.
    for (level, want) in [("teams", StatusCode::NOT_FOUND), ("projects", StatusCode::NOT_FOUND), ("organizations", StatusCode::FORBIDDEN)] {
        let uri = format!("/v1/{level}/{}/scope-model-routes", uuid::Uuid::from_u128(5));
        let (status, body) = send(&env.app, "GET", &uri, None, Some(&org_admin)).await;
        assert_eq!(status, want, "{level}: {body}");
    }
}

/// `GetRouteCredential` over gRPC, served from the same state as the HTTP routes.
async fn grpc_route_credential(env: &Env, scope_prn: &str, credential_id: &str) -> pb::RouteCredential {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let incoming = tokio_stream::wrappers::TcpListenerStream::new(listener);
    let router = grpc::router(env.state.clone(), Duration::from_secs(10)).await;
    let server = tokio::spawn(async move { router.serve_with_incoming(incoming).await.unwrap() });
    let channel = tonic::transport::Endpoint::new(format!("http://{addr}")).unwrap().connect().await.unwrap();
    let mut request = tonic::Request::new(pb::GetRouteCredentialRequest {
        scope_prn: scope_prn.to_owned(),
        credential_id: credential_id.to_owned(),
    });
    support::grpc_bearer(&mut request, &env.admin);
    let answer = ModelServiceClient::new(channel).get_route_credential(request).await.expect("the gRPC read").into_inner();
    server.abort();
    answer.credential.expect("a credential")
}

#[tokio::test]
async fn the_route_credential_of_each_level_is_that_of_grpc() {
    let Some(env) = setup(true).await else { return };
    let levels = env.levels().await;
    let team_prn = env.state.teams.get(uuid::Uuid::parse_str(&levels[1].1).unwrap()).await.unwrap().node.id.canonical();
    let project_prn = env.state.projects.get(uuid::Uuid::parse_str(&levels[2].1).unwrap()).await.unwrap().node.id.canonical();
    let org_prn = paigasus_iam_core::OrganizationId::from_uuid(uuid::Uuid::parse_str(&env.org).unwrap()).canonical();
    let mut ids = Vec::new();
    for ((level, id), prn) in levels.iter().zip([org_prn, team_prn, project_prn]) {
        let base = format!("/v1/{level}/{id}");
        let (_, put) = env.call("PUT", &format!("{base}/model-credentials/main"), Some(cred_body(Some(SECRET)))).await;
        let cred = put["credential"]["id"].as_str().unwrap().to_owned();
        let (status, body) = env.call("GET", &format!("{base}/route-credentials/{cred}"), None).await;
        assert_eq!(status, StatusCode::OK, "{level}: {body}");
        assert_eq!(keys(&body), ["credential"], "{level}");
        // The same shape as an entry of the scope routes.
        assert_eq!(keys(&body["credential"]), ["base_url", "generation", "id", "provider", "scope_prn", "sealed", "state"], "{level}");
        let want = grpc_route_credential(&env, &prn, &cred).await;
        let Some(pb::route_credential::Source::Sealed(sealed)) = &want.source else {
            panic!("{level}: an active credential carries its blob");
        };
        let got = &body["credential"];
        assert_eq!(
            (got["id"].as_str(), got["scope_prn"].as_str(), got["generation"].as_i64()),
            (Some(want.id.as_str()), Some(want.scope_prn.as_str()), Some(want.generation)),
            "{level}"
        );
        assert_eq!(got["sealed"]["blob"], json!(base64::engine::general_purpose::STANDARD.encode(&sealed.blob)), "{level}");
        assert!(!body.to_string().contains(SECRET), "no clear key in a response");
        ids.push(cred);
    }
    // Another level owns the id.
    for (i, (level, id)) in levels.iter().enumerate() {
        let other = &ids[(i + 1) % ids.len()];
        let (status, body) = env.call("GET", &format!("/v1/{level}/{id}/route-credentials/{other}"), None).await;
        assert_eq!((status, body["error"]["code"].clone()), (StatusCode::NOT_FOUND, json!("model-credential-not-found")), "{level}: {body}");
        let (status, body) = env.call("GET", &format!("/v1/{level}/{id}/route-credentials/not-a-uuid"), None).await;
        assert_eq!((status, body["error"]["code"].clone()), (StatusCode::BAD_REQUEST, json!("invalid-uuid")), "{level}: {body}");
    }
}

#[tokio::test]
async fn the_route_credential_refuses_an_org_admin_and_answers_404_for_an_unknown_node() {
    let Some(env) = setup(true).await else { return };
    let levels = env.levels().await;
    let org_prn = paigasus_iam_core::OrganizationId::from_uuid(uuid::Uuid::parse_str(&env.org).unwrap()).canonical();
    let org_admin = env.idp.bearer("model-org-admin", Some("model-org-admin@example.com"), "paigasus", 3600);
    let org_admin_prn = support::provision(&env.state, &org_admin).await;
    support::seed_org_role(&env.state, &org_admin_prn, &org_prn, "org_admin").await;
    let credential = uuid::Uuid::from_u128(5);
    for (level, id) in &levels {
        let (status, body) = send(&env.app, "GET", &format!("/v1/{level}/{id}/route-credentials/{credential}"), None, Some(&org_admin)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{level}: {body}");
    }
    // The order of the 404 is that of the scope routes.
    for (level, want) in [("teams", StatusCode::NOT_FOUND), ("projects", StatusCode::NOT_FOUND), ("organizations", StatusCode::FORBIDDEN)] {
        let uri = format!("/v1/{level}/{}/route-credentials/{credential}", uuid::Uuid::from_u128(5));
        let (status, body) = send(&env.app, "GET", &uri, None, Some(&org_admin)).await;
        assert_eq!(status, want, "{level}: {body}");
    }
}

/// The `given` twin lists the grants of the models that a scope owns. Each grant list names its
/// models, and names no key and no vendor detail.
#[tokio::test]
async fn grants_by_owner_name_the_models_and_no_key_detail() {
    const BASE_URL: &str = "https://upstream.example.test/private-prefix";
    let Some(env) = setup(true).await else { return };
    let levels = env.levels().await;
    let (_, team) = levels[1].clone();
    let (_, project) = levels[2].clone();
    let base = format!("/v1/organizations/{}", env.org);
    let mut cred = cred_body(Some(SECRET));
    cred["base_url"] = json!(BASE_URL);
    let (status, put) = env.call("PUT", &format!("{base}/model-credentials/quartz-key"), Some(cred)).await;
    assert_eq!(status, StatusCode::OK, "{put}");
    let mut body = model_body(put["credential"]["id"].as_str().unwrap());
    body["vendor_model"] = json!("vendor-secret-model");
    let (status, model) = env.call("PUT", &format!("{base}/models/claude"), Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{model}");
    let model_id = model["model"]["id"].as_str().unwrap().to_owned();
    let (status, grant) = env.call("PUT", &format!("/v1/models/{model_id}/grants/teams/{team}"), None).await;
    assert_eq!(status, StatusCode::OK, "{grant}");

    let (status, given) = env.call("GET", &format!("{base}/model-grants/given"), None).await;
    assert_eq!(status, StatusCode::OK, "{given}");
    assert_eq!(given["grants"].as_array().unwrap().len(), 1);
    let owner = model["model"]["scope_prn"].clone();
    let expected = json!([{"id": model_id, "name": "claude", "provider": "anthropic", "owner_scope_prn": owner, "state": "active", "credential_state": "active"}]);
    assert_eq!(given["models"], expected);
    let (_, by_model) = env.call("GET", &format!("/v1/models/{model_id}/grants"), None).await;
    assert_eq!(by_model["models"], expected);
    let (_, by_grantee) = env.call("GET", &format!("/v1/teams/{team}/model-grants"), None).await;
    assert_eq!(by_grantee["models"], expected);
    for answer in [&given, &by_model, &by_grantee] {
        let text = answer.to_string();
        for hidden in [BASE_URL, "private-prefix", "quartz-key", "WXYZ", "vendor-secret-model"] {
            assert!(!text.contains(hidden), "the answer holds {hidden}: {text}");
        }
    }
    for uri in [format!("/v1/teams/{team}/model-grants/given"), format!("/v1/projects/{project}/model-grants/given")] {
        let (status, empty) = env.call("GET", &uri, None).await;
        assert_eq!((status, &empty), (StatusCode::OK, &json!({"grants": [], "models": []})), "{uri}");
    }

    // A person with no role has no `ReadModels` at the organization.
    let outsider = env.idp.bearer("model-outsider", Some("model-outsider@example.com"), "paigasus", 3600);
    support::provision(&env.state, &outsider).await;
    let (status, denied) = send(&env.app, "GET", &format!("{base}/model-grants/given"), None, Some(&outsider)).await;
    assert_eq!((status, denied["error"]["code"].as_str()), (StatusCode::FORBIDDEN, Some("forbidden")), "{denied}");
}

// --- api_support (SMA-1029) ----------------------------------------------------------------------

/// The object of model `name` in the list, the available list, the route set and the scope routes.
async fn model_in_the_reads(env: &Env, name: &str) -> Vec<Value> {
    let base = format!("/v1/organizations/{}", env.org);
    let mut found = Vec::new();
    for path in ["models", "available-models", "model-routes", "scope-model-routes"] {
        let (status, body) = env.call("GET", &format!("{base}/{path}"), None).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        let model = body["models"].as_array().unwrap().iter().find(|m| m["name"] == name);
        found.push(model.unwrap_or_else(|| panic!("{path} has no {name}: {body}")).clone());
    }
    found
}

#[tokio::test]
async fn put_model_accepts_the_three_strings_and_refuses_others() {
    let Some(env) = setup(true).await else { return };
    let base = format!("/v1/organizations/{}", env.org);
    let mut cred = cred_body(Some(SECRET));
    cred["provider"] = json!("openai");
    let (status, put) = env.call("PUT", &format!("{base}/model-credentials/main"), Some(cred)).await;
    assert_eq!(status, StatusCode::OK, "{put}");
    let cred_id = put["credential"]["id"].as_str().unwrap().to_owned();
    let uri = format!("{base}/models/gpt");
    let body = |value: Value| {
        let mut body = model_body(&cred_id);
        body["api_support"] = value;
        body
    };

    for value in ["chat_completions", "responses", "both", "responses"] {
        let (status, model) = env.call("PUT", &uri, Some(body(json!(value)))).await;
        assert_eq!((status, model["model"]["api_support"].as_str()), (StatusCode::OK, Some(value)), "{model}");
        for read in model_in_the_reads(&env, "gpt").await {
            assert_eq!(read["api_support"].as_str(), Some(value), "{read}");
        }
    }
    // An absent field and `null` keep the stored value.
    for keep in [model_body(&cred_id), body(Value::Null)] {
        let (status, model) = env.call("PUT", &uri, Some(keep)).await;
        assert_eq!((status, model["model"]["api_support"].as_str()), (StatusCode::OK, Some("responses")), "{model}");
    }
    for bad in ["chat", "", "BOTH"] {
        let (status, answer) = env.call("PUT", &uri, Some(body(json!(bad)))).await;
        // The REST error object has no `field` key. The message names the field.
        assert_eq!(
            (status, answer["error"]["code"].as_str(), answer["error"]["message"].as_str()),
            (StatusCode::BAD_REQUEST, Some("model-field-invalid"), Some("the field api_support is not valid")),
            "{bad:?}: {answer}"
        );
    }
    for read in model_in_the_reads(&env, "gpt").await {
        assert_eq!(read["api_support"].as_str(), Some("responses"), "a refused put changes nothing: {read}");
    }
}

#[tokio::test]
async fn the_api_support_key_is_absent_for_anthropic() {
    let Some(env) = setup(true).await else { return };
    let base = format!("/v1/organizations/{}", env.org);
    let (_, put) = env.call("PUT", &format!("{base}/model-credentials/main"), Some(cred_body(Some(SECRET)))).await;
    let cred_id = put["credential"]["id"].as_str().unwrap().to_owned();
    let (status, model) = env.call("PUT", &format!("{base}/models/claude"), Some(model_body(&cred_id))).await;
    assert_eq!(status, StatusCode::OK, "{model}");
    let mut reads = model_in_the_reads(&env, "claude").await;
    reads.push(model["model"].clone());
    for read in reads {
        assert!(!read.as_object().unwrap().contains_key("api_support"), "{read}");
    }
}

// --- ask_stream_usage (SMA-1124) -----------------------------------------------------------------

/// The key is always there, with `true` or `false`. `available-models` does not carry the setting.
#[tokio::test]
async fn ask_stream_usage_is_in_the_reads_and_is_refused_for_anthropic() {
    let Some(env) = setup(true).await else { return };
    let base = format!("/v1/organizations/{}", env.org);
    let mut cred = cred_body(Some(SECRET));
    cred["provider"] = json!("openai");
    let (status, put) = env.call("PUT", &format!("{base}/model-credentials/openai"), Some(cred)).await;
    assert_eq!(status, StatusCode::OK, "{put}");
    let openai = put["credential"]["id"].as_str().unwrap().to_owned();
    let (status, put) = env.call("PUT", &format!("{base}/model-credentials/main"), Some(cred_body(Some(SECRET)))).await;
    assert_eq!(status, StatusCode::OK, "{put}");
    let anthropic = put["credential"]["id"].as_str().unwrap().to_owned();
    let uri = format!("{base}/models/gpt");
    let body = |cred_id: &str, value: Value| {
        let mut body = model_body(cred_id);
        body["ask_stream_usage"] = value;
        body
    };
    let reads = |name: &'static str| {
        let (env, base) = (&env, &base);
        async move {
            let mut found = Vec::new();
            for path in ["models", "model-routes", "scope-model-routes"] {
                let (status, body) = env.call("GET", &format!("{base}/{path}"), None).await;
                assert_eq!(status, StatusCode::OK, "{path}: {body}");
                let model = body["models"].as_array().unwrap().iter().find(|m| m["name"] == name);
                found.push(model.unwrap_or_else(|| panic!("{path} has no {name}: {body}")).clone());
            }
            found
        }
    };

    let (status, model) = env.call("PUT", &uri, Some(model_body(&openai))).await;
    assert_eq!((status, &model["model"]["ask_stream_usage"]), (StatusCode::OK, &json!(false)), "{model}");
    for read in reads("gpt").await {
        assert_eq!(read["ask_stream_usage"], json!(false), "{read}");
    }
    // Set it, then keep it with an absent field and with `null`.
    for sent in [body(&openai, json!(true)), model_body(&openai), body(&openai, Value::Null)] {
        let (status, model) = env.call("PUT", &uri, Some(sent)).await;
        assert_eq!((status, &model["model"]["ask_stream_usage"]), (StatusCode::OK, &json!(true)), "{model}");
        for read in reads("gpt").await {
            assert_eq!(read["ask_stream_usage"], json!(true), "{read}");
        }
    }

    let (status, answer) = env.call("PUT", &format!("{base}/models/claude"), Some(body(&anthropic, json!(true)))).await;
    assert_eq!(
        (status, answer["error"]["code"].as_str(), answer["error"]["message"].as_str()),
        (StatusCode::BAD_REQUEST, Some("model-field-invalid"), Some("the field ask_stream_usage is not valid")),
        "{answer}"
    );
    let (status, model) = env.call("PUT", &format!("{base}/models/claude"), Some(model_body(&anthropic))).await;
    assert_eq!((status, &model["model"]["ask_stream_usage"]), (StatusCode::OK, &json!(false)), "{model}");
    for read in reads("claude").await {
        assert_eq!(read["ask_stream_usage"], json!(false), "{read}");
    }
}

// --- the reseal routes (SMA-994) -----------------------------------------------------------------

const CANDIDATES: &str = "/v1/model-credentials/reseal-candidates";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

impl Env {
    /// Puts credential `name` with a base URL at the organization. Returns its id.
    async fn put_with_url(&self, name: &str) -> String {
        let mut body = cred_body(Some(SECRET));
        body["base_url"] = json!("https://llm.example.test/prefix");
        let (status, put) = self.call("PUT", &format!("/v1/organizations/{}/model-credentials/{name}", self.org), Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{put}");
        put["credential"]["id"].as_str().unwrap().to_owned()
    }

    /// Makes the new key the current recipient key of IAM.
    fn rotate(&self) {
        std::fs::write(self._dir.path().join("model.pub"), NEW_PK).unwrap();
    }

    /// The page of candidates, as the platform admin reads it.
    async fn candidates(&self, query: &str) -> Value {
        let (status, page) = self.call("GET", &format!("{CANDIDATES}{query}"), None).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        page
    }
}

/// What the operator command reads from one candidate.
fn sealed_of(candidate: &Value) -> Sealed {
    Sealed {
        scope_prn: candidate["scope_prn"].as_str().unwrap().to_owned(),
        credential_id: candidate["credential_id"].as_str().unwrap().to_owned(),
        provider: "anthropic",
        base_url: candidate["base_url"].as_str().map(str::to_owned),
        generation: candidate["generation"].as_i64().unwrap(),
        blob: base64::engine::general_purpose::STANDARD.decode(candidate["sealed_blob"].as_str().unwrap()).expect("base64"),
    }
}

/// The URI and the body of a correct reseal of `candidate`.
fn reseal_request(candidate: &Value) -> (String, Value) {
    let sealed = sealed_of(candidate);
    let body = json!({
        "scope_prn": sealed.scope_prn,
        "expected_generation": sealed.generation,
        "expected_key_id": hex(&old_key_id()),
        "sealed_blob": base64::engine::general_purpose::STANDARD.encode(sealed.reseal()),
    });
    (format!("/v1/model-credentials/{}/sealed-secret", sealed.credential_id), body)
}

#[tokio::test]
async fn a_list_and_a_reseal_round_trip() {
    let Some(env) = setup(true).await else { return };
    let mut ids = [env.put_with_url("one").await, env.put_with_url("two").await];
    ids.sort_unstable();
    env.rotate();

    let first = env.candidates("?limit=1").await;
    assert_eq!(keys(&first), ["candidates", "next_cursor", "recipient_key_id"]);
    assert_eq!(first["recipient_key_id"], hex(&new_key_id()));
    assert_eq!(first["next_cursor"], ids[0].as_str());
    let last = env.candidates(&format!("?limit=1&cursor={}", ids[0])).await;
    assert_eq!(last["next_cursor"], Value::Null, "{last}");
    // An empty cursor is the first page.
    let all = env.candidates("?cursor=").await;
    assert_eq!(all["candidates"], json!([first["candidates"][0], last["candidates"][0]]));

    let candidate = &all["candidates"][0];
    assert_eq!(keys(candidate), ["base_url", "credential_id", "generation", "provider", "scope_prn", "sealed_blob"]);
    let org_prn = paigasus_iam_core::OrganizationId::from_uuid(uuid::Uuid::parse_str(&env.org).unwrap()).canonical();
    assert_eq!(
        (
            &candidate["credential_id"],
            &candidate["scope_prn"],
            &candidate["provider"],
            &candidate["base_url"],
            &candidate["generation"]
        ),
        (&json!(ids[0]), &json!(org_prn), &json!("anthropic"), &json!("https://llm.example.test/prefix"), &json!(1))
    );
    assert_eq!(sealed_of(candidate).open(&ring(&[OLD_SK])).as_deref(), Ok(SECRET));

    let (uri, body) = reseal_request(candidate);
    let (status, done) = env.call("PUT", &uri, Some(body)).await;
    assert_eq!((status, &done), (StatusCode::OK, &json!({"generation": 2})));
    let left = env.candidates("").await;
    assert_eq!(left["candidates"], json!([last["candidates"][0]]), "the resealed credential is not a candidate");
    let (_, stored) = env.call("GET", &format!("/v1/organizations/{}/route-credentials/{}", env.org, ids[0]), None).await;
    let stored = &stored["credential"];
    let resealed = Sealed {
        generation: stored["generation"].as_i64().unwrap(),
        blob: base64::engine::general_purpose::STANDARD.decode(stored["sealed"]["blob"].as_str().unwrap()).unwrap(),
        ..sealed_of(candidate)
    };
    assert_eq!(resealed.generation, 2);
    assert_eq!(resealed.open(&ring(&[NEW_SK])).as_deref(), Ok(SECRET), "the new key alone opens the stored blob");
}

#[tokio::test]
async fn a_stale_reseal_is_a_conflict() {
    let Some(env) = setup(true).await else { return };
    env.put_with_url("one").await;
    env.rotate();
    let page = env.candidates("").await;
    let (uri, good) = reseal_request(&page["candidates"][0]);
    let mut stale = good.clone();
    stale["expected_generation"] = json!(7);
    let mut other_key = good.clone();
    other_key["expected_key_id"] = json!(hex(&new_key_id()));
    for bad in [stale, other_key] {
        let (status, body) = env.call("PUT", &uri, Some(bad)).await;
        assert_eq!((status, body["error"]["code"].as_str()), (StatusCode::CONFLICT, Some("model-credential-changed")), "{body}");
    }
    let (status, _) = env.call("PUT", &uri, Some(good.clone())).await;
    assert_eq!(status, StatusCode::OK);
    // The same request a second time.
    let (status, body) = env.call("PUT", &uri, Some(good)).await;
    assert_eq!((status, body["error"]["code"].as_str()), (StatusCode::CONFLICT, Some("model-credential-changed")), "{body}");
}

#[tokio::test]
async fn a_bad_reseal_request_names_the_field() {
    let Some(env) = setup(true).await else { return };
    env.put_with_url("one").await;
    env.rotate();
    let page = env.candidates("").await;
    let (uri, good) = reseal_request(&page["candidates"][0]);
    let id = hex(&old_key_id());
    for (field, value) in [
        ("sealed_blob", "%%% not base64 %%%".to_owned()),
        ("sealed_blob", String::new()),
        ("expected_key_id", id[..15].to_owned()),
        ("expected_key_id", format!("{id}0")),
        ("expected_key_id", format!("g{}", &id[1..])),
        ("expected_key_id", String::new()),
    ] {
        let mut bad = good.clone();
        bad[field] = json!(value);
        let (status, body) = env.call("PUT", &uri, Some(bad)).await;
        // The REST error object has no `field` key. The message names the field.
        let message = format!("the field {field} is not valid");
        assert_eq!(
            (status, body["error"]["code"].as_str(), body["error"]["message"].as_str()),
            (StatusCode::BAD_REQUEST, Some("model-field-invalid"), Some(message.as_str())),
            "{field} {value:?}: {body}"
        );
    }
    let mut bad = good.clone();
    bad["scope_prn"] = json!("not-a-prn");
    let (status, body) = env.call("PUT", &uri, Some(bad)).await;
    assert_eq!((status, body["error"]["code"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid-prn")), "{body}");
    let (status, body) = env.call("PUT", "/v1/model-credentials/not-a-uuid/sealed-secret", Some(good.clone())).await;
    assert_eq!((status, body["error"]["code"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid-uuid")), "{body}");
    for (query, code) in [
        ("?cursor=not-a-uuid", "invalid-uuid"),
        ("?limit=abc", "invalid-query-parameter"),
        ("?limit=-1", "invalid-query-parameter"),
    ] {
        let (status, body) = env.call("GET", &format!("{CANDIDATES}{query}"), None).await;
        assert_eq!((status, body["error"]["code"].as_str()), (StatusCode::BAD_REQUEST, Some(code)), "{query}: {body}");
    }
    // Nothing changed: the good request is still correct.
    let (status, body) = env.call("PUT", &uri, Some(good)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn the_reseal_routes_refuse_an_org_admin() {
    let Some(env) = setup(true).await else { return };
    env.put_with_url("one").await;
    env.rotate();
    let page = env.candidates("").await;
    let (uri, good) = reseal_request(&page["candidates"][0]);
    let org_prn = paigasus_iam_core::OrganizationId::from_uuid(uuid::Uuid::parse_str(&env.org).unwrap()).canonical();
    let org_admin = env.idp.bearer("model-org-admin", Some("model-org-admin@example.com"), "paigasus", 3600);
    let org_admin_prn = support::provision(&env.state, &org_admin).await;
    support::seed_org_role(&env.state, &org_admin_prn, &org_prn, "org_admin").await;
    for (method, uri, body) in [("GET", CANDIDATES, None), ("PUT", uri.as_str(), Some(good))] {
        let (status, body) = send(&env.app, method, uri, body, Some(&org_admin)).await;
        assert_eq!((status, body["error"]["code"].as_str()), (StatusCode::FORBIDDEN, Some("forbidden")), "{uri}: {body}");
    }
    assert_eq!(env.candidates("").await, page, "nothing changed");
}
