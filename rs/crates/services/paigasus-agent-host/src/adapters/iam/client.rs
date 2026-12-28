// SPDX-License-Identifier: Apache-2.0

//! The outbound IAM gRPC adapter (spec §6.2). It is a copy of the API-key and bearer parts of the
//! gateway adapter (`paigasus-gateway/src/adapters/iam/client.rs`). The DPoP parts are not copied.
//!
//! The adapter makes three calls:
//!
//! - `IntrospectApiKey` and `Introspect` carry the caller's token in the request body. They attach
//!   no `authorization` metadata.
//! - `IsAuthorized` is the self-query. The caller's own credential is the `authorization`
//!   metadata, and the caller's own principal PRN is the queried principal. So IAM sees a
//!   principal that asks about itself. This module builds the request from its arguments only.
//!   The call site in `http::auth` takes the credential and the principal from the same request.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use paigasus_agent_host_core::permission::{PrincipalKind, PrincipalStanding};
use paigasus_iam_core::model_registry::{ApiSupport, ModelProvider, WireApiSupport, api_support_from_wire, effective_api_support};
use paigasus_kernel::resource_name::Prn;
use paigasus_proto::paigasus::iam::v1::ModelProvider as pb_provider;
use paigasus_proto::paigasus::iam::v1::PrincipalKind as pb_kind;
use paigasus_proto::paigasus::iam::v1::authn_service_client::AuthnServiceClient;
use paigasus_proto::paigasus::iam::v1::authorization_service_client::AuthorizationServiceClient;
use paigasus_proto::paigasus::iam::v1::model_service_client::ModelServiceClient;
use paigasus_proto::paigasus::iam::v1::tool_policy_service_client::ToolPolicyServiceClient;
use paigasus_proto::paigasus::iam::v1::{
    CheckAgentPrincipalRequest, CheckAgentPrincipalResponse, CheckPrincipalBindRequest, GetCompiledAgentPoliciesRequest, IntrospectApiKeyRequest, IntrospectApiKeyResponse, IntrospectRequest,
    IntrospectResponse, IsAuthorizedRequest, ListAvailableModelsRequest, WhoAmIRequest,
};
use tonic::Request;
use tonic::metadata::MetadataValue;
use tonic::transport::{Certificate, Channel, ClientTlsConfig, Identity};
use uuid::Uuid;

use crate::application::auth::{IAM_SERVICE, ORGANIZATION};
use crate::config::{IamClientConfig, IamTlsConfig};

/// An error of the IAM adapter.
///
/// - [`IamError::Connect`]: the channel, the URI or the TLS material is not valid, or a caller
///   credential cannot be a metadata value. The channel connects lazily, so an IAM that is down
///   shows as `Rpc(Status::Unavailable)` on the first call, not as this variant.
/// - [`IamError::Rpc`]: a call returned a gRPC `Status`. The whole `Status` is kept, so the
///   caller can map it by `Status::code()` and by its `ErrorInfo` reason.
#[derive(Debug, thiserror::Error)]
pub enum IamError {
    #[error("failed to build the IAM gRPC channel: {0}")]
    Connect(String),

    #[error("IAM gRPC call failed: {0}")]
    Rpc(#[from] tonic::Status),

    /// IAM answered a call with a value that this host does not accept. The text names the field,
    /// never a value.
    #[error("IAM sent an answer that this host does not accept: {0}")]
    BadAnswer(&'static str),
}

/// The credential that the self-query presents to IAM. Both forms send
/// `authorization: Bearer <secret>`. `Debug` prints no secret.
#[derive(Clone, PartialEq, Eq)]
pub enum CallerCredential {
    /// An API key of a service account.
    ApiKey(String),
    /// An OIDC access token.
    Bearer(String),
}

impl std::fmt::Debug for CallerCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            CallerCredential::ApiKey(_) => "ApiKey(..)",
            CallerCredential::Bearer(_) => "Bearer(..)",
        })
    }
}

/// The compiled agent policy set of an org, as IAM serves it (SMA-793). An org with no stored set
/// gets `version = 0` and the default text from IAM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledAgentSet {
    /// The version of the stored set. `0` means that the org has none.
    pub version: u64,
    /// The compiled Cedar text.
    pub cedar: String,
    /// The schema revision of the text.
    pub schema_revision: u32,
}

/// The vendor of a model that IAM lists for the host (SMA-986 ruling F9). This is a separate type
/// from `config::ModelProvider`. It has the three values of the proto `ModelProvider` that name a
/// vendor. An unspecified or unknown proto value is [`IamError::BadAnswer`], so it fails closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AvailableProvider {
    Anthropic,
    OpenAi,
    OpenAiCompatible,
}

impl AvailableProvider {
    /// The provider as the model registry names it, for the rules that IAM and the gateway share.
    #[must_use]
    pub fn registry_provider(self) -> ModelProvider {
        match self {
            Self::Anthropic => ModelProvider::Anthropic,
            Self::OpenAi => ModelProvider::OpenAi,
            Self::OpenAiCompatible => ModelProvider::OpenAiCompatible,
        }
    }

    fn from_wire(value: i32) -> Result<Self, IamError> {
        match pb_provider::try_from(value) {
            Ok(pb_provider::Anthropic) => Ok(Self::Anthropic),
            Ok(pb_provider::Openai) => Ok(Self::OpenAi),
            Ok(pb_provider::OpenaiCompatible) => Ok(Self::OpenAiCompatible),
            Ok(pb_provider::Unspecified) | Err(_) => Err(IamError::BadAnswer("a model has no known provider")),
        }
    }
}

/// A model that IAM lists for the key of the host (`ListAvailableModels`). IAM filters the list to
/// the active models of the org of the key, so the host does not filter it again. The answer
/// carries no model state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvailableModel {
    pub name: String,
    pub provider: AvailableProvider,
    pub max_output_tokens: u32,
    pub context_window_tokens: u32,
    /// The effective value: the OpenAI APIs that the model supports. `None` for an `anthropic`
    /// model, where the setting does not apply.
    pub api_support: Option<ApiSupport>,
}

/// The organization of the scope of a host API key, or `None` when the scope is not exactly one
/// organization (a Root scope, a team or a project).
pub fn host_org(resp: &IntrospectApiKeyResponse) -> Option<Uuid> {
    let prn = Prn::parse(&resp.scope_prn).ok()?;
    if prn.service() != IAM_SERVICE || !prn.region().is_empty() || prn.org().is_some() || prn.resource_type() != ORGANIZATION {
        return None;
    }
    Some(prn.resource_id())
}

/// The IAM calls of the ingress. The port is a trait object (`dyn Iam`), so it uses
/// `#[async_trait]`. The unit tests of `http::auth` use a fake.
#[async_trait]
pub trait Iam: Send + Sync {
    /// Introspect an API key. The token is the request body. No `authorization` metadata.
    async fn introspect_api_key(&self, token: &str) -> Result<IntrospectApiKeyResponse, IamError>;

