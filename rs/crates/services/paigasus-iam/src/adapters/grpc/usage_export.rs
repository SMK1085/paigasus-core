// SPDX-License-Identifier: Apache-2.0

//! `UsageExportGrpc`: the `UsageExportService` gRPC server (6 RPCs, SMA-1178, spec section 7). A
//! thin adapter over `AppState.usage_exports`: check the capability, parse the wire values, call
//! the service with the bearer-resolved actor, convert the result.
//!
//! **Capability.** The service is always registered. Each RPC answers
//! `capability-disabled("iam.models")` when no recipient public key file is configured, Delete too.
//!
//! **No secret on the wire.** The clear secret arrives in `UsageExportSecret.value` and moves into
//! a `Zeroizing<String>` at once. This file logs no request. Only `GetUsageExportRoute` and
//! `ListUsageExportResealCandidates` return the sealed blob.

use std::time::Instant;

use paigasus_iam_core::model_registry::RecordState;
use paigasus_iam_core::{ExportBackend, OrganizationId, UsageExportRow};
use paigasus_kernel::Prn;
use paigasus_model_seal::KeyId;
use paigasus_observability::record_grpc;
use paigasus_proto::paigasus::iam::v1 as pb;
use paigasus_proto::paigasus::iam::v1::usage_export_service_server::UsageExportService;
use tonic::{Request, Response, Status};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::convert;
use crate::adapters::auth::AuthContext;
use crate::adapters::http::{AppState, UsageExportSvc};
use crate::application::error::TenancyError;
use crate::application::usage_export::input::PutTarget;
use crate::application::usage_export::reseal::UsageExportResealInput;

/// The capability key in `capability-disabled` metadata. It is the one of the model registry: the
/// same key file turns on both services.
const CAPABILITY: &str = "iam.models";

/// The `UsageExportService` gRPC server.
pub struct UsageExportGrpc {
    state: AppState,
}

impl UsageExportGrpc {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }

    /// The service, or `capability-disabled` when the feature is off.
    fn svc(&self) -> Result<&UsageExportSvc, Status> {
        match &self.state.usage_exports {
            Some(svc) if self.state.capabilities.models => Ok(svc),
            _ => Err(convert::capability_disabled(CAPABILITY)),
        }
    }
}

fn actor<T>(request: &Request<T>) -> Result<Prn, Status> {
    request
        .extensions()
        .get::<AuthContext>()
        .map(|ctx| ctx.principal_id.prn().clone())
        .ok_or_else(convert::missing_auth_context)
}

fn invalid(e: TenancyError) -> Status {
    convert::status_to_grpc(e)
}

/// The `org_prn` field. An empty text is a missing field.
fn org_from_wire(text: &str) -> Result<Prn, Status> {
    if text.is_empty() {
        return Err(invalid(TenancyError::MissingRequiredField("org_prn")));
    }
    Prn::parse(text).map_err(|e| invalid(TenancyError::InvalidPrn(e.kind().to_owned())))
}

fn uuid_from_wire(text: &str, field: &'static str) -> Result<Uuid, Status> {
    if text.is_empty() {
        return Err(invalid(TenancyError::MissingRequiredField(field)));
    }
    Uuid::parse_str(text).map_err(|_| invalid(TenancyError::InvalidUuid(field)))
}

/// The input of a Put. The clear secret moves out of the request with no copy.
fn put_from_wire(settings: Option<pb::UsageExportSettings>, state: i32, secret: Option<pb::UsageExportSecret>) -> PutTarget {
    let secret = secret.map(|s| Zeroizing::new(s.value));
    let (endpoint, backend) = match settings {
        Some(s) => (s.endpoint, s.backend),
        None => (String::new(), None),
    };
    PutTarget {
        endpoint,
        backend: backend.map(|pb::usage_export_settings::Backend::Langfuse(l)| ExportBackend::Langfuse { public_key: l.public_key }),
        state: match pb::UsageExportState::try_from(state) {
            Ok(pb::UsageExportState::Active) => Some(RecordState::Active),
            Ok(pb::UsageExportState::Disabled) => Some(RecordState::Disabled),
            _ => None,
        },
        secret,
    }
}

fn org_prn(row: &UsageExportRow) -> String {
    OrganizationId::from_uuid(row.org).prn().canonical()
}

fn settings_to_pb(row: &UsageExportRow) -> pb::UsageExportSettings {
    let ExportBackend::Langfuse { public_key } = &row.backend;
    pb::UsageExportSettings {
        // The stored text, as received: the AAD of the blob binds it.
        endpoint: row.endpoint.clone(),
        backend: Some(pb::usage_export_settings::Backend::Langfuse(pb::LangfuseExportSettings { public_key: public_key.clone() })),
    }
}

/// The metadata of a target: no blob.
fn target_to_pb(row: &UsageExportRow) -> pb::UsageExportTarget {
    pb::UsageExportTarget {
        org_prn: org_prn(row),
        target_id: row.target_id.to_string(),
        settings: Some(settings_to_pb(row)),
        state: (match row.state {
            RecordState::Active => pb::UsageExportState::Active,
            RecordState::Disabled => pb::UsageExportState::Disabled,
        }) as i32,
        secret_hint: row.secret_hint.clone(),
        generation: row.generation,
        created_at: Some(convert::ts(row.created_at)),
        updated_at: Some(convert::ts(row.updated_at)),
        created_by: row.created_by.clone(),
        updated_by: row.updated_by.clone(),
    }
}

