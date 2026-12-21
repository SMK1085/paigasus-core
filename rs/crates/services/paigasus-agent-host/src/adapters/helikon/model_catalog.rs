// SPDX-License-Identifier: Apache-2.0

//! The live model catalog (SMA-986 spec §5.6, C13, C14). The host reads the models of its org
//! from IAM (`ListAvailableModels`) with the gateway API key: once at boot, then every
//! [`MODEL_POLL_INTERVAL`]. The org comes from one introspect of the same key. The catalog keeps
//! the models with the provider `anthropic` in the model registry, and the whole list for the
//! check of an agent write. A failed refresh keeps the old list. No log line holds the key.

use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use paigasus_agent_host_core::registry::ServedModels;
use tokio::sync::watch;
use tokio::time::MissedTickBehavior;
use uuid::Uuid;

use super::gateway_model::{GatewayKey, GatewayModelError, build_snapshot, gateway_client, read_key};
use super::model_registry::ModelRegistry;
use crate::adapters::iam::{AvailableModel, AvailableProvider, CallerCredential, Iam, IamError, host_org};
use crate::config::GatewayConfig;

/// The time between two reads of the model list (C14).
pub const MODEL_POLL_INTERVAL: Duration = Duration::from_secs(30);

/// The error of one refresh. No text holds the key.
#[derive(Debug, thiserror::Error)]
pub enum CatalogError {
    #[error(transparent)]
    Iam(#[from] IamError),
    /// The gateway API key does not have the scope of exactly one organization.
    #[error("the gateway API key is not scoped to one organization")]
    NotOrgScoped,
    #[error(transparent)]
    Build(#[from] GatewayModelError),
}

/// The models of the host's org, as IAM lists them for the gateway API key.
pub struct ModelCatalog {
    iam: Arc<dyn Iam>,
    key: CallerCredential,
    /// The org of the key. The first successful introspect sets it, and it does not change.
    host_org: RwLock<Option<Uuid>>,
    registry: Arc<ModelRegistry>,
    gateway: GatewayConfig,
    gateway_key: GatewayKey,
    client: reqwest::Client,
    /// The last list of IAM, all providers. `None` until the first successful list.
    listed: RwLock<Option<Arc<[AvailableModel]>>>,
    /// The names of the served models of the last list (provider `anthropic`), sorted.
    served: RwLock<Arc<[String]>>,
}

impl ModelCatalog {
    /// A catalog that writes its models into `registry`. It reads the key file and builds the
    /// HTTP client of the gateway once.
    ///
    /// # Errors
    ///
    /// The key file or the CA file cannot be read, or the HTTP client cannot be built.
    pub fn new(iam: Arc<dyn Iam>, registry: Arc<ModelRegistry>, gateway: &GatewayConfig) -> Result<Self, GatewayModelError> {
        let gateway_key = read_key(&gateway.api_key_file)?;
        let client = gateway_client(gateway)?;
        Ok(Self {
            iam,
            key: CallerCredential::ApiKey(gateway_key.as_str().to_owned()),
            host_org: RwLock::new(None),
            registry,
            gateway: gateway.clone(),
            gateway_key,
            client,
            listed: RwLock::new(None),
            served: RwLock::new(Arc::from(Vec::new())),
        })
    }

    /// One refresh: the introspect of the key on the first success only (C13), then the list.
    /// The `anthropic` models replace the catalog models of the registry.
    ///
    /// # Errors
    ///
    /// An IAM error, a key with no org scope, or a model that cannot be built. The old list then
    /// stays.
    pub async fn refresh_once(&self) -> Result<(), CatalogError> {
        if self.host_org().is_none() {
            let CallerCredential::ApiKey(token) = &self.key else {
                return Err(CatalogError::NotOrgScoped);
            };
            let answer = self.iam.introspect_api_key(token).await?;
            let org = host_org(&answer).ok_or(CatalogError::NotOrgScoped)?;
            *self.host_org.write().unwrap_or_else(PoisonError::into_inner) = Some(org);
        }
        let listed = self.iam.list_available_models(&self.key).await?;
        let anthropic: Vec<AvailableModel> = listed.iter().filter(|m| m.provider == AvailableProvider::Anthropic).cloned().collect();
        let snapshot = build_snapshot(&self.gateway, &self.gateway_key, &self.client, &anthropic)?;
        let mut names: Vec<String> = anthropic.into_iter().map(|m| m.name).collect();
        names.sort();
        names.dedup();
        let names: Arc<[String]> = names.into();
        self.registry.replace(snapshot);
        let changed = {
            let mut served = self.served.write().unwrap_or_else(PoisonError::into_inner);
            let changed = *served != names;
            *served = Arc::clone(&names);
            changed
        };
        let first = self.listed.write().unwrap_or_else(PoisonError::into_inner).replace(listed.into()).is_none();
        if first || changed {
            tracing::info!(models = ?names, "the model catalog changed");
        }
        Ok(())
    }

    /// Refresh every `every` until the shutdown watch changes. The boot made the first refresh,
    /// so the first tick is one interval after the start. The interval is absolute
    /// (`MissedTickBehavior::Delay`), so the shutdown arm does not restart it. A failed refresh
    /// logs a warning and keeps the old list.
    ///
    /// # Errors
    ///
    /// None. The task must not end on an error, because `main` treats an ended task as fatal. It
    /// returns `Ok(())` only on shutdown.
    pub async fn run_poll(self: Arc<Self>, every: Duration, mut shutdown: watch::Receiver<()>) -> anyhow::Result<()> {
        let mut interval = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
        interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = interval.tick() => {}
                _ = shutdown.changed() => return Ok(()),
            }
            let result = tokio::select! {
                r = self.refresh_once() => r,
                _ = shutdown.changed() => return Ok(()),
            };
            if let Err(error) = result {
                tracing::warn!(%error, "the model catalog refresh failed; the host keeps the old model list");
            }
        }
    }

