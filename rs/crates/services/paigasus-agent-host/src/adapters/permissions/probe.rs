// SPDX-License-Identifier: Apache-2.0

//! The boot probe of the permission check (SMA-793 spec §5.14).
//!
//! Before the worker pool starts, the host checks each dependency of the permission check: its
//! IAM key, the three rights of the `agent_host` role, the read of the policy set, the org of the
//! gateway key, the screen route and the decision stream. A failed step stops the boot, so no worker runs a tool with a
//! check that cannot work (A2).
//!
//! No error text holds the key, a URL or a request body. Each [`ProbeError`] names the step that
//! failed.

use paigasus_kernel::agent_policy::AgentPolicies;
use paigasus_kernel::resource_name::Prn;
use uuid::Uuid;

use crate::adapters::iam::{CallerCredential, Iam};
use crate::adapters::permissions::recorder::NatsDecisionRecorder;
use crate::adapters::permissions::screen_client::GatewayToolCallScreen;
use crate::application::auth::{IAM_SERVICE, ORGANIZATION};

/// The IAM actions that the `agent_host` role must hold at the org of the key. Each is the wire
/// form of an `Action` of `paigasus-iam-core`.
const REQUIRED_ACTIONS: [&str; 3] = ["CheckAgentPrincipals", "ScreenToolCalls", "ReadCompiledToolPolicies"];

/// A failed probe step.
#[derive(Debug, thiserror::Error)]
pub enum ProbeError {
    /// IAM did not answer for the key, or the key is not active.
    #[error("the IAM key is not accepted: IAM did not report an active key")]
    KeyRejected,
    /// The scope of the key is not one organization.
    #[error("the IAM key is not scoped to one organization")]
    NotOrgScoped,
    /// The self-query for this action did not allow it.
    #[error("the IAM self-check did not allow the action {0}")]
    Missing(&'static str),
    /// The read of the compiled agent policies failed.
    #[error("the read of the agent policies failed: {0}")]
    PolicyRead(String),
    /// IAM sent a compiled set that this host cannot load, for example a newer schema revision.
    /// Every runtime load would fail the same way, so the boot stops.
    #[error("the host cannot load the agent policies that IAM sent: {0}")]
    PolicyLoad(String),
    /// The health call to the screen route failed.
    #[error("the health call to the screen route failed: {0}")]
    Screen(String),
    /// The probe message on the decision stream got no PubAck.
    #[error("the probe message on the decision stream failed: {0}")]
    PubAck(String),
    /// IAM did not report an active gateway key.
    #[error("the gateway key is not accepted: IAM did not report an active key")]
    GatewayKeyRejected,
    /// The scope of the gateway key is not one organization. The screen route refuses such a key.
    #[error("the gateway key is not scoped to one organization")]
    GatewayKeyNotOrgScoped,
    /// The gateway key and the IAM key are scoped to different organizations. The screens would
    /// use the detector settings of the org of the gateway key.
    #[error("the gateway key is scoped to organization {gateway}, but the IAM key is scoped to organization {host}; both keys must be of one organization")]
    GatewayKeyOrg { gateway: Uuid, host: Uuid },
}

/// The identity that the probe found for the key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostIdentity {
    /// The canonical PRN of the service principal of the agent host.
    pub principal_prn: String,
    /// The organization of the key scope. The `agent_host` role is granted here.
    pub org: Uuid,
}

/// The organization in the scope PRN of a key, or `None` when the scope is not one organization.
fn org_of_scope(scope_prn: &str) -> Option<Uuid> {
    let prn = Prn::parse(scope_prn).ok()?;
    if prn.service() != IAM_SERVICE || !prn.region().is_empty() || prn.org().is_some() || prn.resource_type() != ORGANIZATION {
        return None;
    }
    Some(prn.resource_id())
}

