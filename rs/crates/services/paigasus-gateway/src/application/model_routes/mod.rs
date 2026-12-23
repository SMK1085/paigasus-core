// SPDX-License-Identifier: Apache-2.0

//! The model route cache (SMA-986 spec section 5.5): the routes of each caller scope, read from
//! IAM and kept in memory. The cache does not depend on `tool_policy.enabled`.

mod cache;
mod secrets;
mod select;

use std::sync::Arc;

pub use cache::{ModelRouteCache, ModelRouteObserver, ModelRouteSettings, NoopObserver};
pub use secrets::{ResolveError, SealedResolver, SecretResolver, UpstreamKey, prime_open_failure_metrics};
pub use select::{EndpointFamily, Selected, prime_route_lookup_metrics, select_route};

use crate::application::tool_policy::Invalidate;
pub use crate::domain::model_routes::ResolvedRoute;

/// The routes of a scope could not be read now, and no entry is young enough to serve. The
/// gateway answers 503. The error holds no detail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the model registry is unavailable")]
pub struct RegistryUnavailable;

/// An invalidation target that calls each of its targets, in order. The NATS subscription takes one
/// target, and two caches (the model routes and the tool policy) must both flush.
pub struct FanOut(pub Vec<Arc<dyn Invalidate>>);

impl Invalidate for FanOut {
    fn invalidate_all(&self) {
        for target in &self.0 {
            target.invalidate_all();
        }
    }
}
