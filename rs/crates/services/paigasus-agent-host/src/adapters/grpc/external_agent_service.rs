// SPDX-License-Identifier: Apache-2.0

//! The gRPC `ExternalAgentService` and `AgentRouteService` (SMA-1039 spec 6.1 and 6.2). Each RPC goes
//! through [`GrpcSlot::call`], maps the request and calls the application service, which owns the
//! authorization and the rules.

use std::sync::Arc;

use jiff::Timestamp;
use paigasus_agent_host_core::external_agent::{
    ChangeAction, ChangeCredential, ChangeRecord, CredentialResult, EntryPath, ExternalAgentFields, ExternalAgentPatch, ExternalAgentProtocol, ExternalAgentRecord, Reachability, ResealCandidate,
    ResealWrite, SealedBlob, UrlChange,
};
use paigasus_agent_host_core::ids::AgentId;
use paigasus_proto::paigasus::agents::v1 as pb;
use paigasus_proto::paigasus::agents::v1::agent_route_service_server::AgentRouteService;
use paigasus_proto::paigasus::agents::v1::external_agent_service_server::ExternalAgentService;
use paigasus_proto::paigasus::agents::v1::update_external_agent_request::CredentialChange;
use tonic::{Request, Response, Status};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::agent_service::{agent_key, invalid, org_of};
use super::slot::{GrpcAdmin, GrpcSlot};
use crate::adapters::http::agents::dto::org_prn;
use crate::adapters::http::auth::read_source;
use crate::adapters::iam::Iam;
use crate::application::agents::AdminError;
use crate::application::external_agents::credential::CredentialIntent;
use crate::application::external_agents::{AgentRoutes, ExternalAgentAdmin, ExternalAgentView};

impl GrpcAdmin for ExternalAgentAdmin {
    const SERVICE: &'static str = "ExternalAgentService";

    fn iam(&self) -> &Arc<dyn Iam> {
        ExternalAgentAdmin::iam(self)
    }
}

impl GrpcAdmin for AgentRoutes {
    const SERVICE: &'static str = "AgentRouteService";

    fn iam(&self) -> &Arc<dyn Iam> {
        AgentRoutes::iam(self)
    }
}

/// The slot of the `ExternalAgentService`.
pub type ExternalAgentGrpcSlot = GrpcSlot<ExternalAgentAdmin>;
/// The slot of the `AgentRouteService`.
pub type AgentRouteGrpcSlot = GrpcSlot<AgentRoutes>;

/// The protocol of a request. `UNSPECIFIED` and a number outside the enum are an invalid field.
fn protocol_of(number: i32) -> Result<ExternalAgentProtocol, AdminError> {
    match pb::ExternalAgentProtocol::try_from(number) {
        Ok(pb::ExternalAgentProtocol::AgUi) => Ok(ExternalAgentProtocol::AgUi),
        Ok(pb::ExternalAgentProtocol::Unspecified) | Err(_) => Err(invalid("protocol")),
    }
}

fn protocol_number(protocol: ExternalAgentProtocol) -> i32 {
    match protocol {
        ExternalAgentProtocol::AgUi => pb::ExternalAgentProtocol::AgUi.into(),
    }
}

fn credential_result_number(result: CredentialResult) -> i32 {
    match result {
        CredentialResult::NotKnown => pb::AgentCredentialResult::NotKnown.into(),
        CredentialResult::Accepted => pb::AgentCredentialResult::Accepted.into(),
        CredentialResult::Refused => pb::AgentCredentialResult::Refused.into(),
    }
}

fn entry_paths_of(numbers: &[i32]) -> Result<Vec<EntryPath>, AdminError> {
    let one = |number: &i32| match pb::AgentEntryPath::try_from(*number) {
        Ok(pb::AgentEntryPath::Interactive) => Ok(EntryPath::Interactive),
        Ok(pb::AgentEntryPath::AgentCall) => Ok(EntryPath::AgentCall),
        Ok(pb::AgentEntryPath::Inbox) => Ok(EntryPath::Inbox),
        Ok(pb::AgentEntryPath::Unspecified) | Err(_) => Err(invalid("entry_paths")),
    };
    numbers.iter().map(one).collect()
}