/// The IAM steps: the key, the scope, the three rights and the policy read and load.
///
/// # Errors
///
/// [`ProbeError`] for the first step that fails.
pub async fn probe_iam(iam: &dyn Iam, credential: &CallerCredential) -> Result<HostIdentity, ProbeError> {
    let CallerCredential::ApiKey(key) = credential else {
        return Err(ProbeError::KeyRejected);
    };
    let key = iam.introspect_api_key(key).await.map_err(|e| {
        // The error holds a gRPC status, never the key.
        tracing::warn!(error = %e, "the introspection of the IAM key failed");
        ProbeError::KeyRejected
    })?;
    if key.status != "active" {
        return Err(ProbeError::KeyRejected);
    }
    let org = org_of_scope(&key.scope_prn).ok_or(ProbeError::NotOrgScoped)?;
    let org_prn = format!("prn:pgs:iam:::organization/{org}");
    for action in REQUIRED_ACTIONS {
        match iam.is_authorized_self(credential, &key.principal_prn, action, &org_prn).await {
            Ok(true) => {}
            Ok(false) => return Err(ProbeError::Missing(action)),
            Err(e) => {
                // An IAM outage reads as a missing grant in the error, so the log keeps the cause.
                // The error holds a gRPC status, never the key.
                tracing::warn!(error = %e, action, "the IAM self-check failed");
                return Err(ProbeError::Missing(action));
            }
        }
    }
    let set = iam.get_compiled_agent_policies(credential, &org_prn).await.map_err(|e| ProbeError::PolicyRead(e.to_string()))?;
    // Load the set with the same call as the runtime policy source. A set that the host cannot
    // load (for example a newer schema revision) would fail every runtime load, so it stops the
    // boot here. The error is the load error of the kernel.
    AgentPolicies::load(&set.cedar, set.schema_revision).map_err(|e| ProbeError::PolicyLoad(e.to_string()))?;
    Ok(HostIdentity {
        principal_prn: key.principal_prn,
        org,
    })
}

/// The gateway key step: the gateway key must be an active key of the org of the IAM key. The
/// gateway screens a tool call with the settings of the org of its key scope, so a key of another
/// org would screen with the detector settings and the webhook opt-ins of that org.
///
/// # Errors
///
/// [`ProbeError::GatewayKeyRejected`], [`ProbeError::GatewayKeyNotOrgScoped`] or
/// [`ProbeError::GatewayKeyOrg`].
pub async fn probe_gateway_key(iam: &dyn Iam, gateway_key: &str, host_org: Uuid) -> Result<(), ProbeError> {
    let key = iam.introspect_api_key(gateway_key).await.map_err(|e| {
        // The error holds a gRPC status, never the key.
        tracing::warn!(error = %e, "the introspection of the gateway key failed");
        ProbeError::GatewayKeyRejected
    })?;
    if key.status != "active" {
        return Err(ProbeError::GatewayKeyRejected);
    }
    let gateway = org_of_scope(&key.scope_prn).ok_or(ProbeError::GatewayKeyNotOrgScoped)?;
    if gateway != host_org {
        return Err(ProbeError::GatewayKeyOrg { gateway, host: host_org });
    }
    Ok(())
}

