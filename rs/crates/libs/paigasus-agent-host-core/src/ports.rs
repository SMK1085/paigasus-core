// SPDX-License-Identifier: Apache-2.0

//! The provisional ports of the agent host (spec section 6.2).
//!
//! Each port is a trait with one owner issue. All ports are provisional: the owner may change the
//! methods, not the responsibility. M0 has no adapter for any port.

use async_trait::async_trait;

use crate::agent::ResolvedAgent;
use std::time::Duration;

use jiff::Timestamp;
use uuid::Uuid;

use crate::claim::{Claim, ClaimConfig};
use crate::external_agent::{
    ChangeAuthor, ChangeRecord, CredentialChange, CredentialReport, ExternalAgentFields, ExternalAgentPatch, ExternalAgentRecord, HealthReport, NewCredential, ProbeClaim, ProbeKind, ProbeTiming,
    ResealCandidate, ResealWrite, RouteChanges, RouteCursor, RouteSnapshot, RouteStamp, SealedBlob, StoredCredentialReport, WrittenAgent,
};
pub use crate::fault::FaultPoint;
use crate::framework::FrameworkReport;
use crate::ids::{AgentId, EventId, InboxId, PrincipalId, ThreadId, TimerId};
use crate::inbox::{Inbox, NewInboxEvent};
use crate::lease::{ClaimError, HeartbeatError, LeaseHandle};
use crate::memory::{CapError, MemoryCaps, MemoryCommitSet, MemoryDir, MemoryPath, MemoryScope, MemoryVersion};
use crate::registry::{AgentFields, AgentRecord, AgentWrite, FieldsCheck, GatewayModels, InboxRecord, Page, PageRequest, RegistryError};
use crate::run::{BackOff, CloseThread, CommitError, Committed, CompactionRecord, FlushRecord, GuardUpdate, RunRecord, ScreenOut, ScreenResult, StoredRow, ThreadGuard};
pub use crate::screen::EventScreen;
use crate::timer::{TimerOrigin, TimerView};

/// The error of a repository port.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RepositoryError {
    /// The record does not exist.
    #[error("not found")]
    NotFound,
    /// The store failed. The text is the cause.
    #[error("store error: {0}")]
    Store(String),
}

/// The result of an event insert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InsertOutcome {
    /// The store added the event.
    Inserted {
        /// The ID of the new event.
        id: EventId,
    },
    /// An event with the same key exists. `payload_matches` tells if the payload is the same.
    Duplicate {
        /// The ID of the stored event.
        id: EventId,
        /// True when the stored payload equals the new payload.
        payload_matches: bool,
    },
    /// The inbox has no active agent (the agent is archived). The store wrote no event.
    AgentArchived,
}

/// The error of a lease or claim store call. The text is the cause.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("store error: {0}")]
pub struct StoreError(pub String);

/// The session of a thread as the compaction reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionTail {
    /// The latest `compacted` row.
    pub summary: Option<StoredRow>,
    /// The `covers_through_sequence` of that row.
    pub covers_through: Option<i64>,
    /// The rows that the summary does not cover, in order. No row is of kind `compacted`.
    pub rows: Vec<StoredRow>,
}

/// The read side of the session for compaction. Owner: SMA-791.
/// Provisional: the owner may change the methods, not the responsibility.
#[async_trait]
pub trait SessionReader: Send + Sync {
    /// The guard columns of the thread. Owner: SMA-791.
    async fn read_guard(&self, thread: &ThreadId) -> Result<ThreadGuard, StoreError>;
    /// The latest `compacted` row and the non-compacted rows after its `covers_through_sequence`.
    async fn read_tail(&self, thread: &ThreadId) -> Result<SessionTail, StoreError>;
}

