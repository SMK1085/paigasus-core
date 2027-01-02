// SPDX-License-Identifier: Apache-2.0
//! IAM action catalog (ADR-0013): one `Action` variant per Cedar action declared in the
//! embedded schema (`super::schema::SCHEMA_SRC`), kept 1:1 with it.

use cedar_policy::{EntityId, EntityTypeName, EntityUid};
use std::str::FromStr;

/// An IAM action, one variant per `Pgs::Iam::Action` entity declared in the embedded
/// Cedar schema (`super::schema::SCHEMA_SRC`). Keep this enum 1:1 with the schema's
/// `action` declaration — `IsAuthorized` is the authorization entry point, not itself
/// an action, and is deliberately excluded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    GetOrganization,
    ListOrganizations,
    GetTeam,
    ListTeams,
    GetProject,
    ListProjects,
    ListMemberships,
    CreateOrganization,
    RenameOrganization,
    ArchiveOrganization,
    RestoreOrganization,
    CreateTeam,
    RenameTeam,
    ArchiveTeam,
    RestoreTeam,
    CreateProject,
    RenameProject,
    ArchiveProject,
    RestoreProject,
    AttachMembership,
    DetachMembership,
    PutPolicy,
    DeletePolicy,
    ListPolicies,
    GrantRole,
    RevokeRole,
    ListRoleGrants,
    CreateServiceAccount,
    GetServiceAccount,
    ListServiceAccounts,
    ArchiveServiceAccount,
    IssueApiKey,
    RevokeApiKey,
    ListApiKeys,
    ListAuditLog,
    ListOutboxDeadLetters,
    ReplayOutboxDeadLetter,
    DiscardOutboxDeadLetter,
    /// Retire an orphaned system-owned policy row (and its `role` row, if any) whose id the
    /// code catalog no longer defines — SMA-481. Root-only, enforced in
    /// `SystemRetirementService` rather than the Cedar schema, exactly like the three
    /// dead-letter actions above.
    RetireSystemPolicy,
    InvokeModel,
    /// Write an event into an agent inbox of an organization (SMA-787 §6.1). Of the scoped starter
    /// roles, only the dedicated `agent_event_writer` grants it directly; `org_admin` never holds
    /// it. `platform_admin` permits every action, so it permits this one too.
    WriteInboxEvent,
    /// Create, update and archive agent definitions and manage the agent inboxes of an
    /// organization (SMA-852). A non-restore write. Held by the `agent_admin` role.
    ManageAgents,
    /// Read the agent definitions and the agent inboxes of an organization (SMA-852). Held by
    /// `agent_admin` and `org_admin`.
    ReadAgents,
    /// Register, change, disable and archive the external agents of an organization, and set their
    /// credential (SMA-1039). It also permits a read of the external agents and of their change
    /// record. A non-restore write. It selects where a call goes, as `ManageMcpServers` does. Held
    /// by `agent_admin` and by the narrow role `external_agent_registrar`.
    ManageExternalAgents,
    /// Read the routes of the external agents, which the gateway uses to call an agent (SMA-1039).
    /// The answer holds no instructions, so `ReadAgents` is not the correct right for the gateway.
    /// Held by `agent_gateway`, a Root role.
    ReadAgentRoutes,
    /// Claim the due probes of the external agents and report the results (SMA-1039). A claim and a
    /// report change rows, so this is a non-restore write. Held by `agent_gateway`, a Root role.
    ReportAgentObservations,
    /// Call one agent through the gateway (SMA-1073). The resource is the agent, not its
    /// organization. A non-restore write, as `InvokeModel` and `InvokeMcpTool` are, so an agent of an
    /// archived organization is not callable. Held by the dedicated `agent_user` role; `org_admin`,
    /// `gateway_user` and `mcp_user` never hold it.
    InvokeAgent,
    /// Call an MCP tool through the gateway (the MCP gateway). A non-restore write. Held by the
    /// dedicated `mcp_user` role; `gateway_user` and `org_admin` never hold it.
    InvokeMcpTool,
    /// Create, update and delete the MCP servers of an organization. A non-restore write. Held by `org_admin`.
    ManageMcpServers,
    /// Read the MCP servers of an organization. Held by `org_admin` and `tool_policy_reader`, the gateway service role. `GetCompiledToolPolicies` gives it the enabled servers.
    ReadMcpServers,
    /// Create, update and delete the model credentials and the models of an owner scope (BYOK). A non-restore write. Held by org_admin, team_admin, project_admin.
    ManageModels,
    /// Read the model credentials and the models of an owner scope (BYOK). Never returns a secret. Held by org_admin, team_admin, project_admin, the member roles and gateway_user.
    ReadModels,
    /// Create and delete the grants that share a model with a lower node (BYOK). A non-restore write. Held by org_admin and team_admin.
    ManageModelGrants,
    /// Read the model routes that the gateway uses to call a vendor (BYOK). Held by `tool_policy_reader`, the gateway service role, at Root.
    ReadModelRoutes,
    /// Seal the stored model credentials to a new gateway key (SMA-994). A non-restore write. A holder can replace a vendor key, so only `model_credential_resealer`, a Root role, and `platform_admin` have it.
    ResealModelCredentials,
    /// Seal the stored credentials of the external agents to a new gateway key (SMA-1045). A non-restore write. Ask it at `Root` only: `forbid-archived-writes` refuses it on an archived organization. A holder can replace a credential, so only `agent_credential_resealer`, a Root role, and `platform_admin` have it.
    ResealAgentCredentials,
    /// Mint a user principal (SMA-584). Authorized at `Root` only: a user principal has no
    /// owner tenancy node (users attach to orgs/teams later, via memberships), so there is no
    /// narrower resource to scope against. Checked in `adapters::http::users` and
    /// `adapters::grpc::users`.
    CreateUser,
    /// Read one user with its external identities (SMA-712, `FindUserByEmail`). The action is in
    /// the Cedar schema (`SCHEMA_SRC`). It is Root-only because `UserIdentityService` passes
    /// `root_prn()` as the resource, not because of the schema.
    GetUser,
    /// Link an external `(issuer, subject)` to a user (SMA-712). Equal to `platform_admin` in
    /// power: a holder can attach an identity that it controls to any user.
    LinkExternalIdentity,
    /// Unlink an external identity from a user (SMA-712). A holder can lock out any user.
    UnlinkExternalIdentity,
    /// Change a user's email (SMA-712).
    ChangeUserEmail,
    /// Search every user (directory search, spec §5.1). Authorized at Root only, by
    /// `UserDirectoryService`. A scoped search checks `ListMemberships` instead.
    SearchUsers,
    /// Write the tool catalog (SMA-774).
    ManageToolCatalog,
    /// Read the tool catalog (SMA-774).
    ReadToolCatalog,
    /// Write tool policy sets (SMA-774).
    ManageToolPolicies,
    /// Read tool policy sets (SMA-774).
    ReadToolPolicies,
    /// Write the platform tool policy floor (SMA-774). Held by `platform_admin` only.
    ManageToolPolicyFloor,
    /// Read the platform tool policy floor (SMA-774). Held by `platform_admin` only.
    ReadToolPolicyFloor,
    /// Write the tool policy settings of an organization (SMA-775).
    ManageToolPolicySettings,
    /// Read the compiled tool policies of an organization or the floor (SMA-775).
    /// Of the scoped roles, only `tool_policy_reader` holds it; `platform_admin` also holds it.
    ReadCompiledToolPolicies,
    /// Run the tool policy re-compile job and read its outcome (SMA-781). Held by `platform_admin`
    /// only, through its every-action template.
    ManageToolPolicyRecompile,
    /// Read the tool decision trace of an org, SMA-802. Audited on allow too.
    ExportToolDecisions,
    /// Screen the tool calls of an unattended agent run, SMA-793. A read: it decides, it stores
    /// nothing. Held by the `agent_host` role.
    ScreenToolCalls,
    /// Check that the principals of an agent run are valid for an organization, SMA-793. A read.
    /// Held by the `agent_host` role.
    CheckAgentPrincipals,
    /// Create, update, rotate, enable, disable and delete the credentials of a principal
    /// that has an inbox (an agent or a user) in the credential vault, SMA-794. A write. Held by the `agent_admin` role.
    ManageCredentials,
    /// List and read the metadata of credentials in the credential vault, SMA-794. A read. It
    /// never returns a secret. Held by the `agent_admin` and `org_admin` roles.
    ReadCredentials,
    /// Write the tool grants of a team, project or key, SMA-917. A write. Checked at the parent of
    /// the subject. Held by the `org_admin`, `team_admin` and `project_admin` roles.
    ManageToolGrants,
    /// Read the tool grants of a team, project or key, SMA-917. A read. Checked at the subject's
    /// own PRN. Held by the `org_admin`, `team_admin` and `project_admin` roles.
    ReadToolGrants,
    /// Read the usage records of an organization, a team or a project (SMA-1121). A read. Held by
    /// the `org_admin`, `team_admin` and `project_admin` roles.
    ReadUsage,
    /// Read the usage records of the calls of the caller (SMA-1121). A read. Held by `org_member`.
    ReadOwnUsage,
    /// Read, write and remove the usage export target of an organization (SMA-1179). A non-restore
    /// write, so all three are refused on an archived organization. A holder decides where the usage
    /// records of the organization go. Held by `org_admin`.
    ManageUsageExport,
    /// Read the usage export targets with their sealed secrets, which the gateway uses to send the
    /// usage records (SMA-1179). A read. A blob does not open without the private key of the
    /// gateway. Held by `tool_policy_reader`, the gateway service role, at Root.
    ReadUsageExportRoutes,
    /// Seal the stored secrets of the usage export targets to a new gateway key (SMA-1179). A
    /// non-restore write. Ask it at `Root` only. A holder can read the sealed blobs that do not use
    /// the current key, and can replace a blob when it knows the target id and the generation. So it
    /// can put another secret in place, but it cannot change the endpoint. Only
    /// `usage_export_resealer`, a Root role, and `platform_admin` have it.
    ResealUsageExportTargets,
}

