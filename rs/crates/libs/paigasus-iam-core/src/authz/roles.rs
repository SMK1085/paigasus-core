// SPDX-License-Identifier: Apache-2.0

//! Starter Cedar policy set + the ten system roles (ADR-0013, design §3.2): the base
//! `forbid-archived-writes` static policy, one policy template per system role, and the
//! `Role` catalog those templates back.
//!
//! **Template `policy_id` == role `key` (load-bearing):** [`super::engine::PolicyEngine::compile`]
//! resolves which template a [`super::model::RoleGrant`] links against by treating
//! `RoleGrant::role_key` as the template's `policy_id` — see that module's docs. So every
//! template [`PolicyDocument`] produced here has `policy_id == Role::key == Role::template_id`
//! for the role it backs; getting this wrong makes the engine silently skip the grant (no
//! error surfaces — it just contributes no permission).
//!
//! **Action-set allow-lists, not exclude-lists:** each non-`platform_admin` role's action set
//! is spelled out explicitly (the `*_ACTIONS` consts below) rather than derived as "every
//! action except the ones that don't apply" (e.g. "every action except the five Root-only
//! ones" for `org_admin`). An allow-list fails closed: a newly added `Action` variant grants
//! nothing to any role until someone deliberately adds it here. An exclude-list fails open: it
//! would silently hand the new action to every role unless whoever added the action remembered
//! to add it to every exclusion list too — backwards for an authorization boundary. Only
//! `forbid-archived-writes`'s action list is *derived* (`Action::ALL` filtered by
//! `Action::is_write` and then `!Action::is_restore`, per the design's explicit instruction,
//! with `Restore*` carved back out because restoring is the one legitimate write on an
//! archived node): that direction is safe because it's a `forbid`, so a missed action only
//! weakens the belt-and-braces guard — it can never over-grant.
//!
//! Action sets are derived from design §3.2's role table together with §9.4's action→resource
//! binding table, using Cedar's `resource in ?resource` semantics (true iff `?resource` is
//! `resource` itself or one of its Cedar-hierarchy ancestors). An action whose §9.4-authorized
//! resource can never be a descendant-or-self of a role's scope kind is excluded — e.g.
//! `CreateTeam`/`ListTeams` authorize against the *parent org*, which is never "in" a
//! `Team`-scoped role, so `team_admin`/`team_member` omit them; `CreateProject`/`ListProjects`
//! authorize against the *parent team*, which is never "in" a `Project`-scoped role, so
//! `project_admin`/`project_member` omit them.

use super::action::Action;
use super::model::{NodeKind, PolicyDocument, PolicyKind, Role};
use chrono::Utc;

/// The base static policy id (design §3.2).
pub const FORBID_ARCHIVED_WRITES_ID: &str = "forbid-archived-writes";

/// Bumped by hand whenever any starter policy's content changes — guarded by
/// `starter_policy_content_is_pinned_to_the_declared_revision` below, which reds until it is.
///
/// Persisted per row as `policy.starter_revision`, and compared on every boot: a replica whose
/// `STARTER_POLICY_REVISION` is LOWER than a stored row's leaves that row alone (SMA-477 D11).
/// There is one `policy` table for the whole fleet, so without this an older replica booting
/// mid-deploy — a rollback, a crashloop restart, an HPA scale-up, a held canary — would
/// rewrite the shared row to its own older policy set and, via the `policy_gen` bump, push it
/// onto every already-serving newer replica.
///
/// `CARGO_PKG_VERSION` cannot serve here: the crate is version `0.0.0`.
///
/// `2`: SMA-481 added the `RetireSystemPolicy` action, which — being a non-restore write —
/// joins `forbid-archived-writes`'s generated action list and so changes its `source`.
///
/// `3`: SMA-584 added `CreateUser` for the same reason. The forbid can never actually bite on
/// it (`entity Root;` declares no attributes, so `resource has effective_status` is
/// unsatisfiable at `Root`), but the action list is *derived*, not hand-written, so the
/// content moves and every deployed database now holds an older set.
///
/// `4`: SMA-712 added `LinkExternalIdentity`, `UnlinkExternalIdentity` and `ChangeUserEmail`.
/// They are non-restore writes, so they join the generated forbid list. `GetUser` is a read and
/// does not change the content.
///
/// `5`: SMA-774 added `ManageToolCatalog`, `ManageToolPolicies` and `ManageToolPolicyFloor`. They
/// are non-restore writes, so they join the generated forbid list.
///
/// `6`: SMA-775 added `ManageToolPolicySettings` (a non-restore write, so it joins the generated
/// forbid list) and the `tool_policy_reader` role template.
///
/// `7`: SMA-781 added `ManageToolPolicyRecompile`. It is a non-restore write, so it joins the
/// generated forbid list.
///
/// `8`: SMA-787 added `WriteInboxEvent` (a non-restore write, so it joins the generated forbid
/// list) and the `agent_event_writer` role template.
///
/// `9`: SMA-852 added `ManageAgents` (a non-restore write, so it joins the generated forbid
/// list), `ReadAgents`, and the `agent_admin` role template.
///
/// `10`: SMA-802 added `ExportToolDecisions` to `org_admin`.
///
/// `11`: SMA-793 added the `agent_host` role with `CheckAgentPrincipals`, `ScreenToolCalls` and `ReadCompiledToolPolicies`.
///
/// `12`: the MCP gateway added `InvokeMcpTool` and `ManageMcpServers` (non-restore writes, so they join
/// the generated forbid list), `ReadMcpServers`, and the `mcp_user` role. `org_admin` holds the
/// registry actions. `tool_policy_reader` also holds `ReadMcpServers`, so the gateway gets the
/// MCP servers with the compiled policies. This is still revision 12: the revision is not
/// released yet.
///
/// `13`: SMA-794 added `ManageCredentials` (a non-restore write) and `ReadCredentials` to
/// `agent_admin`, and `ReadCredentials` to `org_admin`. Revision 12 was already on `main` with
/// the MCP gateway content, so the credential actions take revision 13.
///
/// `14`: SMA-917 added `ManageToolGrants` (a non-restore write) and `ReadToolGrants` to `org_admin`,
/// `team_admin` and `project_admin`.
///
/// `15`: BYOK added ManageModels, ReadModels, ManageModelGrants and ReadModelRoutes.
///
/// `16`: `org_member` holds `ReadModels`, so a normal member can see the models of the organization.
///
/// `17`: SMA-994 added `ResealModelCredentials` (a non-restore write) and the `model_credential_resealer` role.
///
/// `18`: SMA-1039 added `ManageExternalAgents` and `ReportAgentObservations` (non-restore writes),
/// `ReadAgentRoutes`, and the roles `external_agent_registrar` and `agent_gateway`. `agent_admin`
/// also holds `ManageExternalAgents`.
///
/// `19`: SMA-1073 added `InvokeAgent` (a non-restore write) and the `agent_user` role. Revision 18 was
/// a pull request of its own, so a deployment can already hold it.
///
/// `20`: SMA-1045 added `ResealAgentCredentials` (a non-restore write) and the `agent_credential_resealer` role.
///
/// `21`: SMA-1121 added `ReadUsage` (administrators) and `ReadOwnUsage` (`org_member`).
///
/// `22`: SMA-1179 added `ManageUsageExport` and `ResealUsageExportTargets` (non-restore writes),
/// `ReadUsageExportRoutes`, and the `usage_export_resealer` role. `org_admin` holds
/// `ManageUsageExport`. `tool_policy_reader` also holds `ReadUsageExportRoutes`.
pub const STARTER_POLICY_REVISION: u32 = 22;

/// Every `policy_id` [`starter_policies`] produces, in the order it produces them. A `const`
/// so the reserved-namespace check in `PolicyStore::put_in` is a slice scan rather than nine
/// `PolicyDocument` allocations per call; kept honest by
/// `starter_policy_ids_matches_what_starter_policies_actually_produces`.
pub const STARTER_POLICY_IDS: &[&str] = &[
    FORBID_ARCHIVED_WRITES_ID,
    PLATFORM_ADMIN_KEY,
    "org_admin",
    "org_member",
    "team_admin",
    "team_member",
    "project_admin",
    "project_member",
    "gateway_user",
    "tool_policy_reader",
    "agent_event_writer",
    "agent_admin",
    "agent_host",
    "mcp_user",
    "model_credential_resealer",
    "external_agent_registrar",
    "agent_gateway",
    "agent_user",
    "agent_credential_resealer",
    "usage_export_resealer",
];

/// Whether `id` is one of the code-owned starter policy ids. The public `PutPolicy` API
/// rejects these outright (SMA-477 D6): the ids are reserved even before they are seeded, so
/// an operator cannot occupy one and thereby exempt it from boot-time convergence.
#[must_use]
pub fn is_starter_policy_id(id: &str) -> bool {
    STARTER_POLICY_IDS.contains(&id)
}

/// The pinned content hash guarding [`STARTER_POLICY_REVISION`] — see the test that reads it.
#[cfg(test)]
const EXPECTED_STARTER_CONTENT_HASH: &str = "5039df7adb00aa8088e5420184a0525e49c3db26b02e0fdba011e8d9779229cd";

/// `platform_admin`'s role key — also its template's `policy_id` (see module docs).
const PLATFORM_ADMIN_KEY: &str = "platform_admin";

/// `org_admin`: every action except the five Root-only ones (`CreateOrganization`,
/// `ListOrganizations`, `PutPolicy`, `DeletePolicy`, `ListPolicies` — design §3.2, D4).
/// Grantable at `Organization`; because of the Cedar `in`-hierarchy, a grant here also covers
/// every team/project under the org.
///
/// Includes the seven service-account/API-key management actions (design §3.2 D9): SA
/// ownership can be any tenancy node (D10), so — mirroring how `AttachMembership`/`GrantRole`
/// are distributed across every non-Root admin template rather than confined to one level like
/// `CreateTeam` — `org_admin` can manage SAs/keys owned anywhere in its own subtree via the
/// same `resource in ?resource` scoping.
const ORG_ADMIN_ACTIONS: &[Action] = &[
    Action::GetOrganization,
    Action::GetTeam,
    Action::ListTeams,
    Action::GetProject,
    Action::ListProjects,
    Action::ListMemberships,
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
    Action::ManageToolCatalog,
    Action::ReadToolCatalog,
    Action::ManageToolPolicies,
    Action::ReadToolPolicies,
    Action::ManageToolPolicySettings,
    Action::ReadAgents,
    Action::ExportToolDecisions,
    Action::ManageMcpServers,
    Action::ReadMcpServers,
    Action::ReadCredentials,
    Action::ManageToolGrants,
    Action::ReadToolGrants,
    Action::ManageModels,
    Action::ReadModels,
    Action::ManageModelGrants,
    Action::ReadUsage,
    Action::ManageUsageExport,
];

/// `org_member`: org/team/project reads only (design §3.2), with the tool catalog and the models
/// of each node — no membership rosters, no grant management, and no `InvokeModel`. `ReadModels`
/// also covers the metadata of the vendor keys, never a key, and the list of model grants.
const ORG_MEMBER_ACTIONS: &[Action] = &[
    Action::GetOrganization,
    Action::GetTeam,
    Action::ListTeams,
    Action::GetProject,
    Action::ListProjects,
    Action::ReadToolCatalog,
    Action::ReadModels,
    Action::ReadOwnUsage,
];

/// `team_admin`: team + project writes/reads, membership, and grant management within the
/// team subtree (design §3.2). Also carries the seven service-account/API-key management
/// actions (design §3.2 D9/D10) — see [`ORG_ADMIN_ACTIONS`]'s doc for why they're distributed
/// like `AttachMembership`/`GrantRole` rather than confined to one level.
const TEAM_ADMIN_ACTIONS: &[Action] = &[
    Action::GetTeam,
    Action::GetProject,
    Action::ListProjects,
    Action::ListMemberships,
    Action::RenameTeam,
    Action::ArchiveTeam,
    Action::RestoreTeam,
    Action::CreateProject,
    Action::RenameProject,
    Action::ArchiveProject,
    Action::RestoreProject,
    Action::AttachMembership,
    Action::DetachMembership,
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
    Action::ManageToolGrants,
    Action::ReadToolGrants,
    Action::ManageModels,
    Action::ReadModels,
    Action::ManageModelGrants,
    Action::ReadUsage,
];

/// `team_member`: team/project reads only (design §3.2).
const TEAM_MEMBER_ACTIONS: &[Action] = &[Action::GetTeam, Action::GetProject, Action::ListProjects, Action::ReadModels];

/// `project_admin`: project writes/reads, membership, and grant management within the project
/// itself (design §3.2) — `Project` is a leaf node, so no `Create*`/`List*` of children. Also
/// carries the seven service-account/API-key management actions (design §3.2 D9/D10) — see
/// [`ORG_ADMIN_ACTIONS`]'s doc for why they're distributed like `AttachMembership`/`GrantRole`
/// rather than confined to one level.
const PROJECT_ADMIN_ACTIONS: &[Action] = &[
    Action::GetProject,
    Action::RenameProject,
    Action::ArchiveProject,
    Action::RestoreProject,
    Action::ListMemberships,
    Action::AttachMembership,
    Action::DetachMembership,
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
    Action::ManageToolGrants,
    Action::ReadToolGrants,
    Action::ManageModels,
    Action::ReadModels,
    Action::ReadUsage,
];

/// `project_member`: project reads only (design §3.2).
const PROJECT_MEMBER_ACTIONS: &[Action] = &[Action::GetProject, Action::ReadModels];

/// `gateway_user`: only [InvokeModel] on its scope subtree (SMA-446, D10 — a dedicated role so
/// a spend-capable action never dilutes the read-only `*_member` roles).
const GATEWAY_USER_ACTIONS: &[Action] = &[Action::InvokeModel, Action::ReadModels];

