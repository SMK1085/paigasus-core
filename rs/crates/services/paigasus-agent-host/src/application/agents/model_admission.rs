// SPDX-License-Identifier: Apache-2.0

//! The port of the model admission check of [`super::AgentAdmin`] (SMA-996). The live model
//! catalog implements it.

use std::sync::Arc;

use paigasus_agent_host_core::context::ModelLimits;
use uuid::Uuid;

/// What the catalog says about a model name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CatalogVerdict {
    /// Served; `None` while a refresh has published the name before its limits.
    Served(Option<ModelLimits>),
    /// IAM lists the model, but it supports only the Responses API (D9).
    ApiUnsupported,
    /// Not served, and no named reason.
    Unknown,
}

/// The models that an agent write may use.
pub trait ModelAdmission: Send + Sync {
    /// `false` until the first successful list.
    fn is_ready(&self) -> bool;
    /// The org of the gateway API key, once it is known.
    fn host_org(&self) -> Option<Uuid>;
    /// `true` for a model that the host registers itself (the test model), not the catalog.
    fn is_fixed(&self, model: &str) -> bool;
    /// The names of the served catalog models.
    fn names(&self) -> Arc<[String]>;
    /// The answer of the catalog for `model`.
    fn verdict(&self, model: &str) -> CatalogVerdict;
}
