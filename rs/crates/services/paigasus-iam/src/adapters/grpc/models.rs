// SPDX-License-Identifier: Apache-2.0

//! `ModelGrpc`: the `ModelService` gRPC server (16 RPCs, SMA-986 Task 12, spec sections 5.1 to
//! 5.3; the two reseal RPCs are from SMA-994). A thin adapter over `AppState.models`: check the
//! capability, parse the wire values, call the service with the bearer-resolved actor, convert the
//! result.
//!
//! **Capability.** The service is always registered. Each RPC first checks that
//! `state.models` exists AND `state.capabilities.models` is on, and answers
//! `capability-disabled("iam.models")` otherwise. The capability is on only when
//! `model_credentials.recipient_public_key_file` is set.
//!
//! **A1: no secret on the wire.** The clear key arrives in `ModelCredentialSecret.value` and goes
//! into a `Zeroizing<String>` at once. This file logs no request and takes no `Debug` of one. No
//! response holds a secret or a sealed blob, except `GetScopeModelRoutes`, `GetRouteCredential`,
//! the deprecated `GetModelRoutes` and `ListResealCandidates`. The gateway reads the first three.
//! They need `ReadModelRoutes`: the role `tool_policy_reader` and `platform_admin` have it.
//! `ListResealCandidates` and `ResealModelCredential` need `ResealModelCredentials` at Root: the
//! role `model_credential_resealer` and `platform_admin` have it. The service returns a
//! `CredentialRow` WITH its sealed blob, so [`credential_to_pb`] maps it to the proto
//! `ModelCredential`, which has no blob field.

use std::collections::HashMap;
use std::time::Instant;

use paigasus_iam_core::authz::model::root_prn;
use paigasus_iam_core::model_registry::{
    ApiSupport, CredentialRow, GrantRow, GrantedModelRow, Grantee, ModelProvider, ModelView, OwnerScope, Prices, RecordState, RouteCredential, RouteModel, RouteSet, SourceKind, WireApiSupport,
    api_support_from_wire, api_support_to_wire, effective_api_support, effective_ask_stream_usage,
};
use paigasus_iam_core::{OrganizationId, ProjectId, TeamId};
use paigasus_kernel::Prn;
use paigasus_model_seal::KeyId;
use paigasus_observability::record_grpc;
use paigasus_proto::paigasus::iam::v1 as pb;
use paigasus_proto::paigasus::iam::v1::model_service_server::ModelService;
use tonic::{Request, Response, Status};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::convert;
use crate::adapters::auth::AuthContext;
use crate::adapters::http::{AppState, ModelRegistrySvc};
use crate::application::error::TenancyError;
use crate::application::models::grants::GrantSubject;
use crate::application::models::models::{ApiSupportInput, ModelInput, PriceInput};
use crate::application::models::reseal::{ResealInput, ResealPage};
use crate::application::models::routes::{AvailableModel, ScopeModelRoutes, StoredRouteCredential};
use crate::application::models::{BaseUrlChange, SecretInput};

/// The capability key in `capability-disabled` metadata.
const CAPABILITY: &str = "iam.models";

/// The `ModelService` gRPC server.
pub struct ModelGrpc {
    state: AppState,
}

impl ModelGrpc {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }

    /// The service, or `capability-disabled` when the feature is off.
    fn svc(&self) -> Result<&ModelRegistrySvc, Status> {
        match &self.state.models {
            Some(svc) if self.state.capabilities.models => Ok(svc),
            _ => Err(convert::capability_disabled(CAPABILITY)),
        }
    }
}

fn auth<T>(request: &Request<T>) -> Result<&AuthContext, Status> {
    request.extensions().get::<AuthContext>().ok_or_else(convert::missing_auth_context)
}

fn actor<T>(request: &Request<T>) -> Result<Prn, Status> {
    auth(request).map(|ctx| ctx.principal_id.prn().clone())
}

fn invalid(e: TenancyError) -> Status {
    convert::status_to_grpc(e)
}

/// A PRN field. An empty text is a missing field.
fn prn_from_wire(text: &str, field: &'static str) -> Result<Prn, Status> {
    if text.is_empty() {
        return Err(invalid(TenancyError::MissingRequiredField(field)));
    }
    Prn::parse(text).map_err(|e| invalid(TenancyError::InvalidPrn(e.kind().to_owned())))
}

pub(super) fn uuid_from_wire(text: &str, field: &'static str) -> Result<Uuid, Status> {
    if text.is_empty() {
        return Err(invalid(TenancyError::MissingRequiredField(field)));
    }
    Uuid::parse_str(text).map_err(|_| invalid(TenancyError::InvalidUuid(field)))
}

/// A key id field: exactly 8 bytes.
fn key_id_from_wire(bytes: &[u8], field: &'static str) -> Result<KeyId, Status> {
    let id = <[u8; 8]>::try_from(bytes).map_err(|_| invalid(TenancyError::ModelFieldInvalid { field }))?;
    Ok(KeyId::from_bytes(id))
}

/// The wire provider. `UNSPECIFIED` and an unknown number are a missing field.
fn provider_from_wire(raw: i32) -> Result<ModelProvider, Status> {
    match pb::ModelProvider::try_from(raw) {
        Ok(pb::ModelProvider::Anthropic) => Ok(ModelProvider::Anthropic),
        Ok(pb::ModelProvider::Openai) => Ok(ModelProvider::OpenAi),
        Ok(pb::ModelProvider::OpenaiCompatible) => Ok(ModelProvider::OpenAiCompatible),
        _ => Err(invalid(TenancyError::MissingRequiredField("provider"))),
    }
}

fn provider_to_pb(p: ModelProvider) -> i32 {
    (match p {
        ModelProvider::Anthropic => pb::ModelProvider::Anthropic,
        ModelProvider::OpenAi => pb::ModelProvider::Openai,
        ModelProvider::OpenAiCompatible => pb::ModelProvider::OpenaiCompatible,
    }) as i32
}

/// The wire state. `UNSPECIFIED` and an unknown number are a missing field: a write must say
/// what state it sets.
fn state_from_wire(raw: i32) -> Result<RecordState, Status> {
    match pb::ModelState::try_from(raw) {
        Ok(pb::ModelState::Active) => Ok(RecordState::Active),
        Ok(pb::ModelState::Disabled) => Ok(RecordState::Disabled),
        _ => Err(invalid(TenancyError::MissingRequiredField("state"))),
    }
}

