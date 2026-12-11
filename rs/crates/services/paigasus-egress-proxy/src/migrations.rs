// SPDX-License-Identifier: Apache-2.0

//! The wait for the agent-host migration that the vault needs (spec §7.1).

use std::time::Duration;

use paigasus_egress_core::control::REQUIRED_MIGRATION;
use sea_orm::{ConnectionTrait as _, DatabaseBackend, DatabaseConnection, Statement};

/// Return when `agent_host_migrations` holds the row of `REQUIRED_MIGRATION`. A query error (the
/// table does not exist yet, or the database is down) counts as "not yet".
pub async fn wait_for_migrations(db: &DatabaseConnection, poll: Duration) {
    let mut logged = false;
    loop {
        if migration_applied(db).await {
            tracing::info!(migration = REQUIRED_MIGRATION, "the agent-host migration is applied");
            return;
        }
        if !logged {
            tracing::info!(migration = REQUIRED_MIGRATION, "waiting for the agent-host migration");
            logged = true;
        }
        tokio::time::sleep(poll).await;
    }
}

async fn migration_applied(db: &DatabaseConnection) -> bool {
    let stmt = Statement::from_sql_and_values(DatabaseBackend::Postgres, "SELECT 1 FROM agent_host_migrations WHERE version = $1", [REQUIRED_MIGRATION.into()]);
    matches!(db.query_one_raw(stmt).await, Ok(Some(_)))
}