/// `mcp_user`: only [InvokeMcpTool] on its scope subtree (the MCP gateway; a dedicated role, so
/// `gateway_user` never gains the right to call MCP tools).
const MCP_USER_ACTIONS: &[Action] = &[Action::InvokeMcpTool];

/// `model_credential_resealer`: only [ResealModelCredentials], at Root, for the operator's reseal
/// command (SMA-994). A holder can replace a vendor key, so no other listed role has the action,
/// and the gateway role `tool_policy_reader` must never have it.
const MODEL_CREDENTIAL_RESEALER_ACTIONS: &[Action] = &[Action::ResealModelCredentials];

/// `agent_credential_resealer`: only [ResealAgentCredentials], at Root, for the operator's reseal
/// command (SMA-1045). It is a separate role from `model_credential_resealer`. The operator token
/// goes to the agent host. With the model right in that token, a compromised agent host can replace
/// the vendor keys of all organizations (spec 8.2).
const AGENT_CREDENTIAL_RESEALER_ACTIONS: &[Action] = &[Action::ResealAgentCredentials];

/// `tool_policy_reader`: [ReadCompiledToolPolicies], [ReadMcpServers], [ReadModelRoutes] and
/// [ReadUsageExportRoutes], at Root, for the gateway's service identity (SMA-775, SMA-1179). Of
/// the Root roles, only this one and `platform_admin` hold [ReadCompiledToolPolicies].
/// [ReadMcpServers] lets `GetCompiledToolPolicies` fill the MCP server list for the gateway (the
/// MCP gateway). `agent_host` reads compiled policies too, but does not hold [ReadMcpServers],
/// because a URL path can name a private system.
const TOOL_POLICY_READER_ACTIONS: &[Action] = &[Action::ReadCompiledToolPolicies, Action::ReadMcpServers, Action::ReadModelRoutes, Action::ReadUsageExportRoutes];

/// `usage_export_resealer`: only [ResealUsageExportTargets], at Root, for the operator's reseal
/// command (SMA-1179). It is a separate role from `model_credential_resealer`, because an export
/// secret is not a model credential. A holder can read the sealed blobs that do not use the current
/// key. It can replace a blob when it knows the target id and the generation, so it can put another
/// secret in place. It cannot change the endpoint.
const USAGE_EXPORT_RESEALER_ACTIONS: &[Action] = &[Action::ResealUsageExportTargets];

/// `agent_event_writer`: only [WriteInboxEvent], at an Organization (SMA-787 §6.1 — a dedicated
/// role so `org_admin` and `gateway_user` never gain the right to write agent inbox events).
const AGENT_EVENT_WRITER_ACTIONS: &[Action] = &[Action::WriteInboxEvent];

/// `agent_admin`: [ManageAgents], [ReadAgents], [ManageCredentials], [ReadCredentials] and
/// [ManageExternalAgents], at an Organization (SMA-852, SMA-794, SMA-1039). A dedicated role, so `org_admin` reads agents but never
/// manages them.
const AGENT_ADMIN_ACTIONS: &[Action] = &[
    Action::ManageAgents,
    Action::ReadAgents,
    Action::ManageCredentials,
    Action::ReadCredentials,
    Action::ManageExternalAgents,
];

/// `external_agent_registrar`: only [ManageExternalAgents], at an Organization (SMA-1039). A CI job
/// that registers an agent must not get `agent_admin`, because that role can change the
/// instructions of a hosted agent and the credential vault.
const EXTERNAL_AGENT_REGISTRAR_ACTIONS: &[Action] = &[Action::ManageExternalAgents];

/// `agent_gateway`: [ReadAgentRoutes] and [ReportAgentObservations], at Root, for the credential that
/// the gateway sends to the agent host (SMA-1039). It is not `tool_policy_reader`: the agent host
/// runs hosted agents, so it must not get a credential that reads the policies, the MCP servers and
/// the model routes of each organization.
const AGENT_GATEWAY_ACTIONS: &[Action] = &[Action::ReadAgentRoutes, Action::ReportAgentObservations];

/// `agent_user`: only [InvokeAgent] (SMA-1073), at an Organization (each agent of it) or at one agent.
/// A team or a project is not a parent of an agent, so a grant there would permit no agent. IAM
/// refuses such a grant. This is the only role that a grant at an agent can have, because no other
/// role holds an action on an agent.
const AGENT_USER_ACTIONS: &[Action] = &[Action::InvokeAgent];

/// `agent_host`: the three actions of the agent host decision path, at an Organization (SMA-793).
/// A dedicated role, so `org_admin` never gains the right to screen tool calls.
const AGENT_HOST_ACTIONS: &[Action] = &[Action::CheckAgentPrincipals, Action::ScreenToolCalls, Action::ReadCompiledToolPolicies];

/// Whether `role_key` is the admin role of a node of `kind`: `platform_admin` at Root, `org_admin`
/// at an organization, `team_admin` at a team, `project_admin` at a project. The store accepts an
/// admin role of a node at Root too, so the kind matters. Only these grants are guarded against the
/// removal of the last admin (SMA-932, and SMA-1120 for Root).
#[must_use]
pub fn is_admin_role_at(role_key: &str, kind: NodeKind) -> bool {
    // A release that removes one of these roles from the catalog must also remove it here.
    // Otherwise the last grant can never be revoked, and `retire` cannot finish
    // (RUNBOOK-observability.md, "Retiring an orphaned system-owned row").
    matches!(
        (role_key, kind),
        ("platform_admin", NodeKind::Root) | ("org_admin", NodeKind::Organization) | ("team_admin", NodeKind::Team) | ("project_admin", NodeKind::Project)
    )
}

/// Whether `role_key` is the admin or the member role of a node of `kind`: `org_admin` or
/// `org_member` at an organization, and so on for a team and a project. An invitation can give
/// only these roles (SMA-930). No role fits Root.
#[must_use]
pub fn is_level_role(role_key: &str, kind: NodeKind) -> bool {
    matches!(
        (role_key, kind),
        ("org_admin" | "org_member", NodeKind::Organization) | ("team_admin" | "team_member", NodeKind::Team) | ("project_admin" | "project_member", NodeKind::Project)
    )
}

/// The system roles (design §3.2), each `system = true` and immutable via the policy/role
/// CRUD API. Every `template_id` equals the role's own `key` (see module docs).
#[must_use]
pub fn system_roles() -> Vec<Role> {
    vec![
        Role {
            key: PLATFORM_ADMIN_KEY.to_string(),
            template_id: PLATFORM_ADMIN_KEY.to_string(),
            scope_kinds: vec![NodeKind::Root],
            description: "Full platform authority: every action, anywhere in the hierarchy.".to_string(),
            system: true,
        },
        Role {
            key: "org_admin".to_string(),
            template_id: "org_admin".to_string(),
            scope_kinds: vec![NodeKind::Organization],
            description: "Manage an organization and everything under it, including role grants within it.".to_string(),
            system: true,
        },
        Role {
            key: "org_member".to_string(),
            template_id: "org_member".to_string(),
            scope_kinds: vec![NodeKind::Organization],
            description: "Read an organization and everything under it.".to_string(),
            system: true,
        },
        Role {
            key: "team_admin".to_string(),
            template_id: "team_admin".to_string(),
            scope_kinds: vec![NodeKind::Team],
            description: "Manage a team and its projects, including role grants within it.".to_string(),
            system: true,
        },
        Role {
            key: "team_member".to_string(),
            template_id: "team_member".to_string(),
            scope_kinds: vec![NodeKind::Team],
            description: "Read a team and its projects.".to_string(),
            system: true,
        },
        Role {
            key: "project_admin".to_string(),
            template_id: "project_admin".to_string(),
            scope_kinds: vec![NodeKind::Project],
            description: "Manage a single project, including role grants within it.".to_string(),
            system: true,
        },
        Role {
            key: "project_member".to_string(),
            template_id: "project_member".to_string(),
            scope_kinds: vec![NodeKind::Project],
            description: "Read a single project.".to_string(),
            system: true,
        },
        Role {
            key: "gateway_user".to_string(),
            template_id: "gateway_user".to_string(),
            scope_kinds: vec![NodeKind::Organization, NodeKind::Team, NodeKind::Project],
            description: "Invoke models within a scope subtree (org/team/project).".to_string(),
            system: true,
        },
        Role {
            key: "tool_policy_reader".to_string(),
            template_id: "tool_policy_reader".to_string(),
            scope_kinds: vec![NodeKind::Root],
            description: "Read the floor, and the compiled tool policies and MCP server registry of every organization. Read the usage export targets and their sealed secrets. This is the role of the gateway's service identity.".to_string(),
            system: true,
        },
        Role {
            key: "agent_event_writer".to_string(),
            template_id: "agent_event_writer".to_string(),
            scope_kinds: vec![NodeKind::Organization],
            description: "Write events into the agent inboxes of an organization.".to_string(),
            system: true,
        },
        Role {
            key: "agent_admin".to_string(),
            template_id: "agent_admin".to_string(),
            scope_kinds: vec![NodeKind::Organization],
            description: "Manage the agents and the agent inboxes of an organization.".to_string(),
            system: true,
        },
        Role {
            key: "agent_host".to_string(),
            template_id: "agent_host".to_string(),
            scope_kinds: vec![NodeKind::Organization],
            description: "Check the principals of an agent run, screen its tool calls and read the compiled tool policies of an organization.".to_string(),
            system: true,
        },
        Role {
            key: "mcp_user".to_string(),
            template_id: "mcp_user".to_string(),
            scope_kinds: vec![NodeKind::Organization, NodeKind::Team, NodeKind::Project],
            description: "Call MCP tools through the gateway within a scope subtree (org/team/project).".to_string(),
            system: true,
        },
        Role {
            key: "model_credential_resealer".to_string(),
            template_id: "model_credential_resealer".to_string(),
            scope_kinds: vec![NodeKind::Root],
            description: "Seal the stored model credentials to a new gateway key (the operator's reseal command).".to_string(),
            system: true,
        },
        Role {
            key: "external_agent_registrar".to_string(),
            template_id: "external_agent_registrar".to_string(),
            scope_kinds: vec![NodeKind::Organization],
            description: "Register and manage the external agents of an organization, and nothing else.".to_string(),
            system: true,
        },
        Role {
            key: "agent_gateway".to_string(),
            template_id: "agent_gateway".to_string(),
            scope_kinds: vec![NodeKind::Root],
            description: "Read the routes of the external agents of every organization and report their observations (the gateway's identity at the agent host).".to_string(),
            system: true,
        },
        Role {
            key: "agent_user".to_string(),
            template_id: "agent_user".to_string(),
            scope_kinds: vec![NodeKind::Organization, NodeKind::Agent],
            description: "Call the agents of an organization, or one agent, through the gateway.".to_string(),
            system: true,
        },
        Role {
            key: "agent_credential_resealer".to_string(),
            template_id: "agent_credential_resealer".to_string(),
            scope_kinds: vec![NodeKind::Root],
            description: "Seal the stored credentials of the external agents to a new gateway key (the operator's reseal command).".to_string(),
            system: true,
        },
        Role {
            key: "usage_export_resealer".to_string(),
            template_id: "usage_export_resealer".to_string(),
            scope_kinds: vec![NodeKind::Root],
            description: "Seal the stored secrets of the usage export targets to a new gateway key (the operator's reseal command).".to_string(),
            system: true,
        },
    ]
}

/// Look up a system role by its `key`.
#[must_use]
pub fn role(key: &str) -> Option<Role> {
    system_roles().into_iter().find(|r| r.key == key)
}

/// The starter Cedar policy set (design §3.2): the base `forbid-archived-writes` static
/// policy, plus one `template` per [`system_roles`] entry (`policy_id == Role::key`).
#[must_use]
pub fn starter_policies() -> Vec<PolicyDocument> {
    let now = Utc::now();
    let mut docs = vec![PolicyDocument {
        policy_id: FORBID_ARCHIVED_WRITES_ID.to_string(),
        kind: PolicyKind::Static,
        source: forbid_archived_writes_source(),
        description: "Forbid every write action, except Restore*, on a resource whose effective_status is archived (belt-and-braces over M1's in-txn guards). Restores are exempt: restoring is the one legitimate write on an archived node — its whole purpose — and forbidding it here would make an archived node permanently un-restorable; M1's in-txn guards remain the real gate on restore ordering/validity."
            .to_string(),
        system: true,
        created_at: now,
        updated_at: now,
    }];
    docs.extend(system_roles().into_iter().map(|r| PolicyDocument {
        policy_id: r.template_id.clone(),
        kind: PolicyKind::Template,
        source: template_source(&r.key),
        description: r.description.clone(),
        system: true,
        created_at: now,
        updated_at: now,
    }));
    docs
}

