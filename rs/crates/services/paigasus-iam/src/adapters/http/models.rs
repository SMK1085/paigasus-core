// SPDX-License-Identifier: Apache-2.0

//! The model registry routes (SMA-986 Task 13, spec C18): the HTTP JSON twin of
//! `grpc::models::ModelGrpc`. Each handler is a thin extract, service call, JSON map. The JSON is
//! built from the same wire messages that gRPC serves, so the two transports cannot drift.
//!
//! **Scope.** The `{level}` of a path is `organizations`, `teams` or `projects`. Each level has its
//! own literal route prefix. The handlers are generic over a [`ScopeLevel`] marker, which turns the
//! `{id}` into the PRN of the owner scope. A team or a project PRN carries its organization, so
//! those two levels load the node first. The two reseal routes have no level: the PRN of the owner
//! scope is in the JSON.
//!
//! **Capability.** The routes are ALWAYS mounted, as the gRPC service is. Each handler answers
//! `capability-disabled` (HTTP 501, `capability` in the error object) when `iam.models` is off.
//!
//! **A1: no secret in a response, an error or a log.** The clear key arrives in the `secret` field
//! of a request body. Each handler moves it into a `Zeroizing` buffer as its first step, before any
//! step that can fail or wait, so an early error or a cancelled request drops a buffer that
//! zeroizes. The JSON extractor runs before the handler: the bytes of the request body, and a
//! partly read `String` of a body that does not parse, are not zeroized. The body types print `<redacted>`
//! in `Debug`. No handler logs a request body. Credentials are served through
//! `credential_to_pb`, which has no blob field. Only `GET .../scope-model-routes`,
//! `GET .../route-credentials/{credential_id}`, the deprecated `GET .../model-routes` and
//! `GET /v1/model-credentials/reseal-candidates` carry a sealed blob (base64). The gateway reads the
//! first three, and `ReadModelRoutes` guards them: the role `tool_policy_reader` and
//! `platform_admin` have it. `ResealModelCredentials` at Root guards the two reseal routes
//! (SMA-994): the role `model_credential_resealer` and `platform_admin` have it. A name and a
//! model list in `model-credential-in-use` ride in the error object (`models`), not in the message.
//!
//! **Names.** A model name can hold `/` and `:`. A client sends it percent-encoded
//! (`openai%2Fgpt-4o`), and axum decodes the segment.

use std::future::Future;
use std::sync::LazyLock;

use axum::extract::State;
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use axum::{Extension, Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use paigasus_iam_core::model_registry::{ApiSupport, ModelProvider, RecordState, WireApiSupport, api_support_from_wire};
use paigasus_kernel::Prn;
use paigasus_model_seal::KeyId;
use paigasus_proto::paigasus::common::v1::ErrorReason;
use paigasus_proto::paigasus::iam::v1 as pb;
use serde_json::{Value, json};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::dto::{ModelPricesBody, PutModelBody, PutModelCredentialBody, ReplaceModelCredentialSecretBody, ResealCandidatesQuery, ResealModelCredentialBody};
use super::error::ApiError;
use super::json::EnvelopeJson;
use super::path::{CredentialId, ModelCredentialNameSegment, ModelId, ModelNameSegment, OrganizationId, PathField, ProjectId, TeamId, UuidAndSegmentPath, UuidPath, UuidPathPair};
use super::query::EnvelopeQuery;
use super::{AppState, ModelRegistrySvc};
use crate::adapters::auth::AuthContext;
use crate::adapters::grpc::models::{available_to_pb, credential_to_pb, grant_to_pb, granted_model_to_pb, model_to_pb, reseal_page_to_pb, routes_to_pb, scope_routes_to_pb, stored_credential_to_pb};
use crate::application::error::TenancyError;
use crate::application::models::grants::{GrantList, GrantSubject};
use crate::application::models::models::{ApiSupportInput, ModelInput, PriceInput};
use crate::application::models::reseal::ResealInput;
use crate::application::models::{BaseUrlChange, SecretInput};

/// The capability key in the `capability-disabled` error object.
const CAPABILITY: &str = "iam.models";

/// Derived from the registry, not written as a literal (as `grpc::convert` does).
static CAPABILITY_DISABLED: LazyLock<String> = LazyLock::new(|| ErrorReason::CapabilityDisabled.as_wire_reason().expect("a declared reason is never the sentinel"));

/// What a model handler can fail with: a service error, or the capability being off.
enum ModelsError {
    Api(ApiError),
    Disabled,
}

impl<E: Into<TenancyError>> From<E> for ModelsError {
    fn from(err: E) -> Self {
        Self::Api(ApiError(err.into()))
    }
}

impl IntoResponse for ModelsError {
    fn into_response(self) -> Response {
        match self {
            Self::Api(e) => e.into_response(),
            Self::Disabled => {
                let body = json!({"error": {
                    "code": CAPABILITY_DISABLED.as_str(),
                    "message": format!("capability {CAPABILITY} is not enabled on this service"),
                    "capability": CAPABILITY,
                }});
                let mut response = (StatusCode::NOT_IMPLEMENTED, Json(body)).into_response();
                response.headers_mut().insert(
                    paigasus_observability::correlation::RETRYABLE_HEADER,
                    HeaderValue::from_static(paigasus_observability::Retryable::No.as_wire()),
                );
                response
            }
        }
    }
}

type Reply = Result<Json<Value>, ModelsError>;

/// The three owner levels. The marker is also the `PathField` of its `{id}` segment.
trait ScopeLevel: PathField + Send + Sync + 'static {
    /// The PRN of the owner scope with this id.
    fn scope_prn(s: &AppState, id: Uuid) -> impl Future<Output = Result<Prn, TenancyError>> + Send;
}