impl Action {
    /// Every action declared in the schema, in schema-declaration order.
    pub const ALL: &[Action] = &[
        Action::GetOrganization,
        Action::ListOrganizations,
        Action::GetTeam,
        Action::ListTeams,
        Action::GetProject,
        Action::ListProjects,
        Action::ListMemberships,
        Action::CreateOrganization,
        Action::RenameOrganization,
        Action::ArchiveOrganization,
        Action::RestoreOrganization,
        Action::CreateTeam,
        Action::RenameTeam,
        Action::ArchiveTeam,
        Action::RestoreTeam,
        Action::CreateProject,
        Action::RenameProject,
        Action::ArchiveProject,
        Action::RestoreProject,
        Action::AttachMembership,
        Action::DetachMembership,
        Action::PutPolicy,
        Action::DeletePolicy,
        Action::ListPolicies,
        Action::GrantRole,
        Action::RevokeRole,
        Action::ListRoleGrants,
        Action::CreateServiceAccount,
        Action::GetServiceAccount,
        Action::ListServiceAccounts,
        Action::ArchiveServiceAccount,
        Action::IssueApiKey,
        Action::RevokeApiKey,
        Action::ListApiKeys,
        Action::ListAuditLog,
        Action::ListOutboxDeadLetters,
        Action::ReplayOutboxDeadLetter,
        Action::DiscardOutboxDeadLetter,
        Action::RetireSystemPolicy,
        Action::InvokeModel,
        Action::WriteInboxEvent,
        Action::ManageAgents,
        Action::ReadAgents,
        Action::ManageExternalAgents,
        Action::ReadAgentRoutes,
        Action::ReportAgentObservations,
        Action::InvokeAgent,
        Action::InvokeMcpTool,
        Action::ManageMcpServers,
        Action::ReadMcpServers,
        Action::ManageModels,
        Action::ReadModels,
        Action::ManageModelGrants,
        Action::ReadModelRoutes,
        Action::ResealModelCredentials,
        Action::ResealAgentCredentials,
        Action::CreateUser,
        Action::GetUser,
        Action::LinkExternalIdentity,
        Action::UnlinkExternalIdentity,
        Action::ChangeUserEmail,
        Action::SearchUsers,
        Action::ManageToolCatalog,
        Action::ReadToolCatalog,
        Action::ManageToolPolicies,
        Action::ReadToolPolicies,
        Action::ManageToolPolicyFloor,
        Action::ReadToolPolicyFloor,
        Action::ManageToolPolicySettings,
        Action::ReadCompiledToolPolicies,
        Action::ManageToolPolicyRecompile,
        Action::ExportToolDecisions,
        Action::ScreenToolCalls,
        Action::CheckAgentPrincipals,
        Action::ManageCredentials,
        Action::ReadCredentials,
        Action::ManageToolGrants,
        Action::ReadToolGrants,
        Action::ReadUsage,
        Action::ReadOwnUsage,
        Action::ManageUsageExport,
        Action::ReadUsageExportRoutes,
        Action::ResealUsageExportTargets,
    ];

