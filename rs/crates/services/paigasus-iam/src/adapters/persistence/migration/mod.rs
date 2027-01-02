// SPDX-License-Identifier: Apache-2.0

use sea_orm_migration::prelude::*;

mod m0001_create_principal_and_user;
mod m0002_create_tenancy;
mod m0003_create_external_identity;
mod m0004_create_authz;
mod m0005_create_service_accounts_and_api_keys;
mod m0006_create_audit_log;
mod m0007_create_event_outbox;
pub mod m0008_partition_audit_log;
mod m0009_outbox_dead_letter_columns;
mod m0010_policy_reconcile_columns;
mod m0011_audit_stamp_columns;
mod m0012_role_grant_scope_index;
mod m0013_create_tool_policies;
mod m0014_create_tool_policy_settings;
pub mod m0015_tool_policy_held_versions;
mod m0016_tool_policy_webhooks;
mod m0017_audit_log_allowed;
mod m0018_tool_policy_judge;
mod m0019_agent_policy_set;
mod m0020_mcp_server;
mod m0021_tool_grants;
mod m0022_invitation;
mod m0023_invitation_link;
mod m0024_model_registry;
mod m0025_model_grant_grantee_idx;
mod m0026_model_api_support;
mod m0027_role_grant_agent_scope;
mod m0028_model_ask_stream_usage;
mod m0029_usage_export_target;

pub struct Migrator;

#[async_trait::async_trait]
impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![
            Box::new(m0001_create_principal_and_user::Migration),
            Box::new(m0002_create_tenancy::Migration),
            Box::new(m0003_create_external_identity::Migration),
            Box::new(m0004_create_authz::Migration),
            Box::new(m0005_create_service_accounts_and_api_keys::Migration),
            Box::new(m0006_create_audit_log::Migration),
            Box::new(m0007_create_event_outbox::Migration),
            Box::new(m0008_partition_audit_log::Migration),
            Box::new(m0009_outbox_dead_letter_columns::Migration),
            Box::new(m0010_policy_reconcile_columns::Migration),
            Box::new(m0011_audit_stamp_columns::Migration),
            Box::new(m0012_role_grant_scope_index::Migration),
            Box::new(m0013_create_tool_policies::Migration),
            Box::new(m0014_create_tool_policy_settings::Migration),
            Box::new(m0015_tool_policy_held_versions::Migration),
            Box::new(m0016_tool_policy_webhooks::Migration),
            Box::new(m0017_audit_log_allowed::Migration),
            Box::new(m0018_tool_policy_judge::Migration),
            Box::new(m0019_agent_policy_set::Migration),
            Box::new(m0020_mcp_server::Migration),
            Box::new(m0021_tool_grants::Migration),
            Box::new(m0022_invitation::Migration),
            Box::new(m0023_invitation_link::Migration),
            Box::new(m0024_model_registry::Migration),
            Box::new(m0025_model_grant_grantee_idx::Migration),
            Box::new(m0026_model_api_support::Migration),
            Box::new(m0027_role_grant_agent_scope::Migration),
            Box::new(m0028_model_ask_stream_usage::Migration),
            Box::new(m0029_usage_export_target::Migration),
        ]
    }
}
