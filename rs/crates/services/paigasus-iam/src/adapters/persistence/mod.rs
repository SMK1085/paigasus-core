// SPDX-License-Identifier: Apache-2.0

//! Postgres persistence adapter: entities, migrations, and the repository impls.

pub mod db_ping;
pub mod entities;
mod list_order;
pub mod migration;
pub mod migration_lock;
pub mod pg_agent_policies;
pub mod pg_api_keys;
pub mod pg_audit_log;
pub mod pg_dead_letters;
pub mod pg_entity_slice;
pub mod pg_external_identities;
pub mod pg_identity_links;
pub mod pg_invitations;
pub mod pg_mcp_servers;
pub mod pg_memberships;
pub mod pg_model_registry;
pub mod pg_organizations;
pub mod pg_outbox;
pub mod pg_outbox_listener;
pub mod pg_outbox_maintainer;
pub mod pg_partition_maintainer;
pub mod pg_platform_access;
pub mod pg_policies;
pub mod pg_projects;
pub mod pg_recompile_lock;
pub mod pg_repository;
pub mod pg_role_grants;
pub mod pg_service_accounts;
pub mod pg_system_roles;
pub mod pg_system_row_retirer;
pub mod pg_teams;
pub mod pg_tool_grants;
pub mod pg_tool_policies;
pub mod pg_usage_export;
pub mod pg_user_directory;
pub mod uow;

pub use db_ping::{PgDatabasePing, ping_database};
pub use migration::Migrator;
pub use migration_lock::{MigrationLockError, MigrationLockOutcome, migrate_under_lock};
pub use pg_agent_policies::PgAgentPolicyRepository;
pub use pg_api_keys::PgApiKeyRepository;
pub use pg_audit_log::PgAuditLog;
pub use pg_dead_letters::PgDeadLetters;
pub use pg_entity_slice::PgEntitySliceLoader;
pub use pg_external_identities::PgExternalIdentityRepository;
pub use pg_identity_links::PgIdentityLinkStore;
pub use pg_invitations::PgInvitationStore;
pub use pg_mcp_servers::PgMcpServerRepository;
pub use pg_memberships::PgMembershipRepository;
pub use pg_model_registry::PgModelRegistryRepository;
pub use pg_organizations::PgOrganizationRepository;
pub use pg_outbox::PgOutbox;
pub use pg_outbox_listener::PgOutboxListener;
pub use pg_outbox_maintainer::{OutboxRetentionPolicy, PgOutboxMaintainer, SweepReport};
pub use pg_partition_maintainer::{PgPartitionMaintainer, RetentionPolicy};
pub use pg_platform_access::PgPlatformAccessGuard;
pub use pg_policies::PgPolicyStore;
pub use pg_projects::PgProjectRepository;
pub use pg_recompile_lock::{PgRecompileLock, TOOL_POLICY_RECOMPILE_LOCK_KEY};
pub use pg_repository::PgPrincipalRepository;
pub use pg_role_grants::PgRoleGrantStore;
pub use pg_service_accounts::PgServiceAccountRepository;
pub use pg_system_roles::PgSystemRoleReconciler;
pub use pg_system_row_retirer::PgSystemRowRetirer;
pub use pg_teams::PgTeamRepository;
pub use pg_tool_grants::PgToolGrants;
pub use pg_tool_policies::PgToolPolicies;
pub use pg_usage_export::PgUsageExportRepository;
pub use pg_user_directory::PgUserDirectory;
pub use uow::{SeaOrmSavepoint, SeaOrmTransaction, SeaOrmUnitOfWork};

use paigasus_iam_core::{ConflictKind, RepositoryError};
use sea_orm::{DbErr, SqlErr};

/// Maps a SeaORM backend error into the core's `RepositoryError`: a uniqueness violation is
/// attributed to a `ConflictKind` by constraint name (D7), a foreign-key violation means the
/// referenced parent row is gone (`NotFound`), anything else is an opaque `Backend` error.
/// Shared by every Postgres repository adapter under this module.
pub(crate) fn map_err(e: DbErr) -> RepositoryError {
    match e.sql_err() {
        Some(SqlErr::UniqueConstraintViolation(msg)) => RepositoryError::Conflict(conflict_kind(&msg)),
        Some(SqlErr::ForeignKeyConstraintViolation(_)) => RepositoryError::NotFound,
        _ => RepositoryError::Backend(Box::new(e)),
    }
}

