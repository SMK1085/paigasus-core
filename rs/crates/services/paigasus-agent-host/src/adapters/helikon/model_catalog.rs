// SPDX-License-Identifier: Apache-2.0

//! The live model catalog (SMA-986 spec §5.6, C13, C14). The host reads the models of its org
//! from IAM (`ListAvailableModels`) with the gateway API key: once at boot, then every
//! [`MODEL_POLL_INTERVAL`]. The org comes from one introspect of the same key. The catalog keeps
//! in the model registry each model that supports Chat Completions (all `anthropic` models too),
//! and the whole list for the check of an agent write. A failed refresh keeps the old list. No log
//! line holds the key.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use paigasus_agent_host_core::context::ModelLimits;
use paigasus_agent_host_core::registry::{ServedModels, ServedOrg};
use paigasus_iam_core::model_registry::ApiSupport;
use tokio::sync::watch;
use tokio::time::MissedTickBehavior;
use uuid::Uuid;

use super::gateway_model::{GatewayKey, GatewayModelError, build_snapshot, gateway_client, read_key};
use super::model_registry::ModelRegistry;
use crate::adapters::iam::{AvailableModel, CallerCredential, Iam, IamError, host_org};
use crate::application::agents::model_admission::CatalogVerdict;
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
    /// The last list of IAM and its served names. `None` until the first successful list. A
    /// refresh replaces both in one write, so a reader never sees the names of one list with the
    /// models of another.
    snapshot: RwLock<Option<Arc<CatalogSnapshot>>>,
    /// The names of the last list that support only the Responses API, so that each is logged once.
    responses_only: Mutex<BTreeSet<String>>,
    /// `true` once the "key is not org-scoped" error was logged, so a poll does not repeat it.
    scope_reported: AtomicBool,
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
            snapshot: RwLock::new(None),
            responses_only: Mutex::new(BTreeSet::new()),
            scope_reported: AtomicBool::new(false),
        })
    }

    /// One refresh: the introspect of the key on the first success only (C13), then the list.
    /// The models that support Chat Completions, and all `anthropic` models, replace the catalog
    /// models of the registry.
    ///
    /// # Errors
    ///
    /// An IAM error or a key with no org scope. The old list then stays. A model that cannot be
    /// built, or that has limits out of range, is left out with a warning and is no error.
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
        self.log_responses_only(&listed);
        let usable: Vec<AvailableModel> = listed
            .iter()
            .filter(|m| limits_ok(m) && m.api_support.is_none_or(ApiSupport::allows_chat_completions))
            .cloned()
            .collect();
        // A model that does not build is left out with a warning; the rest is served.
        let snapshot = build_snapshot(&self.gateway, &self.gateway_key, &self.client, &usable);
        let mut names: Vec<String> = snapshot.keys().cloned().collect();
        names.sort();
        let names: Arc<[String]> = names.into();
        // The served names and the list change before the registry, so that the agent API never
        // sees a new catalog model in the registry that the catalog does not name yet.
        let changed = self.publish(listed.into(), Arc::clone(&names));
        self.registry.replace(snapshot);
        if changed {
            tracing::info!(models = ?names, "the model catalog changed");
        }
        Ok(())
    }

    /// Replace the list and the served names in one write. Return `true` on the first list and
    /// when the served names changed.
    fn publish(&self, listed: Arc<[AvailableModel]>, served: Arc<[String]>) -> bool {
        let next = Arc::new(CatalogSnapshot { listed, served });
        let previous = self.snapshot.write().unwrap_or_else(PoisonError::into_inner).replace(Arc::clone(&next));
        previous.is_none_or(|previous| previous.served != next.served)
    }

    /// The last list and its served names, from one read.
    fn snapshot(&self) -> Option<Arc<CatalogSnapshot>> {
        self.snapshot.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Log each model that supports only the Responses API, once while it stays so.
    fn log_responses_only(&self, listed: &[AvailableModel]) {
        let now: BTreeSet<String> = listed
            .iter()
            .filter(|m| m.api_support.is_some_and(|api| !api.allows_chat_completions()))
            .map(|m| m.name.clone())
            .collect();
        let mut logged = self.responses_only.lock().unwrap_or_else(PoisonError::into_inner);
        for name in now.difference(&logged) {
            tracing::info!(model = %name, "the model supports only the Responses API; agents cannot use it");
        }
        *logged = now;
    }

    /// Log a failed refresh. A key that is not org-scoped is a set-up error that a retry cannot
    /// fix, so it logs one clear error line that names the cause, and the later polls log at
    /// debug level. Every other failure logs a warning. `boot` tells the text which refresh failed.
    pub fn log_refresh_failure(&self, error: &CatalogError, boot: bool) {
        if matches!(error, CatalogError::NotOrgScoped) {
            if !self.scope_reported.swap(true, Ordering::Relaxed) {
                tracing::error!(
                    "the gateway API key of the agent host is not scoped to one organization (SMA-851): the host cannot serve models, and every agent write gets 503 model-registry-unavailable; issue an organization-scoped key"
                );
            } else {
                tracing::debug!(%error, "the model catalog refresh failed again; the host keeps the old model list");
            }
        } else if boot {
            tracing::warn!(%error, "the model catalog could not read the model list at boot; the host starts with an empty list and retries");
        } else {
            tracing::warn!(%error, "the model catalog refresh failed; the host keeps the old model list");
        }
    }

    /// Refresh every `every` until the shutdown watch changes. The boot made the first refresh,
    /// so the first tick is one interval after the start. The interval is absolute
    /// (`MissedTickBehavior::Delay`), so the shutdown arm does not restart it. A failed refresh
    /// logs (see [`ModelCatalog::log_refresh_failure`]) and keeps the old list.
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
                self.log_refresh_failure(&error, false);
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
        self.snapshot.read().unwrap_or_else(PoisonError::into_inner).is_some()
    }

    /// `true` for a model that the host registers itself (the test model), not the catalog.
    #[must_use]
    pub fn is_fixed(&self, name: &str) -> bool {
        self.registry.is_fixed(name)
    }

    /// `true` when the registry holds the limits of the catalog model `name`. A refresh publishes
    /// the served names before the registry, so for a short time a new name has no limits yet. The
    /// agent API must not admit the model in that time: its policy check needs the limits.
    #[must_use]
    pub fn has_limits(&self, name: &str) -> bool {
        self.limits(name).is_some()
    }

    /// The token limits of the catalog model `name` in the registry, or `None` (see
    /// [`Self::has_limits`]). The agent API reads them once and checks the policy with that value.
    #[must_use]
    pub fn limits(&self, name: &str) -> Option<ModelLimits> {
        self.registry.limits(name)
    }

    /// The models that the take and the inbox sampler serve: every registered name, for the
    /// agents of the host org only. While the org is unknown, no agent is served (C13).
    #[must_use]
    pub fn serving(self: &Arc<Self>) -> Arc<dyn ServedModels> {
        Arc::new(CatalogServing(Arc::clone(self)))
    }
}

