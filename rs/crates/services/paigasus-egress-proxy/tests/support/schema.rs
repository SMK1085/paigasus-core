// SPDX-License-Identifier: Apache-2.0

//! SQL seed helpers for the agent-host schema. Each helper writes the minimum that a table needs.

use std::sync::atomic::{AtomicU64, Ordering};

use sea_orm::{ConnectionTrait as _, DatabaseBackend, DatabaseConnection, Statement, Value};
use uuid::Uuid;

/// The ids of a seeded run.
#[derive(Debug, Clone, Copy)]
pub struct Seed {
    pub org: Uuid,
    pub principal: Uuid,
    pub agent: Uuid,
    pub inbox: Uuid,
    pub thread: Uuid,
    pub run: Uuid,
}

async fn exec(db: &DatabaseConnection, sql: &str, values: impl IntoIterator<Item = Value>) {
    db.execute_raw(Statement::from_sql_and_values(DatabaseBackend::Postgres, sql, values))
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
}

/// The next run id of this process. Each seeded run gets its own id, so the tests of one process
/// (`cargo test` runs them on threads of one process) do not share the denied-line limit of
/// `audit.rs`, which counts per run.
static NEXT_RUN: AtomicU64 = AtomicU64::new(0);

/// An agent, an inbox, a thread, a lease and a run. The lease holds `holder` and `token`, and
/// expires `lease_secs` from now (negative: expired). The run has `status` and `run_token`, and
/// an id that no other run of this process has.
pub async fn seed_run(db: &DatabaseConnection, egress_domains: &[&str], holder: &str, token: i64, lease_secs: i64, status: &str, run_token: i64) -> Seed {
    let s = Seed {
        org: Uuid::from_u128(1),
        principal: Uuid::from_u128(2),
        agent: Uuid::from_u128(3),
        inbox: Uuid::from_u128(4),
        thread: Uuid::from_u128(5),
        run: Uuid::from_u128(0x6000 + u128::from(NEXT_RUN.fetch_add(1, Ordering::Relaxed))),
    };
    let domains: Vec<String> = egress_domains.iter().map(|d| (*d).to_owned()).collect();
    exec(
        db,
        "INSERT INTO agent (id, org_id, name, model, instructions, egress_domains) VALUES ($1, $2, 'a', 'm', 'i', $3)",
        [s.agent.into(), s.org.into(), domains.into()],
    )
    .await;
    exec(
        db,
        "INSERT INTO inbox (id, org_id, agent_id, principal_id) VALUES ($1, $2, $3, $4)",
        [s.inbox.into(), s.org.into(), s.agent.into(), s.principal.into()],
    )
    .await;
    exec(db, "INSERT INTO thread (id, inbox_id) VALUES ($1, $2)", [s.thread.into(), s.inbox.into()]).await;
    exec(
        db,
        "INSERT INTO inbox_lease (inbox_id, holder, token, expires_at) VALUES ($1, $2, $3, clock_timestamp() + make_interval(secs => $4::double precision))",
        [s.inbox.into(), holder.into(), token.into(), (lease_secs as f64).into()],
    )
    .await;
    exec(
        db,
        "INSERT INTO run (id, inbox_id, thread_id, lease_token, status) VALUES ($1, $2, $3, $4, $5)",
        [s.run.into(), s.inbox.into(), s.thread.into(), run_token.into(), status.into()],
    )
    .await;
    s
}

/// A credential row. `sealed` is a fixed blob: the store reads it back unchanged.
pub async fn seed_credential(db: &DatabaseConnection, id: u128, (org, principal): (Uuid, Uuid), name: &str, generation: i64, state: &str, hosts: &[&str]) {
    let hosts: Vec<String> = hosts.iter().map(|h| (*h).to_owned()).collect();
    exec(
        db,
        "INSERT INTO credential (id, org_id, principal_id, name, kind, generation, hosts, allow_wildcard, state, sealed, key_id, created_by, updated_by) \
         VALUES ($1, $2, $3, $4, 'static_header', $5, $6, false, $7, $8, 'kid', 'seed', 'seed')",
        [
            Uuid::from_u128(id).into(),
            org.into(),
            principal.into(),
            name.into(),
            generation.into(),
            hosts.into(),
            state.into(),
            vec![1u8, 2, 3].into(),
        ],
    )
    .await;
}

/// The state and `updated_by` of a credential row.
pub async fn credential_state(db: &DatabaseConnection, id: u128) -> (String, String) {
    let row = db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT state, updated_by FROM credential WHERE id = $1",
            [Uuid::from_u128(id).into()],
        ))
        .await
        .expect("query")
        .expect("row");
    (row.try_get("", "state").expect("state"), row.try_get("", "updated_by").expect("updated_by"))
}

/// A credential row with a real sealed blob and its key id.
#[allow(clippy::too_many_arguments, reason = "one argument per column of the seed")]
pub async fn seed_sealed_credential(db: &DatabaseConnection, id: Uuid, (org, principal): (Uuid, Uuid), name: &str, generation: i64, state: &str, hosts: &[&str], (key_id, sealed): (&str, &[u8])) {
    let hosts: Vec<String> = hosts.iter().map(|h| (*h).to_owned()).collect();
    exec(
        db,
        "INSERT INTO credential (id, org_id, principal_id, name, kind, generation, hosts, allow_wildcard, state, sealed, key_id, created_by, updated_by) \
         VALUES ($1, $2, $3, $4, 'static_header', $5, $6, false, $7, $8, $9, 'seed', 'seed')",
        [
            id.into(),
            org.into(),
            principal.into(),
            name.into(),
            generation.into(),
            hosts.into(),
            state.into(),
            sealed.to_vec().into(),
            key_id.into(),
        ],
    )
    .await;
}

/// Replace the sealed blob of a credential as the management API does: a new blob, key id,
/// display hosts and generation in one statement.
pub async fn reseal_credential(db: &DatabaseConnection, id: Uuid, generation: i64, hosts: &[&str], (key_id, sealed): (&str, &[u8])) {
    let hosts: Vec<String> = hosts.iter().map(|h| (*h).to_owned()).collect();
    exec(
        db,
        "UPDATE credential SET generation = $2, hosts = $3, key_id = $4, sealed = $5, updated_at = now(), updated_by = 'api' WHERE id = $1",
        [id.into(), generation.into(), hosts.into(), key_id.into(), sealed.to_vec().into()],
    )
    .await;
}

/// Run one SQL statement with no parameter.
pub async fn sql(db: &DatabaseConnection, statement: &str) {
    exec(db, statement, []).await;
}
