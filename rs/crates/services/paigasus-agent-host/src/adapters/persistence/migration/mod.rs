// SPDX-License-Identifier: Apache-2.0

use sea_orm_migration::prelude::*;

mod m0001_create_inbox;
mod m0002_create_memory;
mod m0003_create_inbox_event_tables;
mod m0004_create_timer;
mod m0005_create_session_event;
mod m0006_create_agent;
mod m0007_add_context_policy;
mod m0008_add_compaction;
mod m0009_create_outbox;
mod m0010_add_outbox_sending_index;
mod m0011_add_lease_release_flags;
mod m0012_create_credential;
mod m0013_create_pending_tool_call;
mod m0014_add_replay;
mod m0015_add_timer_paused;
mod m0016_create_external_agent;
mod m0017_add_agent_credential;
mod m0018_add_agent_probe_work;
mod m0019_create_agent_route_feed;
mod m0020_add_agent_framework;
mod m0021_add_agent_detection_work;

/// The migration bookkeeping table. It differs from the default so that the agent host does not
/// share state with another service on the same server.
pub const MIGRATION_TABLE: &str = "agent_host_migrations";

pub struct Migrator;

#[async_trait::async_trait]
impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![
            Box::new(m0001_create_inbox::Migration),
            Box::new(m0002_create_memory::Migration),
            Box::new(m0003_create_inbox_event_tables::Migration),
            Box::new(m0004_create_timer::Migration),
            Box::new(m0005_create_session_event::Migration),
            Box::new(m0006_create_agent::Migration),
            Box::new(m0007_add_context_policy::Migration),
            Box::new(m0008_add_compaction::Migration),
            Box::new(m0009_create_outbox::Migration),
            Box::new(m0010_add_outbox_sending_index::Migration),
            Box::new(m0011_add_lease_release_flags::Migration),
            Box::new(m0012_create_credential::Migration),
            Box::new(m0013_create_pending_tool_call::Migration),
            Box::new(m0014_add_replay::Migration),
            Box::new(m0015_add_timer_paused::Migration),
            Box::new(m0016_create_external_agent::Migration),
            Box::new(m0017_add_agent_credential::Migration),
            Box::new(m0018_add_agent_probe_work::Migration),
            Box::new(m0019_create_agent_route_feed::Migration),
            Box::new(m0020_add_agent_framework::Migration),
            Box::new(m0021_add_agent_detection_work::Migration),
        ]
    }

    fn migration_table_name() -> DynIden {
        Alias::new(MIGRATION_TABLE).into_iden()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_migrator_uses_its_own_table() {
        let name = Migrator::migration_table_name();
        assert_eq!(name.to_string(), MIGRATION_TABLE);
        assert_ne!(MIGRATION_TABLE, "seaql_migrations");
    }

    /// The egress-proxy sidecar starts only when `REQUIRED_MIGRATION` is applied. That name must
    /// be the LAST migration: the sidecar reads every column that the tip adds.
    #[test]
    fn the_sidecar_waits_for_the_last_migration() {
        let last = Migrator::migrations().last().map(|m| m.name().to_owned());
        assert_eq!(last.as_deref(), Some(paigasus_egress_core::control::REQUIRED_MIGRATION));
    }
}
