// SPDX-License-Identifier: Apache-2.0

//! The one gRPC slot of the agent host services. It holds the admin of a service once boot
//! installs it, and it owns the common path of an RPC: the slot, the agent marker check, the
//! authentication, then the handler. `AgentService`, `DeliverySettingsService`,
//! `CredentialService`, `OperatorService`, `ExternalAgentService`, `AgentRouteService` and `ListPendingApprovals` of `ApprovalService` share
//! this one path, so these checks cannot differ between them. An RPC that does not use
//! `GrpcSlot::call`, as `GetApproval`, `DecideApproval` and `DecidePendingApproval`, must check the
//! marker itself.

use std::future::Future;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use paigasus_egress_core::is_marked;
use tonic::{Request, Response, Status};

use super::status::{from_api_error, migrating, to_status};
use crate::adapters::http::auth::{authenticate, bearer_token};
use crate::adapters::iam::Iam;
use crate::application::agents::AdminError;
use crate::application::auth::Caller;

/// The RPCs that a request with the agent marker may make (SMA-954 spec §6.9). Every one is a
/// read. A marked call of any other method is refused, so a future write is refused by default.
const AGENT_EGRESS_ALLOWED_METHODS: [&str; 11] = [
    "GetAgent",
    "ListAgents",
    "GetInbox",
    "ListInboxes",
    "GetCredential",
    "ListCredentials",
    "GetDeliverySettings",
    "ListDeadDeliveries",
    "GetExternalAgent",
    "ListExternalAgents",
    "ListAgentChanges",
];

/// An application service that a gRPC service serves. It names the metric label of the service
/// and the IAM link that authenticates the caller.
pub trait GrpcAdmin: Send + Sync + 'static {
    /// The service name of the metrics.
    const SERVICE: &'static str;
    /// The IAM link of the admin.
    fn iam(&self) -> &Arc<dyn Iam>;
}

/// Holds the admin once boot installs it. Before that, each RPC is `UNAVAILABLE` with the
/// `service-migrating` reason, as the HTTP boot slot answers 503. A clone shares the slot.
pub struct GrpcSlot<A>(Arc<OnceLock<Arc<A>>>);

impl<A> Clone for GrpcSlot<A> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<A> Default for GrpcSlot<A> {
    fn default() -> Self {
        Self(Arc::new(OnceLock::new()))
    }
}

impl<A: GrpcAdmin> GrpcSlot<A> {
    /// Fills the slot. This is the only way to become ready. `install` has one call site, so a
    /// second call is a wiring defect.
    pub fn install(&self, admin: Arc<A>) -> anyhow::Result<()> {
        self.0.set(admin).map_err(|_| anyhow::anyhow!("the gRPC {} slot was already installed", A::SERVICE))
    }

    /// The installed admin, or the `UNAVAILABLE` answer of a slot that boot has not filled yet.
    /// For a service that authenticates the caller itself, as the approval service does.
    pub(super) fn admin(&self) -> Result<Arc<A>, Status> {
        self.0.get().map(Arc::clone).ok_or_else(migrating)
    }

    /// The common path of an RPC: the slot, the authentication, then `f` with the admin, the
    /// caller and the message. It records the call in the metrics.
    pub(super) async fn call<T, R, F, Fut>(&self, method: &'static str, request: Request<T>, f: F) -> Result<Response<R>, Status>
    where
        F: FnOnce(Arc<A>, Caller, T) -> Fut,
        Fut: Future<Output = Result<R, AdminError>>,
    {
        let started = Instant::now();
        let result = self.guarded(method, request, f).await;
        paigasus_observability::record_grpc(A::SERVICE, method, started, &result);
        result
    }

    async fn guarded<T, R, F, Fut>(&self, method: &'static str, request: Request<T>, f: F) -> Result<Response<R>, Status>
    where
        F: FnOnce(Arc<A>, Caller, T) -> Fut,
        Fut: Future<Output = Result<R, AdminError>>,
    {
        let admin = self.admin()?;
        let headers = request.metadata().clone().into_headers();
        if is_marked(&headers) && !AGENT_EGRESS_ALLOWED_METHODS.contains(&method) {
            return Err(to_status(&AdminError::Forbidden));
        }
        let token = bearer_token(&headers).map_err(|e| to_status(&from_api_error(e)))?;
        let caller = authenticate(admin.iam().as_ref(), &token).await.map_err(|e| to_status(&from_api_error(e)))?;
        f(admin, caller, request.into_inner()).await.map(Response::new).map_err(|e| to_status(&e))
    }
}
