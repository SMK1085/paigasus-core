// SPDX-License-Identifier: Apache-2.0
//! SMA-986 Task 20: `GET /v1/models` answers from the caller's resolved model set, in the Anthropic
//! format with an `anthropic-version` header and in the OpenAI format without it. It makes no
//! upstream call.

mod support;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{TimeZone, Utc};
use paigasus_gateway::adapters::http::{AppState, MessagesSettings, router};
use paigasus_gateway::application::model_routes::{ModelRouteCache, ModelRouteSettings, NoopObserver};
use paigasus_gateway::config::AnthropicConfig;
use paigasus_gateway::domain::limits::SystemClock;
use paigasus_gateway::domain::model_routes::{ModelRouteSource, ScopeKey, ScopeRoutes, SealedSecret, SourceError};
use paigasus_gateway::service_info::Capabilities;
use paigasus_iam_core::model_registry::{Grantee, ModelProvider, OwnerScope, Prices, RecordState, RouteCredential, RouteGrant, RouteModel, RouteSet};
use serde_json::{Value, json};
use support::MockOpenAi;
use support::limits::{CALLER_KEY, ORG_A, ORG_A_PRN, PRINCIPAL_1, ScopedIam, Sent};
use support::model_iam::{scope_routes, team_prn, test_routes};
use tower::ServiceExt;
use uuid::Uuid;

const TEAM: Uuid = Uuid::from_u128(0x0190a1b2_0000_7000_8000_0000000000c3);
const CRED_OPENAI: Uuid = Uuid::from_u128(1);
const CRED_ANTHROPIC: Uuid = Uuid::from_u128(2);
const CRED_OFF: Uuid = Uuid::from_u128(3);
const CRED_TEAM: Uuid = Uuid::from_u128(4);

fn org() -> Uuid {
    Uuid::parse_str(ORG_A).expect("a fixture uuid")
}

fn cred(id: Uuid, owner: OwnerScope, provider: ModelProvider, state: RecordState) -> RouteCredential {
    RouteCredential {
        id,
        owner,
        provider,
        base_url: None,
        state,
        generation: 1,
    }
}

fn model(n: u128, name: &str, owner: OwnerScope, credential_id: Uuid, state: RecordState) -> RouteModel {
    RouteModel {
        id: Uuid::from_u128(0x100 + n),
        owner,
        name: name.to_owned(),
        vendor_model: format!("vendor-{name}"),
        credential_id,
        state,
        max_output_tokens: 1000,
        context_window_tokens: 10_000,
        prices: Prices::default(),
        api_support: None,
        ask_stream_usage: false,
        created_at: Utc.with_ymd_and_hms(2026, 3, 4, 5, 6, 7).single().expect("a date"),
    }
}

/// The org has `alpha` (openai), `claude` (anthropic), `off` (a disabled model), `keyless` (a
/// disabled credential), `granted` and `shadowed` (both granted to the team) and `ungranted` (granted
/// to nobody). The team owns `own` (openai_compatible) and a disabled `shadowed`.
struct Routes;