/// D7: attribute conflicts by constraint name only; never surface PG text (e.g. the raw
/// message embeds `DETAIL: Key (email)=(...)` — PII).
pub(crate) fn conflict_kind(msg: &str) -> ConflictKind {
    const SLUG: [&str; 3] = ["uq_organization_slug", "uq_team_org_slug", "uq_project_team_slug"];
    const SERVICE_ACCOUNT_NAME: [&str; 3] = ["uq_service_account_org_name", "uq_service_account_team_name", "uq_service_account_project_name"];
    if SLUG.iter().any(|c| msg.contains(c)) {
        ConflictKind::SlugTaken
    } else if SERVICE_ACCOUNT_NAME.iter().any(|c| msg.contains(c)) {
        ConflictKind::ServiceAccountNameTaken
    } else if msg.contains("uq_membership_") {
        ConflictKind::DuplicateMembership
    } else if msg.contains("uq_invitation_") {
        ConflictKind::InvitationExists
    } else if msg.contains("user_email_key") {
        ConflictKind::EmailTaken
    } else if msg.contains("uq_external_identity_issuer_subject") {
        ConflictKind::ExternalIdentityExists
    } else if msg.contains("uq_api_key_hash") {
        ConflictKind::ApiKeyHashCollision
    } else {
        ConflictKind::Other // includes uq_*_prn: a UUIDv7 collision is an internal error
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Fast, Docker-independent coverage of the constraint-name -> ConflictKind mapping; the
    // round-trip tests (tests/roundtrip.rs, tests/tenancy_orgs.rs) additionally prove it
    // end-to-end against real Postgres, but only run when Docker is available.
    #[test]
    fn conflict_kind_maps_constraint_names() {
        assert_eq!(conflict_kind("uq_organization_slug"), ConflictKind::SlugTaken);
        assert_eq!(conflict_kind("uq_team_org_slug"), ConflictKind::SlugTaken);
        assert_eq!(conflict_kind("uq_project_team_slug"), ConflictKind::SlugTaken);
        assert_eq!(conflict_kind("uq_service_account_org_name"), ConflictKind::ServiceAccountNameTaken);
        assert_eq!(conflict_kind("uq_service_account_team_name"), ConflictKind::ServiceAccountNameTaken);
        assert_eq!(conflict_kind("uq_service_account_project_name"), ConflictKind::ServiceAccountNameTaken);
        assert_eq!(conflict_kind("uq_membership_principal_node"), ConflictKind::DuplicateMembership);
        assert_eq!(conflict_kind("uq_invitation_org"), ConflictKind::InvitationExists);
        assert_eq!(conflict_kind("uq_invitation_team"), ConflictKind::InvitationExists);
        assert_eq!(conflict_kind("uq_invitation_project"), ConflictKind::InvitationExists);
        assert_eq!(conflict_kind("user_email_key"), ConflictKind::EmailTaken);
        assert_eq!(conflict_kind("uq_external_identity_issuer_subject"), ConflictKind::ExternalIdentityExists);
        assert_eq!(conflict_kind("uq_api_key_hash"), ConflictKind::ApiKeyHashCollision);
        assert_eq!(conflict_kind("uq_organization_prn"), ConflictKind::Other);
        assert_eq!(conflict_kind("some other constraint"), ConflictKind::Other);
    }

    /// sea-orm has no aws-lc runtime feature. The direct `sqlx` line in Cargo.toml turns on
    /// `tls-rustls-aws-lc-rs`. Without it, `PgSslMode::Prefer` connects in plaintext (SMA-912 G6).
    #[test]
    fn sqlx_is_built_with_tls() {
        assert!(sqlx_core::net::tls::available(), "sqlx has no TLS: the direct sqlx line in Cargo.toml is missing its TLS feature");
    }
}