impl ScopeLevel for OrganizationId {
    async fn scope_prn(_s: &AppState, id: Uuid) -> Result<Prn, TenancyError> {
        Ok(paigasus_iam_core::OrganizationId::from_uuid(id).prn().clone())
    }
}

impl ScopeLevel for TeamId {
    async fn scope_prn(s: &AppState, id: Uuid) -> Result<Prn, TenancyError> {
        Ok(s.teams.get(id).await?.node.id.prn().clone())
    }
}

impl ScopeLevel for ProjectId {
    async fn scope_prn(s: &AppState, id: Uuid) -> Result<Prn, TenancyError> {
        Ok(s.projects.get(id).await?.node.id.prn().clone())
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .merge(level_routes::<OrganizationId>("organizations"))
        .merge(level_routes::<TeamId>("teams"))
        .merge(level_routes::<ProjectId>("projects"))
        // A grantee is a team or a project, never an organization.
        .route("/v1/teams/{id}/model-grants", get(list_grantee_grants::<TeamId>))
        .route("/v1/projects/{id}/model-grants", get(list_grantee_grants::<ProjectId>))
        .route("/v1/models/{model_id}/grants", get(list_model_grants))
        .route("/v1/models/{model_id}/grants/teams/{grantee_id}", put(put_grant::<TeamId>).delete(delete_grant::<TeamId>))
        .route("/v1/models/{model_id}/grants/projects/{grantee_id}", put(put_grant::<ProjectId>).delete(delete_grant::<ProjectId>))
        .route("/v1/organizations/{id}/model-routes", get(get_routes))
        // A credential name is always under a level, so `reseal-candidates` hides no name.
        .route("/v1/model-credentials/reseal-candidates", get(list_reseal_candidates))
        .route("/v1/model-credentials/{credential_id}/sealed-secret", put(reseal_credential))
}

/// The routes of one level, under a literal prefix.
fn level_routes<L: ScopeLevel>(level: &str) -> Router<AppState> {
    Router::new()
        .route(&format!("/v1/{level}/{{id}}/model-credentials"), get(list_credentials::<L>))
        .route(&format!("/v1/{level}/{{id}}/model-grants/given"), get(list_given_grants::<L>))
        .route(&format!("/v1/{level}/{{id}}/model-credentials/{{name}}"), put(put_credential::<L>).delete(delete_credential::<L>))
        .route(&format!("/v1/{level}/{{id}}/model-credentials/{{name}}/secret"), put(replace_secret::<L>))
        .route(&format!("/v1/{level}/{{id}}/models"), get(list_models::<L>))
        .route(&format!("/v1/{level}/{{id}}/models/{{name}}"), put(put_model::<L>).delete(delete_model::<L>))
        .route(&format!("/v1/{level}/{{id}}/available-models"), get(list_available::<L>))
        .route(&format!("/v1/{level}/{{id}}/scope-model-routes"), get(get_scope_routes::<L>))
        .route(&format!("/v1/{level}/{{id}}/route-credentials/{{credential_id}}"), get(get_route_credential::<L>))
}

fn actor_prn(ctx: &AuthContext) -> Prn {
    ctx.principal_id.prn().clone()
}

/// The service, or `capability-disabled`.
fn svc(s: &AppState) -> Result<&ModelRegistrySvc, ModelsError> {
    match &s.models {
        Some(svc) if s.capabilities.models => Ok(svc),
        _ => Err(ModelsError::Disabled),
    }
}

// --- parsing -------------------------------------------------------------------------------------

fn provider_from_text(text: &str) -> Result<ModelProvider, TenancyError> {
    ModelProvider::parse(text).ok_or(TenancyError::ModelFieldInvalid { field: "provider" })
}

fn state_from_text(text: &str) -> Result<RecordState, TenancyError> {
    RecordState::parse(text).ok_or(TenancyError::ModelFieldInvalid { field: "state" })
}

/// The `api_support` of a body (D13). An absent field and `null` keep the stored value.
fn api_support_from_text(text: Option<&str>) -> Result<ApiSupportInput, TenancyError> {
    match text {
        None => Ok(ApiSupportInput::Absent),
        Some(text) => ApiSupport::parse(text).map(ApiSupportInput::Set).ok_or(TenancyError::ModelFieldInvalid { field: "api_support" }),
    }
}

fn uuid_from_text(text: &str, field: &'static str) -> Result<Uuid, TenancyError> {
    Uuid::parse_str(text).map_err(|_| TenancyError::InvalidUuid(field))
}

fn prices_from_body(p: Option<ModelPricesBody>) -> PriceInput {
    p.map_or_else(PriceInput::default, |p| PriceInput {
        input: p.input,
        output: p.output,
        cache_read: p.cache_read,
        cache_write: p.cache_write,
    })
}

// --- rendering (from the wire messages gRPC serves) ----------------------------------------------

fn provider_name(raw: i32) -> Option<&'static str> {
    match pb::ModelProvider::try_from(raw) {
        Ok(pb::ModelProvider::Anthropic) => Some(ModelProvider::Anthropic.as_str()),
        Ok(pb::ModelProvider::Openai) => Some(ModelProvider::OpenAi.as_str()),
        Ok(pb::ModelProvider::OpenaiCompatible) => Some(ModelProvider::OpenAiCompatible.as_str()),
        _ => None,
    }
}