/// The store of inboxes and their events. Owner: SMA-787.
/// Used outside a run: by ingress and the console.
/// Provisional: the owner may change the methods, not the responsibility.
#[async_trait]
pub trait InboxRepository: Send + Sync {
    /// Read an inbox by the UUID of its ID.
    async fn get_by_uuid(&self, id: Uuid) -> Result<Option<Inbox>, RepositoryError>;
    /// Add an event to an inbox. A repeated key gives `Duplicate`.
    async fn insert_event(&self, event: NewInboxEvent) -> Result<InsertOutcome, RepositoryError>;
}

/// The store of inbox leases. Owner: SMA-787.
/// Provisional: the owner may change the methods, not the responsibility.
#[async_trait]
pub trait LeaseRepository: Send + Sync {
    /// Acquire the lease of the next inbox that has work. Returns `None` when no inbox is free.
    async fn acquire_next(&self, holder: &str, ttl: Duration) -> Result<Option<LeaseHandle>, StoreError>;
    /// Acquire the lease of one inbox. Returns `None` when another holder has it.
    async fn acquire(&self, inbox: &InboxId, holder: &str, ttl: Duration) -> Result<Option<LeaseHandle>, StoreError>;
    /// Extend the lease. A poisoned handle gives `LeaseLost` with no SQL.
    async fn heartbeat(&self, handle: &LeaseHandle, ttl: Duration) -> Result<(), HeartbeatError>;
    /// Release the lease.
    async fn release(&self, handle: LeaseHandle) -> Result<(), StoreError>;
}

/// The store of claims. Owner: SMA-787.
/// A claim ends through `RunCommitter` (SMA-790 §6.8), which replaced `complete`.
/// Provisional: the owner may change the methods, not the responsibility.
#[async_trait]
pub trait ClaimRepository: Send + Sync {
    /// Claim a batch of events. Returns `None` when there is nothing to claim.
    async fn claim(&self, handle: &mut LeaseHandle, cfg: &ClaimConfig) -> Result<Option<Claim>, ClaimError>;
}

/// The read side of the timer store. Owner: SMA-788.
/// Use it outside a run only. A run writes a timer through `TimerWorkspace` and the run commit.
/// Provisional: the owner may change the methods, not the responsibility.
#[async_trait]
pub trait TimerRepository: Send + Sync {
    /// List the live timers (active or paused) of an inbox with one origin, ordered by `next_fire_at`.
    async fn list_live(&self, inbox: &InboxId, origin: TimerOrigin) -> Result<Vec<TimerView>, RepositoryError>;
    /// Read one timer of an inbox. A timer of another inbox gives `None`.
    async fn get(&self, inbox: &InboxId, id: TimerId) -> Result<Option<TimerView>, RepositoryError>;
    /// The IDs of the live timers (active or paused) that the agent made in an inbox.
    async fn live_agent_ids(&self, inbox: &InboxId) -> Result<Vec<TimerId>, RepositoryError>;
    /// The number of timers that the agent made in an inbox after `since`.
    async fn count_agent_created_since(&self, inbox: &InboxId, since: Timestamp) -> Result<u32, RepositoryError>;
}

/// The scheduler that fires due timers. Owner: SMA-788.
/// Used outside a run.
/// Provisional: the owner may change the methods, not the responsibility.
#[async_trait]
pub trait Scheduler: Send + Sync {
    /// Process up to `limit` due timers. Returns the number of processed rows, backed-off and
    /// failed rows included.
    async fn fire_due(&self, limit: u32) -> Result<usize, RepositoryError>;
    /// The database `now` minus the oldest due active `next_fire_at`, or zero.
    async fn due_lag(&self) -> Result<Duration, RepositoryError>;
}

/// The clock of a run. The host gives the time; a run never reads the system clock itself.
pub trait RunClock: Send + Sync {
    /// The current time.
    fn now(&self) -> Timestamp;
}

/// The source of new UUIDs.
pub trait IdSource: Send + Sync {
    /// Make a new UUID.
    fn new_uuid(&self) -> Uuid;
}