/// The limits of a model are in the ranges of the agent host (C17): `max_output_tokens` is
/// 1..=128000, and `context_window_tokens` is `max_output_tokens + 2 ..= 2_000_000`. IAM checks
/// them too. A model out of range is left out with a warning.
fn limits_ok(model: &AvailableModel) -> bool {
    let out = u64::from(model.max_output_tokens);
    let window = u64::from(model.context_window_tokens);
    let ok = (1..=128_000).contains(&out) && (out + 2..=2_000_000).contains(&window);
    if !ok {
        tracing::warn!(model = %model.name, "the catalog model has limits out of range; the host does not serve it");
    }
    ok
}

/// One IAM list and the names of its served models. See [`ModelCatalog::publish`].
struct CatalogSnapshot {
    /// The list of IAM, all providers.
    listed: Arc<[AvailableModel]>,
    /// The names of the served models of the list, sorted.
    served: Arc<[String]>,
}

/// The served set of the take and the sampler. See [`ModelCatalog::serving`].
struct CatalogServing(Arc<ModelCatalog>);

impl ServedModels for CatalogServing {
    fn names(&self) -> Arc<[String]> {
        self.0.registry.served_names()
    }

    fn org(&self) -> ServedOrg {
        self.0.host_org().map_or(ServedOrg::Unknown, ServedOrg::Only)
    }
}

