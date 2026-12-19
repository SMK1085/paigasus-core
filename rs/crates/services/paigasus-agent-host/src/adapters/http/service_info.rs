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

/// The capabilities that this host reports. `agents.registry` means that `AgentService` is served
/// over gRPC. `main` mounts that service exactly when `grpc_addr` is set. So a host with no gRPC
/// listener reports no capability.
#[must_use]
pub fn enabled(grpc_listener: bool) -> Vec<Capability> {
    if grpc_listener { vec![Capability::AgentsRegistry] } else { Vec::new() }
}

/// The descriptor of this service, with the capabilities that the boot code chose.
pub async fn service_info(State(ingress): State<Arc<Ingress>>) -> Json<ServiceInfoDto> {
    Json(ServiceInfoDto::from(&descriptor(SERVICE, env!("CARGO_PKG_VERSION"), &ingress.capabilities)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_with_a_grpc_listener_reports_the_registry() {
        assert_eq!(enabled(true), vec![Capability::AgentsRegistry]);
    }

    #[test]
    fn a_host_with_no_grpc_listener_reports_nothing() {
        assert!(enabled(false).is_empty());
    }
}
