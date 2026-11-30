// SPDX-License-Identifier: Apache-2.0

//! The rows and the model registry that the tests of the Helikon runner and session share.

use paigasus_agent_host::adapters::helikon::gateway_model::{GatewayProbe, register};
use paigasus_agent_host::adapters::helikon::model_registry::ModelRegistry;
use paigasus_agent_host::config::{GatewayConfig, ModelConfig, ModelProvider};
use sea_orm::{ConnectionTrait, DatabaseConnection};
use uuid::Uuid;

use super::inbox::insert_inbox;

/// The key that `register_on` writes to the key file.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const KEY: &str = "sk-gw-test-0123456789";

/// One inbox, one thread and one `running` run of that thread, all with fresh ids.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub struct Fixture {
    pub inbox: Uuid,
    pub thread: Uuid,
    pub run: Uuid,
}

#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub async fn fixture(db: &DatabaseConnection) -> Fixture {
    let (inbox, thread, run) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    insert_inbox(db, Uuid::new_v4(), inbox, Uuid::new_v4(), Uuid::new_v4()).await;
    db.execute_unprepared(&format!("INSERT INTO thread (id, inbox_id) VALUES ('{thread}', '{inbox}')"))
        .await
        .expect("insert thread");
    db.execute_unprepared(&format!(
        "INSERT INTO run (id, inbox_id, thread_id, lease_token, status) VALUES ('{run}', '{inbox}', '{thread}', 1, 'running')"
    ))
    .await
    .expect("insert run");
    Fixture { inbox, thread, run }
}

/// A key file, a gateway config on `addr` and the registry with the model `claude`.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn register_on(addr: std::net::SocketAddr, read_timeout_ms: u64) -> (ModelRegistry, GatewayProbe, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("temp dir");
    let key_file = dir.path().join("gateway.key");
    std::fs::write(&key_file, KEY).expect("write the key file");
    let gateway = GatewayConfig {
        base_url: format!("http://{addr}"),
        api_key_file: key_file.to_str().expect("utf-8 path").to_owned(),
        ca_file: None,
        connect_timeout_ms: 1000,
        read_timeout_ms,
    };
    let entries = [ModelConfig {
        name: "claude".to_owned(),
        provider: ModelProvider::Anthropic,
        model: "claude-sonnet-5-5".to_owned(),
        max_output_tokens: 16000,
        context_window_tokens: 200_000,
    }];
    let mut models = ModelRegistry::default();
    let probe = register(&mut models, &gateway, &entries).expect("register the gateway model");
    (models, probe, dir)
}