fn state_name(raw: i32) -> Option<&'static str> {
    match pb::ModelState::try_from(raw) {
        Ok(pb::ModelState::Active) => Some(RecordState::Active.as_str()),
        Ok(pb::ModelState::Disabled) => Some(RecordState::Disabled.as_str()),
        _ => None,
    }
}

fn time(t: &Option<prost_types::Timestamp>) -> Option<String> {
    t.as_ref()
        .and_then(|t| chrono::DateTime::from_timestamp(t.seconds, u32::try_from(t.nanos).unwrap_or(0)))
        .map(|t| t.to_rfc3339())
}

/// Adds `api_support` to the JSON of a model. A model that has no such setting has no key.
fn with_api_support(mut object: Value, raw: i32) -> Value {
    if let WireApiSupport::Value(value) = api_support_from_wire(raw) {
        object["api_support"] = json!(value.as_str());
    }
    object
}

fn credential_json(c: &pb::ModelCredential) -> Value {
    json!({
        "id": c.id,
        "scope_prn": c.scope_prn,
        "name": c.name,
        "provider": provider_name(c.provider),
        "base_url": c.base_url,
        "state": state_name(c.state),
        "source_kind": match pb::SecretSourceKind::try_from(c.source_kind) {
            Ok(pb::SecretSourceKind::Sealed) => Some("sealed"),
            _ => None,
        },
        "secret_hint": (!c.secret_hint.is_empty()).then_some(&c.secret_hint),
        "generation": c.generation,
        "created_at": time(&c.created_at),
        "updated_at": time(&c.updated_at),
    })
}