fn state_to_pb(s: RecordState) -> i32 {
    (match s {
        RecordState::Active => pb::ModelState::Active,
        RecordState::Disabled => pb::ModelState::Disabled,
    }) as i32
}

/// The `api_support` of a write (D12, D13). No field keeps the stored value, `UNSPECIFIED` stores
/// no value, and an unknown number is refused.
fn api_support_input(raw: Option<i32>) -> Result<ApiSupportInput, Status> {
    match raw.map(api_support_from_wire) {
        None => Ok(ApiSupportInput::Absent),
        Some(WireApiSupport::NotStored) => Ok(ApiSupportInput::Unset),
        Some(WireApiSupport::Value(value)) => Ok(ApiSupportInput::Set(value)),
        Some(WireApiSupport::Unknown(_)) => Err(invalid(TenancyError::ModelFieldInvalid { field: "api_support" })),
    }
}

/// The PRN of an owner scope in `org`.
pub(crate) fn owner_prn(org: Uuid, owner: OwnerScope) -> String {
    match owner {
        OwnerScope::Org => OrganizationId::from_uuid(org).prn().canonical(),
        OwnerScope::Team(t) => TeamId::from_parts(org, t).prn().canonical(),
        OwnerScope::Project(p) => ProjectId::from_parts(org, p).prn().canonical(),
    }
}

pub(crate) fn grantee_prn(org: Uuid, grantee: Grantee) -> String {
    match grantee {
        Grantee::Team(t) => TeamId::from_parts(org, t).prn().canonical(),
        Grantee::Project(p) => ProjectId::from_parts(org, p).prn().canonical(),
    }
}

/// The secret of a request. The clear key goes into a `Zeroizing` buffer by move, with no copy.
/// A `secret` message without a known source (for example a source kind of a newer client) is
/// a `Kind`, which the service always refuses.
fn secret_from_wire(secret: pb::ModelCredentialSecret) -> SecretInput {
    match secret.source {
        Some(pb::model_credential_secret::Source::Value(value)) => SecretInput::Value(Zeroizing::new(value)),
        None => SecretInput::Kind("unknown".to_owned()),
    }
}

/// The wire form of a credential: metadata only. It copies no field that holds the sealed blob.
pub(crate) fn credential_to_pb(c: &CredentialRow) -> pb::ModelCredential {
    pb::ModelCredential {
        id: c.id.to_string(),
        scope_prn: owner_prn(c.org, c.owner),
        name: c.name.clone(),
        provider: provider_to_pb(c.provider),
        base_url: c.base_url.clone(),
        state: state_to_pb(c.state),
        source_kind: (match c.source_kind {
            SourceKind::Sealed => pb::SecretSourceKind::Sealed,
        }) as i32,
        secret_hint: c.secret_hint.clone().unwrap_or_default(),
        generation: c.generation,
        created_at: Some(convert::ts(c.created_at)),
        updated_at: Some(convert::ts(c.updated_at)),
    }
}

fn prices_to_pb(p: &Prices) -> pb::ModelPrices {
    let text = |d: &Option<paigasus_iam_core::model_registry::Decimal>| d.as_ref().map(|d| d.as_str().to_owned());
    pb::ModelPrices {
        input: text(&p.input),
        output: text(&p.output),
        cache_read: text(&p.cache_read),
        cache_write: text(&p.cache_write),
    }
}

fn prices_from_wire(p: Option<pb::ModelPrices>) -> PriceInput {
    p.map_or_else(PriceInput::default, |p| PriceInput {
        input: p.input,
        output: p.output,
        cache_read: p.cache_read,
        cache_write: p.cache_write,
    })
}

/// The wire form of a model. `api_support` and `ask_stream_usage` are the values that apply, not the
/// stored values.
pub(crate) fn model_to_pb(view: &ModelView) -> pb::Model {
    let m = &view.row;
    pb::Model {
        id: m.id.to_string(),
        scope_prn: owner_prn(m.org, m.owner),
        name: m.name.clone(),
        credential_id: m.credential_id.to_string(),
        vendor_model: m.vendor_model.clone(),
        state: state_to_pb(m.state),
        max_output_tokens: m.max_output_tokens,
        context_window_tokens: m.context_window_tokens,
        prices: Some(prices_to_pb(&m.prices)),
        created_at: Some(convert::ts(m.created_at)),
        updated_at: Some(convert::ts(m.updated_at)),
        api_support: api_support_to_wire(view.api_support()),
        ask_stream_usage: view.ask_stream_usage(),
    }
}

pub(crate) fn grant_to_pb(g: &GrantRow) -> pb::ModelGrant {
    pb::ModelGrant {
        model_id: g.model_id.to_string(),
        grantee_prn: grantee_prn(g.org, g.grantee),
        created_at: Some(convert::ts(g.created_at)),
    }
}

pub(crate) fn granted_model_to_pb(m: &GrantedModelRow) -> pb::GrantedModel {
    pb::GrantedModel {
        id: m.id.to_string(),
        name: m.name.clone(),
        provider: provider_to_pb(m.provider),
        owner_scope_prn: owner_prn(m.org, m.owner),
        state: state_to_pb(m.state),
        credential_state: state_to_pb(m.credential_state),
    }
}

pub(crate) fn available_to_pb(m: &AvailableModel) -> pb::AvailableModel {
    pb::AvailableModel {
        name: m.name.clone(),
        provider: provider_to_pb(m.provider),
        max_output_tokens: m.max_output_tokens,
        context_window_tokens: m.context_window_tokens,
        owner_scope_prn: owner_prn(m.org, m.owner),
        api_support: api_support_to_wire(m.api_support),
    }
}

/// The wire form of a route credential of organization `org`. `blob` is its sealed blob.
fn route_credential_to_pb(org: Uuid, c: &RouteCredential, blob: Option<Vec<u8>>) -> pb::RouteCredential {
    pb::RouteCredential {
        id: c.id.to_string(),
        scope_prn: owner_prn(org, c.owner),
        provider: provider_to_pb(c.provider),
        base_url: c.base_url.clone(),
        state: state_to_pb(c.state),
        generation: c.generation,
        source: blob.map(|blob| pb::route_credential::Source::Sealed(pb::SealedSource { blob: blob.into() })),
    }
}

