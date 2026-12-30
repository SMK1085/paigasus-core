// SPDX-License-Identifier: Apache-2.0

//! Helpers for the tests of the external agents (SMA-1039).

use paigasus_agent_host::adapters::persistence::external_agents::PgExternalAgentRegistry;
use paigasus_agent_host_core::external_agent::{ChangeAuthor, ChangeCredential, ExternalAgentFields, ExternalAgentProtocol, ExternalAgentRecord, SealedBlob};
use paigasus_agent_host_core::ids::{AgentId, PrincipalId};
use paigasus_agent_host_core::ports::ExternalAgentRegistry;
use sea_orm::DatabaseConnection;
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