fn prices_json(p: Option<&pb::ModelPrices>) -> Value {
    let p = p.cloned().unwrap_or_default();
    json!({"input": p.input, "output": p.output, "cache_read": p.cache_read, "cache_write": p.cache_write})
}

fn model_json(m: &pb::Model) -> Value {
    let object = json!({
        "id": m.id,
        "scope_prn": m.scope_prn,
        "name": m.name,
        "credential_id": m.credential_id,
        "vendor_model": m.vendor_model,
        "state": state_name(m.state),
        "max_output_tokens": m.max_output_tokens,
        "context_window_tokens": m.context_window_tokens,
        "prices": prices_json(m.prices.as_ref()),
        "ask_stream_usage": m.ask_stream_usage,
        "created_at": time(&m.created_at),
        "updated_at": time(&m.updated_at),
    });
    with_api_support(object, m.api_support)
}

fn grant_json(g: &pb::ModelGrant) -> Value {
    json!({"model_id": g.model_id, "grantee_prn": g.grantee_prn, "created_at": time(&g.created_at)})
}

fn granted_model_json(m: &pb::GrantedModel) -> Value {
    json!({
        "id": m.id,
        "name": m.name,
        "provider": provider_name(m.provider),
        "owner_scope_prn": m.owner_scope_prn,
        "state": state_name(m.state),
        "credential_state": state_name(m.credential_state),
    })
}

fn available_json(m: &pb::AvailableModel) -> Value {
    let object = json!({
        "name": m.name,
        "provider": provider_name(m.provider),
        "max_output_tokens": m.max_output_tokens,
        "context_window_tokens": m.context_window_tokens,
        "owner_scope_prn": m.owner_scope_prn,
    });
    with_api_support(object, m.api_support)
}

/// A route credential. The sealed blob of an active credential is base64 text.
fn route_credential_json(c: &pb::RouteCredential) -> Value {
    json!({
        "id": c.id,
        "scope_prn": c.scope_prn,
        "provider": provider_name(c.provider),
        "base_url": c.base_url,
        "state": state_name(c.state),
        "generation": c.generation,
        "sealed": c.source.as_ref().map(|pb::route_credential::Source::Sealed(s)| json!({"blob": STANDARD.encode(&s.blob)})),
    })
}

fn route_model_json(m: &pb::RouteModel) -> Value {
    let object = json!({
        "id": m.id,
        "scope_prn": m.scope_prn,
        "name": m.name,
        "vendor_model": m.vendor_model,
        "credential_id": m.credential_id,
        "prices": prices_json(m.prices.as_ref()),
        "created_at": time(&m.created_at),
        "max_output_tokens": m.max_output_tokens,
        "context_window_tokens": m.context_window_tokens,
        "state": state_name(m.state),
        "ask_stream_usage": m.ask_stream_usage,
    });
    with_api_support(object, m.api_support)
}

/// The routes of one caller scope.
fn scope_routes_json(r: &pb::GetScopeModelRoutesResponse) -> Value {
    let mut object = json!({
        "credentials": r.credentials.iter().map(route_credential_json).collect::<Vec<_>>(),
        "models": r.models.iter().map(route_model_json).collect::<Vec<_>>(),
    });
    // A name that does not apply has no key.
    for (key, value) in [("team_id", &r.team_id), ("team_name", &r.team_name), ("project_name", &r.project_name)] {
        if !value.is_empty() {
            object[key] = json!(value);
        }
    }
    object
}

/// One stored credential, in the same shape as an entry of `credentials` of the scope routes.
fn stored_credential_json(r: &pb::GetRouteCredentialResponse) -> Value {
    json!({"credential": r.credential.as_ref().map(route_credential_json)})
}

/// The route set of one organization.
fn routes_json(r: &pb::GetModelRoutesResponse) -> Value {
    json!({
        "credentials": r.credentials.iter().map(route_credential_json).collect::<Vec<_>>(),
        "models": r.models.iter().map(route_model_json).collect::<Vec<_>>(),
        "grants": r.grants.iter().map(|g| json!({"model_id": g.model_id, "grantee_prn": g.grantee_prn})).collect::<Vec<_>>(),
        "project_parents": r.project_parents.iter().map(|p| json!({"project_id": p.project_id, "team_id": p.team_id})).collect::<Vec<_>>(),
    })
}