    /// The actions that a request through the agent egress sidecar must not perform (SMA-954
    /// §6.9). These actions change what an agent may do or whether a tool call defers, so an
    /// agent could otherwise widen its own power or stop its own tool call from waiting for an
    /// approval. `ManageMcpServers` is here for a related reason: an MCP server registration
    /// chooses which server a tool call reaches. `ManageExternalAgents` is here for the same reason: a
    /// registration chooses where a call goes. `ReadAgentRoutes` and `ReportAgentObservations` are
    /// here because only the gateway needs them, and an agent has no use for them.
    /// `ManageUsageExport` is here because a target chooses where the usage records go.
    /// `ReadUsageExportRoutes` is here as `ReadAgentRoutes` is: an agent has no reason to read a
    /// sealed secret. `ResealUsageExportTargets` is here as the other reseal actions are. Role grants are not here: a grant changes who may
    /// act, not whether a tool call defers. `Authorize::check` in `paigasus-iam` refuses these
    /// actions for a marked request.
    pub const REFUSED_FOR_AGENT_EGRESS: &[Action] = &[
        Action::PutPolicy,
        Action::DeletePolicy,
        Action::RetireSystemPolicy,
        Action::ManageToolPolicies,
        Action::ManageToolPolicyFloor,
        Action::ManageToolPolicySettings,
        Action::ManageCredentials,
        Action::ManageToolCatalog,
        Action::ManageMcpServers,
        Action::ManageToolGrants,
        Action::ManageModels,
        Action::ManageModelGrants,
        Action::ResealModelCredentials,
        Action::ResealAgentCredentials,
        Action::ManageExternalAgents,
        Action::ReadAgentRoutes,
        Action::ReportAgentObservations,
        Action::ManageUsageExport,
        Action::ReadUsageExportRoutes,
        Action::ResealUsageExportTargets,
    ];

