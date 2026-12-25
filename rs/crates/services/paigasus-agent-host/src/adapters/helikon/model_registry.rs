// SPDX-License-Identifier: Apache-2.0

//! The model registry (spec §6.2). In production it holds the models of the live model catalog
//! (SMA-986, `model_catalog.rs`). A test registers a scripted model. A model
//! can have token limits. `build_agent` sets the output limit as the `max_output_tokens` setting.

use std::collections::HashMap;
use std::sync::{Arc, PoisonError, RwLock};

use async_trait::async_trait;
use futures::stream::BoxStream;
use paigasus_agent_host_core::context::ModelLimits;
use paigasus_agent_host_core::registry::ServedModels;
use paigasus_helikon::core::{CancellationToken, Model, ModelCapabilities, ModelError, ModelEvent, ModelRequest};

/// A shared model. `LlmAgent` needs a sized model type, so this wrapper holds the trait object
/// and forwards every method of the `Model` trait.
#[derive(Clone)]
pub struct SharedModel(Arc<dyn Model>);

impl SharedModel {
    #[must_use]
    pub fn new(model: impl Model + 'static) -> Self {
        Self(Arc::new(model))
    }
}

#[async_trait]
impl Model for SharedModel {
    async fn invoke(&self, request: ModelRequest, cancel: CancellationToken) -> Result<BoxStream<'static, Result<ModelEvent, ModelError>>, ModelError> {
        self.0.invoke(request, cancel).await
    }

    fn capabilities(&self) -> ModelCapabilities {
        self.0.capabilities()
    }

    fn provider(&self) -> &str {
        self.0.provider()
    }

    fn model(&self) -> &str {
        self.0.model()
    }
}

/// One model and its token limits. `limits` is `None` when `register` added the model.
#[derive(Clone)]
struct Entry {
    model: SharedModel,
    limits: Option<ModelLimits>,
}

/// One state of the registry. A reader takes the whole state at once, so a lookup never sees a
/// half-applied catalog.
#[derive(Clone, Default)]
struct Snapshot {
    /// The models that `register` and `register_with_limits` add: the test model. A catalog
    /// refresh keeps them.
    fixed: HashMap<String, Entry>,
    /// The models of the live catalog (SMA-986). Each `replace` swaps the whole map.
    catalog: HashMap<String, Entry>,
    /// The names of both maps, sorted, with no duplicate.
    names: Arc<[String]>,
}

impl Snapshot {
    fn entry(&self, id: &str) -> Option<&Entry> {
        self.fixed.get(id).or_else(|| self.catalog.get(id))
    }

    fn with_names(mut self) -> Self {
        let mut names: Vec<String> = self.fixed.keys().chain(self.catalog.keys()).cloned().collect();
        names.sort();
        names.dedup();
        self.names = names.into();
        self
    }
}

/// The models by name. A fixed model (`register`) wins over a catalog model of the same name.
/// The live catalog changes the catalog part at run time through `replace` (SMA-986).
#[derive(Default)]
pub struct ModelRegistry {
    state: RwLock<Arc<Snapshot>>,
}

impl Clone for ModelRegistry {
    fn clone(&self) -> Self {
        Self { state: RwLock::new(self.snapshot()) }
    }
}

impl ModelRegistry {
    fn snapshot(&self) -> Arc<Snapshot> {
        Arc::clone(&self.state.read().unwrap_or_else(PoisonError::into_inner))
    }

    fn insert_fixed(&mut self, id: String, entry: Entry) {
        let state = self.state.get_mut().unwrap_or_else(PoisonError::into_inner);
        let mut next = Snapshot::clone(state);
        next.fixed.insert(id, entry);
        *state = Arc::new(next.with_names());
    }

    pub fn register(&mut self, id: impl Into<String>, model: SharedModel) {
        self.insert_fixed(id.into(), Entry { model, limits: None });
    }

    /// Register a model with its token limits.
    pub fn register_with_limits(&mut self, id: impl Into<String>, model: SharedModel, limits: ModelLimits) {
        self.insert_fixed(id.into(), Entry { model, limits: Some(limits) });
    }

    /// Replace the catalog models with `models` (SMA-986). The fixed models stay.
    pub fn replace(&self, models: HashMap<String, (SharedModel, ModelLimits)>) {
        let catalog = models.into_iter().map(|(name, (model, limits))| (name, Entry { model, limits: Some(limits) })).collect();
        let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
        let next = Snapshot {
            fixed: state.fixed.clone(),
            catalog,
            names: Arc::from(Vec::new()),
        };
        *state = Arc::new(next.with_names());
    }

    /// The names of every served model, sorted.
    #[must_use]
    pub fn served_names(&self) -> Arc<[String]> {
        Arc::clone(&self.snapshot().names)
    }

    /// `true` when `register` or `register_with_limits` added `id`, not the catalog. Only the test
    /// model `scripted` is such a model.
    #[must_use]
    pub fn is_fixed(&self, id: &str) -> bool {
        self.snapshot().fixed.contains_key(id)
    }

    /// The token limits of a model. `None` when `register` added it.
    #[must_use]
    pub fn limits(&self, id: &str) -> Option<ModelLimits> {
        self.snapshot().entry(id).and_then(|e| e.limits)
    }

    #[must_use]
    pub fn model(&self, id: &str) -> Option<SharedModel> {
        self.snapshot().entry(id).map(|e| e.model.clone())
    }