/// The names of the served catalog models. The one-organization rule of
/// the agent API reads them (`GatewayModels::from_served`).
impl ServedModels for ModelCatalog {
    fn names(&self) -> Arc<[String]> {
        self.snapshot().map_or_else(|| Arc::from(Vec::new()), |snapshot| Arc::clone(&snapshot.served))
    }
}

/// The admission port of the agent API. The path is written in full, so that
/// [`ServedModels::names`] stays the only `names` in scope here.
impl crate::application::agents::model_admission::ModelAdmission for ModelCatalog {
    fn is_ready(&self) -> bool {
        self.is_ready()
    }

    fn host_org(&self) -> Option<Uuid> {
        self.host_org()
    }

    fn is_fixed(&self, model: &str) -> bool {
        self.is_fixed(model)
    }

    fn names(&self) -> Arc<[String]> {
        ServedModels::names(self)
    }

    fn verdict(&self, model: &str) -> CatalogVerdict {
        // One read: the served names and the list come from the same refresh.
        let Some(snapshot) = self.snapshot() else {
            return CatalogVerdict::Unknown;
        };
        if snapshot.served.iter().any(|n| n == model) {
            return CatalogVerdict::Served(self.limits(model));
        }
        let responses_only = snapshot.listed.iter().any(|m| m.name == model && m.api_support == Some(ApiSupport::Responses));
        if responses_only { CatalogVerdict::ApiUnsupported } else { CatalogVerdict::Unknown }
    }
}

#[cfg(test)]
mod tests {
    use paigasus_iam_core::model_registry::{ApiSupport, effective_api_support};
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
    use crate::adapters::iam::{AvailableProvider, CompiledAgentSet};
    use crate::application::agents::model_admission::CatalogVerdict;

    const KEY: &str = "sk-gw-catalog";
    const ORG: Uuid = Uuid::from_u128(0x0a);

    /// An IAM fake at the trait level. `models` is the answer of the list; `None` is an outage.
    struct FakeIam {
        models: Mutex<Option<Vec<AvailableModel>>>,
        introspections: Mutex<usize>,
        /// The scope of the key. The org when `None`.
        scope: Mutex<Option<String>>,
    }