    /// The exact Cedar action id, verbatim from `SCHEMA_SRC` — this string doubles as
    /// the wire `action` field over HTTP/gRPC, so it must never be reformatted
    /// (e.g. no case conversion) independently of the schema.
    pub fn as_wire(&self) -> &'static str {
        match self {
            Action::GetOrganization => "GetOrganization",
            Action::ListOrganizations => "ListOrganizations",
            Action::GetTeam => "GetTeam",
            Action::ListTeams => "ListTeams",
            Action::GetProject => "GetProject",
            Action::ListProjects => "ListProjects",
            Action::ListMemberships => "ListMemberships",
            Action::CreateOrganization => "CreateOrganization",
            Action::RenameOrganization => "RenameOrganization",
            Action::ArchiveOrganization => "ArchiveOrganization",
            Action::RestoreOrganization => "RestoreOrganization",
            Action::CreateTeam => "CreateTeam",
            Action::RenameTeam => "RenameTeam",
            Action::ArchiveTeam => "ArchiveTeam",
            Action::RestoreTeam => "RestoreTeam",
            Action::CreateProject => "CreateProject",
            Action::RenameProject => "RenameProject",
            Action::ArchiveProject => "ArchiveProject",
            Action::RestoreProject => "RestoreProject",
            Action::AttachMembership => "AttachMembership",
            Action::DetachMembership => "DetachMembership",
            Action::PutPolicy => "PutPolicy",
            Action::DeletePolicy => "DeletePolicy",
            Action::ListPolicies => "ListPolicies",
            Action::GrantRole => "GrantRole",
            Action::RevokeRole => "RevokeRole",
            Action::ListRoleGrants => "ListRoleGrants",
            Action::CreateServiceAccount => "CreateServiceAccount",
            Action::GetServiceAccount => "GetServiceAccount",
            Action::ListServiceAccounts => "ListServiceAccounts",
            Action::ArchiveServiceAccount => "ArchiveServiceAccount",
            Action::IssueApiKey => "IssueApiKey",
            Action::RevokeApiKey => "RevokeApiKey",
            Action::ListApiKeys => "ListApiKeys",
            Action::ListAuditLog => "ListAuditLog",
            Action::ListOutboxDeadLetters => "ListOutboxDeadLetters",
            Action::ReplayOutboxDeadLetter => "ReplayOutboxDeadLetter",
            Action::DiscardOutboxDeadLetter => "DiscardOutboxDeadLetter",
            Action::RetireSystemPolicy => "RetireSystemPolicy",
            Action::InvokeModel => "InvokeModel",
            Action::WriteInboxEvent => "WriteInboxEvent",
            Action::ManageAgents => "ManageAgents",
            Action::ReadAgents => "ReadAgents",
            Action::ManageExternalAgents => "ManageExternalAgents",
            Action::ReadAgentRoutes => "ReadAgentRoutes",
            Action::ReportAgentObservations => "ReportAgentObservations",
            Action::InvokeAgent => "InvokeAgent",
            Action::InvokeMcpTool => "InvokeMcpTool",
            Action::ManageMcpServers => "ManageMcpServers",
            Action::ReadMcpServers => "ReadMcpServers",
            Action::ManageModels => "ManageModels",
            Action::ReadModels => "ReadModels",
            Action::ManageModelGrants => "ManageModelGrants",
            Action::ReadModelRoutes => "ReadModelRoutes",
            Action::ResealModelCredentials => "ResealModelCredentials",
            Action::ResealAgentCredentials => "ResealAgentCredentials",
            Action::CreateUser => "CreateUser",
            Action::GetUser => "GetUser",
            Action::LinkExternalIdentity => "LinkExternalIdentity",
            Action::UnlinkExternalIdentity => "UnlinkExternalIdentity",
            Action::ChangeUserEmail => "ChangeUserEmail",
            Action::SearchUsers => "SearchUsers",
            Action::ManageToolCatalog => "ManageToolCatalog",
            Action::ReadToolCatalog => "ReadToolCatalog",
            Action::ManageToolPolicies => "ManageToolPolicies",
            Action::ReadToolPolicies => "ReadToolPolicies",
            Action::ManageToolPolicyFloor => "ManageToolPolicyFloor",
            Action::ReadToolPolicyFloor => "ReadToolPolicyFloor",
            Action::ManageToolPolicySettings => "ManageToolPolicySettings",
            Action::ReadCompiledToolPolicies => "ReadCompiledToolPolicies",
            Action::ManageToolPolicyRecompile => "ManageToolPolicyRecompile",
            Action::ExportToolDecisions => "ExportToolDecisions",
            Action::ScreenToolCalls => "ScreenToolCalls",
            Action::CheckAgentPrincipals => "CheckAgentPrincipals",
            Action::ManageCredentials => "ManageCredentials",
            Action::ReadCredentials => "ReadCredentials",
            Action::ManageToolGrants => "ManageToolGrants",
            Action::ReadToolGrants => "ReadToolGrants",
            Action::ReadUsage => "ReadUsage",
            Action::ReadOwnUsage => "ReadOwnUsage",
            Action::ManageUsageExport => "ManageUsageExport",
            Action::ReadUsageExportRoutes => "ReadUsageExportRoutes",
            Action::ResealUsageExportTargets => "ResealUsageExportTargets",
        }
    }

    /// Parse a wire action id (as returned by [`Action::as_wire`]) back into an `Action`.
    pub fn parse(s: &str) -> Option<Action> {
        Action::ALL.iter().copied().find(|a| a.as_wire() == s)
    }

    /// `true` only for [`Action::ExportToolDecisions`]: the one action whose ALLOW the
    /// `AuthorizeAudited` RPC must write to the audit trail (SMA-802). Every other action
    /// audits a deny only.
    pub fn audits_allow(self) -> bool {
        matches!(self, Action::ExportToolDecisions)
    }

    /// `true` for the three `Restore*` actions (`RestoreOrganization`/`RestoreTeam`/
    /// `RestoreProject`); `false` for everything else. Restores are writes (see
    /// [`Action::is_write`]) but are the one legitimate write on an archived resource — the
    /// `forbid-archived-writes` starter policy (`super::roles`) excludes them via this method.
    pub fn is_restore(&self) -> bool {
        matches!(self, Action::RestoreOrganization | Action::RestoreTeam | Action::RestoreProject)
    }

    /// `true` for mutating actions (Create/Rename/Archive/Restore/Attach/Detach/Put/
    /// Delete/Grant/Revoke/Issue); `false` for read-only Get/List actions. Exhaustive over
    /// every variant so a newly added action must be explicitly classified.
    pub fn is_write(&self) -> bool {
        match self {
            Action::GetOrganization
            | Action::ListOrganizations
            | Action::GetTeam
            | Action::ListTeams
            | Action::GetProject
            | Action::ListProjects
            | Action::ListMemberships
            | Action::ListPolicies
            | Action::ListRoleGrants
            | Action::GetServiceAccount
            | Action::ListServiceAccounts
            | Action::ListApiKeys
            | Action::ListAuditLog
            | Action::ListOutboxDeadLetters
            | Action::GetUser
            | Action::SearchUsers
            | Action::ReadToolCatalog
            | Action::ReadToolPolicies
            | Action::ReadToolPolicyFloor
            | Action::ReadCompiledToolPolicies
            | Action::ReadAgents
            | Action::ReadAgentRoutes
            | Action::ReadMcpServers
            | Action::ReadModels
            | Action::ReadModelRoutes
            | Action::ExportToolDecisions
            | Action::ScreenToolCalls
            | Action::CheckAgentPrincipals
            | Action::ReadCredentials
            | Action::ReadToolGrants
            | Action::ReadUsage
            | Action::ReadOwnUsage
            | Action::ReadUsageExportRoutes => false,
            Action::CreateOrganization
            | Action::RenameOrganization
            | Action::ArchiveOrganization
            | Action::RestoreOrganization
            | Action::CreateTeam
            | Action::RenameTeam
            | Action::ArchiveTeam
            | Action::RestoreTeam
            | Action::CreateProject
            | Action::RenameProject
            | Action::ArchiveProject
            | Action::RestoreProject
            | Action::AttachMembership
            | Action::DetachMembership
            | Action::PutPolicy
            | Action::DeletePolicy
            | Action::GrantRole
            | Action::RevokeRole
            | Action::CreateServiceAccount
            | Action::ArchiveServiceAccount
            | Action::IssueApiKey
            | Action::RevokeApiKey
            | Action::ReplayOutboxDeadLetter
            | Action::DiscardOutboxDeadLetter
            | Action::RetireSystemPolicy
            | Action::InvokeModel
            | Action::WriteInboxEvent
            | Action::ManageAgents
            | Action::ManageExternalAgents
            | Action::ReportAgentObservations
            | Action::InvokeAgent
            | Action::InvokeMcpTool
            | Action::ManageMcpServers
            | Action::CreateUser
            | Action::LinkExternalIdentity
            | Action::UnlinkExternalIdentity
            | Action::ChangeUserEmail
            | Action::ManageToolCatalog
            | Action::ManageToolPolicies
            | Action::ManageToolPolicyFloor
            | Action::ManageToolPolicySettings
            | Action::ManageToolPolicyRecompile
            | Action::ManageCredentials
            | Action::ManageModels
            | Action::ManageModelGrants
            | Action::ResealModelCredentials
            | Action::ResealAgentCredentials
            | Action::ManageToolGrants
            | Action::ManageUsageExport
            | Action::ResealUsageExportTargets => true,
        }
    }

    /// `true` for the actions in [`Action::REFUSED_FOR_AGENT_EGRESS`]. Exhaustive over every
    /// variant, with no wildcard, so a new action must be classified to compile.
    pub fn refused_for_agent_egress(&self) -> bool {
        match self {
            Action::PutPolicy
            | Action::DeletePolicy
            | Action::RetireSystemPolicy
            | Action::ManageToolPolicies
            | Action::ManageToolPolicyFloor
            | Action::ManageToolPolicySettings
            | Action::ManageToolCatalog
            | Action::ManageCredentials
            | Action::ManageMcpServers
            | Action::ManageModels
            | Action::ManageModelGrants
            | Action::ResealModelCredentials
            | Action::ResealAgentCredentials
            | Action::ManageExternalAgents
            | Action::ReadAgentRoutes
            | Action::ReportAgentObservations
            | Action::ManageToolGrants
            | Action::ManageUsageExport
            | Action::ReadUsageExportRoutes
            | Action::ResealUsageExportTargets => true,
            Action::GetOrganization
            | Action::ListOrganizations
            | Action::GetTeam
            | Action::ListTeams
            | Action::GetProject
            | Action::ListProjects
            | Action::ListMemberships
            | Action::CreateOrganization
            | Action::RenameOrganization
            | Action::ArchiveOrganization
            | Action::RestoreOrganization
            | Action::CreateTeam
            | Action::RenameTeam
            | Action::ArchiveTeam
            | Action::RestoreTeam
            | Action::CreateProject
            | Action::RenameProject
            | Action::ArchiveProject
            | Action::RestoreProject
            | Action::AttachMembership
            | Action::DetachMembership
            | Action::ListPolicies
            | Action::GrantRole
            | Action::RevokeRole
            | Action::ListRoleGrants
            | Action::CreateServiceAccount
            | Action::GetServiceAccount
            | Action::ListServiceAccounts
            | Action::ArchiveServiceAccount
            | Action::IssueApiKey
            | Action::RevokeApiKey
            | Action::ListApiKeys
            | Action::ListAuditLog
            | Action::ListOutboxDeadLetters
            | Action::ReplayOutboxDeadLetter
            | Action::DiscardOutboxDeadLetter
            | Action::InvokeModel
            | Action::WriteInboxEvent
            | Action::ManageAgents
            | Action::ReadAgents
            | Action::InvokeAgent
            | Action::InvokeMcpTool
            | Action::ReadMcpServers
            | Action::CreateUser
            | Action::GetUser
            | Action::LinkExternalIdentity
            | Action::UnlinkExternalIdentity
            | Action::ChangeUserEmail
            | Action::SearchUsers
            | Action::ReadToolCatalog
            | Action::ReadToolPolicies
            | Action::ReadToolPolicyFloor
            | Action::ReadCompiledToolPolicies
            | Action::ManageToolPolicyRecompile
            | Action::ExportToolDecisions
            | Action::ScreenToolCalls
            | Action::CheckAgentPrincipals
            | Action::ReadCredentials
            | Action::ReadModels
            | Action::ReadModelRoutes
            | Action::ReadToolGrants
            | Action::ReadUsage
            | Action::ReadOwnUsage => false,
        }
    }

    /// The `Pgs::Iam::Action::"<wire>"` entity UID for this action, built from typed
    /// components (not string concatenation + parsing, which the `cedar-policy` API
    /// docs warn against).
    pub fn cedar_uid(&self) -> EntityUid {
        let type_name = EntityTypeName::from_str("Pgs::Iam::Action").expect("Pgs::Iam::Action is a valid Cedar entity type name");
        EntityUid::from_type_name_and_id(type_name, EntityId::new(self.as_wire()))
    }
}