/// A file as the store returns it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryFile {
    /// The content of the file.
    pub content: String,
    /// The version of the file.
    pub version: MemoryVersion,
}

/// One file in a listing. The listing has no content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryEntry {
    /// The path of the file.
    pub path: MemoryPath,
    /// The size of the content in UTF-8 bytes.
    pub size_bytes: u64,
    /// The version of the file.
    pub version: MemoryVersion,
}

/// The size of a scope: the number of files and the total content bytes.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct MemoryUsage {
    /// The number of files.
    pub files: u64,
    /// The total size of the contents in UTF-8 bytes.
    pub bytes: u64,
}

/// A store error that is not a refusal of a change.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MemoryStoreError {
    /// The store failed.
    #[error("memory store error: {0}")]
    Store(String),
}

/// The refusal or failure of `MemoryStore::apply`.
///
/// The `Display` text is for a log line. It holds no path of a principal and no cause (spec
/// §6.13). The path and the cause stay in the fields. The model texts are on `CapError`,
/// `WorkspaceError` and `MemoryCommandError`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MemoryApplyError {
    /// The version of a file is not the expected version.
    #[error("memory conflict")]
    Conflict { path: MemoryPath },
    /// A cap refuses the change set.
    #[error("memory cap exceeded")]
    CapExceeded(CapError),
    /// Some changes are applied and one failed. Only a store without a transaction returns this.
    #[error("memory change set partly applied: {applied} applied")]
    Partial { applied: usize, failed_at: MemoryPath, cause: Box<MemoryApplyError> },
    /// The store failed. The text is the cause.
    #[error("memory store error")]
    Store(String),
}

/// The memory store of an agent: a versioned file store. Owner: SMA-789.
/// Used inside a run: reads go direct, and writes go to the buffer of the workspace. The
/// `RunCommitter` writes them in the one commit. Used outside a run: the console reads and writes.
/// Every method takes the scope. The org is part of every key and every query.
///
/// Every write is expected to go through `MemoryWorkspace`, which checks the paths, the caps and
/// the content, and refuses a NUL character with a model text. An adapter refuses content with a
/// NUL character in `apply` with `MemoryApplyError::Store`, as Postgres `text` does.
#[async_trait]
pub trait MemoryStore: Send + Sync {
    /// Read a file. It returns `None` when the file does not exist.
    async fn get(&self, scope: &MemoryScope, path: &MemoryPath) -> Result<Option<MemoryFile>, MemoryStoreError>;
    /// List every file under `dir`, at any depth, in byte order of the path.
    async fn list(&self, scope: &MemoryScope, dir: &MemoryDir) -> Result<Vec<MemoryEntry>, MemoryStoreError>;
    /// The usage of a scope.
    async fn usage(&self, scope: &MemoryScope) -> Result<MemoryUsage, MemoryStoreError>;
    /// Apply a change set. The set is all or nothing, except for a store that returns `Partial`.
    async fn apply(&self, set: &MemoryCommitSet, caps: &MemoryCaps) -> Result<(), MemoryApplyError>;
    /// Remove every file of a scope.
    async fn delete_scope(&self, scope: &MemoryScope) -> Result<(), MemoryStoreError>;
}

/// The resolver that finds the agent of an inbox. Owner: SMA-790.
/// Used inside a run: read only, at the start of the run.
/// Provisional: the owner may change the methods, not the responsibility.
#[async_trait]
pub trait AgentResolver: Send + Sync {
    /// Resolve the agent for an inbox.
    async fn resolve(&self, inbox: &InboxId) -> Result<ResolvedAgent, RepositoryError>;
}