/// A route, with the sealed blob. The gateway reads it.
fn route_to_pb(row: UsageExportRow) -> pb::UsageExportRoute {
    pb::UsageExportRoute {
        org_prn: org_prn(&row),
        target_id: row.target_id.to_string(),
        settings: Some(settings_to_pb(&row)),
        generation: row.generation,
        sealed: Some(pb::SealedUsageExportSecret { blob: row.sealed.into() }),
    }
}

#[tonic::async_trait]
impl UsageExportService for UsageExportGrpc {
    async fn get_usage_export_target(&self, request: Request<pb::GetUsageExportTargetRequest>) -> Result<Response<pb::GetUsageExportTargetResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::GetUsageExportTargetResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let org = org_from_wire(&request.get_ref().org_prn)?;
            let target = svc.get(&actor, &org).await.map_err(invalid)?;
            Ok(Response::new(pb::GetUsageExportTargetResponse {
                target: target.as_ref().map(target_to_pb),
            }))
        }
        .await;
        record_grpc("UsageExport", "GetUsageExportTarget", started, &result);
        result
    }

    async fn put_usage_export_target(&self, request: Request<pb::PutUsageExportTargetRequest>) -> Result<Response<pb::PutUsageExportTargetResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::PutUsageExportTargetResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let input = put_from_wire(req.settings, req.state, req.secret);
            let org = org_from_wire(&req.org_prn)?;
            let row = svc.put(&actor, &org, input).await.map_err(invalid)?;
            Ok(Response::new(pb::PutUsageExportTargetResponse { target: Some(target_to_pb(&row)) }))
        }
        .await;
        record_grpc("UsageExport", "PutUsageExportTarget", started, &result);
        result
    }

    async fn delete_usage_export_target(&self, request: Request<pb::DeleteUsageExportTargetRequest>) -> Result<Response<pb::DeleteUsageExportTargetResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::DeleteUsageExportTargetResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let org = org_from_wire(&request.get_ref().org_prn)?;
            let deleted = svc.delete(&actor, &org).await.map_err(invalid)?;
            Ok(Response::new(pb::DeleteUsageExportTargetResponse { deleted }))
        }
        .await;
        record_grpc("UsageExport", "DeleteUsageExportTarget", started, &result);
        result
    }

    async fn get_usage_export_route(&self, request: Request<pb::GetUsageExportRouteRequest>) -> Result<Response<pb::GetUsageExportRouteResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::GetUsageExportRouteResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let org = org_from_wire(&request.get_ref().org_prn)?;
            let route = svc.route(&actor, &org).await.map_err(invalid)?;
            Ok(Response::new(pb::GetUsageExportRouteResponse { route: route.map(route_to_pb) }))
        }
        .await;
        record_grpc("UsageExport", "GetUsageExportRoute", started, &result);
        result
    }

    async fn list_usage_export_reseal_candidates(&self, request: Request<pb::ListUsageExportResealCandidatesRequest>) -> Result<Response<pb::ListUsageExportResealCandidatesResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::ListUsageExportResealCandidatesResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.get_ref();
            let cursor = match req.cursor.as_str() {
                "" => None,
                text => Some(uuid_from_wire(text, "cursor")?),
            };
            let page = svc.list_reseal_candidates(&actor, cursor, req.limit).await.map_err(invalid)?;
            Ok(Response::new(pb::ListUsageExportResealCandidatesResponse {
                recipient_key_id: page.recipient_key_id.as_bytes().to_vec().into(),
                candidates: page.candidates.into_iter().map(route_to_pb).collect(),
                next_cursor: page.next_cursor.map(|id| id.to_string()).unwrap_or_default(),
            }))
        }
        .await;
        record_grpc("UsageExport", "ListUsageExportResealCandidates", started, &result);
        result
    }

    async fn reseal_usage_export_target(&self, request: Request<pb::ResealUsageExportTargetRequest>) -> Result<Response<pb::ResealUsageExportTargetResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::ResealUsageExportTargetResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let key_id = <[u8; 8]>::try_from(req.expected_key_id.as_ref()).map_err(|_| invalid(TenancyError::UsageExportFieldInvalid { field: "expected_key_id" }))?;
            let input = UsageExportResealInput {
                org: org_from_wire(&req.org_prn)?,
                target_id: uuid_from_wire(&req.target_id, "target_id")?,
                expected_generation: req.expected_generation,
                expected_key_id: KeyId::from_bytes(key_id),
                sealed: req.sealed_blob.into(),
            };
            let generation = svc.reseal(&actor, input).await.map_err(invalid)?;
            Ok(Response::new(pb::ResealUsageExportTargetResponse { generation }))
        }
        .await;
        record_grpc("UsageExport", "ResealUsageExportTarget", started, &result);
        result
    }
}