    impl FakeIam {
        fn new(models: Option<Vec<AvailableModel>>) -> Arc<Self> {
            Arc::new(Self {
                models: Mutex::new(models),
                introspections: Mutex::new(0),
                scope: Mutex::new(None),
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
                scope_prn: self.scope.lock().unwrap().clone().unwrap_or_else(|| format!("prn:pgs:iam:::organization/{ORG}")),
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
            api_support: effective_api_support(provider.registry_provider(), None),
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

    /// A refresh publishes the served names before the registry. In that time a new name has no
    /// limits, and `has_limits` is `false`: the agent API does not admit the model yet.
    #[tokio::test]
    async fn a_served_name_without_registry_limits_has_no_limits() {
        let dir = tempfile::tempdir().unwrap();
        let iam = FakeIam::new(Some(vec![model("fast", AvailableProvider::Anthropic)]));
        let (catalog, registry) = catalog(iam, "http://127.0.0.1:1", &dir);
        catalog.refresh_once().await.unwrap();
        assert!(catalog.has_limits("fast"));
        // The state between the two writes of a refresh: the name is served, the registry is not.
        registry.replace(std::collections::HashMap::new());
        assert_eq!(&*catalog.names(), ["fast".to_owned()]);
        assert!(!catalog.has_limits("fast"));
        assert!(!catalog.has_limits("nope"));
    }

    fn verdict(catalog: &dyn crate::application::agents::model_admission::ModelAdmission, name: &str) -> CatalogVerdict {
        catalog.verdict(name)
    }

    fn supporting(name: &str, api_support: ApiSupport) -> AvailableModel {
        let mut model = model(name, AvailableProvider::OpenAi);
        model.api_support = Some(api_support);
        model
    }

    #[tokio::test]
    async fn openai_and_openai_compatible_models_are_served() {
        let dir = tempfile::tempdir().unwrap();
        let iam = FakeIam::new(Some(vec![
            model("fast", AvailableProvider::Anthropic),
            model("gpt", AvailableProvider::OpenAi),
            model("local", AvailableProvider::OpenAiCompatible),
            supporting("chat", ApiSupport::ChatCompletions),
        ]));
        let (catalog, registry) = catalog(iam, "http://127.0.0.1:1", &dir);
        catalog.refresh_once().await.unwrap();
        assert!(catalog.is_ready());
        assert_eq!(catalog.host_org(), Some(ORG));
        let all = ["chat", "fast", "gpt", "local"].map(str::to_owned);
        assert_eq!(&*registry.served_names(), all);
        assert_eq!(&*catalog.names(), all);
        // The limits of `model()`, as literals: the registry is the source of the verdict too.
        let limits = ModelLimits {
            max_output_tokens: 1000,
            context_window_tokens: 100_000,
        };
        assert_eq!(registry.limits("gpt"), Some(limits));
        assert_eq!(verdict(&*catalog, "gpt"), CatalogVerdict::Served(Some(limits)));
        assert_eq!(verdict(&*catalog, "nope"), CatalogVerdict::Unknown);
    }

    #[tokio::test]
    async fn a_responses_only_model_is_listed_but_not_served() {
        let dir = tempfile::tempdir().unwrap();
        let iam = FakeIam::new(Some(vec![model("fast", AvailableProvider::Anthropic), supporting("reasoner", ApiSupport::Responses)]));
        let (catalog, registry) = catalog(iam, "http://127.0.0.1:1", &dir);
        catalog.refresh_once().await.unwrap();
        assert_eq!(&*registry.served_names(), ["fast".to_owned()]);
        assert_eq!(&*catalog.names(), ["fast".to_owned()]);
        assert!(registry.model("reasoner").is_none());
        assert_eq!(verdict(&*catalog, "reasoner"), CatalogVerdict::ApiUnsupported);
    }

    /// A refresh replaces the list and the served names in one write (sweep item 1). A model that
    /// moves between `both` and `responses` is `Served` or `ApiUnsupported` at every read, and
    /// never `Unknown`. With two writes, a read between them saw the names of one list and the
    /// models of the other, and gave `unknown-model`.
    /// Limit: the test needs two threads that run at the same time. On a runner with one CPU it can
    /// pass without the fix (it cannot fail with the fix).
    #[tokio::test]
    async fn a_model_that_changes_its_api_support_is_never_unknown() {
        use std::sync::atomic::AtomicBool;
        let dir = tempfile::tempdir().unwrap();
        let (catalog, _registry) = catalog(FakeIam::new(Some(Vec::new())), "http://127.0.0.1:1", &dir);
        let served: Arc<[AvailableModel]> = Arc::from(vec![supporting("reasoner", ApiSupport::Both)]);
        let served_names: Arc<[String]> = Arc::from(vec!["reasoner".to_owned()]);
        let responses: Arc<[AvailableModel]> = Arc::from(vec![supporting("reasoner", ApiSupport::Responses)]);
        let none: Arc<[String]> = Arc::from(Vec::new());
        catalog.publish(Arc::clone(&served), Arc::clone(&served_names));
        let stop = AtomicBool::new(false);
        let unknown = std::thread::scope(|scope| {
            scope.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    catalog.publish(Arc::clone(&responses), Arc::clone(&none));
                    catalog.publish(Arc::clone(&served), Arc::clone(&served_names));
                }
            });
            let reader = scope.spawn(|| (0..200_000).filter(|_| verdict(&*catalog, "reasoner") == CatalogVerdict::Unknown).count());
            let unknown = reader.join().unwrap();
            stop.store(true, Ordering::Relaxed);
            unknown
        });
        assert_eq!(unknown, 0, "reads that saw the model as unknown");
    }

    /// `refresh_once` publishes the catalog snapshot before it replaces the registry (sweep item 1).
    /// In the other order, the take and the sampler serve a new model that the verdict of the agent
    /// API calls `Unknown`. A run cannot show the short window, so this test pins the source order.
    #[test]
    fn a_refresh_publishes_the_snapshot_before_the_registry() {
        let src = include_str!("model_catalog.rs");
        let start = src.find("pub async fn refresh_once(").expect("refresh_once");
        let body = &src[start..];
        let body = &body[..body.find("\n    }\n").expect("the end of refresh_once")];
        let publish = body.find("self.publish(").expect("refresh_once publishes the snapshot");
        let registry = body.find("self.registry.replace(").expect("refresh_once replaces the registry");
        assert!(publish < registry, "refresh_once must publish the snapshot before it replaces the registry");
    }