/// The registry of agent definitions and their inboxes. Owner: SMA-852.
/// Used outside a run, by the agent administration service.
/// Provisional: the owner may change the methods, not the responsibility.
#[async_trait]
pub trait AgentRegistry: Send + Sync {
    /// Store a new agent. When `gateway` is set, the write keeps the one-organization rule of
    /// the model gateway (SMA-851 D3): the check and the write are one transaction, serialized
    /// against every other such write. A break is [`RegistryError::GatewayOrgTaken`], and
    /// nothing is written.
    async fn create(&self, id: &AgentId, fields: &AgentFields, gateway: Option<&GatewayModels>) -> Result<AgentRecord, RegistryError>;
    /// Read an agent by id. It returns `None` when the agent does not exist.
    async fn get(&self, id: Uuid) -> Result<Option<AgentRecord>, RegistryError>;
    /// List the agents of an organization, in order of id.
    async fn list(&self, org: Uuid, include_archived: bool, page: PageRequest) -> Result<Page<AgentRecord>, RegistryError>;
    /// Replace the fields of an agent. `version` is the version that the caller read. `gateway`
    /// has the meaning of [`AgentRegistry::create`].
    ///
    /// The registry merges `write.context` into the stored policy in the transaction of the
    /// write, under a row lock. So a field that the caller left out keeps the value that is
    /// stored at the time of the write, and two updates cannot lose each other's fields. It then
    /// runs `check` on the merged fields. An `Err` of `check` is returned and nothing is written.
    async fn update(&self, id: &AgentId, version: u64, write: &AgentWrite, gateway: Option<&GatewayModels>, check: FieldsCheck<'_>) -> Result<AgentRecord, RegistryError>;
    /// True when an active agent of an organization other than `org` is on a gateway model.
    ///
    /// This read takes no lock, so the answer can be out of date at once. The write rule of
    /// [`AgentRegistry::create`] stays the check.
    async fn gateway_org_taken(&self, org: Uuid, gateway: &GatewayModels) -> Result<bool, RegistryError>;
    /// Archive an agent.
    async fn archive(&self, id: &AgentId) -> Result<AgentRecord, RegistryError>;
    /// Store a new inbox for an agent.
    async fn create_inbox(&self, id: &InboxId, agent: &AgentId, principal: &PrincipalId) -> Result<InboxRecord, RegistryError>;
    /// Read an inbox by id. It returns `None` when the inbox does not exist.
    async fn get_inbox(&self, id: Uuid) -> Result<Option<InboxRecord>, RegistryError>;
    /// List the inboxes of an agent, in order of id.
    async fn list_inboxes(&self, agent: &AgentId, page: PageRequest) -> Result<Page<InboxRecord>, RegistryError>;
}

/// The registry of external agents (SMA-1039). Owner: SMA-1039.
/// Used outside a run, by the external agent administration service and by the route service.
/// Provisional: the owner may change the methods, not the responsibility.
///
/// Every method sees external agents only. A hosted agent is [`RegistryError::NotFound`] or `None`.
/// Each write that changes a value adds one row to the change record, in the transaction of the
/// write. Except for a declared framework, it also gives the write the next change number, and the
/// answer has it as the `stamp`. A write that changes no value writes nothing and returns the stored
/// agent with no stamp.
///
/// A write that can change the credential checks in this order: archived, version, credential.
#[async_trait]
pub trait ExternalAgentRegistry: Send + Sync {
    /// Store a new agent, its observation and its first change row. `max_active` is the most active
    /// external agents of the organization. At the limit the answer is
    /// [`RegistryError::ExternalAgentLimit`], also when two registrations run at the same time. A
    /// `credential` gets the generation 1.
    async fn register(&self, id: &AgentId, label: &str, fields: &ExternalAgentFields, credential: Option<&SealedBlob>, max_active: u32, author: &ChangeAuthor) -> Result<WrittenAgent, RegistryError>;
    /// Read an agent by id. It returns `None` when no external agent has the id.
    async fn get(&self, id: Uuid) -> Result<Option<ExternalAgentRecord>, RegistryError>;
    /// List the agents of an organization, in order of id.
    async fn list(&self, org: Uuid, include_archived: bool, page: PageRequest) -> Result<Page<ExternalAgentRecord>, RegistryError>;
    /// Apply `patch` to the stored values. `version` is the version that the caller read, or `None`
    /// for no check. A patch of only `enabled` is an enable or a disable in the change record.
    ///
    /// A new URL or a new health path resets the result of the health probe, ends an open claim and
    /// makes the agent due. A new URL, a new credential and the removal of a stored credential set the
    /// credential result back to not known. A new URL also clears the detected framework and its history.
    ///
    /// A new URL with a stored credential and [`CredentialChange::Keep`] is
    /// [`RegistryError::AgentCredentialDecisionRequired`]. A new credential with a wrong expected
    /// generation is [`RegistryError::AgentCredentialChanged`].
    async fn update(&self, id: &AgentId, version: Option<u64>, patch: &ExternalAgentPatch, credential: &CredentialChange, author: &ChangeAuthor) -> Result<WrittenAgent, RegistryError>;
    /// Store or replace the credential. A wrong expected generation is
    /// [`RegistryError::AgentCredentialChanged`]. The credential result goes back to not known. The
    /// reachability stays.
    async fn set_credential(&self, id: &AgentId, version: u64, credential: &NewCredential, author: &ChangeAuthor) -> Result<WrittenAgent, RegistryError>;
    /// Remove the credential. With no stored credential it changes nothing. The
    /// credential result goes back to not known. The reachability stays.
    async fn clear_credential(&self, id: &AgentId, version: u64, author: &ChangeAuthor) -> Result<WrittenAgent, RegistryError>;
    /// Set or clear (`None`) the framework that an admin declares. The stored value again changes
    /// nothing. It counts the version and writes a change row. The value is no part of a route, so it
    /// counts no route generation and takes no change number (SMA-1050). So the answer has no
    /// [`RouteStamp`](crate::external_agent::RouteStamp).
    async fn set_declared_framework(&self, id: &AgentId, version: u64, framework: Option<&str>, author: &ChangeAuthor) -> Result<ExternalAgentRecord, RegistryError>;
    /// Archive an agent and remove its credential. A second archive changes nothing.
    async fn archive(&self, id: &AgentId, author: &ChangeAuthor) -> Result<WrittenAgent, RegistryError>;
    /// List the change record of an agent, newest first. The caller of the port checks the agent.
    async fn changes(&self, id: &AgentId, page: PageRequest) -> Result<Page<ChangeRecord>, RegistryError>;
    /// The active and enabled agents of an organization, in order of the label, with the last change
    /// number of the same snapshot.
    async fn routes(&self, org: Uuid) -> Result<RouteSnapshot, RegistryError>;
    /// The organizations of all changes after `cursor`, in order of their last number. It gives at most
    /// `limit` rows, and each organization one time. A `limit` of 0 is a limit of 1. No cursor, a
    /// cursor of another epoch and a cursor above the last number give a reset.
    async fn route_changes(&self, cursor: Option<RouteCursor>, limit: u32) -> Result<RouteChanges, RegistryError>;
    /// The stored blobs of all organizations whose first 9 bytes are not `header`, in order of the
    /// agent id, after the agent `after`. `header` is the version byte and the current key id. `None`
    /// selects each blob. It gives at most `limit` rows.
    ///
    /// An operator removes the old key when this list is empty. So a row that cannot be read is an
    /// error, and never a row that the list leaves out.
    async fn reseal_candidates(&self, header: Option<[u8; 9]>, after: Option<Uuid>, limit: u32) -> Result<Vec<ResealCandidate>, RegistryError>;
    /// Replace the stored blob, and return the new generation and the change numbers. `route_seq` of
    /// the organization stays. It changes no version, no route
    /// generation and no time of the agent. An unknown agent, no stored blob, and a stored generation
    /// or key id that is not the expected one are all [`RegistryError::AgentCredentialChanged`].
    async fn reseal_credential(&self, write: &ResealWrite, author: &ChangeAuthor) -> Result<(i64, RouteStamp), RegistryError>;
    /// Claim at most `max` active agents of all organizations whose probe of this kind is due, the
    /// oldest due time first. A disabled agent is included. The probes of the answer have no order. The
    /// claim sets the next due time of this kind. It never waits for another claim or for a write of an
    /// admin: it leaves out an agent that one of them holds. An agent with a stored word that this binary
    /// does not know is claimed, but the answer leaves it out.
    async fn claim_probes(&self, kind: ProbeKind, max: u32, timing: ProbeTiming) -> Result<ProbeClaim, RegistryError>;
    /// Store the result of a claimed health probe and end its claim. `false` means that the fence
    /// refused the report: a later claim or a new address took the sequence, the route generation
    /// changed, or no active external agent has the id. When only the generation changed, the agent
    /// is due again at once. A stored report keeps the due time, the credential result and each value
    /// of an admin. No report adds a change row.
    async fn report_health(&self, report: &HealthReport) -> Result<bool, RegistryError>;
    /// Store what an agent did with its credential at a real call. The report is ignored when the
    /// route generation changed, or no active external agent has the id. A report changes only the
    /// credential result and its time. It adds no change row. A report that changes the stored result
    /// takes a change number for the routes of the organization, as a reseal does (SMA-1175 spec 5.2):
    /// the gateways read the result with the routes.
    async fn report_credential(&self, report: &CredentialReport) -> Result<StoredCredentialReport, RegistryError>;
    /// Store a detected framework and its evidence. `false` means that the report is ignored: the route
    /// generation changed, or no active external agent has the id. An old value that differs goes into
    /// the history. A report changes only the detection. It adds no change row and takes no change
    /// number (SMA-1050).
    ///
    /// A report with a claim is also ignored when a later claim or a new address took the sequence. When
    /// it is stored, it ends the claim, and the next probe is due after `period`. When only the generation
    /// changed, the probe is due again at once (SMA-1052).
    async fn report_framework(&self, report: &FrameworkReport, period: Duration) -> Result<bool, RegistryError>;
}

/// Where the application layer hands each committed change of the routes, after its commit
/// (SMA-1175 spec 7). It is a hint only, so the call does not wait and never fails: a write never
/// depends on it. Owner: SMA-1175.
pub trait RouteEventSink: Send + Sync {
    /// Take one change. An implementation that cannot take it drops it.
    fn route_changed(&self, stamp: &RouteStamp);
}

/// What this host can run. The registry checks the model and the tools of an agent against it.
/// Owner: SMA-852.
pub trait RunCapabilities: Send + Sync {
    /// True when the host serves the model.
    fn has_model(&self, model: &str) -> bool;
    /// True when the host has the tool.
    fn has_tool(&self, tool: &str) -> bool;
    /// The ids of every model that the host serves.
    fn model_ids(&self) -> Vec<String>;
    /// The names of every tool that `has_tool` accepts.
    fn tool_names(&self) -> Vec<String>;
    /// The token limits of a model. A model with no known limits (a test model) returns `None`.
    fn model_limits(&self, _model: &str) -> Option<crate::context::ModelLimits> {
        None
    }
}

/// The committer of a run outcome. Owner: SMA-790.
/// Used inside a run: this is the only writer.
/// Provisional: the owner may change the methods, not the responsibility.
///
/// The port has five methods. `commit` writes a run outcome. `screen_out` closes the events that
/// the screen flagged. `back_off` returns the events to the inbox with a delay. `host_fault` does the same for a host
/// fault and gives back the attempts. `release_after_shutdown` gives up the lease when the worker stops.
///
/// There is no `Transient` outcome. A transient failure rolls back and does not commit.
/// A database error is `Store`, never `LeaseLost`. Only `CommitError::LeaseLost` counts as a lost
/// lease. `OutcomeUnknown` means that the store may have committed.
#[async_trait]
pub trait RunCommitter: Send + Sync {
    /// Commit the outcome of a run in one transaction.
    async fn commit(&self, h: &mut LeaseHandle, r: RunRecord) -> Result<Committed, CommitError>;
    /// Close the events that the screen flagged.
    async fn screen_out(&self, h: &mut LeaseHandle, s: ScreenOut) -> Result<ScreenResult, CommitError>;
    /// Return the events of a failed run to the inbox with a delay.
    async fn back_off(&self, h: &mut LeaseHandle, b: BackOff) -> Result<(), CommitError>;
    /// Return the events of a run that a host fault ended. Fail the run as `host_fault`, delay
    /// the events and give back the attempt of each, in one transaction (SMA-851 D1).
    async fn host_fault(&self, h: &mut LeaseHandle, b: BackOff) -> Result<(), CommitError>;
    /// Release the lease after a shutdown.
    async fn release_after_shutdown(&self, h: LeaseHandle) -> Result<(), CommitError>;
    /// Write the memory changes of a flush turn in one fenced transaction. The run commit already
    /// finished the claim.
    async fn commit_flush(&self, h: &mut LeaseHandle, r: FlushRecord) -> Result<(), CommitError>;
    /// Write the summary row of a compaction and set the guard, in one fenced transaction.
    async fn commit_compaction(&self, h: &mut LeaseHandle, r: CompactionRecord) -> Result<(), CommitError>;
    /// Close the thread of a rotation, in one fenced transaction.
    async fn close_thread(&self, h: &mut LeaseHandle, r: CloseThread) -> Result<(), CommitError>;
    /// `Failed` returns the new failure count. `ClearMark` returns the unchanged count.
    async fn update_compaction_guard(&self, h: &mut LeaseHandle, r: GuardUpdate) -> Result<u32, CommitError>;
}

/// The time zone name is not in the time zone database.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TzError {
    #[error("the time zone {name} is not known")]
    Unknown { name: String },
}