fn entry_path_numbers(paths: &[EntryPath]) -> Vec<i32> {
    let one = |path: &EntryPath| match path {
        EntryPath::Interactive => pb::AgentEntryPath::Interactive.into(),
        EntryPath::AgentCall => pb::AgentEntryPath::AgentCall.into(),
        EntryPath::Inbox => pb::AgentEntryPath::Inbox.into(),
    };
    paths.iter().map(one).collect()
}

/// An empty text means no health path.
fn health_path_of(raw: String) -> Option<String> {
    (!raw.is_empty()).then_some(raw)
}

/// `remove_credential = false` says nothing, as an absent field.
fn credential_of(change: Option<CredentialChange>) -> CredentialIntent {
    match change {
        Some(CredentialChange::NewCredential(new)) => CredentialIntent::Set(Zeroizing::new(new.bearer)),
        Some(CredentialChange::RemoveCredential(true)) => CredentialIntent::Remove,
        Some(CredentialChange::RemoveCredential(false)) | None => CredentialIntent::Nothing,
    }
}

fn number(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// Sets a protobuf timestamp field. See the same macro in `agent_service.rs`.
macro_rules! set_time {
    ($slot:expr, $time:expr) => {{
        let time: Timestamp = $time;
        $slot = Some(Default::default());
        if let Some(t) = $slot.as_mut() {
            t.seconds = time.as_second();
            t.nanos = time.subsec_nanosecond();
        }
    }};
}

fn agent_message(view: ExternalAgentView) -> pb::ExternalAgent {
    let ExternalAgentView {
        record,
        address_redacted,
        credential_set,
    } = view;
    let mut observation = pb::ExternalAgentObservation {
        reachability: match record.observation.reachability {
            Reachability::NotChecked => pb::AgentReachability::NotChecked.into(),
            Reachability::Reachable => pb::AgentReachability::Reachable.into(),
            Reachability::NotReachable => pb::AgentReachability::NotReachable.into(),
        },
        reachability_reason: record.observation.reason,
        last_check_time: None,
        last_success_time: None,
        credential_result: credential_result_number(record.observation.credential_result),
        credential_check_time: None,
    };
    if let Some(at) = record.observation.last_check_at {
        set_time!(observation.last_check_time, at);
    }
    if let Some(at) = record.observation.last_success_at {
        set_time!(observation.last_success_time, at);
    }
    if let Some(at) = record.observation.credential_checked_at {
        set_time!(observation.credential_check_time, at);
    }
    let mut agent = pb::ExternalAgent {
        agent_prn: record.id.as_prn().canonical(),
        org_prn: org_prn(record.id.org()),
        label: record.label,
        description: record.fields.description,
        url: record.fields.url,
        address_redacted,
        protocol: protocol_number(record.fields.protocol),
        protocol_version: record.fields.protocol_version,
        enabled: record.fields.enabled,
        entry_paths: entry_path_numbers(&record.fields.entry_paths),
        allow_system_messages: record.fields.allow_system_messages,
        health_path: record.fields.health_path.unwrap_or_default(),
        version: number(record.version),
        route_generation: number(record.route_generation),
        create_time: None,
        update_time: None,
        archive_time: None,
        observation: Some(observation),
        credential_set,
    };
    set_time!(agent.create_time, record.created_at);
    set_time!(agent.update_time, record.updated_at);
    if let Some(at) = record.archived_at {
        set_time!(agent.archive_time, at);
    }
    agent
}

fn url_change_message(change: UrlChange) -> pb::AgentUrlChange {
    let (old_origin, old_url_sha256) = change.old.map(|m| (m.origin, m.sha256)).unwrap_or_default();
    pb::AgentUrlChange {
        old_origin,
        new_origin: change.new.origin,
        old_url_sha256,
        new_url_sha256: change.new.sha256,
    }
}

fn change_message(change: ChangeRecord) -> pb::AgentChange {
    let (credential_type, api_key_id) = match change.author.credential {
        ChangeCredential::ApiKey { key_id } => (pb::AgentChangeCredentialType::ApiKey, key_id),
        ChangeCredential::Oidc => (pb::AgentChangeCredentialType::Oidc, String::new()),
    };
    let action = match change.action {
        ChangeAction::Register => pb::AgentChangeAction::Register,
        ChangeAction::Update => pb::AgentChangeAction::Update,
        ChangeAction::Enable => pb::AgentChangeAction::Enable,
        ChangeAction::Disable => pb::AgentChangeAction::Disable,
        ChangeAction::Archive => pb::AgentChangeAction::Archive,
        ChangeAction::SetCredential => pb::AgentChangeAction::SetCredential,
        ChangeAction::ClearCredential => pb::AgentChangeAction::ClearCredential,
        ChangeAction::ResealCredential => pb::AgentChangeAction::ResealCredential,
    };
    let mut message = pb::AgentChange {
        change_id: change.id.to_string(),
        agent_prn: change.agent.as_prn().canonical(),
        create_time: None,
        action: action.into(),
        caller_prn: change.author.principal.as_prn().canonical(),
        credential_type: credential_type.into(),
        api_key_id,
        version: number(change.version),
        changed_fields: change.changed_fields,
        url_change: change.url.map(url_change_message),
    };
    set_time!(message.create_time, change.at);
    message
}

fn route_message(record: ExternalAgentRecord) -> pb::AgentRoute {
    pb::AgentRoute {
        agent_prn: record.id.as_prn().canonical(),
        label: record.label,
        description: record.fields.description,
        url: record.fields.url,
        protocol: protocol_number(record.fields.protocol),
        protocol_version: record.fields.protocol_version,
        route_generation: number(record.route_generation),
        entry_paths: entry_path_numbers(&record.fields.entry_paths),
        allow_system_messages: record.fields.allow_system_messages,
        // SMA-1045: only a gateway that asks for it gets a record with a blob (`AgentRoutes::list`).
        sealed_credential: record.credential_blob.map(|blob| pb::SealedAgentCredential {
            blob: blob.as_bytes().to_vec().into(),
            generation: record.credential_generation,
        }),
        credential_result: credential_result_number(record.observation.credential_result),
    }
}

/// SMA-1045: one blob that the gateway must seal again.
fn candidate_message(candidate: ResealCandidate) -> pb::ExternalAgentCredentialToReseal {
    pb::ExternalAgentCredentialToReseal {
        agent_prn: candidate.agent.as_prn().canonical(),
        url: candidate.url,
        sealed: Some(pb::SealedAgentCredential {
            blob: candidate.blob.as_bytes().to_vec().into(),
            generation: candidate.generation,
        }),
    }
}

/// The cursor of the reseal list: the id of the last agent. An empty text is the first page.
fn cursor_of(raw: &str) -> Result<Option<Uuid>, AdminError> {
    if raw.is_empty() {
        return Ok(None);
    }
    Uuid::parse_str(raw).map(Some).map_err(|_| AdminError::InvalidPageToken)
}

#[tonic::async_trait]
impl ExternalAgentService for ExternalAgentGrpcSlot {
    async fn register_external_agent(&self, request: Request<pb::RegisterExternalAgentRequest>) -> Result<Response<pb::RegisterExternalAgentResponse>, Status> {
        self.call("RegisterExternalAgent", request, |admin, caller, m| async move {
            // An empty message is an empty value. The application service refuses it after the right.
            let credential = m.credential.map(|c| Zeroizing::new(c.bearer));
            let org = org_of(&m.org_prn)?;
            let fields = ExternalAgentFields {
                description: m.description,
                url: m.url,
                protocol: protocol_of(m.protocol)?,
                protocol_version: m.protocol_version,
                enabled: m.enabled.unwrap_or(true),
                entry_paths: entry_paths_of(&m.entry_paths)?,
                allow_system_messages: m.allow_system_messages,
                health_path: health_path_of(m.health_path),
            };
            let view = admin.register(&caller, org, &m.label, fields, credential).await?;
            Ok(pb::RegisterExternalAgentResponse { agent: Some(agent_message(view)) })
        })
        .await
    }

    async fn get_external_agent(&self, request: Request<pb::GetExternalAgentRequest>) -> Result<Response<pb::GetExternalAgentResponse>, Status> {
        let source = read_source(&request.metadata().clone().into_headers());
        self.call("GetExternalAgent", request, |admin, caller, m| async move {
            let view = admin.get(&caller, source, agent_key(&m.agent_prn)?).await?;
            Ok(pb::GetExternalAgentResponse { agent: Some(agent_message(view)) })
        })
        .await
    }

    async fn list_external_agents(&self, request: Request<pb::ListExternalAgentsRequest>) -> Result<Response<pb::ListExternalAgentsResponse>, Status> {
        let source = read_source(&request.metadata().clone().into_headers());
        self.call("ListExternalAgents", request, |admin, caller, m| async move {
            let org = org_of(&m.org_prn)?;
            let (items, next) = admin.list(&caller, source, org, m.include_archived, m.page_size, &m.page_token).await?;
            Ok(pb::ListExternalAgentsResponse {
                agents: items.into_iter().map(agent_message).collect(),
                next_page_token: next.unwrap_or_default(),
            })
        })
        .await
    }

    async fn update_external_agent(&self, request: Request<pb::UpdateExternalAgentRequest>) -> Result<Response<pb::UpdateExternalAgentResponse>, Status> {
        self.call("UpdateExternalAgent", request, |admin, caller, m| async move {
            let credential = credential_of(m.credential_change);
            let key = agent_key(&m.agent_prn)?;
            let version = u64::try_from(m.version).map_err(|_| invalid("version"))?;
            let patch = ExternalAgentPatch {
                description: m.description,
                url: m.url,
                protocol: m.protocol.map(protocol_of).transpose()?,
                protocol_version: m.protocol_version,
                enabled: None,
                entry_paths: m.entry_paths.map(|set| entry_paths_of(&set.paths)).transpose()?,
                allow_system_messages: m.allow_system_messages,
                health_path: m.health_path.map(health_path_of),
            };
            let view = admin.update(&caller, key, version, patch, credential).await?;
            Ok(pb::UpdateExternalAgentResponse { agent: Some(agent_message(view)) })
        })
        .await
    }

    async fn set_external_agent_enabled(&self, request: Request<pb::SetExternalAgentEnabledRequest>) -> Result<Response<pb::SetExternalAgentEnabledResponse>, Status> {
        self.call("SetExternalAgentEnabled", request, |admin, caller, m| async move {
            let key = agent_key(&m.agent_prn)?;
            let version = m.version.map(u64::try_from).transpose().map_err(|_| invalid("version"))?;
            let view = admin.set_enabled(&caller, key, m.enabled, version).await?;
            Ok(pb::SetExternalAgentEnabledResponse { agent: Some(agent_message(view)) })
        })
        .await
    }

    async fn archive_external_agent(&self, request: Request<pb::ArchiveExternalAgentRequest>) -> Result<Response<pb::ArchiveExternalAgentResponse>, Status> {
        self.call("ArchiveExternalAgent", request, |admin, caller, m| async move {
            let view = admin.archive(&caller, agent_key(&m.agent_prn)?).await?;
            Ok(pb::ArchiveExternalAgentResponse { agent: Some(agent_message(view)) })
        })
        .await
    }

    async fn list_agent_changes(&self, request: Request<pb::ListAgentChangesRequest>) -> Result<Response<pb::ListAgentChangesResponse>, Status> {
        let source = read_source(&request.metadata().clone().into_headers());
        self.call("ListAgentChanges", request, |admin, caller, m| async move {
            let (items, next) = admin.changes(&caller, source, agent_key(&m.agent_prn)?, m.page_size, &m.page_token).await?;
            Ok(pb::ListAgentChangesResponse {
                changes: items.into_iter().map(change_message).collect(),
                next_page_token: next.unwrap_or_default(),
            })
        })
        .await
    }

    async fn set_external_agent_credential(&self, request: Request<pb::SetExternalAgentCredentialRequest>) -> Result<Response<pb::SetExternalAgentCredentialResponse>, Status> {
        self.call("SetExternalAgentCredential", request, |admin, caller, m| async move {
            // No message is an empty value. The application service refuses it after the right.
            let bearer = Zeroizing::new(m.credential.unwrap_or_default().bearer);
            let key = agent_key(&m.agent_prn)?;
            let version = u64::try_from(m.version).map_err(|_| invalid("version"))?;
            let view = admin.set_credential(&caller, key, version, bearer).await?;
            Ok(pb::SetExternalAgentCredentialResponse { agent: Some(agent_message(view)) })
        })
        .await
    }

    async fn clear_external_agent_credential(&self, request: Request<pb::ClearExternalAgentCredentialRequest>) -> Result<Response<pb::ClearExternalAgentCredentialResponse>, Status> {
        self.call("ClearExternalAgentCredential", request, |admin, caller, m| async move {
            let key = agent_key(&m.agent_prn)?;
            let version = u64::try_from(m.version).map_err(|_| invalid("version"))?;
            let view = admin.clear_credential(&caller, key, version).await?;
            Ok(pb::ClearExternalAgentCredentialResponse { agent: Some(agent_message(view)) })
        })
        .await
    }

    async fn list_external_agent_credentials_to_reseal(
        &self,
        request: Request<pb::ListExternalAgentCredentialsToResealRequest>,
    ) -> Result<Response<pb::ListExternalAgentCredentialsToResealResponse>, Status> {
        self.call("ListExternalAgentCredentialsToReseal", request, |admin, caller, m| async move {
            let page = admin.reseal_candidates(&caller, cursor_of(&m.cursor)?, m.limit).await?;
            Ok(pb::ListExternalAgentCredentialsToResealResponse {
                recipient_key_id: page.recipient_key_id.map(|id| id.as_bytes().to_vec()).unwrap_or_default().into(),
                credentials: page.candidates.into_iter().map(candidate_message).collect(),
                next_cursor: page.next_cursor.map(|id| id.to_string()).unwrap_or_default(),
            })
        })
        .await
    }

    async fn reseal_external_agent_credential(&self, request: Request<pb::ResealExternalAgentCredentialRequest>) -> Result<Response<pb::ResealExternalAgentCredentialResponse>, Status> {
        self.call("ResealExternalAgentCredential", request, |admin, caller, m| async move {
            let write = ResealWrite {
                agent: AgentId::parse(&m.agent_prn).map_err(|_| invalid("agent_prn"))?,
                expected_generation: m.expected_generation,
                expected_key_id: m.expected_key_id.as_ref().try_into().map_err(|_| invalid("expected_key_id"))?,
                blob: SealedBlob::new(m.sealed_blob.into()),
            };
            let generation = admin.reseal_credential(&caller, write).await?;
            Ok(pb::ResealExternalAgentCredentialResponse { generation })
        })
        .await
    }
}

#[tonic::async_trait]
impl AgentRouteService for AgentRouteGrpcSlot {
    async fn list_agent_routes(&self, request: Request<pb::ListAgentRoutesRequest>) -> Result<Response<pb::ListAgentRoutesResponse>, Status> {
        self.call("ListAgentRoutes", request, |routes, caller, m| async move {
            let items = routes.list(&caller, org_of(&m.org_prn)?, m.accepts_sealed_credentials).await?;
            Ok(pb::ListAgentRoutesResponse {
                routes: items.into_iter().map(route_message).collect(),
            })
        })
        .await
    }

    async fn claim_agent_probes(&self, _: Request<pb::ClaimAgentProbesRequest>) -> Result<Response<pb::ClaimAgentProbesResponse>, Status> {
        Err(Status::unimplemented("not part of this release"))
    }

    async fn report_agent_observations(&self, _: Request<pb::ReportAgentObservationsRequest>) -> Result<Response<pb::ReportAgentObservationsResponse>, Status> {
        Err(Status::unimplemented("not part of this release"))
    }
}
