// SPDX-License-Identifier: Apache-2.0

//! Helpers for the tests of the external agents (SMA-1039).

use paigasus_agent_host::adapters::persistence::external_agents::PgExternalAgentRegistry;
use paigasus_agent_host_core::external_agent::{ChangeAuthor, ChangeCredential, ExternalAgentFields, ExternalAgentProtocol, ExternalAgentRecord, SealedBlob};
use paigasus_agent_host_core::ids::{AgentId, PrincipalId};
use paigasus_agent_host_core::ports::ExternalAgentRegistry;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};
use uuid::Uuid;

/// The address of the test agents. No test calls it.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const URL: &str = "https://agent.example.com/run";

#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn external_fields() -> ExternalAgentFields {
    ExternalAgentFields {
        description: "an agent".to_owned(),
        url: URL.to_owned(),
        protocol: ExternalAgentProtocol::AgUi,
        protocol_version: String::new(),
        enabled: true,
        entry_paths: Vec::new(),
        allow_system_messages: false,
        health_path: None,
    }
}

/// A blob of the shortest valid length. Each byte is `n`. No key opens it, and the host never tries.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn blob(n: u8) -> SealedBlob {
    SealedBlob::new(vec![n; 58])
}

/// An API key caller.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn key_author() -> ChangeAuthor {
    ChangeAuthor {
        principal: PrincipalId::from_uuid(Uuid::from_u128(0x10)),
        credential: ChangeCredential::ApiKey { key_id: "key-1".to_owned() },
    }
}

/// Register an agent with the fields of [`external_fields`].
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub async fn register(db: &DatabaseConnection, id: &AgentId, label: &str) -> ExternalAgentRecord {
    PgExternalAgentRegistry::new(db.clone())
        .register(id, label, &external_fields(), None, 500, &key_author())
        .await
        .expect("register an external agent")
}

/// The observation of an agent as one text: reachability, credential result, a check time is set, due
/// now, due never, a claim is open, the claim sequence.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub async fn observation_state(db: &DatabaseConnection, agent: &AgentId) -> String {
    const STATE: &str = "SELECT reachability || ' ' || credential_result || ' ' || (credential_checked_at IS NOT NULL) || ' ' || (health_due_at <= now()) \
        || ' ' || (health_due_at = 'infinity') || ' ' || (health_claim_expires_at IS NOT NULL) || ' ' || health_claim_seq AS v FROM agent_observation WHERE agent_id = ";
    db.query_one_raw(Statement::from_string(DatabaseBackend::Postgres, format!("{STATE}'{}'", agent.uuid())))
        .await
        .expect("query")
        .expect("the observation")
        .try_get("", "v")
        .expect("a text column named v")
}

/// Wait until `n` sessions of this database wait for a lock. It panics after 10 s.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub async fn wait_for_lock_waits(db: &DatabaseConnection, n: i64) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let waiting = super::scalar_i64(db, "SELECT count(*)::bigint AS n FROM pg_stat_activity WHERE wait_event_type = 'Lock' AND datname = current_database()").await;
        if waiting == n {
            return;
        }
        assert!(tokio::time::Instant::now() < deadline, "{waiting} sessions wait for a lock, not {n}");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// The answer of a write as a later read gives it: only the write itself has the change numbers.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn as_stored(record: ExternalAgentRecord) -> ExternalAgentRecord {
    ExternalAgentRecord { route_stamp: None, ..record }
}
