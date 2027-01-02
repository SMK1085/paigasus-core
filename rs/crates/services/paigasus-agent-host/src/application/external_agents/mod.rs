// SPDX-License-Identifier: Apache-2.0

//! The administration of external agents, and the routes that the gateway reads (SMA-1039 spec 6.1
//! and 6.2). The gRPC services and the REST routes call this module. They do not call the port.
//!
//! **Rights.** A write needs `ManageExternalAgents`. A read needs that action or `ReadAgents`. A
//! caller with only `ReadAgents` gets a [`Redacted`](Access::Redacted) view: the address without its
//! path, no health path and no digest of an address. The path can say something about the deployment.
//!
//! IAM refuses `ManageExternalAgents` for agent egress (spec 6.3). So a read of a request with the
//! agent marker ([`ReadSource::AgentEgress`]) counts only `ReadAgents`.
//!
//! An unknown id, the id of a hosted agent and the id of another org all give the probe answer of
//! `AgentAdmin`, so the answer does not tell which ids exist.
//!
//! The two reseal calls of the gateway operator have a different right. See [`reseal`]. The probe
//! work of the gateway has its own right too. See [`probes`].

pub mod credential;
pub mod probes;
pub mod reseal;
#[cfg(test)]
mod route_events_tests;
pub mod rules;
pub mod sealer;

use std::sync::Arc;
use std::time::Duration;

use paigasus_agent_host_core::external_agent::{
    ChangeAuthor, ChangeCredential, ChangeRecord, CredentialChange, ExternalAgentFields, ExternalAgentPatch, ExternalAgentRecord, NewCredential, ProbeTiming, ROUTE_CHANGES_PAGE, RouteChanges,
    RouteCursor, RouteSnapshot, UrlMark, WrittenAgent,
};
use paigasus_agent_host_core::ids::AgentId;
use paigasus_agent_host_core::ports::{ExternalAgentRegistry, IdSource, RouteEventSink};
use paigasus_agent_host_core::registry::PageRequest;
use uuid::Uuid;
use zeroize::Zeroizing;

use self::credential::{ClearCredential, CredentialIntent};
use self::sealer::AgentCredentialSealer;
use crate::adapters::iam::Iam;
use crate::application::agents::{AdminError, ResourceKey, in_org, page_size_of, page_token};
use crate::application::auth::{
    Caller, CallerKind, MANAGE_EXTERNAL_AGENTS_ACTION, READ_AGENT_ROUTES_ACTION, READ_AGENTS_ACTION, authorize_org, authorize_org_any, authorize_root, deny_unknown, deny_unknown_any, self_query,
};

/// Where a read comes from. The transport reads it from the agent marker of the request. Each read
/// method asks for it, so a transport cannot forget it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadSource {
    /// A request with no agent marker.
    Direct,
    /// A request that the agent egress sidecar marked.
    AgentEgress,
}

impl ReadSource {
    /// The actions that permit a read. The first one counts more: it gives the full view.
    fn actions(self) -> &'static [&'static str] {
        match self {
            Self::Direct => &[MANAGE_EXTERNAL_AGENTS_ACTION, READ_AGENTS_ACTION],
            Self::AgentEgress => &[READ_AGENTS_ACTION],
        }
    }
}

/// The prefix of a page token of the list of external agents. A hosted list has the same scope and
/// the same flag, so the prefix keeps the tokens of the two lists apart.
const AGENTS: &str = "external.";
/// The prefix of a page token of a change record.
const CHANGES: &str = "changes.";

fn encode_token(list: &str, scope: Uuid, include_archived: bool, last: Uuid) -> String {
    format!("{list}{}", page_token::encode(scope, include_archived, last))
}

/// Read a page token of `list`. An empty token is the first page. A token of a different list is
/// refused.
fn decode_token(list: &str, token: &str, scope: Uuid, include_archived: bool) -> Result<Option<Uuid>, AdminError> {
    if token.is_empty() {
        return Ok(None);
    }
    let token = token.strip_prefix(list).filter(|t| !t.is_empty()).ok_or(AdminError::InvalidPageToken)?;
    page_token::decode(token, scope, include_archived)
}

/// What a caller may see of an external agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Access {
    Full,
    Redacted,
}

impl Access {
    fn of(action: &str) -> Self {
        if action == MANAGE_EXTERNAL_AGENTS_ACTION { Self::Full } else { Self::Redacted }
    }
}