/// Resolves an IANA time zone name. Timer code gets every zone through this port. It never reads
/// the global time zone database of `jiff` (spec section 5.1).
pub trait TzResolver: Send + Sync {
    /// Return the zone of `name`, or `TzError::Unknown`.
    fn resolve(&self, name: &str) -> Result<jiff::tz::TimeZone, TzError>;
}

/// The principal check could not give an answer. The worker treats it as transient.
#[derive(Debug, thiserror::Error)]
#[error("the principal check failed: {0}")]
pub struct PrincipalCheckError(pub String);

/// The check of the inbox principal at the start of a run (SMA-793 spec §5.10). Owner: SMA-793.
/// Used inside a run: one call at the start of each run.
#[async_trait]
pub trait PrincipalCheck: Send + Sync {
    /// The standing of `principal` in the org `org`. An error is never a pass.
    async fn check(&self, principal: &PrincipalId, org: Uuid) -> Result<crate::permission::PrincipalStanding, PrincipalCheckError>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::MemoryPath;

    #[test]
    fn no_memory_apply_error_display_holds_the_path() {
        let path = MemoryPath::parse("/people/secret-name.md").unwrap();
        let cap = CapError::File {
            path: path.clone(),
            size: 10,
            limit: 1,
        };
        let errors = [
            MemoryApplyError::Conflict { path: path.clone() },
            MemoryApplyError::CapExceeded(cap),
            MemoryApplyError::Partial {
                applied: 2,
                failed_at: path.clone(),
                cause: Box::new(MemoryApplyError::Conflict { path: path.clone() }),
            },
            MemoryApplyError::Store(format!("db error at {path}")),
        ];
        let texts: Vec<String> = errors.iter().map(ToString::to_string).collect();
        assert_eq!(texts, ["memory conflict", "memory cap exceeded", "memory change set partly applied: 2 applied", "memory store error"]);
        for text in &texts {
            assert!(!text.contains("secret-name"), "{text}");
        }
    }
}
