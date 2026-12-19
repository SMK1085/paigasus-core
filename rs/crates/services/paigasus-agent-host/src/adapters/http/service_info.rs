// SPDX-License-Identifier: Apache-2.0

//! `GET /v1/service-info` (spec §5.3). The caller is authenticated and not authorised. A caller
//! that IAM answers with `identity-not-provisioned` is accepted: the console calls this route first.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use paigasus_proto::paigasus::common::v1::Capability;
use paigasus_service_info::{ServiceInfoDto, descriptor};

use super::Ingress;
use super::auth::{authenticate_discovery, bearer_token};

/// The service slug of the agent host.
pub const SERVICE: &str = "agents";

/// The authentication of the discovery route. It has no `Caller` and no authorisation.
pub async fn authenticate_middleware(State(ingress): State<Arc<Ingress>>, req: Request, next: Next) -> Response {
    let token = match bearer_token(req.headers()) {
        Ok(token) => token,
        Err(e) => return e.into_response(),
    };
    if let Err(e) = authenticate_discovery(&*ingress.iam, &token).await {
        return e.into_response();
    }
    next.run(req).await
}

/// Which gRPC services this host mounts. `run` in `main` makes it once from the config with
/// [`Served::from_config`]. It uses the same value for the mounts and for the report, and it hands
/// the value to `boot`, so the two cannot differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Served {
    /// A gRPC listener runs. It serves `AgentService` and `OperatorService`.
    pub grpc: bool,
    /// The approval desk exists (`[iam]` and `[approvals]`), so `ApprovalService` is mounted.
    pub approvals: bool,
}

impl Served {
    /// The services of a config. The desk needs `[iam]` and `[approvals]`.
    #[must_use]
    pub fn from_config(config: &crate::config::Config) -> Self {
        Self {
            grpc: config.grpc_addr.is_some(),
            approvals: config.iam.is_some() && config.approvals.is_some(),
        }
    }
}

/// The capabilities that this host reports. `agents.registry` means that `AgentService` is
/// served, and `agents.operations` means that `OperatorService` is served. Both need the gRPC
/// listener. `agents.approvals` also needs the approval desk. A host with no gRPC listener
/// reports nothing, also when it has a desk.
#[must_use]
pub fn enabled(served: Served) -> Vec<Capability> {
    if !served.grpc {
        return Vec::new();
    }
    let mut capabilities = vec![Capability::AgentsRegistry, Capability::AgentsOperations];
    if served.approvals {
        capabilities.push(Capability::AgentsApprovals);
    }
    capabilities
}

/// The descriptor of this service, with the capabilities that the boot code chose.
pub async fn service_info(State(ingress): State<Arc<Ingress>>) -> Json<ServiceInfoDto> {
    Json(ServiceInfoDto::from(&descriptor(SERVICE, env!("CARGO_PKG_VERSION"), &ingress.capabilities)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_with_no_grpc_listener_reports_nothing() {
        assert!(enabled(Served { grpc: false, approvals: false }).is_empty());
        assert!(enabled(Served { grpc: false, approvals: true }).is_empty());
    }

    #[test]
    fn a_host_with_a_grpc_listener_reports_the_registry_and_the_operations() {
        assert_eq!(enabled(Served { grpc: true, approvals: false }), vec![Capability::AgentsRegistry, Capability::AgentsOperations]);
    }

    #[test]
    fn a_host_with_the_desk_also_reports_the_approvals() {
        assert_eq!(
            enabled(Served { grpc: true, approvals: true }),
            vec![Capability::AgentsRegistry, Capability::AgentsOperations, Capability::AgentsApprovals]
        );
    }
}