    /// Introspect an OIDC access token (`AuthnService.Introspect`). The token is the request body.
    /// No `authorization` metadata, and no DPoP context.
    async fn introspect_token(&self, token: &str) -> Result<IntrospectResponse, IamError>;

    /// The self-query `IsAuthorized`. `caller` is the `authorization` metadata, and
    /// `principal_prn` must be the principal of that same credential.
    async fn is_authorized_self(&self, caller: &CallerCredential, principal_prn: &str, action: &str, resource_prn: &str) -> Result<bool, IamError>;

    /// Read the compiled agent policy set of an org (`GetCompiledAgentPolicies`). The caller needs
    /// `ReadCompiledToolPolicies` at the org.
    async fn get_compiled_agent_policies(&self, caller: &CallerCredential, org_prn: &str) -> Result<CompiledAgentSet, IamError>;

    /// The run-start check of the principal of an agent run (`CheckAgentPrincipal`).
    async fn check_agent_principal(&self, caller: &CallerCredential, principal_prn: &str, org_prn: &str) -> Result<PrincipalStanding, IamError>;

    /// The check at the inbox bind (`CheckPrincipalBind`). `true` means the bind is allowed.
    async fn check_principal_bind(&self, caller: &CallerCredential, principal_prn: &str, org_prn: &str) -> Result<bool, IamError>;

    /// The email of the caller (`WhoAmI`, SMA-792). The caller's own credential is the
    /// `authorization` metadata, so IAM answers about that credential only. An empty string means
    /// that the caller has no email, as for a service account. The email is private data: do not
    /// log it.
    async fn caller_email(&self, caller: &CallerCredential) -> Result<String, IamError>;

    /// The models that IAM lists for the caller (`ListAvailableModels`). The caller's own
    /// credential is the `authorization` metadata. An API key uses its own scope, so the request
    /// carries no scope PRN. An unknown provider in the answer is [`IamError::BadAnswer`]. A model
    /// with an unknown `api_support` value is not in the list.
    async fn list_available_models(&self, caller: &CallerCredential) -> Result<Vec<AvailableModel>, IamError>;
}

/// The real IAM adapter. One lazy `tonic` channel serves both generated clients.
#[derive(Clone, Debug)]
pub struct IamClient {
    authn: AuthnServiceClient<Channel>,
    authz: AuthorizationServiceClient<Channel>,
    policies: ToolPolicyServiceClient<Channel>,
    models: ModelServiceClient<Channel>,
    /// `iam.call_timeout_ms`. It bounds each whole call (see [`bounded`]).
    call_timeout: Duration,
    /// The names of the listed models with an unknown `api_support` value that are in the log
    /// already. A name leaves the set when its value decodes again or when IAM no longer lists it.
    /// The clones share the set.
    reported_unknown_api_support: Arc<Mutex<HashSet<String>>>,
}

impl IamClient {
    /// Build the channel from the config. The channel connects on the first call, so an IAM that
    /// is down does not stop the boot. The TLS material is read now, so a bad certificate fails at
    /// boot. `call_timeout_ms` bounds each whole call: the wait for a connection, the response
    /// headers, the response message and the trailers ([`bounded`]). It also bounds the TCP
    /// connect and the TLS handshake one by one. The channel makes the connection in its own
    /// task, so a call that stops at its bound does not stop the connect. Call it inside a Tokio
    /// runtime.
    pub fn connect(cfg: &IamClientConfig) -> Result<IamClient, IamError> {
        let channel = build_channel(cfg)?;
        Ok(IamClient {
            authn: AuthnServiceClient::new(channel.clone()),
            authz: AuthorizationServiceClient::new(channel.clone()),
            policies: ToolPolicyServiceClient::new(channel.clone()),
            models: ModelServiceClient::new(channel),
            call_timeout: Duration::from_millis(cfg.call_timeout_ms),
            reported_unknown_api_support: Arc::default(),
        })
    }
}

#[async_trait]
impl Iam for IamClient {
    async fn introspect_api_key(&self, token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
        let mut authn = self.authn.clone();
        let resp = bounded(self.call_timeout, authn.introspect_api_key(introspect_request(token))).await?;
        Ok(resp.into_inner())
    }

    async fn introspect_token(&self, token: &str) -> Result<IntrospectResponse, IamError> {
        let mut authn = self.authn.clone();
        let resp = bounded(self.call_timeout, authn.introspect(token_introspect_request(token))).await?;
        Ok(resp.into_inner())
    }

    async fn is_authorized_self(&self, caller: &CallerCredential, principal_prn: &str, action: &str, resource_prn: &str) -> Result<bool, IamError> {
        let req = self_authorize_request(caller, principal_prn, action, resource_prn)?;
        let mut authz = self.authz.clone();
        let resp = bounded(self.call_timeout, authz.is_authorized(req)).await?;
        Ok(resp.into_inner().allowed)
    }

    async fn get_compiled_agent_policies(&self, caller: &CallerCredential, org_prn: &str) -> Result<CompiledAgentSet, IamError> {
        let req = caller_request(caller, GetCompiledAgentPoliciesRequest { org_prn: org_prn.to_owned() })?;
        let mut policies = self.policies.clone();
        let resp = bounded(self.call_timeout, policies.get_compiled_agent_policies(req)).await?.into_inner();
        Ok(CompiledAgentSet {
            version: resp.version,
            cedar: resp.cedar,
            schema_revision: resp.schema_revision,
        })
    }

    async fn check_agent_principal(&self, caller: &CallerCredential, principal_prn: &str, org_prn: &str) -> Result<PrincipalStanding, IamError> {
        let req = caller_request(
            caller,
            CheckAgentPrincipalRequest {
                principal_prn: principal_prn.to_owned(),
                org_prn: org_prn.to_owned(),
            },
        )?;
        let mut authz = self.authz.clone();
        let resp = bounded(self.call_timeout, authz.check_agent_principal(req)).await?.into_inner();
        Ok(standing_from(&resp))
    }

    async fn check_principal_bind(&self, caller: &CallerCredential, principal_prn: &str, org_prn: &str) -> Result<bool, IamError> {
        let req = caller_request(
            caller,
            CheckPrincipalBindRequest {
                principal_prn: principal_prn.to_owned(),
                org_prn: org_prn.to_owned(),
            },
        )?;
        let mut authz = self.authz.clone();
        Ok(bounded(self.call_timeout, authz.check_principal_bind(req)).await?.into_inner().allowed)
    }

    async fn caller_email(&self, caller: &CallerCredential) -> Result<String, IamError> {
        let req = caller_request(caller, WhoAmIRequest {})?;
        let mut authn = self.authn.clone();
        Ok(bounded(self.call_timeout, authn.who_am_i(req)).await?.into_inner().email)
    }