/// `forbid(principal, action in [<every write action except Restore*>], resource) when {
/// resource has effective_status && resource.effective_status == "archived" };` — the
/// action list is generated from [`Action::ALL`] filtered by [`Action::is_write`] and then
/// [`Action::is_restore`] so it can never drift from the action catalog (design §3.2).
/// `Restore*` actions are deliberately excluded: restoring is the one legitimate write on an
/// archived resource (that's the whole point of restoring one), so forbidding it here would
/// make an archived node permanently stuck — M1's in-txn guards remain the real gate on
/// whether a given restore is valid/ordered correctly.
fn forbid_archived_writes_source() -> String {
    let write_actions = Action::ALL.iter().copied().filter(|a| a.is_write() && !a.is_restore()).collect::<Vec<_>>();
    let actions = action_refs(&write_actions);
    format!(r#"forbid(principal, action in [{actions}], resource) when {{ resource has effective_status && resource.effective_status == "archived" }};"#)
}

/// The Cedar template source for a system role's `key`: `platform_admin` omits the `action in
/// [...]` clause entirely (every action); every other role lists its allow-listed actions
/// explicitly.
///
/// # Panics
/// If `key` doesn't name one of the system roles this module defines. Every call site in this
/// module passes a key from [`system_roles`]'s own output, so this can never actually happen.
fn template_source(key: &str) -> String {
    if key == PLATFORM_ADMIN_KEY {
        return "permit(principal == ?principal, action, resource in ?resource);".to_string();
    }
    let actions = match key {
        "org_admin" => ORG_ADMIN_ACTIONS,
        "org_member" => ORG_MEMBER_ACTIONS,
        "team_admin" => TEAM_ADMIN_ACTIONS,
        "team_member" => TEAM_MEMBER_ACTIONS,
        "project_admin" => PROJECT_ADMIN_ACTIONS,
        "project_member" => PROJECT_MEMBER_ACTIONS,
        "gateway_user" => GATEWAY_USER_ACTIONS,
        "tool_policy_reader" => TOOL_POLICY_READER_ACTIONS,
        "agent_event_writer" => AGENT_EVENT_WRITER_ACTIONS,
        "agent_admin" => AGENT_ADMIN_ACTIONS,
        "agent_host" => AGENT_HOST_ACTIONS,
        "mcp_user" => MCP_USER_ACTIONS,
        "model_credential_resealer" => MODEL_CREDENTIAL_RESEALER_ACTIONS,
        "external_agent_registrar" => EXTERNAL_AGENT_REGISTRAR_ACTIONS,
        "agent_gateway" => AGENT_GATEWAY_ACTIONS,
        "agent_user" => AGENT_USER_ACTIONS,
        "agent_credential_resealer" => AGENT_CREDENTIAL_RESEALER_ACTIONS,
        "usage_export_resealer" => USAGE_EXPORT_RESEALER_ACTIONS,
        other => panic!("template_source: unknown system role key {other:?}"),
    };
    format!("permit(principal == ?principal, action in [{}], resource in ?resource);", action_refs(actions))
}

/// Render a comma-joined `Pgs::Iam::Action::"A", Pgs::Iam::Action::"B"` list for an `action in
/// [...]` clause.
fn action_refs(actions: &[Action]) -> String {
    actions.iter().map(|a| format!(r#"Pgs::Iam::Action::"{}""#, a.as_wire())).collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authz::engine::PolicyEngine;
    use crate::authz::model::{AccessRequest, ContextValue, Decision, Effect, EntitySlice, GrantScope, ROOT_ENTITY, RequestContext, RoleGrant, SliceEntity, root_prn};
    use crate::authz::schema::validate_policy;
    use crate::tenancy::{AgentId, OrganizationId, ProjectId, TeamId, TenancyNodeRef};
    use crate::value::PrincipalId;
    use paigasus_kernel::{Prn, to_cedar_uid};
    use std::collections::BTreeMap;
    use uuid::Uuid;

    #[test]
    fn is_level_role_accepts_only_the_admin_and_member_role_of_the_level() {
        assert!(is_level_role("team_member", NodeKind::Team) && is_level_role("org_admin", NodeKind::Organization) && is_level_role("project_member", NodeKind::Project));
        assert!(!is_level_role("org_admin", NodeKind::Team) && !is_level_role("gateway_user", NodeKind::Organization));
        for role in system_roles() {
            for kind in [NodeKind::Root, NodeKind::Organization, NodeKind::Team, NodeKind::Project] {
                let expected = matches!(
                    (role.key.as_str(), kind),
                    ("org_admin" | "org_member", NodeKind::Organization) | ("team_admin" | "team_member", NodeKind::Team) | ("project_admin" | "project_member", NodeKind::Project)
                );
                assert_eq!(is_level_role(&role.key, kind), expected, "{} at {kind:?}", role.key);
            }
        }
    }

    #[test]
    fn each_admin_role_is_an_admin_role_at_its_own_node_kind_only() {
        let kinds = [NodeKind::Root, NodeKind::Organization, NodeKind::Team, NodeKind::Project];
        let admin_pairs = [
            ("platform_admin", NodeKind::Root),
            ("org_admin", NodeKind::Organization),
            ("team_admin", NodeKind::Team),
            ("project_admin", NodeKind::Project),
        ];
        for role in system_roles() {
            for kind in kinds {
                let expected = admin_pairs.contains(&(role.key.as_str(), kind));
                assert_eq!(is_admin_role_at(&role.key, kind), expected, "{} at {kind:?}", role.key);
            }
        }
    }

    fn u(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    fn principal_prn(n: u128) -> Prn {
        Prn::build("iam", "", None, "principal", u(n)).expect("static test prn parts are valid")
    }

    fn cedar_tuple(prn: &Prn) -> (String, String) {
        let uid = to_cedar_uid(prn);
        (uid.entity_type, uid.entity_id)
    }

    fn root_tuple() -> (String, String) {
        (ROOT_ENTITY.0.to_string(), ROOT_ENTITY.1.to_string())
    }

    /// A tenancy-node `SliceEntity`: `prn`'s Cedar uid, parented on `parent`, with
    /// `effective_status` set to `status`.
    fn node_entity(prn: &Prn, parent: (String, String), status: &str) -> SliceEntity {
        SliceEntity {
            uid: cedar_tuple(prn),
            parents: vec![parent],
            attrs: BTreeMap::from([("effective_status".to_string(), ContextValue::Str(status.to_string()))]),
        }
    }

    /// One shared entity universe for the whole table: the synthetic `Root`, two orgs
    /// (`org_o`, `org_other`) each with one team (`team_o`, `team_other`) and one active
    /// project under it, a third ("archived") project under `org_o`'s team, a third org that is
    /// archived (`archived_org`), and the one principal every case grants roles to.
    struct Universe {
        org_o: OrganizationId,
        org_other: OrganizationId,
        team_o: TeamId,
        team_other: TeamId,
        project_in_o: ProjectId,
        project_in_other: ProjectId,
        archived_project_in_o: ProjectId,
        archived_org: OrganizationId,
        principal: Prn,
        slice: EntitySlice,
    }

    fn universe() -> Universe {
        let org_o = OrganizationId::from_uuid(u(1));
        let org_other = OrganizationId::from_uuid(u(2));
        let team_o = TeamId::from_parts(org_o.uuid(), u(10));
        let team_other = TeamId::from_parts(org_other.uuid(), u(11));
        let project_in_o = ProjectId::from_parts(org_o.uuid(), u(20));
        let project_in_other = ProjectId::from_parts(org_other.uuid(), u(21));
        let archived_project_in_o = ProjectId::from_parts(org_o.uuid(), u(22));
        let archived_org = OrganizationId::from_uuid(u(3));
        let principal = principal_prn(100);

        let mut entities = vec![SliceEntity {
            uid: root_tuple(),
            parents: vec![],
            attrs: BTreeMap::new(),
        }];
        entities.push(node_entity(org_o.prn(), root_tuple(), "active"));
        entities.push(node_entity(org_other.prn(), root_tuple(), "active"));
        entities.push(node_entity(team_o.prn(), cedar_tuple(org_o.prn()), "active"));
        entities.push(node_entity(team_other.prn(), cedar_tuple(org_other.prn()), "active"));
        entities.push(node_entity(project_in_o.prn(), cedar_tuple(team_o.prn()), "active"));
        entities.push(node_entity(project_in_other.prn(), cedar_tuple(team_other.prn()), "active"));
        entities.push(node_entity(archived_project_in_o.prn(), cedar_tuple(team_o.prn()), "archived"));
        entities.push(node_entity(archived_org.prn(), root_tuple(), "archived"));

        let principal_uid = to_cedar_uid(&principal);
        entities.push(SliceEntity {
            uid: (principal_uid.entity_type, principal_uid.entity_id),
            parents: vec![],
            attrs: BTreeMap::from([
                ("kind".to_string(), ContextValue::Str("user".to_string())),
                ("status".to_string(), ContextValue::Str("active".to_string())),
            ]),
        });

        Universe {
            org_o,
            org_other,
            team_o,
            team_other,
            project_in_o,
            project_in_other,
            archived_project_in_o,
            archived_org,
            principal,
            slice: EntitySlice { entities },
        }
    }

    /// A `RoleGrant` of `role_key` to `principal` at `scope`, with a deterministic id (`u(id)`)
    /// so `grant:<uuid>` determining-policy ids are stable across test runs.
    fn grant(id: u128, principal: &Prn, role_key: &str, scope: GrantScope) -> RoleGrant {
        RoleGrant {
            id: u(id),
            principal: PrincipalId::from_prn(principal.clone()),
            role_key: role_key.to_string(),
            scope,
            linked_policy_id: format!("grant:{}", u(id)),
            created_at: Utc::now(),
        }
    }

    /// One row of the Cedar policy CI test suite (the issue's explicit deliverable): given
    /// `grants` compiled against [`starter_policies`], does `action` on `resource` decide as
    /// `expect`?
    struct Case {
        name: &'static str,
        grants: Vec<RoleGrant>,
        action: Action,
        resource: Prn,
        expect: Effect,
    }

    /// The table-driven Cedar policy test suite: compiles [`starter_policies`] + each case's
    /// grants via [`PolicyEngine::compile`], decides the case's request against the shared
    /// [`universe`], and asserts the resulting [`Effect`]. This is the CI-facing "Cedar policy
    /// test suite" deliverable — every scenario here must keep passing as the starter policy
    /// set evolves.
    #[test]
    fn starter_policy_table() {
        let uni = universe();

        let cases = vec![
            Case {
                name: "an ungranted principal is default-denied",
                grants: vec![],
                action: Action::GetProject,
                resource: uni.project_in_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "platform_admin at Root allows CreateOrganization at Root itself",
                grants: vec![grant(1, &uni.principal, "platform_admin", GrantScope::Root)],
                action: Action::CreateOrganization,
                resource: root_prn(),
                expect: Effect::Allow,
            },
            Case {
                name: "org_admin allows CreateProject on a project under its own org",
                grants: vec![grant(2, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::CreateProject,
                resource: uni.project_in_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "org_admin denies CreateProject on a project under a different org",
                grants: vec![grant(3, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::CreateProject,
                resource: uni.project_in_other.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "org_member allows GetProject on a project under its org",
                grants: vec![grant(4, &uni.principal, "org_member", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::GetProject,
                resource: uni.project_in_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "org_member denies RenameProject (a write) on a project under its org",
                grants: vec![grant(5, &uni.principal, "org_member", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::RenameProject,
                resource: uni.project_in_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "forbid-archived-writes denies a non-restore write on an archived project even for org_admin",
                grants: vec![grant(6, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::RenameProject,
                resource: uni.archived_project_in_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "forbid-archived-writes does not fire on RestoreProject for an archived project: org_admin is allowed to restore it",
                grants: vec![grant(19, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::RestoreProject,
                resource: uni.archived_project_in_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "forbid-archived-writes does not fire on RestoreProject for an archived project: platform_admin is allowed to restore it",
                grants: vec![grant(20, &uni.principal, "platform_admin", GrantScope::Root)],
                action: Action::RestoreProject,
                resource: uni.archived_project_in_o.prn().clone(),
                expect: Effect::Allow,
            },
            // -- GrantRole as the requested action: which principals may perform GrantRole
            // itself (the use-case-layer anti-escalation check on *which* role a grant
            // confers is separate, tested elsewhere).
            Case {
                name: "org_admin allows GrantRole on a project under its own org",
                grants: vec![grant(7, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::GrantRole,
                resource: uni.project_in_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "org_member denies GrantRole on a project under its own org",
                grants: vec![grant(8, &uni.principal, "org_member", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::GrantRole,
                resource: uni.project_in_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "team_admin allows GrantRole on a project within its own team",
                grants: vec![grant(9, &uni.principal, "team_admin", GrantScope::Node(TenancyNodeRef::Team(uni.team_o.clone())))],
                action: Action::GrantRole,
                resource: uni.project_in_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "team_member denies GrantRole on a project within its own team",
                grants: vec![grant(10, &uni.principal, "team_member", GrantScope::Node(TenancyNodeRef::Team(uni.team_o.clone())))],
                action: Action::GrantRole,
                resource: uni.project_in_o.prn().clone(),
                expect: Effect::Deny,
            },
            // -- team_admin / team_member behavioral coverage (previously untested roles).
            Case {
                name: "team_admin allows RenameTeam on its own team",
                grants: vec![grant(11, &uni.principal, "team_admin", GrantScope::Node(TenancyNodeRef::Team(uni.team_o.clone())))],
                action: Action::RenameTeam,
                resource: uni.team_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "team_admin denies RenameTeam on a team outside its own subtree",
                grants: vec![grant(12, &uni.principal, "team_admin", GrantScope::Node(TenancyNodeRef::Team(uni.team_o.clone())))],
                action: Action::RenameTeam,
                resource: uni.team_other.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "team_member allows GetProject on a project within its own team",
                grants: vec![grant(13, &uni.principal, "team_member", GrantScope::Node(TenancyNodeRef::Team(uni.team_o.clone())))],
                action: Action::GetProject,
                resource: uni.project_in_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "team_member denies RenameProject (a write) on a project within its own team",
                grants: vec![grant(14, &uni.principal, "team_member", GrantScope::Node(TenancyNodeRef::Team(uni.team_o.clone())))],
                action: Action::RenameProject,
                resource: uni.project_in_o.prn().clone(),
                expect: Effect::Deny,
            },
            // -- project_admin / project_member behavioral coverage (previously untested roles).
            Case {
                name: "project_admin allows RenameProject on its own project",
                grants: vec![grant(15, &uni.principal, "project_admin", GrantScope::Node(TenancyNodeRef::Project(uni.project_in_o.clone())))],
                action: Action::RenameProject,
                resource: uni.project_in_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "project_admin denies RenameProject on a different project outside its scope",
                grants: vec![grant(16, &uni.principal, "project_admin", GrantScope::Node(TenancyNodeRef::Project(uni.project_in_o.clone())))],
                action: Action::RenameProject,
                resource: uni.project_in_other.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "project_member allows GetProject on its own project",
                grants: vec![grant(17, &uni.principal, "project_member", GrantScope::Node(TenancyNodeRef::Project(uni.project_in_o.clone())))],
                action: Action::GetProject,
                resource: uni.project_in_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "project_member denies RenameProject (a write) on its own project",
                grants: vec![grant(18, &uni.principal, "project_member", GrantScope::Node(TenancyNodeRef::Project(uni.project_in_o.clone())))],
                action: Action::RenameProject,
                resource: uni.project_in_o.prn().clone(),
                expect: Effect::Deny,
            },
            // -- gateway_user coverage (SMA-446): a dedicated role for InvokeModel, granted at
            // the Organization scope so it covers every team/project under it.
            Case {
                name: "gateway_user allows InvokeModel on a project under its granted org",
                grants: vec![grant(21, &uni.principal, "gateway_user", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::InvokeModel,
                resource: uni.project_in_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "gateway_user denies InvokeModel on a project under a different org",
                grants: vec![grant(22, &uni.principal, "gateway_user", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::InvokeModel,
                resource: uni.project_in_other.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "forbid-archived-writes denies InvokeModel on an archived project even for gateway_user",
                grants: vec![grant(23, &uni.principal, "gateway_user", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::InvokeModel,
                resource: uni.archived_project_in_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "platform_admin at Root allows CreateUser at Root itself",
                grants: vec![grant(90, &uni.principal, "platform_admin", GrantScope::Root)],
                action: Action::CreateUser,
                resource: root_prn(),
                expect: Effect::Allow,
            },
            // A D4 allow-list regression guard: `org_admin` denies `CreateUser` at Root because
            // `CreateUser` is simply absent from `ORG_ADMIN_ACTIONS` (no non-`platform_admin`
            // role carries it, by design). This case cannot isolate hierarchy directionality —
            // `org_admin`'s missing grant alone would deny here regardless of ancestor/descendant
            // shape; that claim is pinned separately by "org_admin denies CreateProject on a
            // project under a different org".
            Case {
                name: "org_admin denies CreateUser at Root (D4 allow-list regression guard)",
                grants: vec![grant(91, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::CreateUser,
                resource: root_prn(),
                expect: Effect::Deny,
            },
            // -- SMA-712: platform_admin's template has no action list, so it permits the four
            // identity actions with no change. No other starter role carries them.
            Case {
                name: "platform_admin at Root allows GetUser at Root (SMA-712)",
                grants: vec![grant(110, &uni.principal, "platform_admin", GrantScope::Root)],
                action: Action::GetUser,
                resource: root_prn(),
                expect: Effect::Allow,
            },
            Case {
                name: "platform_admin at Root allows LinkExternalIdentity at Root (SMA-712)",
                grants: vec![grant(111, &uni.principal, "platform_admin", GrantScope::Root)],
                action: Action::LinkExternalIdentity,
                resource: root_prn(),
                expect: Effect::Allow,
            },
            Case {
                name: "platform_admin at Root allows UnlinkExternalIdentity at Root (SMA-712)",
                grants: vec![grant(112, &uni.principal, "platform_admin", GrantScope::Root)],
                action: Action::UnlinkExternalIdentity,
                resource: root_prn(),
                expect: Effect::Allow,
            },
            Case {
                name: "platform_admin at Root allows ChangeUserEmail at Root (SMA-712)",
                grants: vec![grant(113, &uni.principal, "platform_admin", GrantScope::Root)],
                action: Action::ChangeUserEmail,
                resource: root_prn(),
                expect: Effect::Allow,
            },
            Case {
                name: "org_admin denies LinkExternalIdentity at Root (SMA-712)",
                grants: vec![grant(114, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::LinkExternalIdentity,
                resource: root_prn(),
                expect: Effect::Deny,
            },
            // -- SMA-774: the tool catalog and tool policy actions.
            Case {
                name: "org_admin allows ManageToolCatalog on its own org (SMA-774)",
                grants: vec![grant(120, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ManageToolCatalog,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "org_member allows ReadToolCatalog on its org (SMA-774)",
                grants: vec![grant(121, &uni.principal, "org_member", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ReadToolCatalog,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "org_member denies ReadToolPolicies on its org (SMA-774)",
                grants: vec![grant(122, &uni.principal, "org_member", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ReadToolPolicies,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "org_admin denies ManageToolPolicyFloor at Root (SMA-774)",
                grants: vec![grant(123, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ManageToolPolicyFloor,
                resource: root_prn(),
                expect: Effect::Deny,
            },
            Case {
                name: "platform_admin at Root allows ManageToolPolicyFloor at Root (SMA-774)",
                grants: vec![grant(124, &uni.principal, "platform_admin", GrantScope::Root)],
                action: Action::ManageToolPolicyFloor,
                resource: root_prn(),
                expect: Effect::Allow,
            },
            Case {
                name: "forbid-archived-writes denies ManageToolPolicies on an archived project even for org_admin (SMA-774)",
                grants: vec![grant(125, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ManageToolPolicies,
                resource: uni.archived_project_in_o.prn().clone(),
                expect: Effect::Deny,
            },
            // -- SMA-775: the settings write, the compiled read and the reader role.
            Case {
                name: "org_admin allows ManageToolPolicySettings on its own org (SMA-775)",
                grants: vec![grant(130, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ManageToolPolicySettings,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "org_member denies ManageToolPolicySettings on its org (SMA-775)",
                grants: vec![grant(131, &uni.principal, "org_member", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ManageToolPolicySettings,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "tool_policy_reader at Root allows ReadCompiledToolPolicies on any org (SMA-775)",
                grants: vec![grant(132, &uni.principal, "tool_policy_reader", GrantScope::Root)],
                action: Action::ReadCompiledToolPolicies,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "tool_policy_reader at Root allows ReadCompiledToolPolicies at Root (SMA-775)",
                grants: vec![grant(133, &uni.principal, "tool_policy_reader", GrantScope::Root)],
                action: Action::ReadCompiledToolPolicies,
                resource: root_prn(),
                expect: Effect::Allow,
            },
            Case {
                name: "tool_policy_reader at Root denies ReadToolPolicies on an org (SMA-775)",
                grants: vec![grant(134, &uni.principal, "tool_policy_reader", GrantScope::Root)],
                action: Action::ReadToolPolicies,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "gateway_user denies ReadCompiledToolPolicies on its org (SMA-775)",
                grants: vec![grant(135, &uni.principal, "gateway_user", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ReadCompiledToolPolicies,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "org_admin denies ReadCompiledToolPolicies on its own org (SMA-775)",
                grants: vec![grant(136, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ReadCompiledToolPolicies,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "forbid-archived-writes denies ManageToolPolicySettings on an archived project in the org even for org_admin (SMA-775)",
                grants: vec![grant(137, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ManageToolPolicySettings,
                resource: uni.archived_project_in_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                // `PutToolPolicySettings` authorizes at the org PRN, so the archived node is the org.
                name: "forbid-archived-writes denies ManageToolPolicySettings on an archived org even for its org_admin (SMA-775)",
                grants: vec![grant(138, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.archived_org.clone())))],
                action: Action::ManageToolPolicySettings,
                resource: uni.archived_org.prn().clone(),
                expect: Effect::Deny,
            },
            // -- SMA-781: the re-compile action.
            Case {
                name: "platform_admin allows ManageToolPolicyRecompile at Root (SMA-781)",
                grants: vec![grant(139, &uni.principal, "platform_admin", GrantScope::Root)],
                action: Action::ManageToolPolicyRecompile,
                resource: root_prn(),
                expect: Effect::Allow,
            },
            Case {
                name: "org_admin denies ManageToolPolicyRecompile at Root (SMA-781)",
                grants: vec![grant(140, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ManageToolPolicyRecompile,
                resource: root_prn(),
                expect: Effect::Deny,
            },
            Case {
                name: "org_admin denies ManageToolPolicyRecompile on its own org (SMA-781)",
                grants: vec![grant(141, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ManageToolPolicyRecompile,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "tool_policy_reader denies ManageToolPolicyRecompile at Root (SMA-781)",
                grants: vec![grant(142, &uni.principal, "tool_policy_reader", GrantScope::Root)],
                action: Action::ManageToolPolicyRecompile,
                resource: root_prn(),
                expect: Effect::Deny,
            },
            // -- SMA-635 D4 and D10. The gateway authorizes a user's InvokeModel against the ORG
            // PRN, and org_admin does not carry InvokeModel: a person needs a gateway_user grant,
            // made out of band with GrantRole. Pinned so a change to either role becomes a
            // visible test change, not a silent change of who can spend on model calls.
            Case {
                name: "org_admin does not hold InvokeModel on its own org (SMA-635 D4, D10)",
                grants: vec![grant(92, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::InvokeModel,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            // -- SMA-787 §6.1: WriteInboxEvent and the dedicated agent_event_writer role.
            Case {
                name: "agent_event_writer allows WriteInboxEvent on its granted org (SMA-787)",
                grants: vec![grant(143, &uni.principal, "agent_event_writer", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::WriteInboxEvent,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "agent_event_writer denies WriteInboxEvent on a different org (SMA-787)",
                grants: vec![grant(144, &uni.principal, "agent_event_writer", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::WriteInboxEvent,
                resource: uni.project_in_other.prn().clone(),
                expect: Effect::Deny,
            },
            // Ingress queries the ORG PRN of the inbox (spec §6.3 step 3), so these two cases use
            // that resource type: another org, and an archived org that holds the grant.
            Case {
                name: "agent_event_writer denies WriteInboxEvent on a different org PRN (SMA-787)",
                grants: vec![grant(149, &uni.principal, "agent_event_writer", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::WriteInboxEvent,
                resource: uni.org_other.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "forbid-archived-writes denies WriteInboxEvent on an archived org even for its agent_event_writer (SMA-787)",
                grants: vec![grant(
                    150,
                    &uni.principal,
                    "agent_event_writer",
                    GrantScope::Node(TenancyNodeRef::Organization(uni.archived_org.clone())),
                )],
                action: Action::WriteInboxEvent,
                resource: uni.archived_org.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "agent_event_writer denies InvokeModel on its org (SMA-787)",
                grants: vec![grant(145, &uni.principal, "agent_event_writer", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::InvokeModel,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "org_admin does not hold WriteInboxEvent on its own org (SMA-787 §6.1)",
                grants: vec![grant(146, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::WriteInboxEvent,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "gateway_user denies WriteInboxEvent on its org (SMA-787)",
                grants: vec![grant(147, &uni.principal, "gateway_user", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::WriteInboxEvent,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "forbid-archived-writes denies WriteInboxEvent on an archived project even for agent_event_writer",
                grants: vec![grant(148, &uni.principal, "agent_event_writer", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::WriteInboxEvent,
                resource: uni.archived_project_in_o.prn().clone(),
                expect: Effect::Deny,
            },
            // -- SMA-852: ManageAgents, ReadAgents and the agent_admin role.
            Case {
                name: "agent_admin allows ManageAgents on its own org (SMA-852)",
                grants: vec![grant(151, &uni.principal, "agent_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ManageAgents,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "agent_admin allows ReadAgents on its own org (SMA-852)",
                grants: vec![grant(152, &uni.principal, "agent_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ReadAgents,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "agent_admin denies ManageAgents on another org (SMA-852)",
                grants: vec![grant(153, &uni.principal, "agent_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ManageAgents,
                resource: uni.org_other.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "org_admin allows ReadAgents on its own org (SMA-852)",
                grants: vec![grant(154, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ReadAgents,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "org_admin denies ManageAgents on its own org (SMA-852)",
                grants: vec![grant(155, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ManageAgents,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "org_member denies ReadAgents (SMA-852)",
                grants: vec![grant(156, &uni.principal, "org_member", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ReadAgents,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "org_member denies ManageAgents (SMA-852)",
                grants: vec![grant(157, &uni.principal, "org_member", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ManageAgents,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "forbid-archived-writes denies ManageAgents on an archived org even for agent_admin (SMA-852)",
                grants: vec![grant(158, &uni.principal, "agent_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.archived_org.clone())))],
                action: Action::ManageAgents,
                resource: uni.archived_org.prn().clone(),
                expect: Effect::Deny,
            },
            // -- SMA-794: ManageCredentials, ReadCredentials.
            Case {
                name: "agent_admin allows ManageCredentials on its own org (SMA-794)",
                grants: vec![grant(901, &uni.principal, "agent_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ManageCredentials,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "agent_admin allows ReadCredentials on its own org (SMA-794)",
                grants: vec![grant(902, &uni.principal, "agent_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ReadCredentials,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "org_admin allows ReadCredentials (SMA-794)",
                grants: vec![grant(903, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ReadCredentials,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "org_admin denies ManageCredentials (SMA-794)",
                grants: vec![grant(904, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ManageCredentials,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "org_member denies ReadCredentials (SMA-794)",
                grants: vec![grant(905, &uni.principal, "org_member", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ReadCredentials,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "forbid-archived-writes denies ManageCredentials on an archived org even for agent_admin (SMA-794)",
                grants: vec![grant(906, &uni.principal, "agent_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.archived_org.clone())))],
                action: Action::ManageCredentials,
                resource: uni.archived_org.prn().clone(),
                expect: Effect::Deny,
            },
            // -- SMA-802: ExportToolDecisions is held by org_admin (and platform_admin, whose
            // template has no action list). A read, so the forbid list does not change.
            Case {
                name: "org_admin allows ExportToolDecisions on its own org",
                grants: vec![grant(159, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ExportToolDecisions,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "org_member denies ExportToolDecisions",
                grants: vec![grant(160, &uni.principal, "org_member", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ExportToolDecisions,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "org_admin of org O denies ExportToolDecisions on another org",
                grants: vec![grant(161, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ExportToolDecisions,
                resource: uni.org_other.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "platform_admin allows ExportToolDecisions",
                grants: vec![grant(162, &uni.principal, "platform_admin", GrantScope::Root)],
                action: Action::ExportToolDecisions,
                resource: root_prn(),
                expect: Effect::Allow,
            },
            Case {
                name: "agent_host allows ScreenToolCalls on its granted org (SMA-793)",
                grants: vec![grant(170, &uni.principal, "agent_host", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ScreenToolCalls,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "agent_host denies ScreenToolCalls on a project of another org (SMA-793)",
                grants: vec![grant(171, &uni.principal, "agent_host", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ScreenToolCalls,
                resource: uni.project_in_other.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "agent_host allows CheckAgentPrincipals on its granted org (SMA-793)",
                grants: vec![grant(172, &uni.principal, "agent_host", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::CheckAgentPrincipals,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "agent_host denies CheckAgentPrincipals on a project of another org (SMA-793)",
                grants: vec![grant(173, &uni.principal, "agent_host", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::CheckAgentPrincipals,
                resource: uni.project_in_other.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "agent_host allows ReadCompiledToolPolicies on its granted org (SMA-793)",
                grants: vec![grant(174, &uni.principal, "agent_host", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ReadCompiledToolPolicies,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "agent_host denies ReadCompiledToolPolicies on a project of another org (SMA-793)",
                grants: vec![grant(175, &uni.principal, "agent_host", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ReadCompiledToolPolicies,
                resource: uni.project_in_other.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "agent_host denies InvokeModel on its granted org (SMA-793)",
                grants: vec![grant(176, &uni.principal, "agent_host", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::InvokeModel,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "gateway_user at an org allows InvokeModel on the org itself (SMA-635 D4)",
                grants: vec![grant(93, &uni.principal, "gateway_user", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::InvokeModel,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Allow,
            },
            // -- SMA-676 D4 (b): ListRoleGrants at a SCOPE node, decided by the real starter
            // policy set. An org_admin passes at its own org only; a team_admin does not pass
            // at its parent org; an org_member holds no ListRoleGrants.
            Case {
                name: "org_admin allows ListRoleGrants at its own org (SMA-676 D4)",
                grants: vec![grant(94, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ListRoleGrants,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "org_admin denies ListRoleGrants at another org (SMA-676 D4)",
                grants: vec![grant(95, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ListRoleGrants,
                resource: OrganizationId::from_uuid(uni.team_other.org_uuid()).prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "team_admin denies ListRoleGrants at its parent org (SMA-676 D4)",
                grants: vec![grant(96, &uni.principal, "team_admin", GrantScope::Node(TenancyNodeRef::Team(uni.team_o.clone())))],
                action: Action::ListRoleGrants,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "org_member denies ListRoleGrants at its own org (SMA-676 D4)",
                grants: vec![grant(97, &uni.principal, "org_member", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ListRoleGrants,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            // The scoped `SearchUsers` returns members of child nodes ONLY because the three
            // `ListMemberships` rows below allow. If a change makes one of them `Deny`, change
            // the scope filter in `pg_user_directory.rs` and `InMemoryUserDirectory` in the same
            // commit (spec 5.1).
            Case {
                name: "platform_admin at Root allows SearchUsers at Root",
                grants: vec![grant(177, &uni.principal, "platform_admin", GrantScope::Root)],
                action: Action::SearchUsers,
                resource: root_prn(),
                expect: Effect::Allow,
            },
            Case {
                name: "org_admin at an org denies SearchUsers at Root",
                grants: vec![grant(178, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::SearchUsers,
                resource: root_prn(),
                expect: Effect::Deny,
            },
            Case {
                name: "org_admin at an org allows ListMemberships at a team of that org (scoped SearchUsers covers child nodes on this ground)",
                grants: vec![grant(179, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ListMemberships,
                resource: uni.team_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "org_admin at an org allows ListMemberships at a project of that org (same ground)",
                grants: vec![grant(180, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ListMemberships,
                resource: uni.project_in_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "team_admin at a team allows ListMemberships at a project of that team (same ground)",
                grants: vec![grant(181, &uni.principal, "team_admin", GrantScope::Node(TenancyNodeRef::Team(uni.team_o.clone())))],
                action: Action::ListMemberships,
                resource: uni.project_in_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "team_admin allows ManageToolGrants on a project in its team (SMA-917)",
                grants: vec![grant(200, &uni.principal, "team_admin", GrantScope::Node(TenancyNodeRef::Team(uni.team_o.clone())))],
                action: Action::ManageToolGrants,
                resource: uni.project_in_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "team_admin denies ManageToolGrants on its parent org (SMA-917)",
                grants: vec![grant(201, &uni.principal, "team_admin", GrantScope::Node(TenancyNodeRef::Team(uni.team_o.clone())))],
                action: Action::ManageToolGrants,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "project_admin allows ManageToolGrants on its project (SMA-917)",
                grants: vec![grant(202, &uni.principal, "project_admin", GrantScope::Node(TenancyNodeRef::Project(uni.project_in_o.clone())))],
                action: Action::ManageToolGrants,
                resource: uni.project_in_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "team_admin allows ReadToolGrants on its own team (SMA-917)",
                grants: vec![grant(203, &uni.principal, "team_admin", GrantScope::Node(TenancyNodeRef::Team(uni.team_o.clone())))],
                action: Action::ReadToolGrants,
                resource: uni.team_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "org_member denies ReadToolGrants on its org (SMA-917)",
                grants: vec![grant(204, &uni.principal, "org_member", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ReadToolGrants,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "org_admin allows ManageToolGrants on its org (SMA-917)",
                grants: vec![grant(205, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ManageToolGrants,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "org_admin at an org allows ManageToolGrants at a team of that org (the parent PRN of a project subject, SMA-917)",
                grants: vec![grant(206, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ManageToolGrants,
                resource: uni.team_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "org_admin at an org allows ManageToolGrants at a project of that org (the parent PRN of a key subject, SMA-917)",
                grants: vec![grant(207, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ManageToolGrants,
                resource: uni.project_in_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "team_admin at a team allows ManageToolGrants at its own team (the parent PRN of a project subject, SMA-917)",
                grants: vec![grant(208, &uni.principal, "team_admin", GrantScope::Node(TenancyNodeRef::Team(uni.team_o.clone())))],
                action: Action::ManageToolGrants,
                resource: uni.team_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "model_credential_resealer at Root allows ResealModelCredentials at Root (SMA-994)",
                grants: vec![grant(190, &uni.principal, "model_credential_resealer", GrantScope::Root)],
                action: Action::ResealModelCredentials,
                resource: root_prn(),
                expect: Effect::Allow,
            },
            Case {
                name: "platform_admin at Root allows ResealModelCredentials at Root (SMA-994)",
                grants: vec![grant(191, &uni.principal, "platform_admin", GrantScope::Root)],
                action: Action::ResealModelCredentials,
                resource: root_prn(),
                expect: Effect::Allow,
            },
            Case {
                name: "tool_policy_reader at Root denies ResealModelCredentials at Root (SMA-994)",
                grants: vec![grant(192, &uni.principal, "tool_policy_reader", GrantScope::Root)],
                action: Action::ResealModelCredentials,
                resource: root_prn(),
                expect: Effect::Deny,
            },
            Case {
                name: "org_admin of an organization denies ResealModelCredentials at Root (SMA-994)",
                grants: vec![grant(193, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ResealModelCredentials,
                resource: root_prn(),
                expect: Effect::Deny,
            },
            Case {
                name: "model_credential_resealer at Root denies ReadModelRoutes on an org (SMA-994)",
                grants: vec![grant(194, &uni.principal, "model_credential_resealer", GrantScope::Root)],
                action: Action::ReadModelRoutes,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            // -- SMA-1179: the usage export actions.
            Case {
                name: "org_admin allows ManageUsageExport on its org (SMA-1179)",
                grants: vec![grant(1210, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ManageUsageExport,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "org_admin denies ManageUsageExport on another org (SMA-1179)",
                grants: vec![grant(1211, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ManageUsageExport,
                resource: uni.org_other.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "forbid-archived-writes denies ManageUsageExport on an archived org even for its org_admin (SMA-1179)",
                grants: vec![grant(1212, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.archived_org.clone())))],
                action: Action::ManageUsageExport,
                resource: uni.archived_org.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "forbid-archived-writes denies ManageUsageExport on an archived org even for platform_admin (SMA-1179)",
                grants: vec![grant(1213, &uni.principal, "platform_admin", GrantScope::Root)],
                action: Action::ManageUsageExport,
                resource: uni.archived_org.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "tool_policy_reader at Root allows ReadUsageExportRoutes at Root (SMA-1179)",
                grants: vec![grant(1214, &uni.principal, "tool_policy_reader", GrantScope::Root)],
                action: Action::ReadUsageExportRoutes,
                resource: root_prn(),
                expect: Effect::Allow,
            },
            Case {
                name: "org_admin of an organization denies ReadUsageExportRoutes at Root (SMA-1179)",
                grants: vec![grant(1215, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ReadUsageExportRoutes,
                resource: root_prn(),
                expect: Effect::Deny,
            },
            // -- SMA-1045: the reseal of the agent credentials and its Root role.
            Case {
                name: "agent_credential_resealer at Root allows ResealAgentCredentials at Root (SMA-1045)",
                grants: vec![grant(1030, &uni.principal, "agent_credential_resealer", GrantScope::Root)],
                action: Action::ResealAgentCredentials,
                resource: root_prn(),
                expect: Effect::Allow,
            },
            Case {
                name: "platform_admin at Root allows ResealAgentCredentials at Root (SMA-1045)",
                grants: vec![grant(1031, &uni.principal, "platform_admin", GrantScope::Root)],
                action: Action::ResealAgentCredentials,
                resource: root_prn(),
                expect: Effect::Allow,
            },
            Case {
                name: "agent_credential_resealer at Root allows ResealAgentCredentials on an active org (SMA-1045)",
                grants: vec![grant(1032, &uni.principal, "agent_credential_resealer", GrantScope::Root)],
                action: Action::ResealAgentCredentials,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "agent_credential_resealer at Root denies ResealAgentCredentials on an archived org (SMA-1045)",
                grants: vec![grant(1033, &uni.principal, "agent_credential_resealer", GrantScope::Root)],
                action: Action::ResealAgentCredentials,
                resource: uni.archived_org.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "platform_admin at Root denies ResealAgentCredentials on an archived org (SMA-1045)",
                grants: vec![grant(1034, &uni.principal, "platform_admin", GrantScope::Root)],
                action: Action::ResealAgentCredentials,
                resource: uni.archived_org.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "agent_credential_resealer at Root denies ResealModelCredentials at Root (SMA-1045)",
                grants: vec![grant(1035, &uni.principal, "agent_credential_resealer", GrantScope::Root)],
                action: Action::ResealModelCredentials,
                resource: root_prn(),
                expect: Effect::Deny,
            },
            Case {
                name: "model_credential_resealer at Root denies ResealAgentCredentials at Root (SMA-1045)",
                grants: vec![grant(1036, &uni.principal, "model_credential_resealer", GrantScope::Root)],
                action: Action::ResealAgentCredentials,
                resource: root_prn(),
                expect: Effect::Deny,
            },
            Case {
                name: "agent_gateway at Root denies ResealAgentCredentials at Root (SMA-1045)",
                grants: vec![grant(1037, &uni.principal, "agent_gateway", GrantScope::Root)],
                action: Action::ResealAgentCredentials,
                resource: root_prn(),
                expect: Effect::Deny,
            },
            Case {
                name: "org_admin of an organization denies ResealAgentCredentials at Root (SMA-1045)",
                grants: vec![grant(1038, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ResealAgentCredentials,
                resource: root_prn(),
                expect: Effect::Deny,
            },
            Case {
                name: "agent_credential_resealer at Root denies ManageExternalAgents on an org (SMA-1045)",
                grants: vec![grant(1039, &uni.principal, "agent_credential_resealer", GrantScope::Root)],
                action: Action::ManageExternalAgents,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            // -- SMA-1039: the external agent actions and their two roles.
            Case {
                name: "external_agent_registrar allows ManageExternalAgents on its org (SMA-1039)",
                grants: vec![grant(
                    1000,
                    &uni.principal,
                    "external_agent_registrar",
                    GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())),
                )],
                action: Action::ManageExternalAgents,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "external_agent_registrar denies ManageExternalAgents on another org (SMA-1039)",
                grants: vec![grant(
                    1001,
                    &uni.principal,
                    "external_agent_registrar",
                    GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())),
                )],
                action: Action::ManageExternalAgents,
                resource: uni.org_other.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "external_agent_registrar denies ManageAgents on its org (SMA-1039)",
                grants: vec![grant(
                    1002,
                    &uni.principal,
                    "external_agent_registrar",
                    GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())),
                )],
                action: Action::ManageAgents,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "external_agent_registrar denies ReadAgents on its org (SMA-1039)",
                grants: vec![grant(
                    1003,
                    &uni.principal,
                    "external_agent_registrar",
                    GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())),
                )],
                action: Action::ReadAgents,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "external_agent_registrar denies ManageCredentials on its org (SMA-1039)",
                grants: vec![grant(
                    1004,
                    &uni.principal,
                    "external_agent_registrar",
                    GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())),
                )],
                action: Action::ManageCredentials,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "external_agent_registrar denies GrantRole on its org (SMA-1039)",
                grants: vec![grant(
                    1005,
                    &uni.principal,
                    "external_agent_registrar",
                    GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())),
                )],
                action: Action::GrantRole,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "forbid-archived-writes denies ManageExternalAgents on an archived org even for its registrar (SMA-1039)",
                grants: vec![grant(
                    1006,
                    &uni.principal,
                    "external_agent_registrar",
                    GrantScope::Node(TenancyNodeRef::Organization(uni.archived_org.clone())),
                )],
                action: Action::ManageExternalAgents,
                resource: uni.archived_org.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "agent_admin allows ManageExternalAgents on its org (SMA-1039)",
                grants: vec![grant(1007, &uni.principal, "agent_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ManageExternalAgents,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "org_admin denies ManageExternalAgents on its org (SMA-1039)",
                grants: vec![grant(1008, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ManageExternalAgents,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "agent_gateway at Root allows ReadAgentRoutes on an org (SMA-1039)",
                grants: vec![grant(1009, &uni.principal, "agent_gateway", GrantScope::Root)],
                action: Action::ReadAgentRoutes,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "agent_gateway at Root allows ReadAgentRoutes on the Root node (SMA-1039)",
                grants: vec![grant(1010, &uni.principal, "agent_gateway", GrantScope::Root)],
                action: Action::ReadAgentRoutes,
                resource: root_prn(),
                expect: Effect::Allow,
            },
            Case {
                name: "agent_gateway at Root allows ReportAgentObservations on the Root node (SMA-1039)",
                grants: vec![grant(1011, &uni.principal, "agent_gateway", GrantScope::Root)],
                action: Action::ReportAgentObservations,
                resource: root_prn(),
                expect: Effect::Allow,
            },
            Case {
                name: "agent_gateway at Root denies ReadAgents on an org (SMA-1039)",
                grants: vec![grant(1012, &uni.principal, "agent_gateway", GrantScope::Root)],
                action: Action::ReadAgents,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "agent_gateway at Root denies ManageExternalAgents on an org (SMA-1039)",
                grants: vec![grant(1013, &uni.principal, "agent_gateway", GrantScope::Root)],
                action: Action::ManageExternalAgents,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "agent_gateway at Root denies ReadModelRoutes on an org (SMA-1039)",
                grants: vec![grant(1014, &uni.principal, "agent_gateway", GrantScope::Root)],
                action: Action::ReadModelRoutes,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "tool_policy_reader at Root denies ReadAgentRoutes on an org (SMA-1039)",
                grants: vec![grant(1015, &uni.principal, "tool_policy_reader", GrantScope::Root)],
                action: Action::ReadAgentRoutes,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "tool_policy_reader at Root denies ReportAgentObservations on the Root node (SMA-1039)",
                grants: vec![grant(1016, &uni.principal, "tool_policy_reader", GrantScope::Root)],
                action: Action::ReportAgentObservations,
                resource: root_prn(),
                expect: Effect::Deny,
            },
            Case {
                name: "agent_admin denies ReadAgentRoutes on its org (SMA-1039)",
                grants: vec![grant(1017, &uni.principal, "agent_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ReadAgentRoutes,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            // -- SMA-1121: the two usage read actions.
            Case {
                name: "org_admin allows ReadUsage on its own org (SMA-1121)",
                grants: vec![grant(1121, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ReadUsage,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "org_admin allows ReadUsage on a team of its org (SMA-1121)",
                grants: vec![grant(1122, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ReadUsage,
                resource: uni.team_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "org_admin allows ReadUsage on a project of its org (SMA-1121)",
                grants: vec![grant(1123, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ReadUsage,
                resource: uni.project_in_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "org_admin denies ReadUsage on another org (SMA-1121)",
                grants: vec![grant(1124, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ReadUsage,
                resource: uni.org_other.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "team_admin allows ReadUsage on its own team (SMA-1121)",
                grants: vec![grant(1125, &uni.principal, "team_admin", GrantScope::Node(TenancyNodeRef::Team(uni.team_o.clone())))],
                action: Action::ReadUsage,
                resource: uni.team_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "team_admin denies ReadUsage on the org (SMA-1121)",
                grants: vec![grant(1126, &uni.principal, "team_admin", GrantScope::Node(TenancyNodeRef::Team(uni.team_o.clone())))],
                action: Action::ReadUsage,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "project_admin allows ReadUsage on its own project (SMA-1121)",
                grants: vec![grant(1127, &uni.principal, "project_admin", GrantScope::Node(TenancyNodeRef::Project(uni.project_in_o.clone())))],
                action: Action::ReadUsage,
                resource: uni.project_in_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "project_admin denies ReadUsage on the team (SMA-1121)",
                grants: vec![grant(1128, &uni.principal, "project_admin", GrantScope::Node(TenancyNodeRef::Project(uni.project_in_o.clone())))],
                action: Action::ReadUsage,
                resource: uni.team_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "org_member allows ReadOwnUsage on its org (SMA-1121)",
                grants: vec![grant(1129, &uni.principal, "org_member", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ReadOwnUsage,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Allow,
            },
            Case {
                name: "org_member denies ReadUsage on its org (SMA-1121)",
                grants: vec![grant(1130, &uni.principal, "org_member", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ReadUsage,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "gateway_user denies ReadUsage on its org (SMA-1121)",
                grants: vec![grant(1131, &uni.principal, "gateway_user", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ReadUsage,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "gateway_user denies ReadOwnUsage on its org (SMA-1121)",
                grants: vec![grant(1132, &uni.principal, "gateway_user", GrantScope::Node(TenancyNodeRef::Organization(uni.org_o.clone())))],
                action: Action::ReadOwnUsage,
                resource: uni.org_o.prn().clone(),
                expect: Effect::Deny,
            },
            Case {
                name: "org_admin allows ReadUsage on an archived org, because it is a read (SMA-1121)",
                grants: vec![grant(1133, &uni.principal, "org_admin", GrantScope::Node(TenancyNodeRef::Organization(uni.archived_org.clone())))],
                action: Action::ReadUsage,
                resource: uni.archived_org.prn().clone(),
                expect: Effect::Allow,
            },
        ];

        for case in cases {
            let compiled = PolicyEngine::compile(&starter_policies(), &case.grants).unwrap_or_else(|e| panic!("{}: compile failed: {e}", case.name));
            let req = AccessRequest {
                principal: uni.principal.clone(),
                action: case.action,
                resource: case.resource.clone(),
                context: RequestContext::empty(),
            };
            let decision: Decision = PolicyEngine::decide(&compiled.policy_set, &uni.slice, &req);
            assert_eq!(decision.effect, case.expect, "{}: got {:?}", case.name, decision);
        }
    }

    /// The write-time-validation half of the CI deliverable: every entry produced by
    /// [`starter_policies`] (the base static policy and every role template) must itself pass
    /// [`validate_policy`] — i.e. parse and validate against the embedded schema.
    #[test]
    fn every_starter_policy_passes_schema_validation() {
        for doc in starter_policies() {
            validate_policy(&doc.source).unwrap_or_else(|e| panic!("{} failed schema validation: {e}", doc.policy_id));
        }
    }

    /// SMA-1073: a load of an older binary leaves out a grant that it cannot read, because a missing
    /// `permit` gives less. A role with a `forbid` template would break this.
    #[test]
    fn every_role_template_is_a_permit() {
        for doc in starter_policies().into_iter().filter(|d| d.kind == PolicyKind::Template) {
            assert!(crate::authz::engine::is_permit_template(&doc.source), "{}", doc.policy_id);
        }
        assert!(!crate::authz::engine::is_permit_template("forbid(principal == ?principal, action, resource in ?resource);"));
        assert!(!crate::authz::engine::is_permit_template("not a policy"));
    }

    /// SMA-933 spec 6.2: BatchGetUsers and the scoped SearchUsers show grant-only principals to a
    /// holder of ListMemberships. That shows nothing new only while every such role also holds
    /// ListRoleGrants at the same node.
    ///
    /// Limit: this test covers only the `system_roles()` templates. A static policy written with
    /// `PutPolicy` that permits `ListMemberships` without `ListRoleGrants` lets its holder see users
    /// who hold only a node grant.
    #[test]
    fn every_role_that_lists_memberships_also_lists_role_grants() {
        for r in system_roles() {
            let src = template_source(&r.key);
            if src.contains(r#"Action::"ListMemberships""#) {
                assert!(src.contains(r#"Action::"ListRoleGrants""#), "{} holds ListMemberships but not ListRoleGrants", r.key);
            }
        }
    }

    #[test]
    fn system_roles_have_matching_key_and_template_id() {
        for role in system_roles() {
            assert_eq!(role.key, role.template_id, "role {} must have template_id == key (engine::PolicyEngine::compile convention)", role.key);
            assert!(role.system);
        }
    }

    #[test]
    fn role_looks_up_a_known_key_and_rejects_an_unknown_one() {
        assert_eq!(role("org_admin").map(|r| r.key), Some("org_admin".to_string()));
        assert_eq!(role("no-such-role"), None);
    }

    #[test]
    fn starter_policies_are_all_system_flagged_and_org_admin_template_is_present() {
        assert!(starter_policies().iter().all(|d| d.system));
        assert!(starter_policies().iter().any(|d| d.policy_id == "org_admin" && d.kind == PolicyKind::Template));
        assert!(starter_policies().iter().any(|d| d.policy_id == FORBID_ARCHIVED_WRITES_ID && d.kind == PolicyKind::Static));
    }

    #[test]
    fn starter_policy_ids_matches_what_starter_policies_actually_produces() {
        // The const exists so `put_in`'s reserved-namespace check is a slice scan rather than
        // nine `PolicyDocument` allocations per call. This test is what stops it drifting.
        let actual: Vec<String> = starter_policies().into_iter().map(|d| d.policy_id).collect();
        let declared: Vec<String> = STARTER_POLICY_IDS.iter().map(|s| (*s).to_string()).collect();
        assert_eq!(declared, actual, "STARTER_POLICY_IDS must list exactly the ids starter_policies() produces, in order");
    }

    #[test]
    fn is_starter_policy_id_recognizes_every_starter_id_and_nothing_else() {
        for id in STARTER_POLICY_IDS {
            assert!(is_starter_policy_id(id), "{id} must be recognized");
        }
        assert!(!is_starter_policy_id("some-operator-policy"));
        assert!(!is_starter_policy_id(""));
    }

    /// SMA-477 D11: `STARTER_POLICY_REVISION` is hand-maintained, so this pin is what stops it
    /// being forgotten. It hashes the canonical content of every starter policy; any change to
    /// a generated source, a role's action list, a description, or a kind reds it.
    #[test]
    fn starter_policy_content_is_pinned_to_the_declared_revision() {
        let mut hasher = blake3::Hasher::new();
        for doc in starter_policies() {
            hasher.update(doc.policy_id.as_bytes());
            hasher.update(crate::authz::reconcile::content_fingerprint(doc.kind, &doc.source, &doc.description).as_bytes());
        }
        let actual = hasher.finalize().to_hex().to_string();

        assert_eq!(
            actual, EXPECTED_STARTER_CONTENT_HASH,
            "\n\nThe starter policy set's content changed.\n\
             This is expected when you add an Action, edit a role's action list, or reword a \
             description — but it means every deployed database now holds an older set.\n\n\
             Do BOTH of these, in this order:\n\
             1. Bump `STARTER_POLICY_REVISION` (currently {STARTER_POLICY_REVISION}) by one.\n\
             2. Replace `EXPECTED_STARTER_CONTENT_HASH` with:\n     {actual}\n\n\
             Skipping step 1 lets an older binary overwrite this release's policy set \
             fleet-wide (SMA-477 D11).\n"
        );
    }

    #[test]
    fn mcp_user_holds_only_invoke_mcp_tool() {
        let r = role("mcp_user").expect("mcp_user is a system role");
        assert_eq!(r.scope_kinds, vec![NodeKind::Organization, NodeKind::Team, NodeKind::Project]);
        assert_eq!(MCP_USER_ACTIONS, &[Action::InvokeMcpTool]);
        assert_eq!(
            template_source("mcp_user"),
            r#"permit(principal == ?principal, action in [Pgs::Iam::Action::"InvokeMcpTool"], resource in ?resource);"#
        );
        assert!(is_starter_policy_id("mcp_user"));
    }

    #[test]
    fn gateway_user_does_not_allow_invoke_mcp_tool() {
        assert!(!GATEWAY_USER_ACTIONS.contains(&Action::InvokeMcpTool));
    }

    /// BYOK (C10): `gateway_user` lists the models it may call.
    #[test]
    fn gateway_user_holds_invoke_model_and_read_models() {
        assert_eq!(GATEWAY_USER_ACTIONS, &[Action::InvokeModel, Action::ReadModels]);
    }

    /// The whole list, so that `org_member` gains no action by accident. It reads models and
    /// calls none.
    #[test]
    fn org_member_holds_exactly_its_reads() {
        assert_eq!(
            ORG_MEMBER_ACTIONS,
            &[
                Action::GetOrganization,
                Action::GetTeam,
                Action::ListTeams,
                Action::GetProject,
                Action::ListProjects,
                Action::ReadToolCatalog,
                Action::ReadModels,
                Action::ReadOwnUsage,
            ]
        );
    }

    #[test]
    fn only_administrators_read_the_usage_of_a_scope() {
        for (role, actions) in [("org_admin", ORG_ADMIN_ACTIONS), ("team_admin", TEAM_ADMIN_ACTIONS), ("project_admin", PROJECT_ADMIN_ACTIONS)] {
            assert!(actions.contains(&Action::ReadUsage), "{role}");
            assert!(!actions.contains(&Action::ReadOwnUsage), "{role}");
        }
        assert!(ORG_MEMBER_ACTIONS.contains(&Action::ReadOwnUsage) && !ORG_MEMBER_ACTIONS.contains(&Action::ReadUsage));
        for actions in [TEAM_MEMBER_ACTIONS, PROJECT_MEMBER_ACTIONS, GATEWAY_USER_ACTIONS] {
            assert!(!actions.contains(&Action::ReadUsage) && !actions.contains(&Action::ReadOwnUsage));
        }
    }

    #[test]
    fn only_org_admin_holds_the_registry_actions() {
        for a in [Action::ManageMcpServers, Action::ReadMcpServers] {
            assert!(ORG_ADMIN_ACTIONS.contains(&a), "org_admin holds {}", a.as_wire());
            assert!(!ORG_MEMBER_ACTIONS.contains(&a), "org_member must not hold {}", a.as_wire());
            assert!(!TEAM_ADMIN_ACTIONS.contains(&a) && !PROJECT_ADMIN_ACTIONS.contains(&a), "{} stays at the org", a.as_wire());
        }
        assert!(!ORG_ADMIN_ACTIONS.contains(&Action::InvokeMcpTool), "org_admin never holds InvokeMcpTool");
    }

    #[test]
    fn project_admin_holds_manage_models_and_not_manage_model_grants() {
        assert!(PROJECT_ADMIN_ACTIONS.contains(&Action::ManageModels));
        assert!(PROJECT_ADMIN_ACTIONS.contains(&Action::ReadModels));
        assert!(!PROJECT_ADMIN_ACTIONS.contains(&Action::ManageModelGrants));
        for a in [Action::ManageModels, Action::ReadModels, Action::ManageModelGrants] {
            assert!(ORG_ADMIN_ACTIONS.contains(&a) && TEAM_ADMIN_ACTIONS.contains(&a), "{}", a.as_wire());
        }
        assert!(TEAM_MEMBER_ACTIONS.contains(&Action::ReadModels) && PROJECT_MEMBER_ACTIONS.contains(&Action::ReadModels));
        assert!(!ORG_ADMIN_ACTIONS.contains(&Action::ReadModelRoutes), "only the gateway role reads routes");
    }

    #[test]
    fn forbid_archived_writes_covers_manage_models_and_manage_model_grants() {
        let src = forbid_archived_writes_source();
        assert!(src.contains(r#"Pgs::Iam::Action::"ManageModels""#));
        assert!(src.contains(r#"Pgs::Iam::Action::"ManageModelGrants""#));
        assert!(!src.contains(r#"Pgs::Iam::Action::"ReadModels""#), "a read is not forbidden");
        assert!(!src.contains(r#"Pgs::Iam::Action::"ReadModelRoutes""#), "a read is not forbidden");
    }

    #[test]
    fn forbid_archived_writes_covers_invoke_mcp_tool() {
        let src = forbid_archived_writes_source();
        assert!(src.contains(r#"Pgs::Iam::Action::"InvokeMcpTool""#));
        assert!(src.contains(r#"Pgs::Iam::Action::"ManageMcpServers""#));
        assert!(!src.contains(r#"Pgs::Iam::Action::"ReadMcpServers""#), "a read is not forbidden");
    }

    /// The new action must actually reach the generated forbid list — the whole reason
    /// STARTER_POLICY_REVISION has to move. A hand-updated hash with the action missing from
    /// `Action::ALL` would otherwise look green.
    #[test]
    fn the_retire_action_is_in_the_generated_forbid_source() {
        assert!(
            forbid_archived_writes_source().contains(r#"Pgs::Iam::Action::"RetireSystemPolicy""#),
            "RetireSystemPolicy is a write action, so it must appear in forbid-archived-writes"
        );
    }

    /// SMA-787: `WriteInboxEvent` is a non-restore write, so it must reach the generated forbid
    /// list — the reason `STARTER_POLICY_REVISION` moves to 8.
    #[test]
    fn the_write_inbox_event_action_is_in_the_generated_forbid_source() {
        assert!(
            forbid_archived_writes_source().contains(r#"Pgs::Iam::Action::"WriteInboxEvent""#),
            "WriteInboxEvent is a write action, so it must appear in forbid-archived-writes"
        );
    }

    /// SMA-794: `ManageCredentials` is a non-restore write, so it must reach the generated forbid
    /// list — the reason `STARTER_POLICY_REVISION` moves to 13.
    #[test]
    fn the_manage_credentials_action_is_in_the_generated_forbid_source() {
        assert!(
            forbid_archived_writes_source().contains(r#"Pgs::Iam::Action::"ManageCredentials""#),
            "ManageCredentials is a write action, so it must appear in forbid-archived-writes"
        );
    }

    /// SMA-917: `ManageToolGrants` is a non-restore write, so it must reach the generated forbid
    /// list, and `ReadToolGrants` must not.
    #[test]
    fn the_tool_grant_actions_are_in_the_generated_forbid_source_as_they_should_be() {
        let src = forbid_archived_writes_source();
        assert!(
            src.contains(r#"Pgs::Iam::Action::"ManageToolGrants""#),
            "ManageToolGrants is a write, so it must appear in forbid-archived-writes"
        );
        assert!(!src.contains(r#"Pgs::Iam::Action::"ReadToolGrants""#), "ReadToolGrants is a read");
    }

    /// SMA-584: `CreateUser` is a non-restore write, so it must reach the generated forbid
    /// list — the reason `STARTER_POLICY_REVISION` has to move. A hand-updated content hash
    /// with the action missing from `Action::ALL` would otherwise look green.
    #[test]
    fn the_create_user_action_is_in_the_generated_forbid_source() {
        assert!(
            forbid_archived_writes_source().contains(r#"Pgs::Iam::Action::"CreateUser""#),
            "CreateUser is a write action, so it must appear in forbid-archived-writes"
        );
    }

    /// SMA-712: the three identity writes reach the generated forbid list, which is the reason
    /// `STARTER_POLICY_REVISION` moves to 4. `GetUser` is a read and must not be there.
    #[test]
    fn the_user_identity_writes_are_in_the_generated_forbid_source_and_get_user_is_not() {
        let src = forbid_archived_writes_source();
        for name in ["LinkExternalIdentity", "UnlinkExternalIdentity", "ChangeUserEmail"] {
            assert!(
                src.contains(&format!(r#"Pgs::Iam::Action::"{name}""#)),
                "{name} is a write, so it must appear in forbid-archived-writes"
            );
        }
        assert!(!src.contains(r#"Pgs::Iam::Action::"GetUser""#), "GetUser is a read and must not appear in forbid-archived-writes");
    }

    /// SMA-774: the three `Manage*` writes reach the generated forbid list. The reads do not.
    #[test]
    fn the_tool_policy_writes_are_in_the_generated_forbid_source_and_the_reads_are_not() {
        let src = forbid_archived_writes_source();
        for name in ["ManageToolCatalog", "ManageToolPolicies", "ManageToolPolicyFloor"] {
            assert!(
                src.contains(&format!(r#"Pgs::Iam::Action::"{name}""#)),
                "{name} is a write, so it must appear in forbid-archived-writes"
            );
        }
        for name in ["ReadToolCatalog", "ReadToolPolicies", "ReadToolPolicyFloor"] {
            assert!(
                !src.contains(&format!(r#"Pgs::Iam::Action::"{name}""#)),
                "{name} is a read and must not appear in forbid-archived-writes"
            );
        }
    }

    /// SMA-775: the settings write reaches the generated forbid list. The compiled read does not.
    #[test]
    fn the_settings_write_is_in_the_generated_forbid_source_and_the_compiled_read_is_not() {
        let src = forbid_archived_writes_source();
        assert!(src.contains(r#"Pgs::Iam::Action::"ManageToolPolicySettings""#), "ManageToolPolicySettings is a write");
        assert!(!src.contains(r#"Pgs::Iam::Action::"ReadCompiledToolPolicies""#), "ReadCompiledToolPolicies is a read");
    }

    /// SMA-781: the re-compile action is a non-restore write, so it reaches the generated forbid list.
    #[test]
    fn the_recompile_action_is_in_the_generated_forbid_source() {
        assert!(
            forbid_archived_writes_source().contains(r#"Pgs::Iam::Action::"ManageToolPolicyRecompile""#),
            "ManageToolPolicyRecompile is a write, so it must appear in forbid-archived-writes"
        );
    }

    /// SMA-775: `tool_policy_reader` is a Root-only role.
    #[test]
    fn tool_policy_reader_is_root_only() {
        assert_eq!(role("tool_policy_reader").unwrap().scope_kinds, vec![NodeKind::Root]);
    }

    /// `tool_policy_reader` holds exactly four actions. The MCP gateway: the gateway service role
    /// reads the MCP server registry with the compiled policies, so `GetCompiledToolPolicies`
    /// fills `mcp_servers` for it. `agent_host` also reads compiled policies, but a URL path can
    /// name a private system, so it does not get the registry. SMA-1179: the role also reads the
    /// usage export routes, with `ReadUsageExportRoutes`.
    #[test]
    fn tool_policy_reader_holds_its_four_actions() {
        assert_eq!(
            TOOL_POLICY_READER_ACTIONS,
            &[Action::ReadCompiledToolPolicies, Action::ReadMcpServers, Action::ReadModelRoutes, Action::ReadUsageExportRoutes]
        );
        assert!(template_source("tool_policy_reader").contains(r#"Pgs::Iam::Action::"ReadModelRoutes""#));
        assert!(!AGENT_HOST_ACTIONS.contains(&Action::ReadModelRoutes));
        assert!(template_source("tool_policy_reader").contains(r#"Pgs::Iam::Action::"ReadMcpServers""#));
        assert!(!AGENT_HOST_ACTIONS.contains(&Action::ReadMcpServers));
        assert!(!template_source("agent_host").contains("ReadMcpServers"));
    }

    /// SMA-994: a holder can replace a vendor key. So the action is on this Root-only role and on
    /// no other listed role. `platform_admin` has it through its every-action template.
    #[test]
    fn model_credential_resealer_is_root_only_and_holds_one_action() {
        assert_eq!(role("model_credential_resealer").unwrap().scope_kinds, vec![NodeKind::Root]);
        assert_eq!(MODEL_CREDENTIAL_RESEALER_ACTIONS, &[Action::ResealModelCredentials]);
        for r in system_roles() {
            if r.key == PLATFORM_ADMIN_KEY || r.key == "model_credential_resealer" {
                continue;
            }
            assert!(
                !template_source(&r.key).contains(r#"Pgs::Iam::Action::"ResealModelCredentials""#),
                "{} must not hold the reseal action",
                r.key
            );
        }
        assert!(forbid_archived_writes_source().contains(r#"Pgs::Iam::Action::"ResealModelCredentials""#));
    }

    /// SMA-1045: a holder can replace the credential of each external agent. So the action is on this
    /// Root-only role and on no other listed role. `platform_admin` has it through its every-action template.
    #[test]
    fn agent_credential_resealer_is_root_only_and_holds_one_action() {
        assert_eq!(role("agent_credential_resealer").unwrap().scope_kinds, vec![NodeKind::Root]);
        assert_eq!(AGENT_CREDENTIAL_RESEALER_ACTIONS, &[Action::ResealAgentCredentials]);
        for r in system_roles() {
            let holds = template_source(&r.key).contains(r#"Pgs::Iam::Action::"ResealAgentCredentials""#);
            assert_eq!(holds, r.key == "agent_credential_resealer", "{}", r.key);
        }
        assert!(forbid_archived_writes_source().contains(r#"Pgs::Iam::Action::"ResealAgentCredentials""#));
    }

    /// SMA-1179: a holder can replace the secret of a usage export target. So the action is on this
    /// Root-only role and on no other listed role.
    #[test]
    fn usage_export_resealer_is_root_only_and_holds_one_action() {
        assert_eq!(role("usage_export_resealer").unwrap().scope_kinds, vec![NodeKind::Root]);
        assert_eq!(USAGE_EXPORT_RESEALER_ACTIONS, &[Action::ResealUsageExportTargets]);
        for r in system_roles() {
            let holds = template_source(&r.key).contains(r#"Pgs::Iam::Action::"ResealUsageExportTargets""#);
            assert_eq!(holds, r.key == "usage_export_resealer", "{}", r.key);
        }
    }

    /// The three resealer roles are separate. Each one permits its own reseal action only.
    #[test]
    fn each_resealer_role_permits_only_its_own_action() {
        let uni = universe();
        let pairs = [
            ("model_credential_resealer", Action::ResealModelCredentials),
            ("agent_credential_resealer", Action::ResealAgentCredentials),
            ("usage_export_resealer", Action::ResealUsageExportTargets),
        ];
        let mut allowed = 0;
        for (i, (role_key, own)) in pairs.iter().enumerate() {
            let grants = vec![grant(1200 + i as u128, &uni.principal, role_key, GrantScope::Root)];
            let compiled = PolicyEngine::compile(&starter_policies(), &grants).expect("compile");
            for (_, action) in pairs {
                let req = AccessRequest {
                    principal: uni.principal.clone(),
                    action,
                    resource: root_prn(),
                    context: RequestContext::default(),
                };
                let decision = PolicyEngine::decide(&compiled.policy_set, &uni.slice, &req);
                let expect = if action == *own { Effect::Allow } else { Effect::Deny };
                assert_eq!(decision.effect, expect, "{role_key} {}", action.as_wire());
                allowed += usize::from(decision.effect == Effect::Allow);
            }
        }
        assert_eq!(allowed, 3);
    }

    /// SMA-1179: the exact set of roles that holds each usage export action. The decision of the
    /// engine answers, so `platform_admin` is in each set through its every-action template.
    #[test]
    fn each_usage_export_action_has_exactly_its_roles() {
        let uni = universe();
        let table: [(Action, &[&str]); 3] = [
            (Action::ManageUsageExport, &["org_admin", "platform_admin"]),
            (Action::ReadUsageExportRoutes, &["platform_admin", "tool_policy_reader"]),
            (Action::ResealUsageExportTargets, &["platform_admin", "usage_export_resealer"]),
        ];
        for (action, want) in table {
            let mut holders = Vec::new();
            for (i, role) in system_roles().into_iter().enumerate() {
                let grants = vec![grant(1300 + i as u128, &uni.principal, &role.key, GrantScope::Root)];
                let compiled = PolicyEngine::compile(&starter_policies(), &grants).expect("compile");
                let req = AccessRequest {
                    principal: uni.principal.clone(),
                    action,
                    resource: root_prn(),
                    context: RequestContext::default(),
                };
                if PolicyEngine::decide(&compiled.policy_set, &uni.slice, &req).effect == Effect::Allow {
                    holders.push(role.key);
                }
            }
            holders.sort_unstable();
            assert_eq!(holders, want, "{}", action.as_wire());
        }
    }

    #[test]
    fn only_org_admin_manages_the_usage_export() {
        for r in system_roles() {
            if r.key == PLATFORM_ADMIN_KEY {
                continue;
            }
            let holds = template_source(&r.key).contains(r#"Pgs::Iam::Action::"ManageUsageExport""#);
            assert_eq!(holds, r.key == "org_admin", "{}", r.key);
        }
    }

    #[test]
    fn forbid_archived_writes_covers_the_usage_export_writes_and_not_the_read() {
        let src = forbid_archived_writes_source();
        assert!(src.contains(r#"Pgs::Iam::Action::"ManageUsageExport""#));
        assert!(src.contains(r#"Pgs::Iam::Action::"ResealUsageExportTargets""#));
        assert!(!src.contains(r#"Pgs::Iam::Action::"ReadUsageExportRoutes""#), "a read is not forbidden");
    }

    /// SMA-787: `agent_event_writer` is an Organization-only role. A team grant must not exist.
    #[test]
    fn agent_event_writer_is_organization_only() {
        assert_eq!(role("agent_event_writer").unwrap().scope_kinds, vec![NodeKind::Organization]);
    }

    /// SMA-793: `agent_host` is an Organization-only role.
    #[test]
    fn agent_host_is_organization_only() {
        assert_eq!(role("agent_host").unwrap().scope_kinds, vec![NodeKind::Organization]);
    }

    /// SMA-793: `agent_host` holds exactly the three actions of the decision path, and no other.
    #[test]
    fn agent_host_holds_exactly_the_three_actions() {
        let src = template_source("agent_host");
        let mut held: Vec<&str> = Action::ALL
            .iter()
            .filter(|a| src.contains(&format!(r#"Pgs::Iam::Action::"{}""#, a.as_wire())))
            .map(Action::as_wire)
            .collect();
        held.sort_unstable();
        assert_eq!(held, vec!["CheckAgentPrincipals", "ReadCompiledToolPolicies", "ScreenToolCalls"]);
        for a in [Action::CheckAgentPrincipals, Action::ScreenToolCalls] {
            assert!(!template_source("org_admin").contains(a.as_wire()), "org_admin must not hold {}", a.as_wire());
        }
    }

    /// SMA-852: `agent_admin` is an Organization-only role.
    #[test]
    fn agent_admin_is_organization_only() {
        assert_eq!(role("agent_admin").unwrap().scope_kinds, vec![NodeKind::Organization]);
    }

    /// SMA-1039: the roles of the external agents hold exactly their actions, at one scope kind. No
    /// other listed role holds an action of the gateway link.
    #[test]
    fn the_external_agent_roles_hold_exactly_their_actions() {
        assert_eq!(role("external_agent_registrar").unwrap().scope_kinds, vec![NodeKind::Organization]);
        assert_eq!(EXTERNAL_AGENT_REGISTRAR_ACTIONS, &[Action::ManageExternalAgents]);
        assert_eq!(role("agent_gateway").unwrap().scope_kinds, vec![NodeKind::Root]);
        assert_eq!(AGENT_GATEWAY_ACTIONS, &[Action::ReadAgentRoutes, Action::ReportAgentObservations]);
        for r in system_roles() {
            let src = template_source(&r.key);
            let holds = |a: Action| src.contains(&format!(r#"Pgs::Iam::Action::"{}""#, a.as_wire()));
            assert_eq!(holds(Action::ReadAgentRoutes), r.key == "agent_gateway", "{}", r.key);
            assert_eq!(holds(Action::ReportAgentObservations), r.key == "agent_gateway", "{}", r.key);
            assert_eq!(holds(Action::ManageExternalAgents), ["agent_admin", "external_agent_registrar"].contains(&r.key.as_str()), "{}", r.key);
        }
        let forbid = forbid_archived_writes_source();
        assert!(forbid.contains(r#"Pgs::Iam::Action::"ManageExternalAgents""#));
        assert!(forbid.contains(r#"Pgs::Iam::Action::"ReportAgentObservations""#));
        assert!(!forbid.contains(r#"Pgs::Iam::Action::"ReadAgentRoutes""#), "a read is not forbidden");
    }

    /// The slice of one agent, as the loader makes it: the agent, its organization, `Root` and the
    /// principal. IAM stores no agent, so the parent comes from the organization in the PRN.
    fn agent_slice(agent: &AgentId, principal: &Prn, status: &str) -> EntitySlice {
        let org = OrganizationId::from_uuid(agent.org_uuid());
        let mut slice = universe().slice;
        slice.entities.retain(|e| e.uid == root_tuple());
        slice.entities.push(node_entity(org.prn(), root_tuple(), status));
        slice.entities.push(node_entity(agent.prn(), cedar_tuple(org.prn()), status));
        slice.entities.push(SliceEntity {
            uid: cedar_tuple(principal),
            parents: vec![],
            attrs: BTreeMap::from([
                ("kind".to_string(), ContextValue::Str("user".to_string())),
                ("status".to_string(), ContextValue::Str("active".to_string())),
            ]),
        });
        slice
    }

    fn decide_agent(role_key: &str, scope: GrantScope, action: Action, agent: &AgentId, status: &str, context: &[(&str, &str)]) -> Decision {
        let principal = principal_prn(100);
        let compiled = PolicyEngine::compile(&starter_policies(), &[grant(1, &principal, role_key, scope)]).expect("compile");
        let req = AccessRequest {
            principal: principal.clone(),
            action,
            resource: agent.prn().clone(),
            context: RequestContext(context.iter().map(|(k, v)| ((*k).to_string(), ContextValue::Str((*v).to_string()))).collect()),
        };
        PolicyEngine::decide(&compiled.policy_set, &agent_slice(agent, &principal, status), &req)
    }

    fn org_scope(n: u128) -> GrantScope {
        GrantScope::Node(TenancyNodeRef::Organization(OrganizationId::from_uuid(u(n))))
    }

    /// SMA-1073: the role templates (`resource in ?resource`) permit an agent, whose parent IAM does
    /// not store, at the agent itself and at each scope above it, and nowhere else.
    #[test]
    fn agent_user_permits_an_agent_at_its_own_scope_and_at_its_organization_only() {
        let a = AgentId::from_parts(u(1), u(500));
        let b = AgentId::from_parts(u(1), u(501));
        // The agent of organization 2 has the UUID of agent `a`.
        let same_uuid_other_org = AgentId::from_parts(u(2), u(500));
        let interactive = [("entry_path", "interactive")];
        let invoke = |scope: GrantScope, agent: &AgentId| decide_agent("agent_user", scope, Action::InvokeAgent, agent, "active", &interactive);

        assert_eq!(invoke(GrantScope::Agent(a.clone()), &a).effect, Effect::Allow, "agent A, grant at A");
        assert_eq!(invoke(GrantScope::Agent(a.clone()), &b).effect, Effect::Deny, "agent B, grant at A");
        assert_eq!(invoke(GrantScope::Agent(a.clone()), &same_uuid_other_org).effect, Effect::Deny, "the same UUID in a different org");
        assert_eq!(invoke(org_scope(1), &a).effect, Effect::Allow, "agent A, grant at the org");
        assert_eq!(invoke(org_scope(1), &b).effect, Effect::Allow, "agent B, grant at the org");
        assert_eq!(invoke(org_scope(1), &same_uuid_other_org).effect, Effect::Deny, "a grant at org 1, an agent of org 2");
        // A denial is a normal denial, not an evaluation error.
        assert_eq!(invoke(GrantScope::Agent(a), &b).determining_policies, vec![crate::authz::engine::DEFAULT_DENY_MARKER.to_string()]);
    }

    /// The service refuses these grants. If one is in the database, it permits no agent.
    #[test]
    fn an_agent_user_grant_at_a_team_or_a_project_permits_no_agent() {
        let a = AgentId::from_parts(u(1), u(500));
        // The team and the project have the UUID of the agent.
        for scope in [
            GrantScope::Node(TenancyNodeRef::Team(TeamId::from_parts(u(1), u(500)))),
            GrantScope::Node(TenancyNodeRef::Project(ProjectId::from_parts(u(1), u(500)))),
        ] {
            assert_eq!(decide_agent("agent_user", scope, Action::InvokeAgent, &a, "active", &[]).effect, Effect::Deny);
        }
    }

    #[test]
    fn an_agent_of_an_archived_organization_is_not_callable() {
        let a = AgentId::from_parts(u(1), u(500));
        for (role_key, scope) in [("agent_user", GrantScope::Agent(a.clone())), ("agent_user", org_scope(1)), ("platform_admin", GrantScope::Root)] {
            let d = decide_agent(role_key, scope, Action::InvokeAgent, &a, "archived", &[]);
            assert_eq!(d.effect, Effect::Deny, "{role_key}");
            assert_eq!(d.determining_policies, vec![FORBID_ARCHIVED_WRITES_ID.to_string()], "{role_key}");
        }
    }

    /// `InvokeAgent` has a declared context. A declared key gives a decision. An unknown key does not
    /// pass the schema, so the request is denied.
    #[test]
    fn the_context_of_invoke_agent_gives_a_decision() {
        let a = AgentId::from_parts(u(1), u(500));
        let decide = |context: &[(&str, &str)]| decide_agent("agent_user", GrantScope::Agent(a.clone()), Action::InvokeAgent, &a, "active", context);
        assert_eq!(decide(&[]).effect, Effect::Allow);
        assert_eq!(decide(&[("entry_path", "interactive")]).effect, Effect::Allow);
        assert_eq!(decide(&[("entry_path", "agent_call"), ("attended", "true"), ("via_agent", "x")]).effect, Effect::Allow);
        assert_eq!(decide(&[("unknown", "x")]).effect, Effect::Deny);
    }

    /// Each system role on `InvokeAgent`, at each scope kind that the role permits. Only `agent_user`
    /// and `platform_admin` can call an agent.
    #[test]
    fn only_agent_user_and_platform_admin_can_invoke_an_agent() {
        let a = AgentId::from_parts(u(1), u(500));
        for r in system_roles() {
            for kind in &r.scope_kinds {
                let scope = match kind {
                    NodeKind::Root => GrantScope::Root,
                    NodeKind::Organization => org_scope(1),
                    NodeKind::Team => GrantScope::Node(TenancyNodeRef::Team(TeamId::from_parts(u(1), u(10)))),
                    NodeKind::Project => GrantScope::Node(TenancyNodeRef::Project(ProjectId::from_parts(u(1), u(20)))),
                    NodeKind::Agent => GrantScope::Agent(a.clone()),
                };
                let expected = if ["agent_user", "platform_admin"].contains(&r.key.as_str()) {
                    Effect::Allow
                } else {
                    Effect::Deny
                };
                assert_eq!(decide_agent(&r.key, scope, Action::InvokeAgent, &a, "active", &[]).effect, expected, "{} at {kind:?}", r.key);
            }
        }
    }

    /// The holder of `GrantRole` at the organization can manage the grants of each agent of it.
    /// `agent_user`, `agent_admin` and `external_agent_registrar` cannot give access to an agent.
    #[test]
    fn the_grant_actions_apply_to_an_agent_through_its_organization() {
        let a = AgentId::from_parts(u(1), u(500));
        let of_org_2 = AgentId::from_parts(u(2), u(500));
        for action in [Action::GrantRole, Action::RevokeRole, Action::ListRoleGrants] {
            assert_eq!(decide_agent("platform_admin", GrantScope::Root, action, &a, "active", &[]).effect, Effect::Allow);
            assert_eq!(decide_agent("org_admin", org_scope(1), action, &a, "active", &[]).effect, Effect::Allow);
            assert_eq!(decide_agent("org_admin", org_scope(1), action, &of_org_2, "active", &[]).effect, Effect::Deny);
            for role_key in ["org_member", "agent_user", "agent_admin", "external_agent_registrar"] {
                assert_eq!(decide_agent(role_key, org_scope(1), action, &a, "active", &[]).effect, Effect::Deny, "{role_key}");
            }
            assert_eq!(decide_agent("agent_user", GrantScope::Agent(a.clone()), action, &a, "active", &[]).effect, Effect::Deny);
        }
    }

    /// Only four actions apply to an agent. Each other action is denied, also for `platform_admin`.
    #[test]
    fn no_other_action_applies_to_an_agent() {
        let a = AgentId::from_parts(u(1), u(500));
        for action in Action::ALL {
            let expected = if [Action::InvokeAgent, Action::GrantRole, Action::RevokeRole, Action::ListRoleGrants].contains(action) {
                Effect::Allow
            } else {
                Effect::Deny
            };
            assert_eq!(decide_agent("platform_admin", GrantScope::Root, *action, &a, "active", &[]).effect, expected, "{}", action.as_wire());
        }
    }

    /// Only a role that holds an action on an agent can have the scope of an agent. `agent_user` holds
    /// one action, at an organization or at an agent.
    #[test]
    fn only_agent_user_can_have_the_scope_of_an_agent() {
        assert_eq!(AGENT_USER_ACTIONS, &[Action::InvokeAgent]);
        assert_eq!(role("agent_user").unwrap().scope_kinds, vec![NodeKind::Organization, NodeKind::Agent]);
        for r in system_roles() {
            assert_eq!(r.scope_kinds.contains(&NodeKind::Agent), r.key == "agent_user", "{}", r.key);
            assert_eq!(template_source(&r.key).contains(r#"Pgs::Iam::Action::"InvokeAgent""#), r.key == "agent_user", "{}", r.key);
        }
        assert!(forbid_archived_writes_source().contains(r#"Pgs::Iam::Action::"InvokeAgent""#));
    }
}