/// The wire form of the route models of organization `org`. The provider of the credential of a
/// model gives the `api_support` and the `ask_stream_usage` that apply to it.
fn route_models_to_pb(org: Uuid, models: &[RouteModel], credentials: &[RouteCredential]) -> Vec<pb::RouteModel> {
    let providers: HashMap<Uuid, ModelProvider> = credentials.iter().map(|c| (c.id, c.provider)).collect();
    models
        .iter()
        .map(|m| {
            let provider = providers.get(&m.credential_id).copied();
            let api_support = provider.and_then(|provider| effective_api_support(provider, m.api_support));
            let ask_stream_usage = provider.is_some_and(|provider| effective_ask_stream_usage(provider, m.ask_stream_usage));
            route_model_to_pb(org, m, api_support, ask_stream_usage)
        })
        .collect()
}

/// The wire form of a route model of organization `org`.
fn route_model_to_pb(org: Uuid, m: &RouteModel, api_support: Option<ApiSupport>, ask_stream_usage: bool) -> pb::RouteModel {
    pb::RouteModel {
        id: m.id.to_string(),
        scope_prn: owner_prn(org, m.owner),
        name: m.name.clone(),
        vendor_model: m.vendor_model.clone(),
        credential_id: m.credential_id.to_string(),
        prices: Some(prices_to_pb(&m.prices)),
        created_at: Some(convert::ts(m.created_at)),
        max_output_tokens: m.max_output_tokens,
        context_window_tokens: m.context_window_tokens,
        state: state_to_pb(m.state),
        api_support: api_support_to_wire(api_support),
        ask_stream_usage,
    }
}

/// The answer of `GetScopeModelRoutes`. A credential carries its sealed blob when it has one: only
/// an active credential has one in `blobs`.
pub(crate) fn scope_routes_to_pb(routes: ScopeModelRoutes) -> pb::GetScopeModelRoutesResponse {
    let ScopeModelRoutes {
        org,
        models,
        credentials,
        mut blobs,
        scope_names,
    } = routes;
    pb::GetScopeModelRoutesResponse {
        models: route_models_to_pb(org, &models, &credentials),
        credentials: credentials.iter().map(|c| route_credential_to_pb(org, c, blobs.remove(&c.id))).collect(),
        team_id: scope_names.team_id.map(|id| id.to_string()).unwrap_or_default(),
        team_name: scope_names.team_name.unwrap_or_default(),
        project_name: scope_names.project_name.unwrap_or_default(),
    }
}

/// The answer of `GetRouteCredential`. An active credential carries its sealed blob.
pub(crate) fn stored_credential_to_pb(stored: StoredRouteCredential) -> pb::GetRouteCredentialResponse {
    let StoredRouteCredential { org, credential, blob } = stored;
    pb::GetRouteCredentialResponse {
        credential: Some(route_credential_to_pb(org, &credential, blob)),
    }
}

/// The `credential_id` of the marker row (SMA-1178). It is not a credential id on purpose: a
/// command that does not know the export store cannot read the row, and so reports no success.
const USAGE_EXPORT_MARKER_ID: &str = "usage-export-targets";

/// The marker row of the reseal list: at least one usage export blob uses an old key. The caller
/// needs only `ResealModelCredentials`, so the row has no organization, target id, count or blob.
fn usage_export_marker() -> pb::ResealCandidate {
    pb::ResealCandidate {
        credential_id: USAGE_EXPORT_MARKER_ID.to_owned(),
        scope_prn: root_prn().canonical(),
        provider: pb::ModelProvider::Unspecified as i32,
        base_url: None,
        generation: 0,
        sealed: None,
    }
}

/// The answer of `ListResealCandidates`. A candidate has the fields of the AAD and the sealed blob.
/// It has no name and no hint. The marker row comes after the real rows and changes no cursor.
pub(crate) fn reseal_page_to_pb(page: ResealPage) -> pb::ListResealCandidatesResponse {
    let mut candidates: Vec<pb::ResealCandidate> = page
        .candidates
        .into_iter()
        .map(|c| pb::ResealCandidate {
            credential_id: c.id.to_string(),
            scope_prn: owner_prn(c.org, c.owner),
            provider: provider_to_pb(c.provider),
            base_url: c.base_url,
            generation: c.generation,
            sealed: c.sealed.map(|blob| pb::SealedSource { blob: blob.into() }),
        })
        .collect();
    if page.usage_export_left {
        candidates.push(usage_export_marker());
    }
    pb::ListResealCandidatesResponse {
        recipient_key_id: page.recipient_key_id.as_bytes().to_vec().into(),
        candidates,
        next_cursor: page.next_cursor.map(|id| id.to_string()).unwrap_or_default(),
    }
}

/// The route set of `GetModelRoutes`. A credential carries its sealed blob when it has one: only
/// an active credential has one in `blobs`.
pub(crate) fn routes_to_pb(set: &RouteSet, mut blobs: HashMap<Uuid, Vec<u8>>) -> pb::GetModelRoutesResponse {
    let org = set.org;
    let mut project_parents: Vec<pb::ProjectParent> = set
        .project_teams
        .iter()
        .map(|(project, team)| pb::ProjectParent {
            project_id: project.to_string(),
            team_id: team.to_string(),
        })
        .collect();
    project_parents.sort_by(|a, b| a.project_id.cmp(&b.project_id));
    pb::GetModelRoutesResponse {
        credentials: set.credentials.iter().map(|c| route_credential_to_pb(org, c, blobs.remove(&c.id))).collect(),
        models: route_models_to_pb(org, &set.models, &set.credentials),
        grants: set
            .grants
            .iter()
            .map(|g| pb::ModelGrant {
                model_id: g.model_id.to_string(),
                grantee_prn: grantee_prn(org, g.grantee),
                created_at: None,
            })
            .collect(),
        project_parents,
    }
}