    async fn list_available_models(&self, caller: &CallerCredential) -> Result<Vec<AvailableModel>, IamError> {
        let req = caller_request(caller, ListAvailableModelsRequest { scope_prn: String::new() })?;
        let mut models = self.models.clone();
        let resp = bounded(self.call_timeout, models.list_available_models(req)).await?.into_inner();
        self.forget_unlisted(resp.models.iter().map(|m| m.name.as_str()).collect());
        let mut listed = Vec::with_capacity(resp.models.len());
        for m in resp.models {
            let provider = AvailableProvider::from_wire(m.provider)?;
            let Some(api_support) = self.decode_api_support(&m.name, provider, m.api_support) else {
                continue;
            };
            listed.push(AvailableModel {
                name: m.name,
                provider,
                max_output_tokens: m.max_output_tokens,
                context_window_tokens: m.context_window_tokens,
                api_support,
            });
        }
        Ok(listed)
    }
}

impl IamClient {
    /// Keep in the set of reported names only the names of this answer. A model that IAM no
    /// longer lists leaves the set, so the same name with an unknown value warns again when it is
    /// listed again (for example after a delete and a new create).
    fn forget_unlisted(&self, listed: HashSet<&str>) {
        let mut reported = self.reported_unknown_api_support.lock().unwrap_or_else(PoisonError::into_inner);
        reported.retain(|name| listed.contains(name.as_str()));
    }

    /// The effective `api_support` of the listed model `name` (SMA-996 D12). The outer `None`
    /// means that this build does not know the wire value, so the host does not serve the model.
    /// The first such answer for a name writes a warning.
    fn decode_api_support(&self, name: &str, provider: AvailableProvider, raw: i32) -> Option<Option<ApiSupport>> {
        // A panic cannot leave the set in a wrong state, so a poisoned lock is still usable.
        let mut reported = self.reported_unknown_api_support.lock().unwrap_or_else(PoisonError::into_inner);
        let stored = match api_support_from_wire(raw) {
            WireApiSupport::NotStored => None,
            WireApiSupport::Value(value) => Some(value),
            WireApiSupport::Unknown(value) => {
                if reported.insert(name.to_owned()) {
                    tracing::warn!(model = %name, value, "IAM listed a model with an unknown api_support value; the agent host does not serve it");
                }
                return None;
            }
        };
        reported.remove(name);
        Some(effective_api_support(provider.registry_provider(), stored))
    }
}

/// Bound one whole unary call by `limit`. This is the only timer of a call. The endpoint has no
/// `timeout`, and it must not get one. The `GrpcTimeout` of tonic stops when the response HEADERS
/// arrive, so the generated client could then decode the message and read the trailers with no
/// bound. A second timer of the same length also races this one: when a poll is late, both timers
/// are due, and the endpoint timer can win with `Cancelled`. On expiry the call is dropped, and
/// the result is `Status::deadline_exceeded`. `http::auth` maps that code to `503 iam-unavailable`.
async fn bounded<T>(limit: Duration, call: impl std::future::Future<Output = Result<T, tonic::Status>>) -> Result<T, IamError> {
    match tokio::time::timeout(limit, call).await {
        Ok(result) => result.map_err(IamError::from),
        Err(_) => Err(IamError::Rpc(tonic::Status::deadline_exceeded(format!(
            "the IAM call did not end within iam.call_timeout_ms ({} ms)",
            limit.as_millis()
        )))),
    }
}

/// Attach the correlation id of the current request to an IAM call, so one id spans the logs of
/// both services. Outside a request scope it attaches nothing. The request id is not forwarded.
fn with_correlation<T>(mut req: Request<T>) -> Request<T> {
    if let Some(ids) = paigasus_observability::current_ids()
        && let Ok(value) = ids.correlation_id.to_string().parse()
    {
        req.metadata_mut().insert(paigasus_observability::correlation::CORRELATION_ID_HEADER, value);
    }
    req
}

/// The `IntrospectApiKey` request. No `authorization` metadata.
fn introspect_request(token: &str) -> Request<IntrospectApiKeyRequest> {
    with_correlation(Request::new(IntrospectApiKeyRequest { token: token.to_owned() }))
}

/// The `Introspect` request. No `authorization` metadata, and no DPoP context.
fn token_introspect_request(token: &str) -> Request<IntrospectRequest> {
    with_correlation(Request::new(IntrospectRequest { token: token.to_owned(), dpop: None }))
}

/// The self-query `IsAuthorized` request. The body carries the arguments as they are. The
/// caller's credential is the `authorization` metadata. `context` is empty.
///
/// A credential that cannot be a metadata value gives [`IamError::Connect`]. The message names
/// no credential.
fn self_authorize_request(caller: &CallerCredential, principal_prn: &str, action: &str, resource_prn: &str) -> Result<Request<IsAuthorizedRequest>, IamError> {
    caller_request(
        caller,
        IsAuthorizedRequest {
            principal_prn: principal_prn.to_owned(),
            action: action.to_owned(),
            resource_prn: resource_prn.to_owned(),
            context: Default::default(),
        },
    )
}

/// A request that carries the caller's credential as `authorization: Bearer <secret>`, and the
/// correlation id of the current request.
///
/// A credential that cannot be a metadata value gives [`IamError::Connect`]. The message names
/// no credential.
fn caller_request<T>(caller: &CallerCredential, body: T) -> Result<Request<T>, IamError> {
    let mut req = with_correlation(Request::new(body));
    let secret = match caller {
        CallerCredential::ApiKey(secret) | CallerCredential::Bearer(secret) => secret,
    };
    // The error text of `try_from` names no value, so no credential reaches the message.
    let authorization = MetadataValue::try_from(format!("Bearer {secret}")).map_err(|e| IamError::Connect(format!("the caller credential is not a valid `authorization` metadata value: {e}")))?;
    req.metadata_mut().insert("authorization", authorization);
    Ok(req)
}