/// An external agent as a caller may see it. The fields are already reduced, so a transport cannot
/// show too much.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalAgentView {
    /// `credential_blob` is always `None` here.
    pub record: ExternalAgentRecord,
    /// `true` when `record` holds the address without its path and no health path.
    pub address_redacted: bool,
    /// `true` when the agent has a credential. Each reader of the agent may see it.
    pub credential_set: bool,
}

impl ExternalAgentView {
    fn new(mut record: ExternalAgentRecord, access: Access) -> Self {
        let credential_set = record.credential_blob.take().is_some();
        let address_redacted = access == Access::Redacted;
        if address_redacted {
            record.fields.url = rules::origin(&record.fields.url);
            record.fields.health_path = None;
        }
        Self {
            record,
            address_redacted,
            credential_set,
        }
    }
}

/// Remove the digests of a change. A digest lets a caller test a guess of the hidden path.
fn redact_change(mut change: ChangeRecord) -> ChangeRecord {
    let clear = |mark: &mut UrlMark| mark.sha256.clear();
    if let Some(url) = &mut change.url {
        clear(&mut url.new);
        url.old.as_mut().map(clear);
    }
    change
}

/// The rules of the external agent registry over its port.
pub struct ExternalAgentAdmin {
    registry: Arc<dyn ExternalAgentRegistry>,
    iam: Arc<dyn Iam>,
    ids: Arc<dyn IdSource>,
    sealer: Arc<dyn AgentCredentialSealer>,
    /// The most active external agents of one org.
    max_per_org: u32,
    /// It gets each write that changed the routes, after the commit.
    events: Arc<dyn RouteEventSink>,
}

impl ExternalAgentAdmin {
    #[must_use]
    pub fn new(registry: Arc<dyn ExternalAgentRegistry>, iam: Arc<dyn Iam>, ids: Arc<dyn IdSource>, sealer: Arc<dyn AgentCredentialSealer>, max_per_org: u32, events: Arc<dyn RouteEventSink>) -> Self {
        Self {
            registry,
            iam,
            ids,
            sealer,
            max_per_org,
            events,
        }
    }

    /// The IAM link. The transports authenticate the caller through it.
    #[must_use]
    pub fn iam(&self) -> &Arc<dyn Iam> {
        &self.iam
    }

    /// Register an agent in `org`, with or without a credential. The host checks the syntax of the URL
    /// and makes no call to it.
    pub async fn register(&self, caller: &Caller, org: Uuid, label: &str, fields: ExternalAgentFields, credential: Option<Zeroizing<String>>) -> Result<ExternalAgentView, AdminError> {
        authorize_org(self.iam.as_ref(), caller, org, MANAGE_EXTERNAL_AGENTS_ACTION).await?;
        rules::check_label(label)?;
        let fields = rules::checked_fields(fields)?;
        let secret = credential.map(ClearCredential::parse).transpose()?;
        let id = AgentId::new(org, self.ids.new_uuid());
        let sealed = match &secret {
            // The generation of a new agent is 0, so the seal is for the generation 1.
            Some(secret) => Some(self.seal_for(&id, &fields.url, 0, secret).await?.blob),
            None => None,
        };
        let written = self.registry.register(&id, label, &fields, sealed.as_ref(), self.max_per_org, &author(caller)).await?;
        Ok(self.written("RegisterExternalAgent", caller, written))
    }

    /// Read an agent.
    pub async fn get(&self, caller: &Caller, source: ReadSource, agent: ResourceKey) -> Result<ExternalAgentView, AdminError> {
        let (record, access) = self.readable(caller, source, agent).await?;
        Ok(ExternalAgentView::new(record, access))
    }

    /// List the agents of `org`, in order of id, with the next page token.
    pub async fn list(&self, caller: &Caller, source: ReadSource, org: Uuid, include_archived: bool, page_size: u32, page_token: &str) -> Result<(Vec<ExternalAgentView>, Option<String>), AdminError> {
        let access = Access::of(authorize_org_any(self.iam.as_ref(), caller, org, source.actions()).await?);
        let size = page_size_of(page_size)?;
        let after = decode_token(AGENTS, page_token, org, include_archived)?;
        let page = self.registry.list(org, include_archived, PageRequest { size, after }).await?;
        let next = page.next_after.map(|last| encode_token(AGENTS, org, include_archived, last));
        Ok((page.items.into_iter().map(|r| ExternalAgentView::new(r, access)).collect(), next))
    }