/// One page of the reseal candidates. Key ids are hex and blobs are base64.
fn reseal_page_json(r: &pb::ListResealCandidatesResponse) -> Value {
    let candidate = |c: &pb::ResealCandidate| {
        json!({
            "credential_id": c.credential_id,
            "scope_prn": c.scope_prn,
            "provider": provider_name(c.provider),
            "base_url": c.base_url,
            "generation": c.generation,
            "sealed_blob": c.sealed.as_ref().map(|s| STANDARD.encode(&s.blob)),
        })
    };
    json!({
        "recipient_key_id": r.recipient_key_id.iter().map(|b| format!("{b:02x}")).collect::<String>(),
        "candidates": r.candidates.iter().map(candidate).collect::<Vec<_>>(),
        "next_cursor": (!r.next_cursor.is_empty()).then_some(&r.next_cursor),
    })
}

// --- credentials ---------------------------------------------------------------------------------

async fn list_credentials<L: ScopeLevel>(State(s): State<AppState>, Extension(ctx): Extension<AuthContext>, path: UuidPath<L>) -> Reply {
    let svc = svc(&s)?;
    let scope = L::scope_prn(&s, path.id).await?;
    let rows = svc.list_credentials(&actor_prn(&ctx), &scope).await?;
    Ok(Json(json!({"credentials": rows.iter().map(|r| credential_json(&credential_to_pb(r))).collect::<Vec<_>>()})))
}

async fn put_credential<L: ScopeLevel>(
    State(s): State<AppState>,
    Extension(ctx): Extension<AuthContext>,
    path: UuidAndSegmentPath<L, ModelCredentialNameSegment>,
    EnvelopeJson(mut b): EnvelopeJson<PutModelCredentialBody>,
) -> Reply {
    // A1: the clear key moves into a `Zeroizing` buffer without a copy, before any step that can
    // fail or wait. An early error or a cancelled request then drops a buffer that zeroizes.
    let secret = b.secret.take().map(|v| SecretInput::Value(Zeroizing::new(v)));
    let svc = svc(&s)?;
    let scope = L::scope_prn(&s, path.id).await?;
    let id = b.id.as_deref().map(|id| uuid_from_text(id, "id")).transpose()?;
    let provider = provider_from_text(&b.provider)?;
    let state = state_from_text(&b.state)?;
    let out = svc.put_credential(&actor_prn(&ctx), &scope, id, &path.segment, provider, b.base_url.as_deref(), state, secret).await?;
    Ok(Json(json!({"credential": credential_json(&credential_to_pb(&out.record)), "created": out.created})))
}

async fn replace_secret<L: ScopeLevel>(
    State(s): State<AppState>,
    Extension(ctx): Extension<AuthContext>,
    path: UuidAndSegmentPath<L, ModelCredentialNameSegment>,
    EnvelopeJson(mut b): EnvelopeJson<ReplaceModelCredentialSecretBody>,
) -> Reply {
    // A1: as in `put_credential`, the clear key is in a `Zeroizing` buffer before any fallible step.
    let secret = SecretInput::Value(Zeroizing::new(std::mem::take(&mut b.secret)));
    let svc = svc(&s)?;
    let scope = L::scope_prn(&s, path.id).await?;
    let provider = b.provider.as_deref().map(provider_from_text).transpose()?;
    let base_url = match (b.clear_base_url, b.base_url) {
        (true, Some(_)) => return Err(TenancyError::MutuallyExclusiveFields("base_url").into()),
        (true, None) => BaseUrlChange::Clear,
        (false, Some(url)) => BaseUrlChange::Set(url),
        (false, None) => BaseUrlChange::Keep,
    };
    let row = svc.replace_credential_secret(&actor_prn(&ctx), &scope, &path.segment, secret, provider, base_url).await?;
    Ok(Json(json!({"credential": credential_json(&credential_to_pb(&row))})))
}

async fn delete_credential<L: ScopeLevel>(State(s): State<AppState>, Extension(ctx): Extension<AuthContext>, path: UuidAndSegmentPath<L, ModelCredentialNameSegment>) -> Reply {
    let svc = svc(&s)?;
    let scope = L::scope_prn(&s, path.id).await?;
    let deleted = svc.delete_credential(&actor_prn(&ctx), &scope, &path.segment).await?;
    Ok(Json(json!({"deleted": deleted})))
}

