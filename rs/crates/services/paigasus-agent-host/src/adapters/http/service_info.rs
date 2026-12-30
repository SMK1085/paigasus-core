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
    /// The memory backend is Postgres. The config refuses S3 with a worker pool, so a run reads
    /// only this store. The memory calls answer on both backends, but only this one is reported.
    pub memory: bool,
    /// `external_agents.recipient_public_key_file` is set, so the host can seal a credential of an
    /// external agent. It is true also when the file is missing, because the host reads the file on
    /// each seal (SMA-1045).
    pub external_credential: bool,
}

impl Served {
    /// The services of a config. The desk needs `[iam]` and `[approvals]`.
    #[must_use]
    pub fn from_config(config: &crate::config::Config) -> Self {
        Self {
            grpc: config.grpc_addr.is_some(),
            approvals: config.iam.is_some() && config.approvals.is_some(),
            memory: config.memory.backend == crate::config::MemoryBackend::Postgres,
            external_credential: config.external_agents.recipient_public_key_file.is_some(),
        }
    }
}

/// The capabilities that this host reports. `agents.registry` means that `AgentService` is
/// served, and `agents.operations` means that `OperatorService` is served. Both need the gRPC
/// listener. `agents.approvals` also needs the approval desk. `agents.memory` also needs the
/// Postgres memory backend, because the worker pool reads only that store (SMA-799 D2).
/// `agents.timers` needs only the gRPC listener. `agents.authoring` means that
/// `AgentService.GetAgentOptions` is served. `agents.external` means that `ExternalAgentService` and
/// `AgentRouteService` are served (SMA-1039). Both need only the gRPC listener. A host with no worker
/// and no model reports them too. `agents.external.credential` means that the host can seal a
/// credential of an external agent (SMA-1045). It needs the gRPC listener and the setting
/// `external_agents.recipient_public_key_file`. When the host reports it, it is last.
/// A host with no gRPC listener reports nothing, also when it has a desk.
#[must_use]
pub fn enabled(served: Served) -> Vec<Capability> {
    if !served.grpc {
        return Vec::new();
    }
    let mut capabilities = vec![Capability::AgentsRegistry, Capability::AgentsOperations];
    if served.approvals {
        capabilities.push(Capability::AgentsApprovals);
    }
    if served.memory {
        capabilities.push(Capability::AgentsMemory);
    }
    // The list and the changes use Postgres only, so this needs nothing but the gRPC listener.
    capabilities.push(Capability::AgentsTimers);
    capabilities.push(Capability::AgentsAuthoring);
    capabilities.push(Capability::AgentsExternal);
    if served.external_credential {
        capabilities.push(Capability::AgentsExternalCredential);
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

    const BASE: [Capability; 2] = [Capability::AgentsRegistry, Capability::AgentsOperations];

    /// Every combination of the three flags, with the list that `enabled` must give.
    #[test]
    fn each_combination_of_served_gives_its_capabilities() {
        for grpc in [false, true] {
            for approvals in [false, true] {
                for (memory, external_credential) in [(false, false), (false, true), (true, false), (true, true)] {
                    let mut want: Vec<Capability> = Vec::new();
                    if grpc {
                        want.extend(BASE);
                        if approvals {
                            want.push(Capability::AgentsApprovals);
                        }
                        // `agents.memory` needs only gRPC and the memory backend.
                        if memory {
                            want.push(Capability::AgentsMemory);
                        }
                        // The last three need only gRPC.
                        want.push(Capability::AgentsTimers);
                        want.push(Capability::AgentsAuthoring);
                        want.push(Capability::AgentsExternal);
                        if external_credential {
                            want.push(Capability::AgentsExternalCredential);
                        }
                    }
                    let served = Served {
                        grpc,
                        approvals,
                        memory,
                        external_credential,
                    };
                    assert_eq!(enabled(served), want, "{served:?}");
                }
            }
        }
    }

    #[test]
    fn the_timer_authoring_and_external_capabilities_are_last_with_grpc_and_absent_without() {
        for (approvals, memory) in [(false, false), (true, false), (false, true), (true, true)] {
            let with = enabled(Served {
                grpc: true,
                approvals,
                memory,
                external_credential: false,
            });
            assert!(
                with.ends_with(&[Capability::AgentsTimers, Capability::AgentsAuthoring, Capability::AgentsExternal]),
                "approvals {approvals}, memory {memory}"
            );
            let without = enabled(Served {
                grpc: false,
                approvals,
                memory,
                external_credential: false,
            });
            assert!(!without.contains(&Capability::AgentsTimers), "approvals {approvals}, memory {memory}");
            assert!(!without.contains(&Capability::AgentsAuthoring), "approvals {approvals}, memory {memory}");
            assert!(!without.contains(&Capability::AgentsExternal), "approvals {approvals}, memory {memory}");
        }
    }

    #[test]
    fn the_credential_capability_needs_the_setting_and_the_listener() {
        let served = |grpc, external_credential| Served {
            grpc,
            approvals: false,
            memory: false,
            external_credential,
        };
        assert_eq!(enabled(served(true, true)).last(), Some(&Capability::AgentsExternalCredential));
        assert!(!enabled(served(true, false)).contains(&Capability::AgentsExternalCredential));
        assert!(enabled(served(false, true)).is_empty());
    }

    #[test]
    fn a_host_with_no_grpc_listener_reports_nothing_also_with_memory() {
        assert!(
            enabled(Served {
                grpc: false,
                approvals: true,
                memory: true,
                external_credential: true
            })
            .is_empty()
        );
    }

    /// `Served::from_config` for a TOML. The worker is off, so the S3 store is valid.
    #[allow(clippy::result_large_err, reason = "the closure of `Jail` returns `figment::Error`")]
    fn served_from(toml: &str, grpc: bool) -> Served {
        let mut served = None;
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            if grpc {
                jail.set_env("AGENT_HOST_GRPC_ADDR", "127.0.0.1:50051");
                // A gRPC listener needs `[iam]`.
                jail.set_env("AGENT_HOST_IAM__GRPC_ADDR", "http://127.0.0.1:50052");
                jail.set_env("AGENT_HOST_IAM__TLS__MODE", "loopback_insecure");
            }
            jail.create_file("agent-host.toml", toml)?;
            let config: crate::config::Config = crate::config::Config::figment().extract().expect("config");
            assert_eq!(config.validate(), Ok(()));
            served = Some(Served::from_config(&config));
            Ok(())
        });
        served.expect("served")
    }

    #[test]
    fn the_postgres_memory_backend_is_reported_with_grpc() {
        let served = served_from("[worker]\nenabled = false\n", true);
        assert!(served.grpc && served.memory);
        assert_eq!(
            enabled(served),
            vec![
                Capability::AgentsRegistry,
                Capability::AgentsOperations,
                Capability::AgentsMemory,
                Capability::AgentsTimers,
                Capability::AgentsAuthoring,
                Capability::AgentsExternal
            ]
        );
    }

    /// The setting alone gives the capability. The host reads the file on each seal, so a file that
    /// is not there does not remove the capability.
    #[test]
    fn the_recipient_public_key_setting_gives_the_credential_capability() {
        let without = served_from("[worker]\nenabled = false\n", true);
        assert!(!without.external_credential);
        let toml = "[worker]\nenabled = false\n[external_agents]\nrecipient_public_key_file = \"/no/such/public-key\"\n";
        let with = served_from(toml, true);
        assert!(with.external_credential);
        assert_eq!(enabled(with).last(), Some(&Capability::AgentsExternalCredential));
    }

    #[test]
    fn s3_memory_is_not_reported() {
        let toml = "[worker]\nenabled = false\n[memory]\nbackend = \"s3\"\n[memory.s3]\nbucket = \"paigasus-mem\"\nprefix = \"mem\"\n";
        let served = served_from(toml, true);
        assert!(served.grpc && !served.memory);
        assert_eq!(
            enabled(served),
            [BASE.as_slice(), &[Capability::AgentsTimers, Capability::AgentsAuthoring, Capability::AgentsExternal]].concat()
        );
    }

    #[test]
    fn memory_without_a_grpc_listener_is_not_reported() {
        let served = served_from("[worker]\nenabled = false\n", false);
        assert!(!served.grpc && served.memory);
        assert!(enabled(served).is_empty());
    }
}