    /// Change an agent. `version` is the version that the caller read.
    ///
    /// A new or a removed credential needs a `url` in the patch (SMA-1045 spec 5.3). With a new URL,
    /// a stored credential and no decision, the registry refuses the update under its row lock.
    pub async fn update(&self, caller: &Caller, agent: ResourceKey, version: u64, patch: ExternalAgentPatch, credential: CredentialIntent) -> Result<ExternalAgentView, AdminError> {
        let row = self.writable(caller, agent).await?;
        let patch = rules::checked_patch(patch)?;
        if patch.url.is_none() && !matches!(credential, CredentialIntent::Nothing) {
            return Err(AdminError::InvalidField("credential"));
        }
        let (registry, id, patch, author) = (&self.registry, &row.id.clone(), &patch, &author(caller));
        let written = match credential {
            CredentialIntent::Nothing => registry.update(id, Some(version), patch, &CredentialChange::Keep, author).await?,
            CredentialIntent::Remove => registry.update(id, Some(version), patch, &CredentialChange::Remove, author).await?,
            CredentialIntent::Set(raw) => {
                let secret = ClearCredential::parse(raw)?;
                let write = |version, new: NewCredential| async move { registry.update(id, Some(version), patch, &CredentialChange::Set(new), author).await };
                self.write_sealed(row, version, patch.url.as_deref(), &secret, write).await?
            }
        };
        Ok(self.written("UpdateExternalAgent", caller, written))
    }

    /// Enable or disable an agent. With no `version` there is no version check, so a caller can
    /// disable an agent at once.
    pub async fn set_enabled(&self, caller: &Caller, agent: ResourceKey, enabled: bool, version: Option<u64>) -> Result<ExternalAgentView, AdminError> {
        let id = self.writable(caller, agent).await?.id;
        let patch = ExternalAgentPatch {
            enabled: Some(enabled),
            ..Default::default()
        };
        let written = self.registry.update(&id, version, &patch, &CredentialChange::Keep, &author(caller)).await?;
        Ok(self.written("SetExternalAgentEnabled", caller, written))
    }

    /// Declare the framework of an agent, or clear it with an empty text (SMA-1050). `version` is the
    /// version that the caller read. The value is no part of a route, so there is no route event.
    pub async fn set_declared_framework(&self, caller: &Caller, agent: ResourceKey, version: u64, framework: &str) -> Result<ExternalAgentView, AdminError> {
        let id = self.writable(caller, agent).await?.id;
        let framework = rules::checked_declared_framework(framework)?;
        let record = self.registry.set_declared_framework(&id, version, framework, &author(caller)).await?;
        Ok(self.written("SetDeclaredFramework", caller, WrittenAgent { record, stamp: None }))
    }

    /// Archive an agent. It frees the label.
    pub async fn archive(&self, caller: &Caller, agent: ResourceKey) -> Result<ExternalAgentView, AdminError> {
        let id = self.writable(caller, agent).await?.id;
        let written = self.registry.archive(&id, &author(caller)).await?;
        Ok(self.written("ArchiveExternalAgent", caller, written))
    }

    /// List the change record of an agent, newest first, with the next page token.
    pub async fn changes(&self, caller: &Caller, source: ReadSource, agent: ResourceKey, page_size: u32, page_token: &str) -> Result<(Vec<ChangeRecord>, Option<String>), AdminError> {
        let (record, access) = self.readable(caller, source, agent).await?;
        let scope = record.id.uuid();
        let size = page_size_of(page_size)?;
        let after = decode_token(CHANGES, page_token, scope, false)?;
        let page = self.registry.changes(&record.id, PageRequest { size, after }).await?;
        let next = page.next_after.map(|last| encode_token(CHANGES, scope, false, last));
        let items = match access {
            Access::Full => page.items,
            Access::Redacted => page.items.into_iter().map(redact_change).collect(),
        };
        Ok((items, next))
    }

    /// The row of an id, if it is an external agent of the org that the key names.
    async fn row(&self, agent: ResourceKey) -> Result<Option<ExternalAgentRecord>, AdminError> {
        Ok(self.registry.get(agent.id).await?.filter(|r| in_org(agent, r.id.org())))
    }