/// Build the shared channel. `connect_lazy` does the TCP handshake on the first call. tonic builds
/// the TLS connector in `tls_config`, so bad TLS material fails here.
fn build_channel(cfg: &IamClientConfig) -> Result<Channel, IamError> {
    let endpoint = Channel::from_shared(cfg.grpc_addr.clone()).map_err(|e| IamError::Connect(format!("invalid iam.grpc_addr {:?}: {e}", cfg.grpc_addr)))?;
    // `bounded` is the only timer of a call. Do not add `Endpoint::timeout` here: it has the same
    // length, and under load it wins the race with `Cancelled` instead of `DeadlineExceeded`.
    // `connect_timeout` bounds the TCP connect, which the channel makes in its own task: without
    // it, a black-holed IAM address holds each request for the TCP connect timeout of the OS
    // (about 75 s on macOS, about 2 min on Linux) before the 503.
    let call_timeout = Duration::from_millis(cfg.call_timeout_ms);
    let endpoint = endpoint.connect_timeout(call_timeout);

    let endpoint = match &cfg.tls {
        // `Config::validate` proved that the host is a loopback host. Plain h2c, no TLS.
        IamTlsConfig::LoopbackInsecure => endpoint,
        IamTlsConfig::Tls {
            ca_cert_path,
            client_cert_path,
            client_key_path,
        } => {
            let tls = build_tls_config(ca_cert_path, client_cert_path, client_key_path, call_timeout)?;
            endpoint.tls_config(tls).map_err(|e| IamError::Connect(format!("invalid IAM TLS config: {e}")))?
        }
    };

    Ok(endpoint.connect_lazy())
}

/// The TLS config: aws-lc-rs-backed rustls (the `tls-aws-lc` feature).
///
/// A configured `ca_cert_path` replaces the trust store: the client trusts that CA only. With no
/// `ca_cert_path`, the client uses the platform trust store (the `tls-native-roots` feature).
///
/// mTLS: the client identity needs both the certificate and the key. Only one of the two is a
/// [`IamError::Connect`]. The pair is checked before any file is read.
///
/// `handshake_timeout` bounds the TLS handshake.
fn build_tls_config(ca_cert_path: &Option<String>, client_cert_path: &Option<String>, client_key_path: &Option<String>, handshake_timeout: Duration) -> Result<ClientTlsConfig, IamError> {
    let identity = match (client_cert_path, client_key_path) {
        (Some(cert_path), Some(key_path)) => {
            let cert = std::fs::read(cert_path).map_err(|e| IamError::Connect(format!("failed to read iam.tls client_cert_path {cert_path:?}: {e}")))?;
            let key = std::fs::read(key_path).map_err(|e| IamError::Connect(format!("failed to read iam.tls client_key_path {key_path:?}: {e}")))?;
            Some(Identity::from_pem(cert, key))
        }
        (None, None) => None,
        (Some(_), None) | (None, Some(_)) => {
            return Err(IamError::Connect(
                "iam.tls client_cert_path and client_key_path must be set together (mTLS needs \
                 both the client certificate and its private key, or neither)"
                    .to_string(),
            ));
        }
    };

    let mut tls = match ca_cert_path {
        Some(path) => {
            let pem = std::fs::read(path).map_err(|e| IamError::Connect(format!("failed to read iam.tls ca_cert_path {path:?}: {e}")))?;
            ClientTlsConfig::new().ca_certificate(Certificate::from_pem(pem))
        }
        None => ClientTlsConfig::new().with_native_roots(),
    };

    if let Some(identity) = identity {
        tls = tls.identity(identity);
    }

    // `connect_timeout` bounds the TCP connect only. This bounds the TLS handshake, so a server
    // that accepts TCP and then sends nothing cannot hold a request.
    Ok(tls.timeout(handshake_timeout))
}

