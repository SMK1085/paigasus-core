// SPDX-License-Identifier: Apache-2.0

//! The model registry (spec §6.2). In production it holds the models of the `[[models]]` list,
//! which `gateway_model::register` adds (SMA-851). A test registers a scripted model. A model
//! can have an output token limit, which `build_agent` sets as the `max_output_tokens` setting.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use futures::stream::BoxStream;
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

/// The models by name.
#[derive(Clone, Default)]
pub struct ModelRegistry {
    models: HashMap<String, SharedModel>,
    max_output_tokens: HashMap<String, u32>,
}

impl ModelRegistry {
    pub fn register(&mut self, id: impl Into<String>, model: SharedModel) {
        let id = id.into();
        self.max_output_tokens.remove(&id);
        self.models.insert(id, model);
    }

    /// Register a model with the limit of output tokens of one call.
    pub fn register_with_limit(&mut self, id: impl Into<String>, model: SharedModel, max_output_tokens: u32) {
        let id = id.into();
        self.max_output_tokens.insert(id.clone(), max_output_tokens);
        self.models.insert(id, model);
    }

    /// The output token limit of a model. `None` when `register` added it.
    #[must_use]
    pub fn max_output_tokens(&self, id: &str) -> Option<u32> {
        self.max_output_tokens.get(id).copied()
    }

    #[must_use]
    pub fn model(&self, id: &str) -> Option<SharedModel> {
        self.models.get(id).cloned()
    }

    /// The ids of the registered models, sorted.
    #[must_use]
    pub fn ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.models.keys().cloned().collect();
        ids.sort();
        ids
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
    fn a_limit_is_stored_per_model() {
        let mut registry = ModelRegistry::default();
        registry.register_with_limit("m", SharedModel::new(Counting(Arc::new(AtomicUsize::new(0)))), 512);
        registry.register("n", SharedModel::new(Counting(Arc::new(AtomicUsize::new(0)))));
        assert_eq!(registry.max_output_tokens("m"), Some(512));
        assert_eq!(registry.max_output_tokens("n"), None);
        assert!(registry.model("m").is_some());
    }

    #[test]
    fn register_removes_the_limit_of_a_replaced_model() {
        let mut registry = ModelRegistry::default();
        registry.register_with_limit("m", SharedModel::new(Counting(Arc::new(AtomicUsize::new(0)))), 512);
        registry.register("m", SharedModel::new(Counting(Arc::new(AtomicUsize::new(0)))));
        assert_eq!(registry.max_output_tokens("m"), None);
        assert!(registry.model("m").is_some());
    }

    #[test]
    fn the_production_registry_is_empty() {
        assert!(ModelRegistry::default().model("scripted").is_none());
    }
}