    async fn readable(&self, caller: &Caller, source: ReadSource, agent: ResourceKey) -> Result<(ExternalAgentRecord, Access), AdminError> {
        let Some(row) = self.row(agent).await? else {
            return Err(deny_unknown_any(self.iam.as_ref(), caller, source.actions()).await.into());
        };
        let action = authorize_org_any(self.iam.as_ref(), caller, row.id.org(), source.actions()).await?;
        Ok((row, Access::of(action)))
    }

    async fn writable(&self, caller: &Caller, agent: ResourceKey) -> Result<ExternalAgentRecord, AdminError> {
        let Some(row) = self.row(agent).await? else {
            return Err(deny_unknown(self.iam.as_ref(), caller, MANAGE_EXTERNAL_AGENTS_ACTION).await.into());
        };
        authorize_org(self.iam.as_ref(), caller, row.id.org(), MANAGE_EXTERNAL_AGENTS_ACTION).await?;
        Ok(row)
    }
}

impl ExternalAgentAdmin {
    /// The end of each write: the event of its change, the info log and the answer. The log never
    /// holds the address or the credential. A write that changed nothing has no stamp and no event.
    fn written(&self, action: &'static str, caller: &Caller, WrittenAgent { record, stamp }: WrittenAgent) -> ExternalAgentView {
        if let Some(stamp) = &stamp {
            self.events.route_changed(stamp);
        }
        tracing::info!(
            action,
            principal = %caller.principal.as_prn().canonical(),
            agent = %record.id.as_prn().canonical(),
            version = record.version,
            route_generation = record.route_generation,
            credential_generation = record.credential_generation,
            "the registry of external agents answered a write"
        );
        ExternalAgentView::new(record, Access::Full)
    }
}

/// The calls of the gateway: the routes of the external agents, and the probe work ([`probes`]).
///
/// The two probe calls do not use the scope of the API key. They work over all organizations, and no
/// API key has the Root scope. So the grant of `ReportAgentObservations` at Root is the control, and
/// the host asks IAM only about Root. The list of the route changes is over all organizations too,
/// with the grant of `ReadAgentRoutes` at Root.
pub struct AgentRoutes {
    registry: Arc<dyn ExternalAgentRegistry>,
    iam: Arc<dyn Iam>,
    /// The times of the health probe. The claim of a detection probe has the same length.
    timing: ProbeTiming,
    /// The time from a stored detection to the next due time, before the jitter (SMA-1052).
    detection_period: Duration,
    /// A credential report that changes the stored result is a change for the gateways (SMA-1175).
    events: Arc<dyn RouteEventSink>,
}

impl AgentRoutes {
    #[must_use]
    pub fn new(registry: Arc<dyn ExternalAgentRegistry>, iam: Arc<dyn Iam>, timing: ProbeTiming, detection_period: Duration, events: Arc<dyn RouteEventSink>) -> Self {
        Self {
            registry,
            iam,
            timing,
            detection_period,
            events,
        }
    }

    /// The IAM link. The transport authenticates the caller through it.
    #[must_use]
    pub fn iam(&self) -> &Arc<dyn Iam> {
        &self.iam
    }

    /// The active and enabled agents of `org`, in order of the label.
    ///
    /// With `accepts_sealed` false, the answer leaves out each agent that has a credential, and counts
    /// it (SMA-1045 spec 5.2). So a gateway that cannot send a credential gets no new route of such an
    /// agent. After a write, the gateway can use its old route, with no credential, until it loads the
    /// routes again. See the limits of SMA-1175: this takes about 1 s when the gateway gets the event
    /// of the change, at most 30 s and the time of the calls when the event is lost, and at most 300 s
    /// when the gateway cannot load the routes.
    ///
    /// The scope of an API key is not a rule here (spec 6.2): only the IAM decision counts. An API
    /// key cannot have the Root scope, so with the scope rule one gateway could read one org only.
    /// The grant of `ReadAgentRoutes` at Root is the control. So this calls [`self_query`] and not
    /// [`authorize_org`].
    pub async fn list(&self, caller: &Caller, org: Uuid, accepts_sealed: bool) -> Result<RouteSnapshot, AdminError> {
        self_query(self.iam.as_ref(), caller, org, READ_AGENT_ROUTES_ACTION).await?;
        let mut snapshot = self.registry.routes(org).await?;
        if !accepts_sealed {
            snapshot.routes.retain(|record| {
                let sealed = record.credential_blob.is_some();
                if sealed {
                    let agent = record.id.uuid();
                    tracing::warn!(%org, %agent, "the routes leave out an external agent, because the gateway does not accept a sealed credential");
                    metrics::counter!(paigasus_observability::names::AGENT_HOST_AGENT_ROUTES_SKIPPED_TOTAL).increment(1);
                }
                !sealed
            });
        }
        Ok(snapshot)
    }