/// Probe every dependency of the permission check, in this order: the key and its scope, one
/// self-query for each of the three rights, the policy read, the org of the gateway key, the
/// screen route and the decision stream.
///
/// # Errors
///
/// [`ProbeError`] for the first step that fails.
pub async fn probe_permissions(iam: &dyn Iam, credential: &CallerCredential, gateway_key: &str, screen: &GatewayToolCallScreen, recorder: &NatsDecisionRecorder) -> Result<HostIdentity, ProbeError> {
    let identity = probe_iam(iam, credential).await?;
    probe_gateway_key(iam, gateway_key, identity.org).await?;
    screen.health().await.map_err(|e| ProbeError::Screen(e.to_string()))?;
    recorder.probe().await.map_err(|e| ProbeError::PubAck(e.to_string()))?;
    Ok(identity)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use async_trait::async_trait;
    use paigasus_agent_host_core::permission::PrincipalStanding;
    use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse};

    use super::*;
    use crate::adapters::iam::{CompiledAgentSet, IamError};

    const ORG: Uuid = Uuid::from_u128(9);
    const PRINCIPAL: &str = "prn:pgs:iam:::principal/00000000-0000-0000-0000-000000000001";
    const SCOPE_ORG: &str = "prn:pgs:iam:::organization/00000000-0000-0000-0000-000000000009";

    struct Script {
        status: &'static str,
        scope: &'static str,
        /// The status and the scope that IAM reports for the gateway key.
        gateway_status: &'static str,
        gateway_scope: &'static str,
        deny: Option<&'static str>,
        policy_fails: bool,
        self_query_fails: bool,
        schema_revision: u32,
        seen: Mutex<Vec<String>>,
    }

    impl Script {
        fn ok() -> Self {
            Self {
                status: "active",
                scope: SCOPE_ORG,
                gateway_status: "active",
                gateway_scope: SCOPE_ORG,
                deny: None,
                policy_fails: false,
                self_query_fails: false,
                schema_revision: 1,
                seen: Mutex::default(),
            }
        }
    }

    #[async_trait]
    impl Iam for Script {
        async fn introspect_api_key(&self, key: &str) -> Result<IntrospectApiKeyResponse, IamError> {
            if key == GATEWAY_KEY {
                self.seen.lock().unwrap().push("gateway-key".to_owned());
                if self.gateway_status == "unreachable" {
                    return Err(IamError::Rpc(tonic::Status::unavailable("down")));
                }
                return Ok(IntrospectApiKeyResponse {
                    status: self.gateway_status.to_owned(),
                    principal_prn: "prn:pgs:iam:::principal/00000000-0000-0000-0000-000000000002".to_owned(),
                    scope_prn: self.gateway_scope.to_owned(),
                    ..Default::default()
                });
            }
            Ok(IntrospectApiKeyResponse {
                status: self.status.to_owned(),
                principal_prn: PRINCIPAL.to_owned(),
                scope_prn: self.scope.to_owned(),
                ..Default::default()
            })
        }
        async fn introspect_token(&self, _: &str) -> Result<IntrospectResponse, IamError> {
            unimplemented!()
        }
        async fn is_authorized_self(&self, _: &CallerCredential, principal_prn: &str, action: &str, resource_prn: &str) -> Result<bool, IamError> {
            assert_eq!(resource_prn, SCOPE_ORG);
            assert_eq!(principal_prn, PRINCIPAL, "the self-query names the introspected principal");
            self.seen.lock().unwrap().push(action.to_owned());
            if self.self_query_fails {
                return Err(IamError::Rpc(tonic::Status::unavailable("IAM is down")));
            }
            Ok(self.deny != Some(action))
        }
        async fn get_compiled_agent_policies(&self, _: &CallerCredential, org_prn: &str) -> Result<CompiledAgentSet, IamError> {
            assert_eq!(org_prn, SCOPE_ORG);
            self.seen.lock().unwrap().push("policies".to_owned());
            if self.policy_fails {
                return Err(IamError::Rpc(tonic::Status::unavailable("down")));
            }
            Ok(CompiledAgentSet {
                version: 1,
                cedar: String::new(),
                schema_revision: self.schema_revision,
            })
        }
        async fn check_agent_principal(&self, _: &CallerCredential, _: &str, _: &str) -> Result<PrincipalStanding, IamError> {
            unimplemented!()
        }
        async fn check_principal_bind(&self, _: &CallerCredential, _: &str, _: &str) -> Result<bool, IamError> {
            unimplemented!()
        }

        async fn caller_email(&self, _caller: &CallerCredential) -> Result<String, IamError> {
            unimplemented!("this fake serves no caller email")
        }
    }

    fn key() -> CallerCredential {
        CallerCredential::ApiKey("secret-key".to_owned())
    }

    const GATEWAY_KEY: &str = "gateway-secret";

    // CodeRabbit T7: the gateway key must be of the org of the IAM key.
    #[tokio::test]
    async fn a_gateway_key_of_the_host_org_passes() {
        let iam = Script::ok();
        probe_gateway_key(&iam, GATEWAY_KEY, ORG).await.expect("one org");
        assert_eq!(*iam.seen.lock().unwrap(), ["gateway-key"], "the gateway key is introspected");
    }

    #[tokio::test]
    async fn a_gateway_key_of_another_org_stops_the_boot() {
        let iam = Script {
            gateway_scope: "prn:pgs:iam:::organization/00000000-0000-0000-0000-00000000000a",
            ..Script::ok()
        };
        let Err(error) = probe_gateway_key(&iam, GATEWAY_KEY, ORG).await else {
            panic!("the probe must fail")
        };
        assert!(
            matches!(error, ProbeError::GatewayKeyOrg { gateway, host } if gateway == Uuid::from_u128(10) && host == ORG),
            "{error:?}"
        );
        let text = error.to_string();
        assert!(text.contains("both keys must be of one organization"), "{text}");
        assert!(!text.contains(GATEWAY_KEY) && !text.contains("secret-key"), "{text}");
    }

    #[tokio::test]
    async fn a_gateway_key_that_is_not_active_or_not_org_scoped_stops_the_boot() {
        for status in ["revoked", "unreachable"] {
            let iam = Script {
                gateway_status: status,
                ..Script::ok()
            };
            assert!(matches!(probe_gateway_key(&iam, GATEWAY_KEY, ORG).await, Err(ProbeError::GatewayKeyRejected)), "{status}");
        }
        let team = "prn:pgs:iam::00000000-0000-0000-0000-000000000009:team/00000000-0000-0000-0000-00000000000b";
        let iam = Script { gateway_scope: team, ..Script::ok() };
        assert!(matches!(probe_gateway_key(&iam, GATEWAY_KEY, ORG).await, Err(ProbeError::GatewayKeyNotOrgScoped)));
    }

    #[tokio::test]
    async fn a_good_key_gives_the_identity_after_the_four_iam_steps() {
        let iam = Script::ok();
        let identity = probe_iam(&iam, &key()).await.expect("the probe passes");
        assert_eq!(identity.org, ORG);
        assert_eq!(identity.principal_prn, PRINCIPAL);
        assert_eq!(*iam.seen.lock().unwrap(), ["CheckAgentPrincipals", "ScreenToolCalls", "ReadCompiledToolPolicies", "policies"]);
    }

    #[tokio::test]
    async fn an_inactive_key_is_rejected() {
        let iam = Script { status: "revoked", ..Script::ok() };
        assert!(matches!(probe_iam(&iam, &key()).await, Err(ProbeError::KeyRejected)));
        assert!(iam.seen.lock().unwrap().is_empty(), "no later step runs");
    }

    #[tokio::test]
    async fn a_bearer_credential_is_rejected() {
        assert!(matches!(probe_iam(&Script::ok(), &CallerCredential::Bearer("t".to_owned())).await, Err(ProbeError::KeyRejected)));
    }

    #[tokio::test]
    async fn a_scope_that_is_not_one_organization_is_refused() {
        for scope in [
            "prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000",
            "prn:pgs:iam:::team/00000000-0000-0000-0000-000000000009",
            "garbage",
            "",
        ] {
            let iam = Script { scope, ..Script::ok() };
            assert!(matches!(probe_iam(&iam, &key()).await, Err(ProbeError::NotOrgScoped)), "scope {scope:?}");
        }
    }

    #[tokio::test]
    async fn each_missing_action_is_named() {
        for action in REQUIRED_ACTIONS {
            let iam = Script { deny: Some(action), ..Script::ok() };
            match probe_iam(&iam, &key()).await {
                Err(ProbeError::Missing(named)) => assert_eq!(named, action),
                other => panic!("expected Missing({action}), got {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn a_failed_self_query_logs_the_iam_error_and_holds_no_key() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let iam = Script {
            self_query_fails: true,
            ..Script::ok()
        };
        assert!(matches!(probe_iam(&iam, &key()).await, Err(ProbeError::Missing("CheckAgentPrincipals"))));
        let text = logs.text();
        assert!(text.contains("the IAM self-check failed"), "{text}");
        assert!(text.contains("IAM is down"), "the log names the IAM error: {text}");
        assert!(text.contains("CheckAgentPrincipals"), "the log names the action: {text}");
        assert!(!text.contains("secret-key"), "{text}");
    }

    #[tokio::test]
    async fn a_failed_policy_read_is_named_and_holds_no_key() {
        let iam = Script { policy_fails: true, ..Script::ok() };
        let Err(error) = probe_iam(&iam, &key()).await else { panic!("the probe must fail") };
        assert!(matches!(error, ProbeError::PolicyRead(_)));
        assert!(!error.to_string().contains("secret-key"));
    }

    #[tokio::test]
    async fn a_policy_set_that_the_host_cannot_load_fails_the_probe() {
        let iam = Script {
            schema_revision: paigasus_kernel::agent_policy::AGENT_SCHEMA_REVISION + 1,
            ..Script::ok()
        };
        let Err(error) = probe_iam(&iam, &key()).await else { panic!("the probe must fail") };
        assert!(matches!(error, ProbeError::PolicyLoad(_)), "{error:?}");
        assert!(error.to_string().contains("cannot load"), "{error}");
        assert!(!error.to_string().contains("secret-key"));
    }
}