#[async_trait::async_trait]
impl ModelRouteSource for Routes {
    async fn routes(&self, key: ScopeKey) -> Result<ScopeRoutes, SourceError> {
        let org = key.org;
        let granted = model(5, "granted", OwnerScope::Org, CRED_OPENAI, RecordState::Active);
        let shadowed = model(6, "shadowed", OwnerScope::Org, CRED_OPENAI, RecordState::Active);
        let grants = vec![
            RouteGrant {
                model_id: granted.id,
                grantee: Grantee::Team(TEAM),
            },
            RouteGrant {
                model_id: shadowed.id,
                grantee: Grantee::Team(TEAM),
            },
        ];
        let set = RouteSet {
            org,
            credentials: vec![
                cred(CRED_OPENAI, OwnerScope::Org, ModelProvider::OpenAi, RecordState::Active),
                cred(CRED_ANTHROPIC, OwnerScope::Org, ModelProvider::Anthropic, RecordState::Active),
                cred(CRED_OFF, OwnerScope::Org, ModelProvider::OpenAi, RecordState::Disabled),
                cred(CRED_TEAM, OwnerScope::Team(TEAM), ModelProvider::OpenAiCompatible, RecordState::Active),
            ],
            models: vec![
                model(1, "claude", OwnerScope::Org, CRED_ANTHROPIC, RecordState::Active),
                model(2, "alpha", OwnerScope::Org, CRED_OPENAI, RecordState::Active),
                model(3, "off", OwnerScope::Org, CRED_OPENAI, RecordState::Disabled),
                model(4, "keyless", OwnerScope::Org, CRED_OFF, RecordState::Active),
                granted,
                shadowed,
                model(7, "ungranted", OwnerScope::Org, CRED_OPENAI, RecordState::Active),
                model(8, "own", OwnerScope::Team(TEAM), CRED_TEAM, RecordState::Active),
                model(9, "shadowed", OwnerScope::Team(TEAM), CRED_TEAM, RecordState::Disabled),
            ],
            grants,
            project_teams: HashMap::new(),
            scope_names: Default::default(),
        };
        let sealed = HashMap::from([(CRED_OPENAI, SealedSecret::new(vec![1]))]);
        Ok(scope_routes(&set, &sealed, key.caller))
    }
}

struct Down;

#[async_trait::async_trait]
impl ModelRouteSource for Down {
    async fn routes(&self, _key: ScopeKey) -> Result<ScopeRoutes, SourceError> {
        Err(SourceError::Unavailable("down".to_owned()))
    }
}

fn cache(source: impl ModelRouteSource + 'static) -> Option<Arc<ModelRouteCache>> {
    Some(ModelRouteCache::new(Arc::new(source), ModelRouteSettings::default(), Arc::new(SystemClock), Arc::new(NoopObserver)))
}

fn app(base_url: &str, scope: &str, model_routes: Option<Arc<ModelRouteCache>>) -> Router {
    router(AppState {
        decision_trace: None,
        agent_export: None,
        mcp: None,
        agents: None,
        model_routes,
        secrets: None,
        credential_test: None,
        agent_screen: None,
        iam: ScopedIam::arc(PRINCIPAL_1, scope),
        clients: support::limits::clients_with(
            base_url,
            Duration::from_secs(30),
            Duration::from_secs(300),
            Some(AnthropicConfig {
                base_url: base_url.to_owned(),
                extra_ca_bundle_path: None,
                default_version: "2023-06-01".to_owned(),
                non_stream_timeout_secs: 600,
            }),
        ),
        max_request_bytes: 1 << 20,
        max_response_bytes: 33_554_432,
        capabilities: Capabilities {
            chat_stream: true,
            decision_trace_export: false,
            usage: false,
        },
        limits: None,
        dpop_enabled: false,
        tool_interception: None,
        tool_policy: None,
        responses: None,
        messages: Some(Arc::new(MessagesSettings {
            max_request_bytes: 32 << 20,
            max_record_bytes: 8 << 20,
            max_held_bytes: 32 << 20,
            max_hold: Duration::from_secs(600),
        })),
        usage: None,
    })
}

/// A GET with the Anthropic header (`x-api-key`) or without it (`Authorization: Bearer`).
fn get(anthropic: bool) -> Request<Body> {
    let mut b = Request::builder().method("GET").uri("/v1/models");
    b = if anthropic {
        b.header("x-api-key", CALLER_KEY).header("anthropic-version", "2023-06-01")
    } else {
        b.header(header::AUTHORIZATION, format!("Bearer {CALLER_KEY}"))
    };
    b.body(Body::empty()).expect("build request")
}

async fn read(app: &Router, req: Request<Body>) -> Sent {
    let resp = app.clone().oneshot(req).await.expect("the router answers");
    let status = resp.status();
    let headers = resp.headers().clone();
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.expect("the body reads");
    Sent { status, headers, body }
}

fn ids(v: &Value) -> Vec<&str> {
    v["data"].as_array().expect("a data array").iter().map(|m| m["id"].as_str().expect("an id")).collect()
}