    /// The organizations whose routes changed after `cursor`, at most [`ROUTE_CHANGES_PAGE`] of them
    /// (SMA-1175 spec 6). The answer is over all organizations, so the grant of `ReadAgentRoutes` at
    /// Root is the control.
    pub async fn changes(&self, caller: &Caller, cursor: Option<RouteCursor>) -> Result<RouteChanges, AdminError> {
        authorize_root(self.iam.as_ref(), caller, READ_AGENT_ROUTES_ACTION).await?;
        Ok(self.registry.route_changes(cursor, ROUTE_CHANGES_PAGE).await?)
    }
}

/// The caller as the change record holds it.
fn author(caller: &Caller) -> ChangeAuthor {
    ChangeAuthor {
        principal: caller.principal.clone(),
        credential: match &caller.kind {
            CallerKind::ApiKey { key_id, .. } => ChangeCredential::ApiKey { key_id: key_id.clone() },
            CallerKind::Oidc { .. } => ChangeCredential::Oidc,
        },
    }
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;
    use paigasus_agent_host_core::external_agent::{CredentialResult, ExternalAgentProtocol, Observation, Reachability, SealedBlob};
    use paigasus_agent_host_core::framework::FrameworkDetection;

    use super::*;

    /// SMA-1045: a transport gets the view, so the view holds no blob. Each reader sees the flag.
    #[test]
    fn a_view_says_that_a_credential_is_set_and_holds_no_blob() {
        for blob in [None, Some(SealedBlob::new(vec![7; 58]))] {
            for access in [Access::Full, Access::Redacted] {
                let record = ExternalAgentRecord {
                    id: AgentId::new(Uuid::from_u128(1), Uuid::from_u128(2)),
                    label: "a".to_owned(),
                    fields: ExternalAgentFields {
                        description: String::new(),
                        url: "https://agent.example.com/run".to_owned(),
                        protocol: ExternalAgentProtocol::AgUi,
                        protocol_version: String::new(),
                        enabled: true,
                        entry_paths: Vec::new(),
                        allow_system_messages: false,
                        health_path: None,
                    },
                    version: 1,
                    route_generation: 1,
                    credential_generation: 1,
                    credential_blob: blob.clone(),
                    created_at: Timestamp::UNIX_EPOCH,
                    updated_at: Timestamp::UNIX_EPOCH,
                    archived_at: None,
                    declared_framework: None,
                    observation: Observation {
                        reachability: Reachability::NotChecked,
                        reason: String::new(),
                        last_check_at: None,
                        last_success_at: None,
                        credential_result: CredentialResult::NotKnown,
                        credential_checked_at: None,
                        framework: FrameworkDetection::default(),
                    },
                };
                let view = ExternalAgentView::new(record, access);
                assert_eq!((view.credential_set, view.record.credential_blob), (blob.is_some(), None), "{access:?}");
            }
        }
    }

    #[test]
    fn a_page_token_is_valid_only_for_its_own_list() {
        let (scope, last) = (Uuid::from_u128(1), Uuid::from_u128(2));
        for list in [AGENTS, CHANGES] {
            assert_eq!(decode_token(list, "", scope, false), Ok(None));
            assert_eq!(decode_token(list, &encode_token(list, scope, false, last), scope, false), Ok(Some(last)));
            // A token of a hosted list, a token of the other list, and a prefix with no token.
            let other = if list == AGENTS { CHANGES } else { AGENTS };
            for bad in [page_token::encode(scope, false, last), encode_token(other, scope, false, last), list.to_owned()] {
                assert_eq!(decode_token(list, &bad, scope, false), Err(AdminError::InvalidPageToken), "{bad}");
            }
            assert_eq!(
                page_token::decode(&encode_token(list, scope, false, last), scope, false),
                Err(AdminError::InvalidPageToken),
                "a hosted list"
            );
        }
    }
}