    #[tokio::test]
    async fn a_responses_only_model_is_logged_once() {
        const LINE: &str = "the model supports only the Responses API; agents cannot use it";
        let dir = tempfile::tempdir().unwrap();
        let responses = vec![supporting("reasoner", ApiSupport::Responses)];
        let iam = FakeIam::new(Some(responses.clone()));
        let (catalog, _registry) = catalog(Arc::clone(&iam), "http://127.0.0.1:1", &dir);
        let (logs, _guard) = paigasus_logging::test_support::capture_logs_at(tracing::Level::INFO);
        for _ in 0..3 {
            catalog.refresh_once().await.unwrap();
        }
        assert_eq!(logs.text().matches(LINE).count(), 1, "one line for three refreshes: {}", logs.text());
        assert!(logs.text().contains("reasoner"), "the line names the model: {}", logs.text());
        iam.set(Some(vec![supporting("reasoner", ApiSupport::Both)]));
        catalog.refresh_once().await.unwrap();
        assert_eq!(logs.text().matches(LINE).count(), 1, "a name that leaves the set is silent");
        iam.set(Some(responses));
        catalog.refresh_once().await.unwrap();
        assert_eq!(logs.text().matches(LINE).count(), 2, "the name entered the set again: {}", logs.text());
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

    /// One model that the host cannot serve does not stop the refresh: it is left out with a
    /// warning that names it, and the other models are served.
    #[tokio::test]
    async fn a_bad_model_is_skipped_and_the_rest_is_served() {
        let dir = tempfile::tempdir().unwrap();
        let mut bad = model("broken", AvailableProvider::Anthropic);
        bad.max_output_tokens = 0;
        let mut tight = model("tight", AvailableProvider::Anthropic);
        tight.context_window_tokens = tight.max_output_tokens + 1;
        let iam = FakeIam::new(Some(vec![bad, tight, model("fast", AvailableProvider::Anthropic)]));
        let (catalog, registry) = catalog(iam, "http://127.0.0.1:1", &dir);
        let (logs, _guard) = paigasus_logging::test_support::capture_logs_at(tracing::Level::WARN);
        catalog.refresh_once().await.expect("one bad model is no error");
        assert_eq!(&*registry.served_names(), ["fast".to_owned()]);
        assert_eq!(&*catalog.names(), ["fast".to_owned()]);
        let text = logs.text();
        assert!(text.contains("broken") && text.contains("tight"), "the warning names each skipped model: {text}");
        assert!(!text.contains(KEY), "no key in the log: {text}");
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

    #[tokio::test]
    async fn a_key_that_is_not_org_scoped_logs_one_error_and_no_warning_on_each_poll() {
        let dir = tempfile::tempdir().unwrap();
        let iam = FakeIam::new(Some(vec![model("fast", AvailableProvider::Anthropic)]));
        *iam.scope.lock().unwrap() = Some(format!("prn:pgs:iam:{ORG}:team/{}", Uuid::from_u128(5)));
        let (catalog, _registry) = catalog(Arc::clone(&iam), "http://127.0.0.1:1", &dir);
        let (logs, _guard) = paigasus_logging::test_support::capture_logs_at(tracing::Level::WARN);
        let error = catalog.refresh_once().await.expect_err("a team key is refused");
        catalog.log_refresh_failure(&error, true);
        let (tx, rx) = watch::channel(());
        let poll = tokio::spawn(Arc::clone(&catalog).run_poll(Duration::from_millis(10), rx));
        tokio::time::sleep(Duration::from_millis(150)).await;
        tx.send(()).unwrap();
        poll.await.unwrap().unwrap();
        assert!(*iam.introspections.lock().unwrap() >= 3, "the poll retried");
        let text = logs.text();
        assert_eq!(text.matches("not scoped to one organization").count(), 1, "one error line: {text}");
        assert!(text.contains("ERROR"), "the line is at error level: {text}");
        assert!(!text.contains("WARN"), "no warning on a poll: {text}");
    }
}