#[tonic::async_trait]
impl ModelService for ModelGrpc {
    async fn put_model_credential(&self, request: Request<pb::PutModelCredentialRequest>) -> Result<Response<pb::PutModelCredentialResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::PutModelCredentialResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let scope = prn_from_wire(&req.scope_prn, "scope_prn")?;
            let id = req.id.as_deref().map(|id| uuid_from_wire(id, "id")).transpose()?;
            let provider = provider_from_wire(req.provider)?;
            let state = state_from_wire(req.state)?;
            let secret = req.secret.map(secret_from_wire);
            let out = svc
                .put_credential(&actor, &scope, id, &req.name, provider, req.base_url.as_deref(), state, secret)
                .await
                .map_err(invalid)?;
            Ok(Response::new(pb::PutModelCredentialResponse {
                credential: Some(credential_to_pb(&out.record)),
                created: out.created,
            }))
        }
        .await;
        record_grpc("Model", "PutModelCredential", started, &result);
        result
    }

    async fn replace_model_credential_secret(&self, request: Request<pb::ReplaceModelCredentialSecretRequest>) -> Result<Response<pb::ReplaceModelCredentialSecretResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::ReplaceModelCredentialSecretResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let scope = prn_from_wire(&req.scope_prn, "scope_prn")?;
            let secret = secret_from_wire(req.secret.ok_or_else(|| invalid(TenancyError::MissingRequiredField("secret")))?);
            let provider = req.provider.map(provider_from_wire).transpose()?;
            let base_url = match (req.clear_base_url, req.base_url) {
                (true, Some(_)) => return Err(invalid(TenancyError::MutuallyExclusiveFields("base_url"))),
                (true, None) => BaseUrlChange::Clear,
                (false, Some(url)) => BaseUrlChange::Set(url),
                (false, None) => BaseUrlChange::Keep,
            };
            let row = svc.replace_credential_secret(&actor, &scope, &req.name, secret, provider, base_url).await.map_err(invalid)?;
            Ok(Response::new(pb::ReplaceModelCredentialSecretResponse {
                credential: Some(credential_to_pb(&row)),
            }))
        }
        .await;
        record_grpc("Model", "ReplaceModelCredentialSecret", started, &result);
        result
    }

    async fn delete_model_credential(&self, request: Request<pb::DeleteModelCredentialRequest>) -> Result<Response<pb::DeleteModelCredentialResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::DeleteModelCredentialResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let scope = prn_from_wire(&req.scope_prn, "scope_prn")?;
            let deleted = svc.delete_credential(&actor, &scope, &req.name).await.map_err(invalid)?;
            Ok(Response::new(pb::DeleteModelCredentialResponse { deleted }))
        }
        .await;
        record_grpc("Model", "DeleteModelCredential", started, &result);
        result
    }

    async fn list_model_credentials(&self, request: Request<pb::ListModelCredentialsRequest>) -> Result<Response<pb::ListModelCredentialsResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::ListModelCredentialsResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let scope = prn_from_wire(&request.get_ref().scope_prn, "scope_prn")?;
            let rows = svc.list_credentials(&actor, &scope).await.map_err(invalid)?;
            Ok(Response::new(pb::ListModelCredentialsResponse {
                credentials: rows.iter().map(credential_to_pb).collect(),
            }))
        }
        .await;
        record_grpc("Model", "ListModelCredentials", started, &result);
        result
    }

    async fn put_model(&self, request: Request<pb::PutModelRequest>) -> Result<Response<pb::PutModelResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::PutModelResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let scope = prn_from_wire(&req.scope_prn, "scope_prn")?;
            let input = ModelInput {
                name: req.name,
                credential_id: uuid_from_wire(&req.credential_id, "credential_id")?,
                vendor_model: req.vendor_model,
                state: state_from_wire(req.state)?,
                max_output_tokens: req.max_output_tokens,
                context_window_tokens: req.context_window_tokens,
                prices: prices_from_wire(req.prices),
                api_support: api_support_input(req.api_support)?,
                ask_stream_usage: req.ask_stream_usage,
            };
            let out = svc.put_model(&actor, &scope, input).await.map_err(invalid)?;
            Ok(Response::new(pb::PutModelResponse {
                model: Some(model_to_pb(&out.record)),
                created: out.created,
            }))
        }
        .await;
        record_grpc("Model", "PutModel", started, &result);
        result
    }

    async fn delete_model(&self, request: Request<pb::DeleteModelRequest>) -> Result<Response<pb::DeleteModelResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::DeleteModelResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let scope = prn_from_wire(&req.scope_prn, "scope_prn")?;
            let deleted = svc.delete_model(&actor, &scope, &req.name).await.map_err(invalid)?;
            Ok(Response::new(pb::DeleteModelResponse { deleted }))
        }
        .await;
        record_grpc("Model", "DeleteModel", started, &result);
        result
    }

    async fn list_models(&self, request: Request<pb::ListModelsRequest>) -> Result<Response<pb::ListModelsResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::ListModelsResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let scope = prn_from_wire(&request.get_ref().scope_prn, "scope_prn")?;
            let rows = svc.list_models(&actor, &scope).await.map_err(invalid)?;
            Ok(Response::new(pb::ListModelsResponse {
                models: rows.iter().map(model_to_pb).collect(),
            }))
        }
        .await;
        record_grpc("Model", "ListModels", started, &result);
        result
    }

    async fn put_model_grant(&self, request: Request<pb::PutModelGrantRequest>) -> Result<Response<pb::PutModelGrantResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::PutModelGrantResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let model_id = uuid_from_wire(&req.model_id, "model_id")?;
            let grantee = prn_from_wire(&req.grantee_prn, "grantee_prn")?;
            let out = svc.put_grant(&actor, model_id, &grantee).await.map_err(invalid)?;
            Ok(Response::new(pb::PutModelGrantResponse {
                grant: Some(grant_to_pb(&out.record)),
                created: out.created,
            }))
        }
        .await;
        record_grpc("Model", "PutModelGrant", started, &result);
        result
    }

    async fn delete_model_grant(&self, request: Request<pb::DeleteModelGrantRequest>) -> Result<Response<pb::DeleteModelGrantResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::DeleteModelGrantResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let model_id = uuid_from_wire(&req.model_id, "model_id")?;
            let grantee = prn_from_wire(&req.grantee_prn, "grantee_prn")?;
            let deleted = svc.delete_grant(&actor, model_id, &grantee).await.map_err(invalid)?;
            Ok(Response::new(pb::DeleteModelGrantResponse { deleted }))
        }
        .await;
        record_grpc("Model", "DeleteModelGrant", started, &result);
        result
    }

    async fn list_model_grants(&self, request: Request<pb::ListModelGrantsRequest>) -> Result<Response<pb::ListModelGrantsResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::ListModelGrantsResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let subject = match request.into_inner().subject {
                None => return Err(invalid(TenancyError::MissingRequiredField("subject"))),
                Some(pb::list_model_grants_request::Subject::ModelId(id)) => GrantSubject::Model(uuid_from_wire(&id, "model_id")?),
                Some(pb::list_model_grants_request::Subject::GranteePrn(prn)) => GrantSubject::Grantee(prn_from_wire(&prn, "grantee_prn")?),
                Some(pb::list_model_grants_request::Subject::OwnerScopePrn(prn)) => GrantSubject::Owner(prn_from_wire(&prn, "owner_scope_prn")?),
            };
            let list = svc.list_grants(&actor, subject).await.map_err(invalid)?;
            Ok(Response::new(pb::ListModelGrantsResponse {
                grants: list.grants.iter().map(grant_to_pb).collect(),
                models: list.models.iter().map(granted_model_to_pb).collect(),
            }))
        }
        .await;
        record_grpc("Model", "ListModelGrants", started, &result);
        result
    }

    async fn list_available_models(&self, request: Request<pb::ListAvailableModelsRequest>) -> Result<Response<pb::ListAvailableModelsResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::ListAvailableModelsResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let credential = auth(&request)?.credential.clone();
            let requested = match request.get_ref().scope_prn.as_str() {
                "" => None,
                text => Some(prn_from_wire(text, "scope_prn")?),
            };
            // `TenancyError::Forbidden` (a root key, or a key asking for another scope) stays a
            // PERMISSION_DENIED here.
            let rows = svc.list_available(&actor, &credential, requested.as_ref()).await.map_err(invalid)?;
            Ok(Response::new(pb::ListAvailableModelsResponse {
                models: rows.iter().map(available_to_pb).collect(),
            }))
        }
        .await;
        record_grpc("Model", "ListAvailableModels", started, &result);
        result
    }

    async fn get_model_routes(&self, request: Request<pb::GetModelRoutesRequest>) -> Result<Response<pb::GetModelRoutesResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::GetModelRoutesResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let (org, _) = convert::node_uuid(&request.get_ref().org_prn, "organization")?;
            let (set, blobs) = svc.model_routes(&actor, org).await.map_err(invalid)?;
            Ok(Response::new(routes_to_pb(&set, blobs)))
        }
        .await;
        record_grpc("Model", "GetModelRoutes", started, &result);
        result
    }

    async fn get_scope_model_routes(&self, request: Request<pb::GetScopeModelRoutesRequest>) -> Result<Response<pb::GetScopeModelRoutesResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::GetScopeModelRoutesResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let scope = prn_from_wire(&request.get_ref().scope_prn, "scope_prn")?;
            let routes = svc.scope_model_routes(&actor, &scope).await.map_err(invalid)?;
            Ok(Response::new(scope_routes_to_pb(routes)))
        }
        .await;
        record_grpc("Model", "GetScopeModelRoutes", started, &result);
        result
    }

    async fn get_route_credential(&self, request: Request<pb::GetRouteCredentialRequest>) -> Result<Response<pb::GetRouteCredentialResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::GetRouteCredentialResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.get_ref();
            let scope = prn_from_wire(&req.scope_prn, "scope_prn")?;
            let id = uuid_from_wire(&req.credential_id, "credential_id")?;
            let stored = svc.route_credential(&actor, &scope, id).await.map_err(invalid)?;
            Ok(Response::new(stored_credential_to_pb(stored)))
        }
        .await;
        record_grpc("Model", "GetRouteCredential", started, &result);
        result
    }

    async fn list_reseal_candidates(&self, request: Request<pb::ListResealCandidatesRequest>) -> Result<Response<pb::ListResealCandidatesResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::ListResealCandidatesResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.get_ref();
            let cursor = match req.cursor.as_str() {
                "" => None,
                text => Some(uuid_from_wire(text, "cursor")?),
            };
            let page = svc.list_reseal_candidates(&actor, cursor, req.limit, req.reseals_usage_export).await.map_err(invalid)?;
            Ok(Response::new(reseal_page_to_pb(page)))
        }
        .await;
        record_grpc("Model", "ListResealCandidates", started, &result);
        result
    }

    async fn reseal_model_credential(&self, request: Request<pb::ResealModelCredentialRequest>) -> Result<Response<pb::ResealModelCredentialResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::ResealModelCredentialResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let input = ResealInput {
                scope: prn_from_wire(&req.scope_prn, "scope_prn")?,
                credential_id: uuid_from_wire(&req.credential_id, "credential_id")?,
                expected_generation: req.expected_generation,
                expected_key_id: key_id_from_wire(&req.expected_key_id, "expected_key_id")?,
                sealed: req.sealed_blob.into(),
            };
            let generation = svc.reseal_credential(&actor, input).await.map_err(invalid)?;
            Ok(Response::new(pb::ResealModelCredentialResponse { generation }))
        }
        .await;
        record_grpc("Model", "ResealModelCredential", started, &result);
        result
    }
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, Utc};
    use paigasus_iam_core::model_registry::validate::{MAX_CONTEXT_WINDOW_TOKENS, MAX_OUTPUT_TOKENS};
    use paigasus_iam_core::model_registry::{RouteCredential, RouteGrant, RouteModel, ScopeNames, parse_price, validate_model_name, validate_vendor_model};
    use paigasus_iam_core::tenancy::NAME_MAX_CHARS;
    use paigasus_model_seal::{CredentialAad, KeyId, RecipientPublicKey, ScopeRef, seal};
    use prost::Message as _;

    use super::*;
    use crate::application::models::credentials::MAX_SECRET_BYTES;
    use crate::application::models::reseal::MAX_RESEAL_PAGE;
    use crate::application::tool_policies::mcp_servers::MAX_URL_BYTES;
    use crate::config::{MAX_MODEL_CREDENTIALS_CEILING, MAX_MODEL_GRANTS_CEILING, MAX_MODELS_CEILING};

    /// The decode limit of the gateway's `ModelService` client:
    /// `paigasus_gateway::adapters::model_source::iam::MODEL_ROUTES_DECODE_LIMIT`. IAM does not
    /// depend on the gateway crate, so the value is a copy. Change both together. IAM's
    /// `ModelServiceServer` sets no encode limit (the tonic default is `usize::MAX`).
    const GATEWAY_MODEL_ROUTES_DECODE_LIMIT: usize = 64 * 1024 * 1024;
    /// The route set of one scope must stay at 48 MiB or less: a margin of 25% under that limit.
    const ROUTES_BUDGET: usize = GATEWAY_MODEL_ROUTES_DECODE_LIMIT / 4 * 3;
    /// The decode limit of the agent host's `ModelService` client: the tonic default, 4 MiB.
    const AGENT_HOST_DECODE_LIMIT: usize = 4 * 1024 * 1024;
    /// The list of one caller must stay at 3.5 MiB or less: a margin of 12.5% under that limit.
    /// The worst case is about 3.43 MB, so a higher `MAX_MODELS_CEILING` makes the test fail.
    /// Then raise the decode limit of the agent host's `ModelService` client too.
    const AVAILABLE_BUDGET: usize = AGENT_HOST_DECODE_LIMIT / 8 * 7;

    /// The longest base URL that IAM stores (`model_credential_base_url_len_check`).
    fn longest_base_url() -> String {
        let head = "https://h.example/";
        format!("{head}{}", "p".repeat(MAX_URL_BYTES - head.len()))
    }

    /// The longest model name that IAM accepts.
    fn longest_name(fill: char) -> String {
        let name = fill.to_string().repeat(128);
        assert!(validate_model_name(&name).is_ok() && validate_model_name(&format!("{name}{fill}")).is_err(), "the longest model name");
        name
    }

    /// The vendor model and the prices at their longest accepted form.
    fn longest_vendor_model() -> String {
        let vendor_model = "v".repeat(256);
        assert!(
            validate_vendor_model(&vendor_model).is_ok() && validate_vendor_model(&format!("{vendor_model}v")).is_err(),
            "the longest vendor model"
        );
        vendor_model
    }

    fn longest_prices() -> Prices {
        let price = parse_price("999999999.999999").expect("the longest price");
        Prices {
            input: Some(price.clone()),
            output: Some(price.clone()),
            cache_read: Some(price.clone()),
            cache_write: Some(price),
        }
    }

    /// A credential of `owner` with every field at its largest accepted size, and the sealed
    /// longest secret.
    fn worst_case_credential(org: Uuid, owner: OwnerScope, id: Uuid) -> (RouteCredential, Vec<u8>) {
        let base_url = longest_base_url();
        assert_eq!(base_url.len(), MAX_URL_BYTES);
        let scope = match owner {
            OwnerScope::Org => ScopeRef::Org,
            OwnerScope::Team(t) => ScopeRef::Team(t),
            OwnerScope::Project(p) => ScopeRef::Project(p),
        };
        let aad = CredentialAad {
            org,
            scope,
            credential_id: id,
            generation: i64::MAX,
            provider: "openai_compatible",
            base_url: Some(&base_url),
        };
        let blob = seal(&RecipientPublicKey::from_bytes([7; 32]), &aad, &"s".repeat(MAX_SECRET_BYTES)).expect("seal the longest secret");
        let credential = RouteCredential {
            id,
            owner,
            provider: ModelProvider::OpenAiCompatible,
            base_url: Some(base_url),
            state: RecordState::Active,
            generation: i64::MAX,
        };
        (credential, blob)
    }

    /// The route set of ONE owner scope at the `[models]` ceilings, with every field at its
    /// largest accepted size. The credentials and the models are in one project scope (the
    /// longest PRN), and each grant goes to its own project, so each grant adds a project parent
    /// too. The credential and the model limits count per owner scope, so an org with many scopes
    /// can have a larger set. `GetScopeModelRoutes` has a bound for each caller (SMA-1014).
    fn worst_case_routes() -> pb::GetModelRoutesResponse {
        let org = Uuid::from_u128(u128::MAX);
        let project = Uuid::from_u128(u128::MAX - 1);
        let owner = OwnerScope::Project(project);
        let at = DateTime::<Utc>::MAX_UTC;
        let name = longest_name('n');
        let vendor_model = longest_vendor_model();
        let prices = longest_prices();

        let mut blobs = HashMap::new();
        let credentials: Vec<RouteCredential> = (0..MAX_MODEL_CREDENTIALS_CEILING)
            .map(|i| {
                let id = Uuid::from_u128(u128::MAX - 1_000_000 - i as u128);
                let (credential, blob) = worst_case_credential(org, owner, id);
                blobs.insert(id, blob);
                credential
            })
            .collect();
        let models = (0..MAX_MODELS_CEILING)
            .map(|i| RouteModel {
                id: Uuid::from_u128(u128::MAX - 2_000_000 - i as u128),
                owner,
                name: name.clone(),
                vendor_model: vendor_model.clone(),
                credential_id: credentials[0].id,
                state: RecordState::Disabled,
                max_output_tokens: MAX_OUTPUT_TOKENS,
                context_window_tokens: MAX_CONTEXT_WINDOW_TOKENS,
                prices: prices.clone(),
                api_support: Some(ApiSupport::Both),
                ask_stream_usage: false,
                created_at: at,
            })
            .collect::<Vec<_>>();
        let mut project_teams = HashMap::from([(project, Uuid::from_u128(u128::MAX - 2))]);
        let grants = (0..MAX_MODEL_GRANTS_CEILING)
            .map(|i| {
                let grantee = Uuid::from_u128(u128::MAX - 3_000_000 - i as u128);
                project_teams.insert(grantee, Uuid::from_u128(u128::MAX - 2));
                RouteGrant {
                    model_id: models[0].id,
                    grantee: Grantee::Project(grantee),
                }
            })
            .collect();
        let set = RouteSet {
            org,
            credentials,
            models,
            grants,
            project_teams,
            scope_names: Default::default(),
        };
        routes_to_pb(&set, blobs)
    }

    /// The largest answer of `GetScopeModelRoutes`. A project caller reads three owner scopes: the
    /// org, its team and its project. Each scope is at `MAX_MODEL_CREDENTIALS_CEILING` and
    /// `MAX_MODELS_CEILING`. Each name is distinct, and each credential has a model.
    fn worst_case_scope_routes() -> pb::GetScopeModelRoutesResponse {
        let org = Uuid::from_u128(u128::MAX);
        let team = Uuid::from_u128(u128::MAX - 2);
        let project = Uuid::from_u128(u128::MAX - 1);
        let at = DateTime::<Utc>::MAX_UTC;
        let base = longest_name('a');
        let vendor_model = longest_vendor_model();
        let prices = longest_prices();
        let mut credentials = Vec::new();
        let mut blobs = HashMap::new();
        let mut models = Vec::new();
        for (level, owner) in [OwnerScope::Org, OwnerScope::Team(team), OwnerScope::Project(project)].into_iter().enumerate() {
            let first = credentials.len();
            for i in 0..MAX_MODEL_CREDENTIALS_CEILING {
                let id = Uuid::from_u128(u128::MAX - 1_000_000 - (level * MAX_MODEL_CREDENTIALS_CEILING + i) as u128);
                let (credential, blob) = worst_case_credential(org, owner, id);
                blobs.insert(id, blob);
                credentials.push(credential);
            }
            for i in 0..MAX_MODELS_CEILING {
                let n = level * MAX_MODELS_CEILING + i;
                let suffix = n.to_string();
                models.push(RouteModel {
                    id: Uuid::from_u128(u128::MAX - 2_000_000 - n as u128),
                    owner,
                    name: format!("{}{suffix}", &base[..base.len() - suffix.len()]),
                    vendor_model: vendor_model.clone(),
                    credential_id: credentials[first + i % MAX_MODEL_CREDENTIALS_CEILING].id,
                    state: RecordState::Disabled,
                    max_output_tokens: MAX_OUTPUT_TOKENS,
                    context_window_tokens: MAX_CONTEXT_WINDOW_TOKENS,
                    prices: prices.clone(),
                    api_support: Some(ApiSupport::Both),
                    ask_stream_usage: true,
                    created_at: at,
                });
            }
        }
        // Two names at the longest size: each character has 4 bytes.
        let longest = "\u{10000}".repeat(NAME_MAX_CHARS);
        let scope_names = ScopeNames {
            team_id: Some(team),
            team_name: Some(longest.clone()),
            project_name: Some(longest),
        };
        scope_routes_to_pb(ScopeModelRoutes {
            org,
            models,
            credentials,
            blobs,
            scope_names,
        })
    }

    /// The largest answer that one caller can get must decode in the gateway, with a margin.
    #[test]
    fn the_routes_of_one_project_caller_fit_the_gateway_decode_limit() {
        let routes = worst_case_scope_routes();
        assert_eq!(routes.models.len(), 3 * MAX_MODELS_CEILING);
        assert_eq!(routes.credentials.len(), 3 * MAX_MODEL_CREDENTIALS_CEILING);
        let names: std::collections::HashSet<&str> = routes.models.iter().map(|m| m.name.as_str()).collect();
        assert!(names.len() == routes.models.len() && names.iter().all(|n| n.len() == 128), "distinct names at the longest size");
        let used: std::collections::HashSet<&str> = routes.models.iter().map(|m| m.credential_id.as_str()).collect();
        assert_eq!(used.len(), routes.credentials.len(), "each credential is used by a model");
        assert!(routes.credentials.iter().all(|c| c.source.is_some()), "each credential carries a blob");
        let size = routes.encoded_len();
        println!("worst-case GetScopeModelRoutesResponse of one project caller: {size} bytes");
        assert!(size <= ROUTES_BUDGET, "the largest answer is {size} bytes; the budget is {ROUTES_BUDGET} bytes");
        // A fixture that is too small proves nothing.
        assert!(size > 35_000_000, "the worst case is only {size} bytes");
    }

    /// One credential at its longest size is far below the tonic default decode limit of 4 MiB
    /// (spec section 5.7).
    #[test]
    fn the_longest_route_credential_is_below_16_kib() {
        let org = Uuid::from_u128(u128::MAX);
        let (credential, blob) = worst_case_credential(org, OwnerScope::Project(Uuid::from_u128(u128::MAX - 1)), Uuid::from_u128(u128::MAX - 2));
        let answer = stored_credential_to_pb(StoredRouteCredential { org, credential, blob: Some(blob) });
        let size = answer.encoded_len();
        println!("longest GetRouteCredentialResponse: {size} bytes");
        assert!(size <= 16 * 1024, "{size} bytes");
        // A fixture that is too small proves nothing.
        assert!(size > 10_000, "the longest credential is only {size} bytes");
    }

    /// The largest page of `ListResealCandidates` must decode in the operator command with the
    /// tonic default limit of 4 MiB.
    #[test]
    fn a_full_reseal_page_fits_the_tonic_default_decode_limit() {
        let org = Uuid::from_u128(u128::MAX);
        let owner = OwnerScope::Project(Uuid::from_u128(u128::MAX - 1));
        let at = DateTime::<Utc>::MAX_UTC;
        let candidates: Vec<CredentialRow> = (0..MAX_RESEAL_PAGE)
            .map(|i| {
                let id = Uuid::from_u128(u128::MAX - 1_000_000 - u128::from(i));
                let (credential, blob) = worst_case_credential(org, owner, id);
                assert_eq!(blob.len(), 8249);
                CredentialRow {
                    id,
                    org,
                    owner,
                    name: "n".to_owned(),
                    provider: credential.provider,
                    base_url: credential.base_url,
                    state: RecordState::Active,
                    source_kind: SourceKind::Sealed,
                    sealed: Some(blob),
                    secret_hint: None,
                    generation: i64::MAX,
                    created_at: at,
                    updated_at: at,
                    created_by: String::new(),
                    updated_by: String::new(),
                }
            })
            .collect();
        let page = reseal_page_to_pb(ResealPage {
            recipient_key_id: KeyId::from_bytes([0xff; 8]),
            next_cursor: candidates.last().map(|c| c.id),
            candidates,
            usage_export_left: false,
        });
        assert_eq!(page.candidates.len(), 100);
        let size = page.encoded_len();
        println!("worst-case ListResealCandidatesResponse: {size} bytes");
        assert!(size < 4_194_304, "{size} bytes");
        // A fixture that is too small proves nothing.
        assert!(size > 100 * (8249 + MAX_URL_BYTES), "the worst case is only {size} bytes");
    }

    /// SMA-1178: the marker row tells an old command that an export blob uses an old key. It has no
    /// organization, target id, count or blob.
    #[test]
    fn the_marker_row_names_nothing() {
        let page = |usage_export_left| ResealPage {
            recipient_key_id: KeyId::from_bytes([7; 8]),
            candidates: Vec::new(),
            next_cursor: None,
            usage_export_left,
        };
        assert!(reseal_page_to_pb(page(false)).candidates.is_empty());
        let answer = reseal_page_to_pb(page(true));
        assert_eq!(answer.next_cursor, "");
        let want = pb::ResealCandidate {
            credential_id: "usage-export-targets".to_owned(),
            scope_prn: paigasus_iam_core::authz::model::root_prn().canonical(),
            provider: pb::ModelProvider::Unspecified as i32,
            base_url: None,
            generation: 0,
            sealed: None,
        };
        assert_eq!(answer.candidates, vec![want]);
    }

    /// A fixed answer of a project scope. The gateway tests decode the checked-in bytes of it.
    fn shared_fixture() -> ScopeModelRoutes {
        let org = Uuid::from_u128(0x0a);
        let team = OwnerScope::Team(Uuid::from_u128(0x31));
        let project = OwnerScope::Project(Uuid::from_u128(0x41));
        let at = DateTime::<Utc>::from_timestamp(1_800_000_000, 0).expect("a fixed time");
        let credential = |n: u128, owner, state| RouteCredential {
            id: Uuid::from_u128(n),
            owner,
            provider: ModelProvider::Anthropic,
            base_url: None,
            state,
            generation: 1,
        };
        let model = |n: u128, owner, name: &str, credential: u128, state| RouteModel {
            id: Uuid::from_u128(n),
            owner,
            name: name.to_owned(),
            vendor_model: "claude-sonnet-4-5".to_owned(),
            credential_id: Uuid::from_u128(credential),
            state,
            max_output_tokens: 8192,
            context_window_tokens: 200_000,
            api_support: None,
            ask_stream_usage: false,
            prices: Prices {
                input: Some(parse_price("3").expect("a price")),
                output: Some(parse_price("15.5").expect("a price")),
                cache_read: None,
                cache_write: None,
            },
            created_at: at,
        };
        let compatible = RouteCredential {
            provider: ModelProvider::OpenAiCompatible,
            base_url: Some("https://llm.example.test".to_owned()),
            generation: 2,
            ..credential(0xc4, project, RecordState::Active)
        };
        ScopeModelRoutes {
            org,
            models: vec![
                model(0xa3, project, "cred-off", 0xc3, RecordState::Active),
                model(0xa1, OwnerScope::Org, "hit", 0xc1, RecordState::Active),
                model(0xa2, team, "off", 0xc2, RecordState::Disabled),
                model(0xa4, project, "shadowed", 0xc4, RecordState::Active),
            ],
            credentials: vec![
                credential(0xc1, OwnerScope::Org, RecordState::Active),
                credential(0xc2, team, RecordState::Active),
                credential(0xc3, project, RecordState::Disabled),
                compatible,
            ],
            blobs: [0xc1_u8, 0xc2, 0xc4].into_iter().map(|n| (Uuid::from_u128(n.into()), vec![1, 2, 3, n])).collect(),
            scope_names: Default::default(),
        }
    }

    #[test]
    fn the_encoded_scope_routes_match_the_shared_fixture() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../libs/paigasus-iam-core/src/model_registry/testdata/scope_model_routes.hex");
        let want: String = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("cannot read {path}: {e}")).split_whitespace().collect();
        let got: String = scope_routes_to_pb(shared_fixture()).encode_to_vec().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(got, want, "the wire form changed. Write the left value into {path}");
    }

    /// The largest route set of one owner scope at the `[models]` ceilings must decode in the
    /// gateway, with a margin. A higher ceiling, or a lower gateway decode limit, makes this test
    /// fail.
    #[test]
    fn the_route_set_of_one_scope_fits_the_gateway_decode_limit() {
        let routes = worst_case_routes();
        let blob = match &routes.credentials[0].source {
            Some(pb::route_credential::Source::Sealed(s)) => s.blob.len(),
            None => 0,
        };
        assert!(blob > MAX_SECRET_BYTES, "each credential carries the sealed longest secret ({blob} bytes)");
        let size = routes.encoded_len();
        println!(
            "worst-case GetModelRoutesResponse of one scope: {size} bytes; credentials {}, models {}, grants {}, parents {}",
            routes.credentials.iter().map(|c| c.encoded_len()).sum::<usize>(),
            routes.models.iter().map(|m| m.encoded_len()).sum::<usize>(),
            routes.grants.iter().map(|g| g.encoded_len()).sum::<usize>(),
            routes.project_parents.iter().map(|p| p.encoded_len()).sum::<usize>(),
        );
        assert!(size <= ROUTES_BUDGET, "the largest route set of one scope is {size} bytes; the budget is {ROUTES_BUDGET} bytes");
    }

    /// The largest `ListAvailableModels` answer. A project caller sees the granted models of the
    /// org and of its team, and the models of its own project: three owner scopes at
    /// `MAX_MODELS_CEILING` each. Shadowing keys the list by name, so each name is distinct.
    /// The provider and the owner PRN are at their longest form.
    fn worst_case_available() -> pb::ListAvailableModelsResponse {
        let org = Uuid::from_u128(u128::MAX);
        let team = Uuid::from_u128(u128::MAX - 2);
        let project = Uuid::from_u128(u128::MAX - 1);
        let base = longest_name('a');
        let models = [OwnerScope::Org, OwnerScope::Team(team), OwnerScope::Project(project)]
            .into_iter()
            .flat_map(|owner| (0..MAX_MODELS_CEILING).map(move |i| (owner, i)))
            .enumerate()
            .map(|(n, (owner, _))| {
                let suffix = n.to_string();
                let name = format!("{}{suffix}", &base[..base.len() - suffix.len()]);
                available_to_pb(&AvailableModel {
                    name,
                    provider: ModelProvider::OpenAiCompatible,
                    max_output_tokens: MAX_OUTPUT_TOKENS,
                    context_window_tokens: MAX_CONTEXT_WINDOW_TOKENS,
                    owner,
                    org,
                    api_support: Some(ApiSupport::Both),
                })
            })
            .collect();
        pb::ListAvailableModelsResponse { models }
    }

    /// The largest list that one caller can get must decode in the agent host with the tonic
    /// default limit, with a margin.
    #[test]
    fn the_available_list_of_one_caller_fits_the_agent_host_decode_limit() {
        let list = worst_case_available();
        assert_eq!(list.models.len(), 3 * MAX_MODELS_CEILING);
        assert!(list.models.iter().all(|m| m.name.len() == 128), "every name is at its longest");
        let size = list.encoded_len();
        println!("worst-case ListAvailableModelsResponse: {size} bytes for {} models", list.models.len());
        assert!(size <= AVAILABLE_BUDGET, "the largest available list is {size} bytes; the budget is {AVAILABLE_BUDGET} bytes");
    }
}