// --- models --------------------------------------------------------------------------------------

async fn list_models<L: ScopeLevel>(State(s): State<AppState>, Extension(ctx): Extension<AuthContext>, path: UuidPath<L>) -> Reply {
    let svc = svc(&s)?;
    let scope = L::scope_prn(&s, path.id).await?;
    let rows = svc.list_models(&actor_prn(&ctx), &scope).await?;
    Ok(Json(json!({"models": rows.iter().map(|r| model_json(&model_to_pb(r))).collect::<Vec<_>>()})))
}

async fn put_model<L: ScopeLevel>(
    State(s): State<AppState>,
    Extension(ctx): Extension<AuthContext>,
    path: UuidAndSegmentPath<L, ModelNameSegment>,
    EnvelopeJson(b): EnvelopeJson<PutModelBody>,
) -> Reply {
    let svc = svc(&s)?;
    let scope = L::scope_prn(&s, path.id).await?;
    let input = ModelInput {
        name: path.segment,
        credential_id: uuid_from_text(&b.credential_id, "credential_id")?,
        vendor_model: b.vendor_model,
        state: state_from_text(&b.state)?,
        max_output_tokens: b.max_output_tokens,
        context_window_tokens: b.context_window_tokens,
        prices: prices_from_body(b.prices),
        api_support: api_support_from_text(b.api_support.as_deref())?,
        ask_stream_usage: b.ask_stream_usage,
    };
    let out = svc.put_model(&actor_prn(&ctx), &scope, input).await?;
    Ok(Json(json!({"model": model_json(&model_to_pb(&out.record)), "created": out.created})))
}

async fn delete_model<L: ScopeLevel>(State(s): State<AppState>, Extension(ctx): Extension<AuthContext>, path: UuidAndSegmentPath<L, ModelNameSegment>) -> Reply {
    let svc = svc(&s)?;
    let scope = L::scope_prn(&s, path.id).await?;
    let deleted = svc.delete_model(&actor_prn(&ctx), &scope, &path.segment).await?;
    Ok(Json(json!({"deleted": deleted})))
}

async fn list_available<L: ScopeLevel>(State(s): State<AppState>, Extension(ctx): Extension<AuthContext>, path: UuidPath<L>) -> Reply {
    let svc = svc(&s)?;
    let scope = L::scope_prn(&s, path.id).await?;
    // `Forbidden` (a root key, or a key asking for another scope) stays a 403.
    let rows = svc.list_available(&actor_prn(&ctx), &ctx.credential, Some(&scope)).await?;
    Ok(Json(json!({"models": rows.iter().map(|r| available_json(&available_to_pb(r))).collect::<Vec<_>>()})))
}

// --- grants --------------------------------------------------------------------------------------

/// The JSON of a grant list, with the granted models.
fn grant_list_json(list: &GrantList) -> Json<Value> {
    Json(json!({
        "grants": list.grants.iter().map(|r| grant_json(&grant_to_pb(r))).collect::<Vec<_>>(),
        "models": list.models.iter().map(|r| granted_model_json(&granted_model_to_pb(r))).collect::<Vec<_>>(),
    }))
}

async fn list_grantee_grants<L: ScopeLevel>(State(s): State<AppState>, Extension(ctx): Extension<AuthContext>, path: UuidPath<L>) -> Reply {
    let svc = svc(&s)?;
    let grantee = L::scope_prn(&s, path.id).await?;
    let list = svc.list_grants(&actor_prn(&ctx), GrantSubject::Grantee(grantee)).await?;
    Ok(grant_list_json(&list))
}

/// The grants of the models that the scope owns.
async fn list_given_grants<L: ScopeLevel>(State(s): State<AppState>, Extension(ctx): Extension<AuthContext>, path: UuidPath<L>) -> Reply {
    let svc = svc(&s)?;
    let owner = L::scope_prn(&s, path.id).await?;
    let list = svc.list_grants(&actor_prn(&ctx), GrantSubject::Owner(owner)).await?;
    Ok(grant_list_json(&list))
}