#[tokio::test]
async fn models_with_anthropic_version_answers_in_the_anthropic_format() {
    let mock = MockOpenAi::spawn_json(StatusCode::OK, "{}").await;
    let app = app(&mock.base_url, ORG_A_PRN, cache(Routes));
    let sent = read(&app, get(true)).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    assert_eq!(sent.header("content-type"), "application/json");
    let v = sent.json();
    assert_eq!(ids(&v), ["alpha", "claude", "granted", "shadowed", "ungranted"], "{v}");
    assert_eq!(v["data"][1], json!({"type": "model", "id": "claude", "display_name": "claude", "created_at": "2026-03-04T05:06:07Z"}));
    assert_eq!(v["has_more"], false);
    assert_eq!(v["first_id"], "alpha");
    assert_eq!(v["last_id"], "ungranted");
}

#[tokio::test]
async fn models_without_the_header_answers_in_the_openai_format() {
    let mock = MockOpenAi::spawn_json(StatusCode::OK, "{}").await;
    let app = app(&mock.base_url, ORG_A_PRN, cache(Routes));
    let sent = read(&app, get(false)).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    let v = sent.json();
    assert_eq!(v["object"], "list");
    // All providers, sorted by name. A disabled model and a model with a disabled credential are out.
    assert_eq!(ids(&v), ["alpha", "claude", "granted", "shadowed", "ungranted"], "{v}");
    let created = Utc.with_ymd_and_hms(2026, 3, 4, 5, 6, 7).single().expect("a date").timestamp();
    assert_eq!(v["data"][0], json!({"id": "alpha", "object": "model", "created": created, "owned_by": "openai"}));
    assert_eq!(v["data"][1]["owned_by"], "anthropic");
}

#[tokio::test]
async fn models_lists_the_team_resolved_set_and_not_ungranted_org_models() {
    let mock = MockOpenAi::spawn_json(StatusCode::OK, "{}").await;
    let app = app(&mock.base_url, &team_prn(org(), TEAM), cache(Routes));
    let v = read(&app, get(false)).await.json();
    // The team's own model and the granted org model. `shadowed` is disabled at the team level, so
    // the name is hidden, and `ungranted`, `claude` and `alpha` are not granted.
    assert_eq!(ids(&v), ["granted", "own"], "{v}");
    assert_eq!(v["data"][1]["owned_by"], "openai_compatible");
}

#[tokio::test]
async fn models_hides_a_name_whose_winning_model_is_disabled() {
    let mock = MockOpenAi::spawn_json(StatusCode::OK, "{}").await;
    // The org list shows the active org `shadowed`. The team list does not: its own disabled
    // `shadowed` wins over the granted org model, so the name is not listed at all.
    let org_app = app(&mock.base_url, ORG_A_PRN, cache(Routes));
    assert!(ids(&read(&org_app, get(false)).await.json()).contains(&"shadowed"));
    let team_app = app(&mock.base_url, &team_prn(org(), TEAM), cache(Routes));
    for anthropic in [false, true] {
        let v = read(&team_app, get(anthropic)).await.json();
        assert!(!ids(&v).contains(&"shadowed"), "{v}");
    }
}

#[tokio::test]
async fn models_makes_no_upstream_call() {
    let mock = MockOpenAi::spawn_json(StatusCode::OK, "{}").await;
    let app = app(&mock.base_url, ORG_A_PRN, test_routes());
    for anthropic in [false, true] {
        assert_eq!(read(&app, get(anthropic)).await.status, StatusCode::OK);
    }
    assert_eq!(mock.request_count(), 0);
}

#[tokio::test]
async fn models_fails_closed_with_no_cache_or_an_unreadable_registry() {
    let mock = MockOpenAi::spawn_json(StatusCode::OK, "{}").await;
    for model_routes in [None, cache(Down)] {
        let app = app(&mock.base_url, ORG_A_PRN, model_routes);
        let sent = read(&app, get(false)).await;
        assert_eq!(sent.status, StatusCode::SERVICE_UNAVAILABLE, "{}", sent.text());
        assert_eq!(sent.json()["error"]["code"], "model-registry-unavailable");
        let sent = read(&app, get(true)).await;
        assert_eq!(sent.status, StatusCode::SERVICE_UNAVAILABLE, "{}", sent.text());
        assert_eq!(sent.json()["type"], "error");
    }
    assert_eq!(mock.request_count(), 0);
}