    /// The model and its token limits, from one state of the registry. A refresh between two
    /// separate reads could pair a model with the limits of another entry, or with none.
    #[must_use]
    pub fn model_with_limits(&self, id: &str) -> Option<(SharedModel, Option<ModelLimits>)> {
        self.snapshot().entry(id).map(|e| (e.model.clone(), e.limits))
    }

    /// The ids of the registered models, sorted.
    #[must_use]
    pub fn ids(&self) -> Vec<String> {
        self.served_names().to_vec()
    }
}

impl ServedModels for ModelRegistry {
    fn names(&self) -> Arc<[String]> {
        self.served_names()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// A model that counts its `invoke` calls.
    struct Counting(Arc<AtomicUsize>);

    #[async_trait]
    impl Model for Counting {
        async fn invoke(&self, _request: ModelRequest, _cancel: CancellationToken) -> Result<BoxStream<'static, Result<ModelEvent, ModelError>>, ModelError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(ModelError::Unavailable)
        }

        fn capabilities(&self) -> ModelCapabilities {
            ModelCapabilities::default()
        }

        fn provider(&self) -> &str {
            "counting"
        }

        fn model(&self) -> &str {
            "counting-1"
        }
    }

    #[tokio::test]
    async fn a_shared_model_forwards_invoke() {
        let count = Arc::new(AtomicUsize::new(0));
        let mut registry = ModelRegistry::default();
        registry.register("scripted", SharedModel::new(Counting(count.clone())));
        let model = registry.model("scripted").expect("registered");
        assert!(model.invoke(ModelRequest::default(), CancellationToken::new()).await.is_err());
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert_eq!(model.provider(), "counting");
        assert_eq!(model.model(), "counting-1");
    }

    #[test]
    fn limits_are_stored_per_model() {
        let mut registry = ModelRegistry::default();
        let limits = ModelLimits {
            max_output_tokens: 512,
            context_window_tokens: 8192,
        };
        registry.register_with_limits("m", SharedModel::new(Counting(Arc::new(AtomicUsize::new(0)))), limits);
        registry.register("n", SharedModel::new(Counting(Arc::new(AtomicUsize::new(0)))));
        assert_eq!(registry.limits("m"), Some(limits));
        assert_eq!(registry.limits("n"), None);
        assert!(registry.model("m").is_some());
    }

    #[test]
    fn register_removes_the_limit_of_a_replaced_model() {
        let mut registry = ModelRegistry::default();
        let limits = ModelLimits {
            max_output_tokens: 512,
            context_window_tokens: 8192,
        };
        registry.register_with_limits("m", SharedModel::new(Counting(Arc::new(AtomicUsize::new(0)))), limits);
        registry.register("m", SharedModel::new(Counting(Arc::new(AtomicUsize::new(0)))));
        assert_eq!(registry.limits("m"), None);
        assert!(registry.model("m").is_some());
    }

    /// The model and its limits come from one state: after a `replace`, the pair is the new entry.
    #[test]
    fn model_with_limits_reads_one_state() {
        let model = || SharedModel::new(Counting(Arc::new(AtomicUsize::new(0))));
        let small = ModelLimits {
            max_output_tokens: 512,
            context_window_tokens: 8192,
        };
        let large = ModelLimits {
            max_output_tokens: 4096,
            context_window_tokens: 200_000,
        };
        let mut registry = ModelRegistry::default();
        registry.register("scripted", model());
        registry.replace(HashMap::from([("fast".to_owned(), (model(), small))]));
        assert_eq!(registry.model_with_limits("fast").map(|(_, l)| l), Some(Some(small)));
        registry.replace(HashMap::from([("fast".to_owned(), (model(), large))]));
        assert_eq!(registry.model_with_limits("fast").map(|(_, l)| l), Some(Some(large)));
        assert_eq!(registry.model_with_limits("scripted").map(|(_, l)| l), Some(None), "a fixed model has no limits");
        registry.replace(HashMap::new());
        assert!(registry.model_with_limits("fast").is_none());
    }

    /// SMA-986: `replace` swaps the catalog models and keeps a fixed model.
    #[test]
    fn replace_keeps_the_fixed_models() {
        let model = || SharedModel::new(Counting(Arc::new(AtomicUsize::new(0))));
        let limits = ModelLimits {
            max_output_tokens: 512,
            context_window_tokens: 8192,
        };
        let mut registry = ModelRegistry::default();
        registry.register("scripted", model());
        registry.replace(HashMap::from([("fast".to_owned(), (model(), limits)), ("slow".to_owned(), (model(), limits))]));
        assert_eq!(&*registry.served_names(), ["fast".to_owned(), "scripted".to_owned(), "slow".to_owned()]);
        assert_eq!(registry.limits("fast"), Some(limits));
        registry.replace(HashMap::from([("slow".to_owned(), (model(), limits))]));
        assert_eq!(&*registry.served_names(), ["scripted".to_owned(), "slow".to_owned()]);
        assert!(registry.model("fast").is_none());
        assert!(registry.model("scripted").is_some());
        assert_eq!(ServedModels::names(&registry), registry.served_names());
        assert!(registry.is_fixed("scripted"));
        assert!(!registry.is_fixed("slow"));
    }

    #[test]
    fn the_production_registry_is_empty() {
        assert!(ModelRegistry::default().model("scripted").is_none());
    }
}