    /// The org of the gateway API key, after the first successful introspect.
    #[must_use]
    pub fn host_org(&self) -> Option<Uuid> {
        *self.host_org.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// `false` until the first successful list.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.listed.read().unwrap_or_else(PoisonError::into_inner).is_some()
    }

    /// The provider of `name` in the last list, of any provider. `None` when IAM did not list it.
    #[must_use]
    pub fn provider_of(&self, name: &str) -> Option<AvailableProvider> {
        let listed = self.listed.read().unwrap_or_else(PoisonError::into_inner);
        listed.as_ref()?.iter().find(|m| m.name == name).map(|m| m.provider)
    }
}

/// The names of the served catalog models (provider `anthropic`). The one-organization rule of
/// the agent API reads them (`GatewayModels::from_served`).
impl ServedModels for ModelCatalog {
    fn names(&self) -> Arc<[String]> {
        Arc::clone(&self.served.read().unwrap_or_else(PoisonError::into_inner))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use async_trait::async_trait;
    use axum::Router;
    use axum::extract::State;
    use axum::http::StatusCode;
    use futures::StreamExt;
    use paigasus_agent_host_core::permission::PrincipalStanding;
    use paigasus_helikon::core::{CancellationToken, Model, ModelRequest};
    use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse};

    use super::*;
    use crate::adapters::iam::CompiledAgentSet;

    const KEY: &str = "sk-gw-catalog";
    const ORG: Uuid = Uuid::from_u128(0x0a);

    /// An IAM fake at the trait level. `models` is the answer of the list; `None` is an outage.
    struct FakeIam {
        models: Mutex<Option<Vec<AvailableModel>>>,
        introspections: Mutex<usize>,
    }

    impl FakeIam {
        fn new(models: Option<Vec<AvailableModel>>) -> Arc<Self> {
            Arc::new(Self {
                models: Mutex::new(models),
                introspections: Mutex::new(0),
            })
        }

        fn set(&self, models: Option<Vec<AvailableModel>>) {
            *self.models.lock().unwrap() = models;
        }
    }

    #[async_trait]
    impl Iam for FakeIam {
        async fn introspect_api_key(&self, token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
            assert_eq!(token, KEY);
            *self.introspections.lock().unwrap() += 1;
            if self.models.lock().unwrap().is_none() {
                return Err(IamError::Rpc(tonic::Status::unavailable("down")));
            }
            Ok(IntrospectApiKeyResponse {
                status: "active".to_owned(),
                scope_prn: format!("prn:pgs:iam:::organization/{ORG}"),
                ..Default::default()
            })
        }

        async fn introspect_token(&self, _token: &str) -> Result<IntrospectResponse, IamError> {
            unreachable!()
        }

        async fn is_authorized_self(&self, _: &CallerCredential, _: &str, _: &str, _: &str) -> Result<bool, IamError> {
            unreachable!()
        }

        async fn get_compiled_agent_policies(&self, _: &CallerCredential, _: &str) -> Result<CompiledAgentSet, IamError> {
            unreachable!()
        }

        async fn check_agent_principal(&self, _: &CallerCredential, _: &str, _: &str) -> Result<PrincipalStanding, IamError> {
            unreachable!()
        }

        async fn check_principal_bind(&self, _: &CallerCredential, _: &str, _: &str) -> Result<bool, IamError> {
            unreachable!()
        }

        async fn caller_email(&self, _: &CallerCredential) -> Result<String, IamError> {
            unreachable!()
        }

        async fn list_available_models(&self, caller: &CallerCredential) -> Result<Vec<AvailableModel>, IamError> {
            assert_eq!(caller, &CallerCredential::ApiKey(KEY.to_owned()), "the list uses the gateway API key");
            self.models.lock().unwrap().clone().ok_or_else(|| IamError::Rpc(tonic::Status::unavailable("down")))
        }
    }

    fn model(name: &str, provider: AvailableProvider) -> AvailableModel {
        AvailableModel {
            name: name.to_owned(),
            provider,
            max_output_tokens: 1000,
            context_window_tokens: 100_000,
        }
    }

    type Bodies = Arc<Mutex<Vec<axum::body::Bytes>>>;

