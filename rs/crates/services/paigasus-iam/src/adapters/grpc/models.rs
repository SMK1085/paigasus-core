// SPDX-License-Identifier: Apache-2.0

//! `ModelGrpc`: the `ModelService` gRPC server (12 RPCs, SMA-986 Task 12, spec sections 5.1 to
//! 5.3). A thin adapter over `AppState.models`: check the capability, parse the wire values, call
//! the service with the bearer-resolved actor, convert the result.
//!
//! **Capability.** The service is always registered. Each RPC first checks that
//! `state.models` exists AND `state.capabilities.models` is on, and answers
//! `capability-disabled("iam.models")` otherwise. The capability is on only when
//! `model_credentials.recipient_public_key_file` is set.
//!
//! **A1: no secret on the wire.** The clear key arrives in `ModelCredentialSecret.value` and goes
//! into a `Zeroizing<String>` at once. This file logs no request and takes no `Debug` of one. No
//! response holds a secret or a sealed blob, except `GetModelRoutes` (the gateway and the agent
//! host only). The service returns a `CredentialRow` WITH its sealed blob, so
//! [`credential_to_pb`] maps it to the proto `ModelCredential`, which has no blob field.

use std::time::Instant;

use paigasus_iam_core::model_registry::{CredentialRow, GrantRow, Grantee, ModelProvider, ModelRow, OwnerScope, Prices, RecordState, RouteSet, SourceKind};
use paigasus_iam_core::{OrganizationId, ProjectId, TeamId};
use paigasus_kernel::Prn;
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
use crate::application::models::models::{ModelInput, PriceInput};
use crate::application::models::routes::AvailableModel;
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

fn uuid_from_wire(text: &str, field: &'static str) -> Result<Uuid, Status> {
    if text.is_empty() {
        return Err(invalid(TenancyError::MissingRequiredField(field)));
    }
    Uuid::parse_str(text).map_err(|_| invalid(TenancyError::InvalidUuid(field)))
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

pub(crate) fn model_to_pb(m: &ModelRow) -> pb::Model {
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
    }
}

pub(crate) fn grant_to_pb(g: &GrantRow) -> pb::ModelGrant {
    pb::ModelGrant {
        model_id: g.model_id.to_string(),
        grantee_prn: grantee_prn(g.org, g.grantee),
        created_at: Some(convert::ts(g.created_at)),
    }
}

pub(crate) fn available_to_pb(m: &AvailableModel) -> pb::AvailableModel {
    pb::AvailableModel {
        name: m.name.clone(),
        provider: provider_to_pb(m.provider),
        max_output_tokens: m.max_output_tokens,
        context_window_tokens: m.context_window_tokens,
        owner_scope_prn: owner_prn(m.org, m.owner),
    }
}

/// The route set of `GetModelRoutes`. A credential carries its sealed blob when it has one: only
/// an active credential has one in `blobs`.
pub(crate) fn routes_to_pb(set: &RouteSet, mut blobs: std::collections::HashMap<Uuid, Vec<u8>>) -> pb::GetModelRoutesResponse {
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
        credentials: set
            .credentials
            .iter()
            .map(|c| pb::RouteCredential {
                id: c.id.to_string(),
                scope_prn: owner_prn(org, c.owner),
                provider: provider_to_pb(c.provider),
                base_url: c.base_url.clone(),
                state: state_to_pb(c.state),
                generation: c.generation,
                source: blobs.remove(&c.id).map(|blob| pb::route_credential::Source::Sealed(pb::SealedSource { blob: blob.into() })),
            })
            .collect(),
        models: set
            .models
            .iter()
            .map(|m| pb::RouteModel {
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
            })
            .collect(),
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
            };
            let rows = svc.list_grants(&actor, subject).await.map_err(invalid)?;
            Ok(Response::new(pb::ListModelGrantsResponse {
                grants: rows.iter().map(grant_to_pb).collect(),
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
}
