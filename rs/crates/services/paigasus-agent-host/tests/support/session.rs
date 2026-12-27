// SPDX-License-Identifier: Apache-2.0

//! The rows and the model registry that the tests of the Helikon runner and session share.

use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use futures::stream::BoxStream;
use paigasus_agent_host::adapters::helikon::gateway_model::GatewayProbe;
use paigasus_agent_host::adapters::helikon::model_catalog::ModelCatalog;
use paigasus_agent_host::adapters::helikon::model_registry::ModelRegistry;
use paigasus_agent_host::adapters::iam::{AvailableModel, AvailableProvider};
use paigasus_agent_host::config::GatewayConfig;
use paigasus_helikon::core::{CancellationToken, FinishReason, Model, ModelCapabilities, ModelError, ModelEvent, ModelRequest};
use paigasus_iam_core::model_registry::ApiSupport;
use sea_orm::{ConnectionTrait, DatabaseConnection};
use uuid::Uuid;

use super::inbox::insert_inbox;
use super::stub_iam::{StubIam, available};

/// The key that `register_on` writes to the key file. The fake IAM introspects this key.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const KEY: &str = super::stub_iam::CATALOG_KEY;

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

/// A key file, a gateway config on `addr` and the registry with the model `claude`. The model
/// comes from the live catalog: a fake IAM lists it for the key, and the catalog reads the list once.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub async fn register_on(addr: std::net::SocketAddr, read_timeout_ms: u64) -> (ModelRegistry, GatewayProbe, tempfile::TempDir) {
    register_provider_on(AvailableProvider::Anthropic, addr, read_timeout_ms).await
}

/// Like [`register_on`], with `provider` as the vendor of the model `claude`.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub async fn register_provider_on(provider: AvailableProvider, addr: std::net::SocketAddr, read_timeout_ms: u64) -> (ModelRegistry, GatewayProbe, tempfile::TempDir) {
    register_models_on(&[("claude", provider)], addr, read_timeout_ms).await
}

/// Like [`register_on`], with the models of `models` as `(name, vendor)`.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub async fn register_models_on(models: &[(&str, AvailableProvider)], addr: std::net::SocketAddr, read_timeout_ms: u64) -> (ModelRegistry, GatewayProbe, tempfile::TempDir) {
    let listed = models.iter().map(|(name, provider)| available(name, *provider)).collect();
    register_listed_on(listed, addr, read_timeout_ms).await
}

/// Like [`register_on`], with the models of `models` as IAM lists them.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub async fn register_listed_on(models: Vec<AvailableModel>, addr: std::net::SocketAddr, read_timeout_ms: u64) -> (ModelRegistry, GatewayProbe, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("temp dir");
    let key_file = dir.path().join("gateway.key");
    std::fs::write(&key_file, KEY).expect("write the key file");
    let gateway = GatewayConfig {
        base_url: format!("http://{addr}"),
        api_key_file: key_file.to_str().expect("utf-8 path").to_owned(),
        ca_file: None,
        // Larger than the read timeout of the stall tests, so a swap of the two values fails them.
        connect_timeout_ms: 3000,
        read_timeout_ms,
    };
    let iam = std::sync::Arc::new(StubIam::api_key(Uuid::new_v4()).with_catalog(Uuid::new_v4(), models));
    let registry = std::sync::Arc::new(ModelRegistry::default());
    let catalog = ModelCatalog::new(iam, std::sync::Arc::clone(&registry), &gateway).expect("build the catalog");
    catalog.refresh_once().await.expect("read the model list");
    let probe = GatewayProbe::new(&gateway).expect("build the probe");
    // The registry is cloned out of the `Arc`: the clone holds the catalog models of this read.
    (ModelRegistry::clone(&registry), probe, dir)
}

/// The model `name` of an `openai` vendor that supports only the Responses API (SMA-1033).
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn responses_model(name: &str) -> AvailableModel {
    AvailableModel {
        api_support: Some(ApiSupport::Responses),
        ..available(name, AvailableProvider::OpenAi)
    }
}

/// A model whose first turn is one complete memory create, and whose later turns are cut: each one
/// emits `cut`, and no more events. Give `cut` with or without a `Finish` event.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub struct CutModel {
    cut: Vec<ModelEvent>,
    calls: AtomicUsize,
}

#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
impl CutModel {
    /// The cut turn holds a tool call with partial arguments, then `finish` when it is `Some`.
    pub fn in_a_tool_call(finish: Option<FinishReason>) -> Self {
        let mut cut = vec![ModelEvent::ToolCallDelta {
            call_id: "c2".to_owned(),
            name: Some("memory".to_owned()),
            args_delta: r#"{"command": "create", "path": "/memories/ta"#.to_owned(),
        }];
        cut.extend(finish.map(|reason| ModelEvent::Finish { reason }));
        Self { cut, calls: AtomicUsize::new(0) }
    }

    /// The cut turn holds text and no tool call, then `finish`.
    pub fn in_the_text(finish: FinishReason) -> Self {
        let cut = vec![ModelEvent::TokenDelta { text: "I will".to_owned() }, ModelEvent::Finish { reason: finish }];
        Self { cut, calls: AtomicUsize::new(0) }
    }
}

#[async_trait]
impl Model for CutModel {
    async fn invoke(&self, _request: ModelRequest, _cancel: CancellationToken) -> Result<BoxStream<'static, Result<ModelEvent, ModelError>>, ModelError> {
        let events = if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            vec![
                ModelEvent::ToolCallDelta {
                    call_id: "c1".to_owned(),
                    name: Some("memory".to_owned()),
                    args_delta: r#"{"command": "create", "path": "/memories/tasks/t1.md", "file_text": "step 1 done"}"#.to_owned(),
                },
                ModelEvent::Finish { reason: FinishReason::ToolCalls },
            ]
        } else {
            self.cut.clone()
        };
        Ok(Box::pin(futures::stream::iter(events.into_iter().map(Ok))))
    }

    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }
}
