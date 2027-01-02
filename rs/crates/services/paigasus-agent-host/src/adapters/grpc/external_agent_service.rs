// SPDX-License-Identifier: Apache-2.0

//! The gRPC `ExternalAgentService` and `AgentRouteService` (SMA-1039 spec 6.1 and 6.2). Each RPC goes
//! through [`GrpcSlot::call`], maps the request and calls the application service, which owns the
//! authorization and the rules.

use std::sync::Arc;

use jiff::Timestamp;
use paigasus_agent_host_core::external_agent::{
    ChangeAction, ChangeCredential, ChangeRecord, ClaimedProbe, CredentialReport, CredentialResult, EntryPath, ExternalAgentFields, ExternalAgentPatch, ExternalAgentProtocol, HealthReport,
    HealthResult, OrgRouteChange, ProbeFailure, ProbeKind, Reachability, ResealCandidate, ResealWrite, RouteCursor, RouteRecord, SealedBlob, UrlChange,
};
use paigasus_agent_host_core::framework::{
    DetectedFramework, FrameworkConfidence, FrameworkDetection, FrameworkEvidence, FrameworkPeriod, FrameworkReport, FrameworkSignal, FrameworkSource, effective,
};
use paigasus_agent_host_core::ids::AgentId;
use paigasus_proto::paigasus::agents::v1 as pb;
use paigasus_proto::paigasus::agents::v1::agent_observation_report::Observation;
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
use crate::application::external_agents::probes::ObservationReport;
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

/// 0 is UNSPECIFIED: no confidence.
fn confidence_number(confidence: Option<FrameworkConfidence>) -> i32 {
    match confidence {
        None => pb::AgentFrameworkConfidence::Unspecified.into(),
        Some(FrameworkConfidence::Low) => pb::AgentFrameworkConfidence::Low.into(),
        Some(FrameworkConfidence::Medium) => pb::AgentFrameworkConfidence::Medium.into(),
        Some(FrameworkConfidence::High) => pb::AgentFrameworkConfidence::High.into(),
    }
}

/// The last detection result. `None` before the first report.
fn detection_message(current: Option<FrameworkPeriod>, evidence: Vec<FrameworkEvidence>) -> Option<pb::AgentFrameworkDetection> {
    let FrameworkPeriod { detected, first_at, last_at } = current?;
    let item = |e: FrameworkEvidence| {
        let signal = match e.signal {
            FrameworkSignal::Probe => pb::AgentFrameworkSignal::Probe,
            FrameworkSignal::Card => pb::AgentFrameworkSignal::Card,
            FrameworkSignal::AgUiStream => pb::AgentFrameworkSignal::AgUiStream,
            FrameworkSignal::UserAgent => pb::AgentFrameworkSignal::UserAgent,
        };
        let mut item = pb::AgentFrameworkEvidence {
            signal: signal.into(),
            rule_id: e.rule_id,
            value: e.value,
            observe_time: None,
        };
        set_time!(item.observe_time, last_at);
        item
    };
    let mut message = pb::AgentFrameworkDetection {
        framework: detected.framework,
        version: detected.version.unwrap_or_default(),
        confidence: confidence_number(detected.confidence),
        evidence: evidence.into_iter().map(item).collect(),
        first_time: None,
        last_time: None,
    };
    set_time!(message.first_time, first_at);
    set_time!(message.last_time, last_at);
    Some(message)
}

fn past_framework_message(past: FrameworkPeriod) -> pb::AgentPastFramework {
    let mut message = pb::AgentPastFramework {
        framework: past.detected.framework,
        version: past.detected.version.unwrap_or_default(),
        confidence: confidence_number(past.detected.confidence),
        first_time: None,
        last_time: None,
    };
    set_time!(message.first_time, past.first_at);
    set_time!(message.last_time, past.last_at);
    message
}

fn effective_message(declared: Option<&str>, detection: &FrameworkDetection) -> pb::AgentEffectiveFramework {
    let shown = effective(declared, detection);
    let source = match shown.source {
        FrameworkSource::None => pb::AgentFrameworkSource::None,
        FrameworkSource::Detected => pb::AgentFrameworkSource::Detected,
        FrameworkSource::Declared => pb::AgentFrameworkSource::Declared,
    };
    pb::AgentEffectiveFramework {
        framework: shown.framework.to_owned(),
        source: source.into(),
        unknown_reason: shown.unknown_reason.to_owned(),
    }
}