#[cfg(test)]
mod tests {
    use super::Action;
    #[test]
    fn only_export_tool_decisions_audits_an_allow() {
        for a in Action::ALL {
            assert_eq!(a.audits_allow(), *a == Action::ExportToolDecisions, "{a:?}");
        }
    }
    #[test]
    fn wire_roundtrip_all_variants() {
        for a in Action::ALL {
            assert_eq!(Action::parse(a.as_wire()), Some(*a), "{}", a.as_wire());
            assert_eq!(a.cedar_uid().type_name().to_string(), "Pgs::Iam::Action");
        }
    }
    /// SMA-954 §6.9: the list is pinned, so a change to it is a visible decision, and the
    /// method agrees with the list for every action.
    #[test]
    fn the_agent_egress_list_is_pinned() {
        assert_eq!(
            Action::REFUSED_FOR_AGENT_EGRESS,
            &[
                Action::PutPolicy,
                Action::DeletePolicy,
                Action::RetireSystemPolicy,
                Action::ManageToolPolicies,
                Action::ManageToolPolicyFloor,
                Action::ManageToolPolicySettings,
                Action::ManageCredentials,
                Action::ManageToolCatalog,
                Action::ManageMcpServers,
                Action::ManageToolGrants,
                Action::ManageModels,
                Action::ManageModelGrants,
                Action::ResealModelCredentials,
                Action::ResealAgentCredentials,
                Action::ManageExternalAgents,
                Action::ReadAgentRoutes,
                Action::ReportAgentObservations,
                Action::ManageUsageExport,
                Action::ReadUsageExportRoutes,
                Action::ResealUsageExportTargets,
            ]
        );
        for a in Action::ALL {
            assert_eq!(a.refused_for_agent_egress(), Action::REFUSED_FOR_AGENT_EGRESS.contains(a), "{a:?}");
        }
    }
    #[test]
    fn write_classification() {
        assert!(Action::CreateTeam.is_write());
        assert!(!Action::GetTeam.is_write());
    }
    #[test]
    fn issue_api_key_is_a_write() {
        assert!(Action::IssueApiKey.is_write());
    }
    /// `Action::ALL` must contain every enum variant. `ALL` is hand-maintained (no `strum`), so
    /// this is guarded two ways: the inner `match` is *exhaustive* over the `Action` type
    /// itself (not just over what's in `ALL`) — rustc statically requires an arm for every
    /// variant regardless of which values actually reach it at runtime, so adding a variant
    /// without adding a match arm here is a compile error (`E0004: non-exhaustive patterns`),
    /// independent of whether `ALL` was updated. The `len()` assertion then catches a variant
    /// that got a match arm but was never added to `ALL` itself.
    #[test]
    fn the_usage_actions_are_reads_and_round_trip() {
        for (action, wire) in [(Action::ReadUsage, "ReadUsage"), (Action::ReadOwnUsage, "ReadOwnUsage")] {
            assert_eq!(action.as_wire(), wire);
            assert!(!action.is_write());
            assert!(!action.refused_for_agent_egress());
            assert!(Action::ALL.contains(&action));
        }
    }