async fn list_model_grants(State(s): State<AppState>, Extension(ctx): Extension<AuthContext>, path: UuidPath<ModelId>) -> Reply {
    let svc = svc(&s)?;
    let list = svc.list_grants(&actor_prn(&ctx), GrantSubject::Model(path.id)).await?;
    Ok(grant_list_json(&list))
}

async fn put_grant<L: ScopeLevel>(State(s): State<AppState>, Extension(ctx): Extension<AuthContext>, path: UuidPathPair<ModelId, L>) -> Reply {
    let svc = svc(&s)?;
    let grantee = L::scope_prn(&s, path.second).await?;
    let out = svc.put_grant(&actor_prn(&ctx), path.first, &grantee).await?;
    Ok(Json(json!({"grant": grant_json(&grant_to_pb(&out.record)), "created": out.created})))
}

async fn delete_grant<L: ScopeLevel>(State(s): State<AppState>, Extension(ctx): Extension<AuthContext>, path: UuidPathPair<ModelId, L>) -> Reply {
    let svc = svc(&s)?;
    let grantee = L::scope_prn(&s, path.second).await?;
    let deleted = svc.delete_grant(&actor_prn(&ctx), path.first, &grantee).await?;
    Ok(Json(json!({"deleted": deleted})))
}

// --- routes --------------------------------------------------------------------------------------

async fn get_scope_routes<L: ScopeLevel>(State(s): State<AppState>, Extension(ctx): Extension<AuthContext>, path: UuidPath<L>) -> Reply {
    let svc = svc(&s)?;
    let scope = L::scope_prn(&s, path.id).await?;
    let routes = svc.scope_model_routes(&actor_prn(&ctx), &scope).await?;
    Ok(Json(scope_routes_json(&scope_routes_to_pb(routes))))
}

async fn get_route_credential<L: ScopeLevel>(State(s): State<AppState>, Extension(ctx): Extension<AuthContext>, path: UuidPathPair<L, CredentialId>) -> Reply {
    let svc = svc(&s)?;
    let scope = L::scope_prn(&s, path.first).await?;
    let stored = svc.route_credential(&actor_prn(&ctx), &scope, path.second).await?;
    Ok(Json(stored_credential_json(&stored_credential_to_pb(stored))))
}

async fn get_routes(State(s): State<AppState>, Extension(ctx): Extension<AuthContext>, path: UuidPath<OrganizationId>) -> Reply {
    let svc = svc(&s)?;
    let (set, blobs) = svc.model_routes(&actor_prn(&ctx), path.id).await?;
    Ok(Json(routes_json(&routes_to_pb(&set, blobs))))
}

// --- reseal (SMA-994) ----------------------------------------------------------------------------

async fn list_reseal_candidates(State(s): State<AppState>, Extension(ctx): Extension<AuthContext>, EnvelopeQuery(q): EnvelopeQuery<ResealCandidatesQuery>) -> Reply {
    let svc = svc(&s)?;
    // An empty cursor is the first page, as on the wire.
    let cursor = q.cursor.as_deref().filter(|c| !c.is_empty()).map(|c| uuid_from_text(c, "cursor")).transpose()?;
    let page = svc.list_reseal_candidates(&actor_prn(&ctx), cursor, q.limit.unwrap_or(0), false).await?;
    Ok(Json(reseal_page_json(&reseal_page_to_pb(page))))
}

async fn reseal_credential(State(s): State<AppState>, Extension(ctx): Extension<AuthContext>, path: UuidPath<CredentialId>, EnvelopeJson(b): EnvelopeJson<ResealModelCredentialBody>) -> Reply {
    let svc = svc(&s)?;
    let input = ResealInput {
        scope: Prn::parse(&b.scope_prn).map_err(|e| TenancyError::InvalidPrn(e.kind().to_owned()))?,
        credential_id: path.id,
        expected_generation: b.expected_generation,
        expected_key_id: KeyId::from_hex(&b.expected_key_id).ok_or(TenancyError::ModelFieldInvalid { field: "expected_key_id" })?,
        sealed: STANDARD.decode(&b.sealed_blob).map_err(|_| TenancyError::ModelFieldInvalid { field: "sealed_blob" })?,
    };
    let generation = svc.reseal_credential(&actor_prn(&ctx), input).await?;
    Ok(Json(json!({"generation": generation})))
}