fn agent_message(view: ExternalAgentView) -> pb::ExternalAgent {
    let ExternalAgentView {
        record,
        address_redacted,
        credential_set,
    } = view;
    let effective_framework = effective_message(record.declared_framework.as_deref(), &record.observation.framework);
    let detection = record.observation.framework;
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
        framework: detection_message(detection.current, detection.evidence),
        framework_history: detection.history.into_iter().map(past_framework_message).collect(),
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
        declared_framework: record.declared_framework.unwrap_or_default(),
        effective_framework: Some(effective_framework),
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
        ChangeAction::SetDeclaredFramework => pb::AgentChangeAction::SetDeclaredFramework,
        ChangeAction::ClearDeclaredFramework => pb::AgentChangeAction::ClearDeclaredFramework,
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

/// The cursor of a changes request. An empty epoch is no cursor.
fn route_cursor(request: &pb::ListAgentRouteChangesRequest) -> Result<Option<RouteCursor>, AdminError> {
    if request.epoch.is_empty() {
        return Ok(None);
    }
    let epoch = Uuid::parse_str(&request.epoch).map_err(|_| invalid("epoch"))?;
    Ok(Some(RouteCursor { epoch, after_seq: request.after_seq }))
}

fn org_change_message(change: OrgRouteChange) -> pb::AgentRouteOrgChange {
    pb::AgentRouteOrgChange {
        org_prn: org_prn(change.org),
        seq: change.seq,
        route_seq: change.route_seq,
    }
}

fn route_message(record: RouteRecord) -> pb::AgentRoute {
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
        credential_result: credential_result_number(record.credential_result),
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

/// The probe kinds that the host may return. An empty list means health only (SMA-1047). A kind that
/// this binary does not know is ignored. Health comes first, because it has the shorter period.
fn kinds_of(kinds: &[i32]) -> Vec<ProbeKind> {
    if kinds.is_empty() {
        return vec![ProbeKind::Health];
    }
    [ProbeKind::Health, ProbeKind::Detection].into_iter().filter(|kind| kinds.contains(&kind_number(*kind))).collect()
}

fn kind_number(kind: ProbeKind) -> i32 {
    match kind {
        ProbeKind::Health => pb::AgentProbeKind::Health,
        ProbeKind::Detection => pb::AgentProbeKind::Detection,
    }
    .into()
}

fn probe_message(probe: ClaimedProbe) -> pb::AgentProbe {
    pb::AgentProbe {
        agent_prn: probe.agent.as_prn().canonical(),
        org_prn: org_prn(probe.agent.org()),
        kind: kind_number(probe.kind),
        url: probe.url,
        health_path: probe.health_path.unwrap_or_default(),
        protocol: protocol_number(probe.protocol),
        protocol_version: probe.protocol_version,
        route_generation: number(probe.route_generation),
        claim_id: probe.claim_seq.to_string(),
    }
}

/// `None` is a failure with no value, with an unknown value or with a status that is not HTTP.
fn failure_of(failure: i32, http_status: u32) -> Option<ProbeFailure> {
    match pb::AgentProbeFailure::try_from(failure) {
        Ok(pb::AgentProbeFailure::AddressRefused) => Some(ProbeFailure::AddressRefused),
        Ok(pb::AgentProbeFailure::Dns) => Some(ProbeFailure::Dns),
        Ok(pb::AgentProbeFailure::Connect) => Some(ProbeFailure::Connect),
        Ok(pb::AgentProbeFailure::Tls) => Some(ProbeFailure::Tls),
        Ok(pb::AgentProbeFailure::Timeout) => Some(ProbeFailure::Timeout),
        Ok(pb::AgentProbeFailure::Redirect) => Some(ProbeFailure::Redirect),
        Ok(pb::AgentProbeFailure::HttpStatus) => ProbeFailure::http(http_status),
        Ok(pb::AgentProbeFailure::Unspecified) | Err(_) => None,
    }
}

/// The sequence of a claim. The first claim of an agent has the id 1. An agent with no claim has the
/// stored sequence 0, so an id below 1 must not get to the store.
fn claim_seq_of(claim_id: &str) -> Option<i64> {
    claim_id.parse().ok().filter(|seq| *seq > 0)
}

/// `None` is an entry that is not valid.
fn health_report_of(agent: Option<AgentId>, route_generation: i64, health: &pb::AgentHealthObservation) -> Option<HealthReport> {
    let result = if health.reachable {
        HealthResult::Reachable
    } else {
        HealthResult::NotReachable(failure_of(health.failure, health.http_status)?)
    };
    Some(HealthReport {
        agent: agent?,
        route_generation,
        claim_seq: claim_seq_of(&health.claim_id)?,
        result,
    })
}

fn credential_report_of(agent: Option<AgentId>, route_generation: i64, credential: &pb::AgentCredentialObservation) -> Option<CredentialReport> {
    let accepted = match pb::AgentCredentialResult::try_from(credential.result) {
        Ok(pb::AgentCredentialResult::Accepted) => true,
        Ok(pb::AgentCredentialResult::Refused) => false,
        Ok(pb::AgentCredentialResult::NotKnown | pb::AgentCredentialResult::Unspecified) | Err(_) => return None,
    };
    Some(CredentialReport {
        agent: agent?,
        route_generation,
        accepted,
    })
}

/// `None` is an entry with an unknown number in an enum, or with a claim that is not valid. The application service checks the text. The
/// host sets the time of the evidence, so it ignores `observe_time`.
fn framework_report_of(agent: Option<AgentId>, route_generation: i64, framework: &pb::AgentFrameworkObservation) -> Option<FrameworkReport> {
    let confidence = match pb::AgentFrameworkConfidence::try_from(framework.confidence).ok()? {
        pb::AgentFrameworkConfidence::Unspecified => None,
        pb::AgentFrameworkConfidence::Low => Some(FrameworkConfidence::Low),
        pb::AgentFrameworkConfidence::Medium => Some(FrameworkConfidence::Medium),
        pb::AgentFrameworkConfidence::High => Some(FrameworkConfidence::High),
    };
    let item = |e: &pb::AgentFrameworkEvidence| {
        let signal = match pb::AgentFrameworkSignal::try_from(e.signal).ok()? {
            pb::AgentFrameworkSignal::Unspecified => return None,
            pb::AgentFrameworkSignal::Probe => FrameworkSignal::Probe,
            pb::AgentFrameworkSignal::Card => FrameworkSignal::Card,
            pb::AgentFrameworkSignal::AgUiStream => FrameworkSignal::AgUiStream,
            pb::AgentFrameworkSignal::UserAgent => FrameworkSignal::UserAgent,
        };
        Some(FrameworkEvidence {
            signal,
            rule_id: e.rule_id.clone(),
            value: e.value.clone(),
        })
    };
    Some(FrameworkReport {
        agent: agent?,
        route_generation,
        claim_seq: if framework.claim_id.is_empty() { None } else { Some(claim_seq_of(&framework.claim_id)?) },
        detected: DetectedFramework {
            framework: framework.framework.clone(),
            version: (!framework.version.is_empty()).then(|| framework.version.clone()),
            confidence,
        },
        evidence: framework.evidence.iter().map(item).collect::<Option<_>>()?,
    })
}

/// One entry of a report. An entry that is not valid is not an error of the call.
fn observation_of(report: &pb::AgentObservationReport) -> ObservationReport {
    let agent = AgentId::parse(&report.agent_prn).ok();
    match &report.observation {
        Some(Observation::Health(health)) => ObservationReport::Health(health_report_of(agent, report.route_generation, health)),
        Some(Observation::Credential(credential)) => ObservationReport::Credential(credential_report_of(agent, report.route_generation, credential)),
        Some(Observation::Framework(framework)) => ObservationReport::Framework(framework_report_of(agent, report.route_generation, framework)),
        None => ObservationReport::Unknown,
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

    async fn set_declared_framework(&self, request: Request<pb::SetDeclaredFrameworkRequest>) -> Result<Response<pb::SetDeclaredFrameworkResponse>, Status> {
        self.call("SetDeclaredFramework", request, |admin, caller, m| async move {
            let key = agent_key(&m.agent_prn)?;
            let version = u64::try_from(m.version).map_err(|_| invalid("version"))?;
            let view = admin.set_declared_framework(&caller, key, version, &m.framework).await?;
            Ok(pb::SetDeclaredFrameworkResponse { agent: Some(agent_message(view)) })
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
            let snapshot = routes.list(&caller, org_of(&m.org_prn)?, m.accepts_sealed_credentials).await?;
            Ok(pb::ListAgentRoutesResponse {
                routes: snapshot.routes.into_iter().map(route_message).collect(),
                epoch: snapshot.epoch.to_string(),
                as_of_seq: snapshot.as_of_seq,
            })
        })
        .await
    }

    async fn list_agent_route_changes(&self, request: Request<pb::ListAgentRouteChangesRequest>) -> Result<Response<pb::ListAgentRouteChangesResponse>, Status> {
        self.call("ListAgentRouteChanges", request, |routes, caller, m| async move {
            let found = routes.changes(&caller, route_cursor(&m)?).await?;
            Ok(pb::ListAgentRouteChangesResponse {
                epoch: found.epoch.to_string(),
                next_seq: found.next_seq,
                changes: found.changes.into_iter().map(org_change_message).collect(),
                complete: found.complete,
                reset: found.reset,
            })
        })
        .await
    }

    async fn claim_agent_probes(&self, request: Request<pb::ClaimAgentProbesRequest>) -> Result<Response<pb::ClaimAgentProbesResponse>, Status> {
        self.call("ClaimAgentProbes", request, |routes, caller, m| async move {
            let probes = routes.claim_probes(&caller, m.max, &kinds_of(&m.kinds)).await?;
            Ok(pb::ClaimAgentProbesResponse {
                probes: probes.into_iter().map(probe_message).collect(),
                claim_secs: routes.claim_secs(),
            })
        })
        .await
    }

    async fn report_agent_observations(&self, request: Request<pb::ReportAgentObservationsRequest>) -> Result<Response<pb::ReportAgentObservationsResponse>, Status> {
        self.call("ReportAgentObservations", request, |routes, caller, m| async move {
            let counts = routes.report_observations(&caller, m.reports.iter().map(observation_of).collect()).await?;
            Ok(pb::ReportAgentObservationsResponse {
                applied: counts.applied,
                ignored: counts.ignored,
            })
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn health_of(reachable: bool, failure: i32, http_status: u32) -> Option<HealthResult> {
        let health = pb::AgentHealthObservation {
            claim_id: "7".to_owned(),
            reachable,
            failure,
            http_status,
        };
        let report = health_report_of(Some(AgentId::new(Uuid::from_u128(1), Uuid::from_u128(2))), 3, &health)?;
        assert_eq!((report.route_generation, report.claim_seq), (3, 7));
        Some(report.result)
    }

    /// SMA-1047: each failure of the wire has its own stored code, and only `HTTP_STATUS` reads the
    /// status.
    #[test]
    fn each_probe_failure_has_its_own_code() {
        use pb::AgentProbeFailure as Wire;
        let rows = [
            (Wire::AddressRefused, "address-refused"),
            (Wire::Dns, "dns-failed"),
            (Wire::Connect, "connect-failed"),
            (Wire::Tls, "tls-failed"),
            (Wire::Timeout, "timeout"),
            (Wire::Redirect, "redirect"),
            (Wire::HttpStatus, "http-503"),
        ];
        for (wire, code) in rows {
            let Some(HealthResult::NotReachable(failure)) = health_of(false, wire.into(), 503) else {
                panic!("{code}");
            };
            assert_eq!(failure.code(), code);
        }
        assert!(health_of(false, Wire::Dns.into(), 0).is_some(), "no status is necessary");
        // The failure and the status are ignored for an agent that the probe reached.
        assert_eq!(health_of(true, 99, 600), Some(HealthResult::Reachable));
    }
}