    /// A fake gateway that keeps each `/v1/messages` body and answers 400.
    async fn fake_gateway() -> (String, Bodies) {
        let bodies: Bodies = Arc::default();
        let app = Router::new()
            .route(
                "/v1/messages",
                axum::routing::post(|State(bodies): State<Bodies>, body: axum::body::Bytes| async move {
                    bodies.lock().unwrap().push(body);
                    StatusCode::BAD_REQUEST
                }),
            )
            .with_state(bodies.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (format!("http://{addr}"), bodies)
    }

    fn catalog(iam: Arc<FakeIam>, base_url: &str, dir: &tempfile::TempDir) -> (Arc<ModelCatalog>, Arc<ModelRegistry>) {
        let key_file = dir.path().join("gateway.key");
        std::fs::write(&key_file, KEY).unwrap();
        let gateway = GatewayConfig {
            base_url: base_url.to_owned(),
            api_key_file: key_file.to_str().unwrap().to_owned(),
            ca_file: None,
            connect_timeout_ms: 1000,
            read_timeout_ms: 5000,
        };
        let registry = Arc::new(ModelRegistry::default());
        (Arc::new(ModelCatalog::new(iam, Arc::clone(&registry), &gateway).unwrap()), registry)
    }

    #[tokio::test]
    async fn an_openai_model_is_not_served() {
        let dir = tempfile::tempdir().unwrap();
        let iam = FakeIam::new(Some(vec![
            model("fast", AvailableProvider::Anthropic),
            model("gpt", AvailableProvider::OpenAi),
            model("local", AvailableProvider::OpenAiCompatible),
        ]));
        let (catalog, registry) = catalog(iam, "http://127.0.0.1:1", &dir);
        catalog.refresh_once().await.unwrap();
        assert!(catalog.is_ready());
        assert_eq!(catalog.host_org(), Some(ORG));
        assert_eq!(&*registry.served_names(), ["fast".to_owned()]);
        assert_eq!(&*catalog.names(), ["fast".to_owned()]);
        assert!(registry.model("gpt").is_none());
        assert_eq!(registry.limits("fast").map(|l| l.max_output_tokens), Some(1000));
        // The whole list stays for the check of a write.
        assert_eq!(catalog.provider_of("gpt"), Some(AvailableProvider::OpenAi));
        assert_eq!(catalog.provider_of("local"), Some(AvailableProvider::OpenAiCompatible));
        assert_eq!(catalog.provider_of("nope"), None);
    }

    #[tokio::test]
    async fn the_model_is_sent_by_its_org_name() {
        let dir = tempfile::tempdir().unwrap();
        let (base_url, bodies) = fake_gateway().await;
        let iam = FakeIam::new(Some(vec![model("fast", AvailableProvider::Anthropic)]));
        let (catalog, registry) = catalog(iam, &base_url, &dir);
        catalog.refresh_once().await.unwrap();
        let mut request = ModelRequest::new();
        request.messages = serde_json::from_value(serde_json::json!([{"type": "user_message", "content": [{"type": "text", "text": "hi"}]}])).unwrap();
        if let Ok(mut stream) = registry.model("fast").unwrap().invoke(request, CancellationToken::new()).await {
            while stream.next().await.is_some() {}
        }
        let sent = bodies.lock().unwrap().first().cloned().expect("the gateway got a request");
        let body: serde_json::Value = serde_json::from_slice(&sent).unwrap();
        assert_eq!(body["model"], "fast", "the host sends the org model name: {body}");
    }

    #[tokio::test]
    async fn a_failed_poll_keeps_the_old_list() {
        let dir = tempfile::tempdir().unwrap();
        let iam = FakeIam::new(Some(vec![model("fast", AvailableProvider::Anthropic)]));
        let (catalog, registry) = catalog(Arc::clone(&iam), "http://127.0.0.1:1", &dir);
        catalog.refresh_once().await.unwrap();
        iam.set(None);
        assert!(catalog.refresh_once().await.is_err());
        assert!(catalog.is_ready());
        assert_eq!(&*registry.served_names(), ["fast".to_owned()]);
        assert!(registry.model("fast").is_some());
        assert_eq!(*iam.introspections.lock().unwrap(), 1, "the org is introspected once");
    }

    #[tokio::test]
    async fn iam_down_at_boot_gives_an_empty_list_and_the_next_poll_fills_it() {
        let dir = tempfile::tempdir().unwrap();
        let iam = FakeIam::new(None);
        let (catalog, registry) = catalog(Arc::clone(&iam), "http://127.0.0.1:1", &dir);
        assert!(catalog.refresh_once().await.is_err());
        assert!(!catalog.is_ready());
        assert_eq!(catalog.host_org(), None);
        assert!(registry.served_names().is_empty());

        iam.set(Some(vec![model("fast", AvailableProvider::Anthropic)]));
        let (tx, rx) = watch::channel(());
        let poll = tokio::spawn(Arc::clone(&catalog).run_poll(Duration::from_millis(20), rx));
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !catalog.is_ready() {
            assert!(tokio::time::Instant::now() < deadline, "the poll did not fill the list");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(&*registry.served_names(), ["fast".to_owned()]);
        assert_eq!(catalog.host_org(), Some(ORG));
        tx.send(()).unwrap();
        poll.await.unwrap().unwrap();
    }
}