    #[test]
    fn the_usage_export_actions_are_classified_and_round_trip() {
        for (action, wire, is_write) in [
            (Action::ManageUsageExport, "ManageUsageExport", true),
            (Action::ReadUsageExportRoutes, "ReadUsageExportRoutes", false),
            (Action::ResealUsageExportTargets, "ResealUsageExportTargets", true),
        ] {
            assert_eq!(action.as_wire(), wire);
            assert_eq!(Action::parse(wire), Some(action));
            assert_eq!(action.is_write(), is_write, "{wire}");
            assert!(action.refused_for_agent_egress(), "{wire}");
            assert!(!action.is_restore(), "{wire}");
        }
    }

    #[test]
    fn all_covers_every_variant() {
        fn assert_in_all(a: Action) {
            assert!(Action::ALL.contains(&a), "{} is missing from Action::ALL", a.as_wire());
            match a {
                Action::GetOrganization
                | Action::ListOrganizations
                | Action::GetTeam
                | Action::ListTeams
                | Action::GetProject
                | Action::ListProjects
                | Action::ListMemberships
                | Action::CreateOrganization
                | Action::RenameOrganization
                | Action::ArchiveOrganization
                | Action::RestoreOrganization
                | Action::CreateTeam
                | Action::RenameTeam
                | Action::ArchiveTeam
                | Action::RestoreTeam
                | Action::CreateProject
                | Action::RenameProject
                | Action::ArchiveProject
                | Action::RestoreProject
                | Action::AttachMembership
                | Action::DetachMembership
                | Action::PutPolicy
                | Action::DeletePolicy
                | Action::ListPolicies
                | Action::GrantRole
                | Action::RevokeRole
                | Action::ListRoleGrants
                | Action::CreateServiceAccount
                | Action::GetServiceAccount
                | Action::ListServiceAccounts
                | Action::ArchiveServiceAccount
                | Action::IssueApiKey
                | Action::RevokeApiKey
                | Action::ListApiKeys
                | Action::ListAuditLog
                | Action::ListOutboxDeadLetters
                | Action::ReplayOutboxDeadLetter
                | Action::DiscardOutboxDeadLetter
                | Action::RetireSystemPolicy
                | Action::InvokeModel
                | Action::WriteInboxEvent
                | Action::CreateUser
                | Action::GetUser
                | Action::LinkExternalIdentity
                | Action::UnlinkExternalIdentity
                | Action::ChangeUserEmail
                | Action::SearchUsers
                | Action::ManageToolCatalog
                | Action::ReadToolCatalog
                | Action::ManageToolPolicies
                | Action::ReadToolPolicies
                | Action::ManageToolPolicyFloor
                | Action::ReadToolPolicyFloor
                | Action::ManageToolPolicySettings
                | Action::ReadCompiledToolPolicies
                | Action::ManageToolPolicyRecompile
                | Action::ManageAgents
                | Action::ReadAgents
                | Action::ManageExternalAgents
                | Action::ReadAgentRoutes
                | Action::ReportAgentObservations
                | Action::InvokeAgent
                | Action::InvokeMcpTool
                | Action::ManageMcpServers
                | Action::ReadMcpServers
                | Action::ManageModels
                | Action::ReadModels
                | Action::ManageModelGrants
                | Action::ReadModelRoutes
                | Action::ResealModelCredentials
                | Action::ResealAgentCredentials
                | Action::ExportToolDecisions
                | Action::ScreenToolCalls
                | Action::CheckAgentPrincipals
                | Action::ManageCredentials
                | Action::ReadCredentials
                | Action::ManageToolGrants
                | Action::ReadToolGrants
                | Action::ReadUsage
                | Action::ReadOwnUsage
                | Action::ManageUsageExport
                | Action::ReadUsageExportRoutes
                | Action::ResealUsageExportTargets => {}
            }
        }
        for a in Action::ALL {
            assert_in_all(*a);
        }
        assert_eq!(
            Action::ALL.len(),
            83,
            "2 SMA-793 agent permissions + 27 pre-existing + 7 M4 + 1 audit + 1 invoke-model + 3 outbox dead-letter + 1 SMA-481 RetireSystemPolicy + 1 SMA-584 CreateUser + 4 SMA-712 user identity + 6 SMA-774 tool policies + 2 SMA-775 tool policy settings + 1 SMA-781 tool policy re-compile + 1 SMA-787 WriteInboxEvent + 2 SMA-852 agent registry + 1 SMA-802 ExportToolDecisions + 3 MCP gateway + 2 SMA-794 credentials + 1 SearchUsers + 2 SMA-917 tool grants + 4 BYOK models + 1 SMA-994 reseal + 3 SMA-1039 external agents + 1 SMA-1073 InvokeAgent + 1 SMA-1045 agent credential reseal + 2 SMA-1121 usage reads + 3 SMA-1179 usage export"
        );
    }
    /// SMA-793: the two agent permission actions are reads (spec 5.14) and round-trip.
    #[test]
    fn the_agent_permission_actions_are_classified_and_round_trip() {
        for a in [Action::ScreenToolCalls, Action::CheckAgentPrincipals] {
            assert_eq!(Action::parse(a.as_wire()), Some(a), "{} must round-trip", a.as_wire());
            assert!(Action::ALL.contains(&a), "{} must be in ALL", a.as_wire());
            assert!(!a.is_write(), "{} is not a write", a.as_wire());
            assert!(!a.is_restore());
        }
        assert_eq!(Action::ScreenToolCalls.as_wire(), "ScreenToolCalls");
        assert_eq!(Action::CheckAgentPrincipals.as_wire(), "CheckAgentPrincipals");
    }
    #[test]
    fn the_agent_registry_actions_are_classified_and_round_trip() {
        assert_eq!(Action::parse("ManageAgents"), Some(Action::ManageAgents));
        assert_eq!(Action::parse("ReadAgents"), Some(Action::ReadAgents));
        assert!(Action::ManageAgents.is_write() && !Action::ManageAgents.is_restore());
        assert!(!Action::ReadAgents.is_write());
    }
    /// SMA-1039: the classes of the external agent actions (spec part 1, 6.3). A write is refused in an
    /// archived org, and none of the three is permitted for a request of an agent.
    #[test]
    fn the_external_agent_actions_are_classified_and_round_trip() {
        for (a, wire, write) in [
            (Action::ManageExternalAgents, "ManageExternalAgents", true),
            (Action::ReadAgentRoutes, "ReadAgentRoutes", false),
            (Action::ReportAgentObservations, "ReportAgentObservations", true),
        ] {
            assert_eq!(a.as_wire(), wire);
            assert_eq!(Action::parse(wire), Some(a));
            assert!(Action::ALL.contains(&a), "{wire} must be in ALL");
            assert_eq!(a.is_write(), write, "{wire}");
            assert!(!a.is_restore(), "{wire} is not a restore");
            assert!(a.refused_for_agent_egress(), "{wire}");
        }
    }
    /// SMA-1073: the class of `InvokeAgent` is the class of `InvokeMcpTool` (spec part 1, 6.3).
    #[test]
    fn invoke_agent_is_a_non_restore_write_that_agent_egress_can_use() {
        let a = Action::InvokeAgent;
        assert_eq!(a.as_wire(), "InvokeAgent");
        assert_eq!(Action::parse("InvokeAgent"), Some(a));
        assert!(Action::ALL.contains(&a));
        assert!(a.is_write() && !a.is_restore());
        assert_eq!(a.refused_for_agent_egress(), Action::InvokeMcpTool.refused_for_agent_egress());
    }
    #[test]
    fn write_inbox_event_is_a_write_action() {
        assert_eq!(Action::parse("WriteInboxEvent"), Some(Action::WriteInboxEvent));
        assert!(Action::WriteInboxEvent.is_write());
    }
    #[test]
    fn list_audit_log_is_a_read_action() {
        assert!(!Action::ListAuditLog.is_write());
        assert_eq!(Action::parse("ListAuditLog"), Some(Action::ListAuditLog));
    }
    #[test]
    fn outbox_dead_letter_actions_are_classified_and_round_trip() {
        assert!(!Action::ListOutboxDeadLetters.is_write(), "listing dead letters is a read");
        assert!(Action::ReplayOutboxDeadLetter.is_write(), "replay mutates the outbox");
        assert!(Action::DiscardOutboxDeadLetter.is_write(), "discard deletes a row");
        for a in [Action::ListOutboxDeadLetters, Action::ReplayOutboxDeadLetter, Action::DiscardOutboxDeadLetter] {
            assert_eq!(Action::parse(a.as_wire()), Some(a), "{} must round-trip", a.as_wire());
            assert!(Action::ALL.contains(&a), "{} must be in ALL", a.as_wire());
        }
        // None of the three is a restore, so all three land in the generated
        // `forbid_archived_writes` list (harmless: they are Root-scoped and `Root` has no
        // `effective_status` attribute, so the clause can never match them).
        assert!(!Action::ReplayOutboxDeadLetter.is_restore());
    }
    #[test]
    fn restore_classification() {
        assert!(Action::RestoreOrganization.is_restore());
        assert!(Action::RestoreTeam.is_restore());
        assert!(Action::RestoreProject.is_restore());
        assert!(!Action::CreateTeam.is_restore());
        assert!(!Action::ArchiveTeam.is_restore());
        assert!(!Action::GetTeam.is_restore());
        for a in Action::ALL {
            if a.is_restore() {
                assert!(a.is_write(), "{}: every restore action must also be a write", a.as_wire());
            }
        }
    }
    #[test]
    fn retire_system_policy_is_a_non_restore_write() {
        assert_eq!(Action::RetireSystemPolicy.as_wire(), "RetireSystemPolicy");
        assert!(Action::RetireSystemPolicy.is_write(), "retirement deletes policy and role rows");
        assert!(!Action::RetireSystemPolicy.is_restore());
        assert!(Action::ALL.contains(&Action::RetireSystemPolicy), "must be in the catalog or the forbid list misses it");
    }
    #[test]
    fn search_users_is_a_read_and_round_trips() {
        assert!(!Action::SearchUsers.is_write());
        assert!(!Action::SearchUsers.is_restore());
        assert_eq!(Action::parse("SearchUsers"), Some(Action::SearchUsers));
        assert_eq!(Action::SearchUsers.as_wire(), "SearchUsers");
    }
    /// SMA-712: `GetUser` is a read; the three identity writes are writes, not restores, so
    /// they reach the generated `forbid-archived-writes` list.
    #[test]
    fn the_user_identity_actions_are_classified_and_round_trip() {
        assert!(!Action::GetUser.is_write(), "finding a user is a read");
        for a in [Action::LinkExternalIdentity, Action::UnlinkExternalIdentity, Action::ChangeUserEmail] {
            assert!(a.is_write(), "{} changes a user", a.as_wire());
            assert!(!a.is_restore(), "{} is not a restore", a.as_wire());
        }
        for a in [Action::GetUser, Action::LinkExternalIdentity, Action::UnlinkExternalIdentity, Action::ChangeUserEmail] {
            assert_eq!(Action::parse(a.as_wire()), Some(a), "{} must round-trip", a.as_wire());
            assert!(Action::ALL.contains(&a), "{} must be in ALL", a.as_wire());
        }
    }
    /// SMA-774: `Manage*` are non-restore writes, `Read*` are reads, and all six round-trip.
    #[test]
    fn the_tool_policy_actions_are_classified_and_round_trip() {
        for a in [Action::ManageToolCatalog, Action::ManageToolPolicies, Action::ManageToolPolicyFloor] {
            assert!(a.is_write(), "{} changes state", a.as_wire());
            assert!(!a.is_restore(), "{} is not a restore", a.as_wire());
        }
        for a in [Action::ReadToolCatalog, Action::ReadToolPolicies, Action::ReadToolPolicyFloor] {
            assert!(!a.is_write(), "{} is a read", a.as_wire());
        }
        for a in [
            Action::ManageToolCatalog,
            Action::ReadToolCatalog,
            Action::ManageToolPolicies,
            Action::ReadToolPolicies,
            Action::ManageToolPolicyFloor,
            Action::ReadToolPolicyFloor,
        ] {
            assert_eq!(Action::parse(a.as_wire()), Some(a), "{} must round-trip", a.as_wire());
            assert!(Action::ALL.contains(&a), "{} must be in ALL", a.as_wire());
        }
    }
    /// SMA-802: the decision trace export is a read and round-trips.
    #[test]
    fn the_export_tool_decisions_action_is_a_read_and_round_trips() {
        assert_eq!(Action::ExportToolDecisions.as_wire(), "ExportToolDecisions");
        assert_eq!(Action::parse("ExportToolDecisions"), Some(Action::ExportToolDecisions));
        assert!(!Action::ExportToolDecisions.is_write());
        assert!(Action::ALL.contains(&Action::ExportToolDecisions));
    }
    /// SMA-781: the re-compile action is a non-restore write and round-trips.
    #[test]
    fn the_recompile_action_is_classified_and_round_trips() {
        let a = Action::ManageToolPolicyRecompile;
        assert!(a.is_write(), "the job writes new versions");
        assert!(!a.is_restore());
        assert_eq!(a.as_wire(), "ManageToolPolicyRecompile");
        assert_eq!(Action::parse(a.as_wire()), Some(a));
        assert!(Action::ALL.contains(&a));
    }
    /// SMA-917: the grant write is a non-restore write, the grant read is a read, and both round-trip.
    #[test]
    fn the_tool_grant_actions_are_classified_and_round_trip() {
        assert!(Action::ManageToolGrants.is_write());
        assert!(!Action::ManageToolGrants.is_restore());
        assert!(!Action::ReadToolGrants.is_write());
        for a in [Action::ManageToolGrants, Action::ReadToolGrants] {
            assert_eq!(Action::parse(a.as_wire()), Some(a), "{} must round-trip", a.as_wire());
        }
        assert_eq!(Action::ManageToolGrants.as_wire(), "ManageToolGrants");
        assert_eq!(Action::ReadToolGrants.as_wire(), "ReadToolGrants");
    }
    /// SMA-775: the settings write is a non-restore write, the compiled read is a read, and both round-trip.
    #[test]
    fn the_tool_policy_settings_actions_are_classified_and_round_trip() {
        assert!(Action::ManageToolPolicySettings.is_write());
        assert!(!Action::ManageToolPolicySettings.is_restore());
        assert!(!Action::ReadCompiledToolPolicies.is_write());
        for a in [Action::ManageToolPolicySettings, Action::ReadCompiledToolPolicies] {
            assert_eq!(Action::parse(a.as_wire()), Some(a), "{} must round-trip", a.as_wire());
            assert!(Action::ALL.contains(&a), "{} must be in ALL", a.as_wire());
        }
        assert_eq!(Action::ManageToolPolicySettings.as_wire(), "ManageToolPolicySettings");
        assert_eq!(Action::ReadCompiledToolPolicies.as_wire(), "ReadCompiledToolPolicies");
    }
    /// The MCP gateway: the invoke and manage actions are non-restore writes, the read is a read, and all three round-trip.
    #[test]
    fn the_mcp_actions_are_classified() {
        assert!(Action::InvokeMcpTool.is_write() && Action::ManageMcpServers.is_write() && !Action::ReadMcpServers.is_write());
        for a in [Action::InvokeMcpTool, Action::ManageMcpServers, Action::ReadMcpServers] {
            assert!(!a.is_restore(), "{} is not a restore", a.as_wire());
            assert_eq!(Action::parse(a.as_wire()), Some(a), "{} must round-trip", a.as_wire());
            assert!(Action::ALL.contains(&a), "{} must be in ALL", a.as_wire());
        }
        assert_eq!(Action::InvokeMcpTool.as_wire(), "InvokeMcpTool");
        assert_eq!(Action::ManageMcpServers.as_wire(), "ManageMcpServers");
        assert_eq!(Action::ReadMcpServers.as_wire(), "ReadMcpServers");
    }
    /// BYOK: the two manage actions are non-restore writes, the two read actions are reads, and all four round-trip.
    #[test]
    fn the_model_actions_are_classified_and_round_trip() {
        for a in [Action::ManageModels, Action::ManageModelGrants] {
            assert!(a.is_write(), "{} changes state", a.as_wire());
            assert!(!a.is_restore(), "{} is not a restore", a.as_wire());
        }
        for a in [Action::ReadModels, Action::ReadModelRoutes] {
            assert!(!a.is_write(), "{} is a read", a.as_wire());
        }
        for a in [Action::ManageModels, Action::ReadModels, Action::ManageModelGrants, Action::ReadModelRoutes] {
            assert_eq!(Action::parse(a.as_wire()), Some(a), "{} must round-trip", a.as_wire());
            assert!(Action::ALL.contains(&a), "{} must be in ALL", a.as_wire());
        }
        assert_eq!(Action::ManageModels.as_wire(), "ManageModels");
        assert_eq!(Action::ReadModels.as_wire(), "ReadModels");
        assert_eq!(Action::ManageModelGrants.as_wire(), "ManageModelGrants");
        assert_eq!(Action::ReadModelRoutes.as_wire(), "ReadModelRoutes");
    }
    /// SMA-994: a holder can replace a vendor key, so the reseal is a non-restore write that an
    /// agent egress request must not perform.
    #[test]
    fn the_reseal_action_is_a_non_restore_write_refused_for_agent_egress() {
        let a = Action::ResealModelCredentials;
        assert!(a.is_write(), "the reseal replaces a stored blob");
        assert!(!a.is_restore());
        assert!(a.refused_for_agent_egress());
        assert_eq!(a.as_wire(), "ResealModelCredentials");
        assert_eq!(Action::parse(a.as_wire()), Some(a));
        assert!(Action::ALL.contains(&a));
    }

    /// SMA-1045: a holder can replace the credential of an external agent, so the reseal is a
    /// non-restore write that an agent egress request must not perform.
    #[test]
    fn the_agent_reseal_action_is_a_non_restore_write_refused_for_agent_egress() {
        let a = Action::ResealAgentCredentials;
        assert!(a.is_write() && !a.is_restore());
        assert!(a.refused_for_agent_egress());
        assert_eq!(a.as_wire(), "ResealAgentCredentials");
        assert_eq!(Action::parse("ResealAgentCredentials"), Some(a));
        assert!(Action::ALL.contains(&a));
    }
}