/// The standing in a `CheckAgentPrincipal` answer. Only `PRINCIPAL_KIND_USER` gives `User`. Any
/// value that this host does not know gives `Unspecified`, so it fails closed (C24).
fn standing_from(resp: &CheckAgentPrincipalResponse) -> PrincipalStanding {
    PrincipalStanding {
        in_org: resp.in_org,
        active: resp.active,
        kind: match pb_kind::try_from(resp.principal_kind) {
            Ok(pb_kind::User) => PrincipalKind::User,
            Ok(pb_kind::ServiceAccount) => PrincipalKind::ServiceAccount,
            Ok(pb_kind::Unspecified) | Err(_) => PrincipalKind::Unspecified,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kind_maps_from_the_response() {
        let rows = [
            (pb_kind::User as i32, PrincipalKind::User),
            (pb_kind::ServiceAccount as i32, PrincipalKind::ServiceAccount),
            (pb_kind::Unspecified as i32, PrincipalKind::Unspecified),
            // A value that this host does not know, for example from a newer IAM.
            (7, PrincipalKind::Unspecified),
        ];
        for (value, kind) in rows {
            let resp = CheckAgentPrincipalResponse {
                in_org: true,
                active: false,
                principal_kind: value,
            };
            assert_eq!(standing_from(&resp), PrincipalStanding { in_org: true, active: false, kind }, "{value}");
        }
    }

    fn cfg(grpc_addr: &str, tls: IamTlsConfig) -> IamClientConfig {
        IamClientConfig {
            grpc_addr: grpc_addr.to_owned(),
            tls,
            call_timeout_ms: 2000,
        }
    }

    #[tokio::test]
    async fn self_authorize_request_sets_bearer_and_body() {
        // The self-query at the unit level: the caller's own key is the `authorization: Bearer`
        // metadata, and the body carries exactly the arguments. The call runs in a correlation
        // scope, so the correlation id is checked here too.
        let caller_key = "sk-caller-abc123";
        let ids = paigasus_observability::RequestIds {
            request_id: uuid::Uuid::from_u128(3),
            correlation_id: uuid::Uuid::from_u128(4),
        };
        let req = paigasus_observability::correlation::scope_for_test(ids, async {
            self_authorize_request(
                &CallerCredential::ApiKey(caller_key.to_owned()),
                "prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e0",
                "WriteInboxEvent",
                "prn:pgs:iam:::organization/0190a100-0000-7000-8000-0000000000a1",
            )
            .expect("valid metadata")
        })
        .await;

        let bearer = req.metadata().get("authorization").expect("authorization metadata must be present").to_str().expect("ascii metadata");
        assert_eq!(bearer, format!("Bearer {caller_key}"));

        let body = req.get_ref();
        assert_eq!(body.principal_prn, "prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e0");
        assert_eq!(body.action, "WriteInboxEvent");
        assert_eq!(body.resource_prn, "prn:pgs:iam:::organization/0190a100-0000-7000-8000-0000000000a1");
        assert!(body.context.is_empty(), "the self-query sends no context attributes");

        assert_eq!(req.metadata().get("paigasus-correlation-id").unwrap().to_str().unwrap(), ids.correlation_id.to_string());
        assert!(req.metadata().get("paigasus-request-id").is_none(), "the request id is per hop and is not forwarded");
    }

    #[test]
    fn a_bearer_caller_sends_the_bearer_scheme() {
        let req = self_authorize_request(&CallerCredential::Bearer("user-token".into()), "p", "WriteInboxEvent", "r").expect("valid metadata");
        assert_eq!(req.metadata().get("authorization").unwrap().to_str().unwrap(), "Bearer user-token");
        assert!(req.metadata().get("dpop").is_none());
    }

    #[test]
    fn a_credential_that_is_not_a_metadata_value_is_a_connect_error_without_the_secret() {
        let err = self_authorize_request(&CallerCredential::Bearer("bad\nkey-secret".into()), "p", "WriteInboxEvent", "r").expect_err("a newline is not valid metadata");
        assert!(matches!(err, IamError::Connect(_)));
        assert!(!err.to_string().contains("key-secret"), "{err}");
    }

    #[test]
    fn a_token_introspect_carries_no_authorization_and_no_dpop_context() {
        let req = token_introspect_request("tok");
        assert!(req.metadata().get("authorization").is_none(), "Introspect is bearer-exempt");
        assert_eq!(req.get_ref().token, "tok");
        assert_eq!(req.get_ref().dpop, None);
    }

    #[test]
    fn caller_credential_debug_prints_no_secret() {
        let printed = format!("{:?} {:?}", CallerCredential::ApiKey("key-secret".into()), CallerCredential::Bearer("tok-secret".into()));
        assert!(!printed.contains("secret"), "{printed}");
    }

    #[test]
    fn introspect_request_has_no_authorization_metadata() {
        let req = introspect_request("some-opaque-token");
        assert!(req.metadata().get("authorization").is_none(), "introspect must not carry authorization metadata");
        assert_eq!(req.get_ref().token, "some-opaque-token");
    }

    #[tokio::test]
    async fn outbound_requests_carry_the_ambient_correlation_id() {
        let ids = paigasus_observability::RequestIds {
            request_id: uuid::Uuid::from_u128(1),
            correlation_id: uuid::Uuid::from_u128(2),
        };
        let req = paigasus_observability::correlation::scope_for_test(ids, async { introspect_request("tok") }).await;
        assert_eq!(req.metadata().get("paigasus-correlation-id").unwrap().to_str().unwrap(), ids.correlation_id.to_string());
        assert!(req.metadata().get("paigasus-request-id").is_none(), "the request id is per hop and is not forwarded");
    }

    #[tokio::test]
    async fn connect_succeeds_for_loopback_insecure() {
        let cfg = cfg("http://127.0.0.1:9090", IamTlsConfig::LoopbackInsecure);
        assert!(IamClient::connect(&cfg).is_ok(), "a lazy loopback connect must not fail without a live server");
    }

    #[tokio::test]
    async fn connect_succeeds_for_default_tls_system_trust() {
        // TLS with no CA and no client identity: the platform trust store. tonic builds the TLS
        // connector now, so this also loads the native roots.
        let cfg = cfg(
            "https://127.0.0.1:9090",
            IamTlsConfig::Tls {
                ca_cert_path: None,
                client_cert_path: None,
                client_key_path: None,
            },
        );
        assert!(IamClient::connect(&cfg).is_ok(), "a lazy TLS connect must not fail without a live server");
    }

    #[tokio::test]
    async fn connect_fails_for_mtls_with_only_client_cert() {
        let cfg = cfg(
            "https://iam.internal.example.com:9090",
            IamTlsConfig::Tls {
                ca_cert_path: None,
                client_cert_path: Some("does-not-need-to-exist-client.pem".to_string()),
                client_key_path: None,
            },
        );
        let err = IamClient::connect(&cfg).expect_err("a client cert without a key must be rejected");
        assert!(matches!(err, IamError::Connect(_)), "expected IamError::Connect, got {err:?}");
    }

    #[tokio::test]
    async fn connect_fails_for_an_invalid_address() {
        let err = IamClient::connect(&cfg("not a uri", IamTlsConfig::LoopbackInsecure)).expect_err("an invalid URI must be rejected");
        assert!(matches!(err, IamError::Connect(_)), "expected IamError::Connect, got {err:?}");
    }

    // ---- the time bounds of one call (spec §6.2: IAM unreachable gives a fast 503) --------------

    /// `call_timeout_ms` in the bound tests. It is far below the TCP connect timeout of the OS.
    const SHORT_MS: u64 = 200;
    /// The time a bounded call may take: three steps of 200 ms, with a large margin.
    const BUDGET: Duration = Duration::from_secs(2);

    /// A TCP address whose connect hangs. The guards keep the listener and its queue alive.
    struct HangingTarget {
        addr: std::net::SocketAddr,
        _listener: Option<tokio::net::TcpListener>,
        _queued: Vec<std::net::TcpStream>,
    }

    /// Linux drops the SYN of a connect when the accept queue of a listener is full, so the
    /// connect hangs. This needs no network. (macOS answers a full queue with a reset instead.)
    #[cfg(target_os = "linux")]
    fn hanging_tcp_target() -> HangingTarget {
        let socket = tokio::net::TcpSocket::new_v4().expect("socket");
        socket.bind("127.0.0.1:0".parse().unwrap()).expect("bind");
        let listener = socket.listen(0).expect("listen");
        let addr = listener.local_addr().expect("addr");
        // Fill the accept queue. Nothing accepts, so the first connect that hangs marks it full.
        let mut queued = Vec::new();
        for _ in 0..16 {
            match std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(200)) {
                Ok(stream) => queued.push(stream),
                Err(_) => break,
            }
        }
        HangingTarget {
            addr,
            _listener: Some(listener),
            _queued: queued,
        }
    }

    /// Other hosts: TEST-NET-1 (RFC 5737). It is never routed, so with a network the SYN gets
    /// no answer and the connect hangs.
    #[cfg(not(target_os = "linux"))]
    fn hanging_tcp_target() -> HangingTarget {
        HangingTarget {
            addr: "192.0.2.1:1".parse().unwrap(),
            _listener: None,
            _queued: Vec::new(),
        }
    }

    /// A local listener that accepts each connection and then sends nothing.
    async fn silent_server() -> std::net::SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((stream, _)) = listener.accept().await {
                held.push(stream);
            }
        });
        addr
    }

    /// Run one IAM call with `call_timeout_ms = SHORT_MS` and a 2 s budget. It must end in time,
    /// and with an error.
    async fn bounded_call(mut cfg: IamClientConfig) -> tonic::Code {
        cfg.call_timeout_ms = SHORT_MS;
        let client = IamClient::connect(&cfg).expect("lazy connect");
        let outcome = tokio::time::timeout(BUDGET, client.introspect_api_key("tok")).await;
        let result = outcome.unwrap_or_else(|_| panic!("the IAM call to {} did not end within {BUDGET:?}", cfg.grpc_addr));
        match result {
            Err(IamError::Rpc(status)) => status.code(),
            other => panic!("expected an IAM Rpc error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn the_call_timeout_bounds_a_tcp_connect_that_hangs() {
        let target = hanging_tcp_target();
        // Precondition: a plain TCP connect to the target hangs on this host. Without it, this
        // test would pass with no bound at all.
        let probe = tokio::time::timeout(Duration::from_millis(500), tokio::net::TcpStream::connect(target.addr)).await;
        assert!(
            probe.is_err(),
            "precondition failed: a TCP connect to {} does not hang on this host ({probe:?}); the test cannot prove the bound here",
            target.addr
        );
        let code = bounded_call(cfg(&format!("http://{}", target.addr), IamTlsConfig::LoopbackInsecure)).await;
        assert!(matches!(code, tonic::Code::Unavailable | tonic::Code::DeadlineExceeded), "{code:?}");
    }

    #[tokio::test]
    async fn the_call_timeout_bounds_a_tls_handshake_that_hangs() {
        let addr = silent_server().await;
        let tls = IamTlsConfig::Tls {
            ca_cert_path: None,
            client_cert_path: None,
            client_key_path: None,
        };
        let code = bounded_call(cfg(&format!("https://{addr}"), tls)).await;
        assert!(matches!(code, tonic::Code::Unavailable | tonic::Code::DeadlineExceeded), "{code:?}");
    }

    #[tokio::test]
    async fn the_call_timeout_bounds_a_silent_h2c_server() {
        let addr = silent_server().await;
        let code = bounded_call(cfg(&format!("http://{addr}"), IamTlsConfig::LoopbackInsecure)).await;
        assert_eq!(code, tonic::Code::DeadlineExceeded);
    }

    /// The whole-call bound is the only timer of a call. The thread is blocked past the bound, so every
    /// timer of the call is due at the next poll. A second timer in the endpoint would win with `Cancelled`.
    #[tokio::test]
    async fn a_late_poll_still_gives_deadline_exceeded() {
        let addr = silent_server().await;
        let call = tokio::spawn(bounded_call(cfg(&format!("http://{addr}"), IamTlsConfig::LoopbackInsecure)));
        tokio::time::sleep(Duration::from_millis(SHORT_MS / 2)).await;
        std::thread::sleep(Duration::from_millis(2 * SHORT_MS));
        assert_eq!(call.await.expect("the call task"), tonic::Code::DeadlineExceeded);
    }

    /// An h2c server that answers every gRPC call with `200` and `application/grpc` headers, and
    /// then sends no message and no trailers. Only the whole-call bound can end such a call.
    async fn headers_then_stall_server() -> std::net::SocketAddr {
        use axum::body::Body;
        use axum::http::{Response, header};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let app = axum::Router::new().fallback(|| async {
            Response::builder()
                .status(200)
                .header(header::CONTENT_TYPE, "application/grpc")
                .body(Body::from_stream(futures::stream::pending::<Result<axum::body::Bytes, std::io::Error>>()))
                .expect("a valid response")
        });
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        addr
    }

    #[tokio::test]
    async fn the_call_timeout_bounds_a_server_that_stalls_after_the_headers() {
        let addr = headers_then_stall_server().await;
        let mut config = cfg(&format!("http://{addr}"), IamTlsConfig::LoopbackInsecure);
        config.call_timeout_ms = SHORT_MS;
        let client = IamClient::connect(&config).expect("lazy connect");
        let caller = CallerCredential::ApiKey("k".into());
        // Each of the three calls must end within the budget, with `DeadlineExceeded`.
        let started = std::time::Instant::now();
        let key = tokio::time::timeout(BUDGET, client.introspect_api_key("tok"))
            .await
            .expect("IntrospectApiKey must end within the budget");
        let token = tokio::time::timeout(BUDGET, client.introspect_token("tok")).await.expect("Introspect must end within the budget");
        let authz = tokio::time::timeout(BUDGET, client.is_authorized_self(&caller, "p", "WriteInboxEvent", "r"))
            .await
            .expect("IsAuthorized must end within the budget");
        for (name, code) in [
            ("IntrospectApiKey", key.map(|_| ()).err()),
            ("Introspect", token.map(|_| ()).err()),
            ("IsAuthorized", authz.map(|_| ()).err()),
        ] {
            match code {
                Some(IamError::Rpc(status)) => assert_eq!(status.code(), tonic::Code::DeadlineExceeded, "{name}: {status:?}"),
                other => panic!("{name}: expected a DeadlineExceeded Rpc error, got {other:?}"),
            }
        }
        // Each call waited for its bound. Under load the headers can arrive after the bound, so
        // the elapsed time does not prove that they arrived.
        assert!(started.elapsed() >= Duration::from_millis(3 * SHORT_MS), "{:?}", started.elapsed());
    }

    #[test]
    fn rpc_error_preserves_status_code() {
        let err: IamError = tonic::Status::unavailable("iam is down").into();
        match err {
            IamError::Rpc(status) => {
                assert_eq!(status.code(), tonic::Code::Unavailable);
                assert_eq!(status.message(), "iam is down");
            }
            other => panic!("expected IamError::Rpc, got {other:?}"),
        }
    }

    // ---- ListAvailableModels (SMA-986) ------------------------------------------------------

    use std::sync::{Arc, Mutex};

    use paigasus_iam_core::model_registry::ApiSupport;
    use paigasus_proto::paigasus::iam::v1 as pb;
    use paigasus_proto::paigasus::iam::v1::model_service_server::{ModelService, ModelServiceServer};

    /// The `authorization` metadata and the `scope_prn` of one call.
    type SeenCall = (Option<String>, String);

    /// A fake `ModelService` that serves `ListAvailableModels` only.
    #[derive(Clone)]
    struct FakeModels {
        answer: Arc<Mutex<Option<pb::ListAvailableModelsResponse>>>,
        seen: Arc<Mutex<Vec<SeenCall>>>,
        hang: bool,
    }

    fn unimplemented_call<T>() -> Result<tonic::Response<T>, tonic::Status> {
        Err(tonic::Status::unimplemented("not served by this fake"))
    }

    #[tonic::async_trait]
    impl ModelService for FakeModels {
        async fn list_available_models(&self, request: Request<pb::ListAvailableModelsRequest>) -> Result<tonic::Response<pb::ListAvailableModelsResponse>, tonic::Status> {
            let bearer = request.metadata().get("authorization").map(|v| v.to_str().expect("ascii").to_owned());
            self.seen.lock().unwrap().push((bearer, request.get_ref().scope_prn.clone()));
            if self.hang {
                std::future::pending::<()>().await;
            }
            Ok(tonic::Response::new(self.answer.lock().unwrap().clone().unwrap_or_default()))
        }
        async fn put_model_credential(&self, _: Request<pb::PutModelCredentialRequest>) -> Result<tonic::Response<pb::PutModelCredentialResponse>, tonic::Status> {
            unimplemented_call()
        }
        async fn replace_model_credential_secret(&self, _: Request<pb::ReplaceModelCredentialSecretRequest>) -> Result<tonic::Response<pb::ReplaceModelCredentialSecretResponse>, tonic::Status> {
            unimplemented_call()
        }
        async fn delete_model_credential(&self, _: Request<pb::DeleteModelCredentialRequest>) -> Result<tonic::Response<pb::DeleteModelCredentialResponse>, tonic::Status> {
            unimplemented_call()
        }
        async fn list_model_credentials(&self, _: Request<pb::ListModelCredentialsRequest>) -> Result<tonic::Response<pb::ListModelCredentialsResponse>, tonic::Status> {
            unimplemented_call()
        }
        async fn put_model(&self, _: Request<pb::PutModelRequest>) -> Result<tonic::Response<pb::PutModelResponse>, tonic::Status> {
            unimplemented_call()
        }
        async fn delete_model(&self, _: Request<pb::DeleteModelRequest>) -> Result<tonic::Response<pb::DeleteModelResponse>, tonic::Status> {
            unimplemented_call()
        }
        async fn list_models(&self, _: Request<pb::ListModelsRequest>) -> Result<tonic::Response<pb::ListModelsResponse>, tonic::Status> {
            unimplemented_call()
        }
        async fn put_model_grant(&self, _: Request<pb::PutModelGrantRequest>) -> Result<tonic::Response<pb::PutModelGrantResponse>, tonic::Status> {
            unimplemented_call()
        }
        async fn delete_model_grant(&self, _: Request<pb::DeleteModelGrantRequest>) -> Result<tonic::Response<pb::DeleteModelGrantResponse>, tonic::Status> {
            unimplemented_call()
        }
        async fn list_model_grants(&self, _: Request<pb::ListModelGrantsRequest>) -> Result<tonic::Response<pb::ListModelGrantsResponse>, tonic::Status> {
            unimplemented_call()
        }
        async fn get_model_routes(&self, _: Request<pb::GetModelRoutesRequest>) -> Result<tonic::Response<pb::GetModelRoutesResponse>, tonic::Status> {
            unimplemented_call()
        }
        async fn get_scope_model_routes(&self, _: Request<pb::GetScopeModelRoutesRequest>) -> Result<tonic::Response<pb::GetScopeModelRoutesResponse>, tonic::Status> {
            unimplemented_call()
        }
        async fn get_route_credential(&self, _: Request<pb::GetRouteCredentialRequest>) -> Result<tonic::Response<pb::GetRouteCredentialResponse>, tonic::Status> {
            unimplemented_call()
        }
        async fn list_reseal_candidates(&self, _: Request<pb::ListResealCandidatesRequest>) -> Result<tonic::Response<pb::ListResealCandidatesResponse>, tonic::Status> {
            unimplemented_call()
        }
        async fn reseal_model_credential(&self, _: Request<pb::ResealModelCredentialRequest>) -> Result<tonic::Response<pb::ResealModelCredentialResponse>, tonic::Status> {
            unimplemented_call()
        }
    }

    /// Serve the fake on a loopback port and connect a real `IamClient` to it.
    async fn models_client(answer: Option<pb::ListAvailableModelsResponse>, hang: bool) -> (IamClient, FakeModels) {
        let fake = FakeModels {
            answer: Arc::new(Mutex::new(answer)),
            seen: Arc::default(),
            hang,
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let service = ModelServiceServer::new(fake.clone());
        tokio::spawn(async move {
            let _ = tonic::transport::Server::builder()
                .add_service(service)
                .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
                .await;
        });
        let mut config = cfg(&format!("http://{addr}"), IamTlsConfig::LoopbackInsecure);
        config.call_timeout_ms = SHORT_MS;
        (IamClient::connect(&config).expect("lazy connect"), fake)
    }

    fn wire_model(name: &str, provider: i32) -> pb::AvailableModel {
        pb::AvailableModel {
            name: name.to_owned(),
            provider,
            max_output_tokens: 4096,
            context_window_tokens: 200_000,
            owner_scope_prn: "prn:pgs:iam:::organization/0190a100-0000-7000-8000-0000000000a1".to_owned(),
            api_support: 0,
        }
    }

    #[tokio::test]
    async fn list_available_models_sends_the_gateway_key_as_bearer() {
        let answer = pb::ListAvailableModelsResponse {
            models: vec![
                wire_model("claude-a", pb::ModelProvider::Anthropic as i32),
                wire_model("gpt-b", pb::ModelProvider::Openai as i32),
                wire_model("local-c", pb::ModelProvider::OpenaiCompatible as i32),
            ],
        };
        let (client, fake) = models_client(Some(answer), false).await;
        let models = client.list_available_models(&CallerCredential::ApiKey("host-key".into())).await.expect("the list");
        assert_eq!(
            models,
            vec![
                AvailableModel {
                    name: "claude-a".into(),
                    provider: AvailableProvider::Anthropic,
                    max_output_tokens: 4096,
                    context_window_tokens: 200_000,
                    api_support: None,
                },
                AvailableModel {
                    name: "gpt-b".into(),
                    provider: AvailableProvider::OpenAi,
                    max_output_tokens: 4096,
                    context_window_tokens: 200_000,
                    api_support: Some(ApiSupport::Both),
                },
                AvailableModel {
                    name: "local-c".into(),
                    provider: AvailableProvider::OpenAiCompatible,
                    max_output_tokens: 4096,
                    context_window_tokens: 200_000,
                    api_support: Some(ApiSupport::Both),
                },
            ]
        );
        // The key is the `authorization` metadata. The request names no scope: an API key uses its own.
        assert_eq!(*fake.seen.lock().unwrap(), vec![(Some("Bearer host-key".to_owned()), String::new())]);
    }

    #[tokio::test]
    async fn an_empty_answer_is_an_empty_list() {
        let (client, _fake) = models_client(None, false).await;
        assert_eq!(client.list_available_models(&CallerCredential::ApiKey("k".into())).await.expect("the list"), Vec::new());
    }

    #[tokio::test]
    async fn an_unspecified_or_unknown_provider_fails_the_whole_call() {
        for value in [pb::ModelProvider::Unspecified as i32, 99] {
            let answer = pb::ListAvailableModelsResponse {
                models: vec![wire_model("ok", pb::ModelProvider::Anthropic as i32), wire_model("bad", value)],
            };
            let (client, _fake) = models_client(Some(answer), false).await;
            let err = client.list_available_models(&CallerCredential::ApiKey("k".into())).await.expect_err("a bad provider is an error");
            assert!(matches!(err, IamError::BadAnswer(_)), "{value}: {err:?}");
            assert!(!err.to_string().contains("bad"), "the error names no model: {err}");
        }
    }

    #[tokio::test]
    async fn list_available_models_is_bounded_by_the_call_timeout() {
        let (client, _fake) = models_client(None, true).await;
        let outcome = tokio::time::timeout(BUDGET, client.list_available_models(&CallerCredential::ApiKey("k".into())))
            .await
            .expect("the call ends within the budget");
        match outcome {
            Err(IamError::Rpc(status)) => assert_eq!(status.code(), tonic::Code::DeadlineExceeded),
            other => panic!("expected DeadlineExceeded, got {other:?}"),
        }
    }

    // ---- api_support of a listed model (SMA-996 D12) ----------------------------------------

    fn wire_model_with_api_support(name: &str, provider: pb::ModelProvider, api_support: i32) -> pb::AvailableModel {
        pb::AvailableModel {
            api_support,
            ..wire_model(name, provider as i32)
        }
    }

    /// The `(name, api_support)` of each model that the client returns.
    async fn listed_api_support(client: &IamClient) -> Vec<(String, Option<ApiSupport>)> {
        let models = client.list_available_models(&CallerCredential::ApiKey("k".into())).await.expect("the list");
        models.into_iter().map(|m| (m.name, m.api_support)).collect()
    }

    fn answer(models: Vec<pb::AvailableModel>) -> Option<pb::ListAvailableModelsResponse> {
        Some(pb::ListAvailableModelsResponse { models })
    }

    #[tokio::test]
    async fn an_unspecified_api_support_is_both_for_openai_and_none_for_anthropic() {
        let unspecified = pb::ModelApiSupport::Unspecified as i32;
        let models = vec![
            wire_model_with_api_support("claude", pb::ModelProvider::Anthropic, unspecified),
            wire_model_with_api_support("gpt", pb::ModelProvider::Openai, unspecified),
            wire_model_with_api_support("local", pb::ModelProvider::OpenaiCompatible, unspecified),
        ];
        let (client, _fake) = models_client(answer(models), false).await;
        assert_eq!(
            listed_api_support(&client).await,
            vec![("claude".into(), None), ("gpt".into(), Some(ApiSupport::Both)), ("local".into(), Some(ApiSupport::Both))]
        );
    }

    #[tokio::test]
    async fn a_stored_api_support_is_kept_for_openai_and_dropped_for_anthropic() {
        let chat = pb::ModelApiSupport::ChatCompletions as i32;
        let responses = pb::ModelApiSupport::Responses as i32;
        let models = vec![
            wire_model_with_api_support("claude", pb::ModelProvider::Anthropic, responses),
            wire_model_with_api_support("gpt", pb::ModelProvider::Openai, responses),
            wire_model_with_api_support("local", pb::ModelProvider::OpenaiCompatible, chat),
        ];
        let (client, _fake) = models_client(answer(models), false).await;
        assert_eq!(
            listed_api_support(&client).await,
            vec![
                ("claude".into(), None),
                ("gpt".into(), Some(ApiSupport::Responses)),
                ("local".into(), Some(ApiSupport::ChatCompletions))
            ]
        );
    }

    #[tokio::test]
    async fn an_old_iam_without_the_field_gives_both_api_support() {
        // An IAM from before the field sends no `api_support`, so it decodes as the default 0.
        let model = pb::AvailableModel {
            name: "gpt".into(),
            provider: pb::ModelProvider::Openai as i32,
            ..Default::default()
        };
        let (client, _fake) = models_client(answer(vec![model]), false).await;
        assert_eq!(listed_api_support(&client).await, vec![("gpt".into(), Some(ApiSupport::Both))]);
    }

    #[tokio::test]
    async fn an_unknown_api_support_skips_only_that_model() {
        let models = vec![
            wire_model_with_api_support("first", pb::ModelProvider::Openai, 0),
            wire_model_with_api_support("newer", pb::ModelProvider::Openai, 99),
            wire_model_with_api_support("last", pb::ModelProvider::Anthropic, 0),
        ];
        let (client, _fake) = models_client(answer(models), false).await;
        assert_eq!(listed_api_support(&client).await, vec![("first".into(), Some(ApiSupport::Both)), ("last".into(), None)]);
    }

    #[tokio::test]
    async fn an_unknown_api_support_warns_once_until_it_decodes_again() {
        const WARNING: &str = "IAM listed a model with an unknown api_support value; the agent host does not serve it";
        let listed = |value: i32| answer(vec![wire_model_with_api_support("newer", pb::ModelProvider::Openai, value)]);
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let warnings = || logs.text().matches(WARNING).count();
        let (client, fake) = models_client(listed(99), false).await;

        assert_eq!(listed_api_support(&client).await, Vec::new());
        assert_eq!(listed_api_support(&client).await, Vec::new());
        assert_eq!(warnings(), 1, "{}", logs.text());
        assert!(logs.text().contains("newer") && logs.text().contains("99"), "{}", logs.text());

        *fake.answer.lock().unwrap() = listed(pb::ModelApiSupport::ChatCompletions as i32);
        assert_eq!(listed_api_support(&client).await, vec![("newer".into(), Some(ApiSupport::ChatCompletions))]);
        *fake.answer.lock().unwrap() = listed(99);
        assert_eq!(listed_api_support(&client).await, Vec::new());
        assert_eq!(warnings(), 2, "{}", logs.text());
    }

    /// Sweep item 4: a model that IAM no longer lists leaves the set of reported names. When it
    /// comes back with an unknown value (a delete and a new create), it warns again.
    #[tokio::test]
    async fn an_unknown_api_support_warns_again_after_the_model_left_the_list() {
        const WARNING: &str = "IAM listed a model with an unknown api_support value; the agent host does not serve it";
        let newer = || wire_model_with_api_support("newer", pb::ModelProvider::Openai, 99);
        let other = || wire_model_with_api_support("other", pb::ModelProvider::Openai, 0);
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let warnings = || logs.text().matches(WARNING).count();
        let (client, fake) = models_client(answer(vec![newer(), other()]), false).await;

        assert_eq!(listed_api_support(&client).await, vec![("other".into(), Some(ApiSupport::Both))]);
        assert_eq!(warnings(), 1, "{}", logs.text());
        *fake.answer.lock().unwrap() = answer(vec![other()]);
        listed_api_support(&client).await;
        *fake.answer.lock().unwrap() = answer(vec![newer(), other()]);
        assert_eq!(listed_api_support(&client).await, vec![("other".into(), Some(ApiSupport::Both))]);
        assert_eq!(warnings(), 2, "the model came back: {}", logs.text());
    }

    #[test]
    fn host_org_is_the_org_of_an_org_scoped_key_only() {
        let org = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000a1);
        let key = |scope: &str| IntrospectApiKeyResponse {
            scope_prn: scope.to_owned(),
            ..Default::default()
        };
        assert_eq!(host_org(&key(&format!("prn:pgs:iam:::organization/{org}"))), Some(org));
        assert_eq!(host_org(&key(&format!("prn:pgs:iam:{org}:team/{}", Uuid::from_u128(5)))), None, "a team scope is not an org");
        assert_eq!(host_org(&key("prn:pgs:iam:::root/root")), None);
        assert_eq!(host_org(&key("")), None);
    }
}
