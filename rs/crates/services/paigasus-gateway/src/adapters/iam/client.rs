// SPDX-License-Identifier: Apache-2.0

//! Outbound IAM gRPC adapter: a `tonic` client that (a) introspects a caller-presented API key
//! (bearer-EXEMPT — the token travels in the request body) and (b) performs the **self-query**
//! `IsAuthorized` (the D9 security invariant — the gateway asks IAM whether *its own caller* may
//! act, presenting that caller's own key as the bearer and that caller's own SA PRN as the
//! principal).
//!
//! The [`Iam`] port trait is the seam G5's auth middleware depends on: it lets G5's decision
//! table be unit-tested against a fake IAM (no live server), while G7 wires the real
//! [`IamClient`]. This module builds requests *faithfully from its arguments* and never invents
//! a principal — the self-query invariant (principal == the introspected caller SA **and**
//! bearer == that same caller's own key) is guaranteed at G5's call site, which passes both from
//! the same inbound request.

use async_trait::async_trait;
use paigasus_iam_core::model_registry::RecordState;
use paigasus_proto::paigasus::iam::v1::authn_service_client::AuthnServiceClient;
use paigasus_proto::paigasus::iam::v1::authorization_service_client::AuthorizationServiceClient;
use paigasus_proto::paigasus::iam::v1::model_service_client::ModelServiceClient;
use paigasus_proto::paigasus::iam::v1::tenancy_service_client::TenancyServiceClient;
use std::collections::BTreeMap;
use std::time::Duration;

use paigasus_proto::paigasus::iam::v1::{
    AuthorizeAuditedRequest, GetProjectRequest, GetTeamRequest, IntrospectApiKeyRequest, IntrospectApiKeyResponse, IntrospectRequest, IntrospectResponse, IsAuthorizedRequest,
    ListModelCredentialsRequest, ModelCredential,
};

pub use paigasus_proto::paigasus::iam::v1::DpopContext;
use tonic::Request;
use tonic::metadata::MetadataValue;
use tonic::transport::{Certificate, Channel, ClientTlsConfig, Identity};
use tonic_health::pb::HealthCheckRequest;
use tonic_health::pb::health_check_response::ServingStatus;
use tonic_health::pb::health_client::HealthClient;
use uuid::Uuid;

use crate::adapters::model_source::iam::state_of;
use crate::config::{IamClientConfig, IamTlsConfig};

/// Errors from the outbound IAM adapter. Two variants by design — G5 maps each to an HTTP
/// status:
/// - [`IamError::Connect`] is a boot-/build-time channel or TLS-material failure (invalid URI,
///   unreadable/mismatched certs, a caller key that cannot form a valid metadata value). With
///   `connect_lazy` this is a startup-time fault, not a per-request one (a dead IAM surfaces
///   later as `Rpc(Status::Unavailable)`); G5 maps it to 503.
/// - [`IamError::Rpc`] preserves the whole `tonic::Status` a call returned, so G5 can branch on
///   `Status::code()` (`Unavailable`/`DeadlineExceeded` → 503, `Unauthenticated` → 401,
///   `PermissionDenied` → context-dependent). The status→HTTP mapping itself is G5's job — this
///   adapter only preserves the `Status` intact (never flattening it to a string).
#[derive(Debug, thiserror::Error)]
pub enum IamError {
    /// Channel/URI/TLS-material build failure (boot time under `connect_lazy`).
    #[error("failed to build the IAM gRPC channel: {0}")]
    Connect(String),

    /// An IAM call returned a gRPC `Status`. Preserved whole so G5 maps by `.code()`.
    #[error("IAM gRPC call failed: {0}")]
    Rpc(#[from] tonic::Status),
}

/// The credential that the self-query presents to IAM (SMA-700 4.10). `ApiKey` and `Bearer`
/// both send `authorization: Bearer <secret>`; `Dpop` sends `authorization: DPoP <token>` and the
/// one `dpop: <proof>` that IAM's `IsAuthorized` follow-up needs. `Debug` prints no secret.
#[derive(Clone, PartialEq, Eq)]
pub enum CallerCredential {
    ApiKey(String),
    Bearer(String),
    Dpop { token: String, proof: String },
}

impl std::fmt::Debug for CallerCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            CallerCredential::ApiKey(_) => "ApiKey(..)",
            CallerCredential::Bearer(_) => "Bearer(..)",
            CallerCredential::Dpop { .. } => "Dpop { .. }",
        })
    }
}

/// The answer of IAM's gRPC health for the service "" (SMA-937). Only `SERVING` is `Serving`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IamHealth {
    Serving,
    NotServing,
}

/// `SERVING` is `Serving`. Every other value is `NotServing`, unknown values included.
pub(crate) fn iam_health_from_status(status: i32) -> IamHealth {
    if status == ServingStatus::Serving as i32 { IamHealth::Serving } else { IamHealth::NotServing }
}

/// One credential of a scope, as `ListModelCredentials` names it (SMA-995). It holds no secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialSummary {
    pub id: Uuid,
    pub state: RecordState,
    pub generation: i64,
}

/// Port trait for the IAM calls the gateway's auth middleware makes. Deliberately minimal —
/// exactly the operations G5/G7 need — so it can be faked in the decision-table unit tests (an
/// `Arc<dyn Iam>`), while G7 injects the real [`IamClient`]. `#[async_trait]` (rather than a
/// native async-fn-in-trait) because the trait is consumed as a trait object (`dyn Iam`), which
/// AFIT does not yet support object-safely.
#[async_trait]
pub trait Iam: Send + Sync {
    /// Introspect a caller-presented API key. **Bearer-EXEMPT**: the token is the request body,
    /// so NO `authorization` metadata is attached (IAM's introspect path does not read it —
    /// attaching a bearer would be a protocol error).
    async fn introspect_api_key(&self, token: &str) -> Result<IntrospectApiKeyResponse, IamError>;

    /// The self-query `IsAuthorized` (D9). The caller's own credential rides as the
    /// `authorization` metadata AND `principal_prn` is that same caller's PRN — so IAM sees a
    /// principal asking about *itself* and applies no cross-principal exposure gate. For a DPoP
    /// caller (SMA-700) the credential is the DPoP follow-up: the same token and the same proof
    /// that `introspect_token` carried. This method builds the request faithfully from its
    /// arguments; the invariant that `principal_prn` really is the introspected caller is
    /// enforced by the call site, which sources both from the same inbound request.
    async fn is_authorized_self(&self, caller: &CallerCredential, principal_prn: &str, action: &str, resource_prn: &str) -> Result<bool, IamError>;

    /// Introspect a caller-presented OIDC token (IAM's `AuthnService.Introspect`). **Bearer-
    /// EXEMPT**, exactly like [`Iam::introspect_api_key`]: the token is the request body, so no
    /// `authorization` metadata is attached. `dpop` is the client's DPoP context (SMA-700);
    /// `None` is the Bearer scheme.
    ///
    /// Used by BOTH middlewares as their second leg: capability discovery accepts a console
    /// user's own session (ADR-0020 D4), and since SMA-635 the chat path accepts an OIDC caller
    /// too (it then authorizes the user against one organization).
    async fn introspect_token(&self, token: &str, dpop: Option<DpopContext>) -> Result<IntrospectResponse, IamError>;

    /// The self-query `AuthorizeAudited` (SMA-802): like [`Iam::is_authorized_self`], but IAM also
    /// writes one audit row with `detail` for the allowed or denied decision. The caller's own
    /// credential rides as the `authorization` metadata. A gRPC failure is preserved whole in
    /// [`IamError::Rpc`], so the route can tell `InvalidArgument`, `Unavailable` and
    /// `Unimplemented` (an old IAM) apart. There is NO default body: each fake states its answer.
    async fn authorize_audited(&self, caller: &CallerCredential, principal_prn: &str, action: &str, resource_prn: &str, detail: &BTreeMap<String, String>) -> Result<bool, IamError>;

    /// The credentials of the scope `scope_prn` (SMA-995). The CALLER's own credential rides as the
    /// `authorization` metadata, never the gateway's service credential: IAM then proves that the
    /// caller can read the scope, and that each key belongs to it. A gRPC failure is preserved
    /// whole in [`IamError::Rpc`]. A malformed row fails the whole answer with `Internal`.
    /// There is NO default body: each fake states its answer.
    async fn list_model_credentials(&self, caller: &CallerCredential, scope_prn: &str) -> Result<Vec<CredentialSummary>, IamError>;

    /// IAM's gRPC health for the service "" (SMA-937). Bearer-exempt; carries no correlation id.
    /// There is NO default body: each fake states its answer.
    async fn health(&self) -> Result<IamHealth, IamError>;
}

/// The question `InvokeAgent` on one agent (SMA-1040). It is a port of its own, because only the agent
/// routes ask it and only this question has a context.
#[async_trait]
pub trait AgentAuthz: Send + Sync {
    /// The self-query of [`Iam::is_authorized_self`] for the action `InvokeAgent`, with the context
    /// `entry_path`.
    async fn can_invoke_agent(&self, caller: &CallerCredential, principal_prn: &str, agent_prn: &str, entry_path: &str) -> Result<bool, IamError>;
}

/// A team or a project as IAM stores it (SMA-1158): its PRN and the PRN of its organization.
/// `Debug` shows no PRN.
#[derive(Clone, PartialEq, Eq)]
pub struct StoredNode {
    pub prn: String,
    pub org_prn: String,
}

impl std::fmt::Debug for StoredNode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StoredNode { .. }")
    }
}

/// The kind of a node below an organization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    Team,
    Project,
}

/// The read of one team or project (SMA-1158), the proof of its organization. It is a port of its
/// own, because only the usage reads ask it. IAM answers only when the stored PRN of the node is
/// `prn`, so a forged organization slot gets an error.
#[async_trait]
pub trait TenancyNodes: Send + Sync {
    /// `GetTeam` or `GetProject` with the credential of the caller.
    async fn stored_node(&self, caller: &CallerCredential, kind: NodeKind, prn: &str) -> Result<StoredNode, IamError>;
}

#[async_trait]
impl TenancyNodes for IamClient {
    async fn stored_node(&self, caller: &CallerCredential, kind: NodeKind, prn: &str) -> Result<StoredNode, IamError> {
        let mut tenancy = self.tenancy.clone();
        let missing = || IamError::Rpc(tonic::Status::internal("malformed IAM node answer"));
        match kind {
            NodeKind::Team => {
                let mut req = with_correlation(Request::new(GetTeamRequest { prn: prn.to_owned() }));
                attach_credential(&mut req, caller)?;
                let node = bounded(self.call_timeout, Duration::ZERO, tenancy.get_team(req)).await?.into_inner().team.ok_or_else(missing)?;
                Ok(StoredNode { prn: node.prn, org_prn: node.org_prn })
            }
            NodeKind::Project => {
                let mut req = with_correlation(Request::new(GetProjectRequest { prn: prn.to_owned() }));
                attach_credential(&mut req, caller)?;
                let node = bounded(self.call_timeout, Duration::ZERO, tenancy.get_project(req)).await?.into_inner().project.ok_or_else(missing)?;
                Ok(StoredNode { prn: node.prn, org_prn: node.org_prn })
            }
        }
    }
}

/// The wire action of the agent routes.
const INVOKE_AGENT_ACTION: &str = "InvokeAgent";

#[async_trait]
impl AgentAuthz for IamClient {
    async fn can_invoke_agent(&self, caller: &CallerCredential, principal_prn: &str, agent_prn: &str, entry_path: &str) -> Result<bool, IamError> {
        let mut req = self_authorize_request(caller, principal_prn, INVOKE_AGENT_ACTION, agent_prn)?;
        req.get_mut().context.insert("entry_path".to_owned(), entry_path.to_owned());
        let mut authz = self.authz.clone();
        let resp = bounded(self.call_timeout, Duration::ZERO, authz.is_authorized(req)).await?;
        Ok(resp.into_inner().allowed)
    }
}

/// The real IAM adapter: one lazily-connected `tonic` [`Channel`] shared by the generated
/// service clients (cloning a `Channel` — and hence a generated client — is cheap; it shares the
/// underlying connection pool).
#[derive(Clone, Debug)]
pub struct IamClient {
    authn: AuthnServiceClient<Channel>,
    authz: AuthorizationServiceClient<Channel>,
    health: HealthClient<Channel>,
    models: ModelServiceClient<Channel>,
    tenancy: TenancyServiceClient<Channel>,
    /// `iam.call_timeout_ms`. It bounds each whole call (see [`bounded`]).
    call_timeout: Duration,
}

impl IamClient {
    /// Build the IAM channel from config and return a client over it. Uses `connect_lazy` so IAM
    /// being unreachable at gateway boot does NOT block startup — the first RPC then surfaces
    /// `Status::Unavailable` (→ 503) and `/readyz` reads IAM's gRPC health (SMA-937), not
    /// reachability only. TLS (D8) is derived from `cfg.tls`; see [`build_channel`].
    /// `cfg.call_timeout_ms` bounds each whole call: the wait for a connection, the response
    /// headers, the response message and the trailers ([`bounded`]). It also bounds the TCP connect and the TLS handshake one by one.
    ///
    /// `async` even though `connect_lazy` performs no I/O: the signature is what G7 awaits, and a
    /// future eager-connect variant would slot in without a call-site change.
    pub async fn connect(cfg: &IamClientConfig) -> Result<Self, IamError> {
        let channel = build_channel(cfg)?;
        Ok(Self {
            authn: AuthnServiceClient::new(channel.clone()),
            authz: AuthorizationServiceClient::new(channel.clone()),
            health: HealthClient::new(channel.clone()),
            models: ModelServiceClient::new(channel.clone()),
            tenancy: TenancyServiceClient::new(channel),
            call_timeout: Duration::from_millis(cfg.call_timeout_ms),
        })
    }
}

#[async_trait]
impl Iam for IamClient {
    async fn introspect_api_key(&self, token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
        let mut authn = self.authn.clone();
        let resp = bounded(self.call_timeout, Duration::ZERO, authn.introspect_api_key(introspect_request(token))).await?;
        Ok(resp.into_inner())
    }

    async fn is_authorized_self(&self, caller: &CallerCredential, principal_prn: &str, action: &str, resource_prn: &str) -> Result<bool, IamError> {
        let req = self_authorize_request(caller, principal_prn, action, resource_prn)?;
        let mut authz = self.authz.clone();
        let resp = bounded(self.call_timeout, Duration::ZERO, authz.is_authorized(req)).await?;
        Ok(resp.into_inner().allowed)
    }

    async fn introspect_token(&self, token: &str, dpop: Option<DpopContext>) -> Result<IntrospectResponse, IamError> {
        let mut authn = self.authn.clone();
        let resp = bounded(self.call_timeout, Duration::ZERO, authn.introspect(token_introspect_request(token, dpop))).await?;
        Ok(resp.into_inner())
    }

    async fn authorize_audited(&self, caller: &CallerCredential, principal_prn: &str, action: &str, resource_prn: &str, detail: &BTreeMap<String, String>) -> Result<bool, IamError> {
        let req = audited_request(caller, principal_prn, action, resource_prn, detail)?;
        let mut authz = self.authz.clone();
        let resp = bounded(self.call_timeout, AUDIT_WRITE_ALLOWANCE, authz.authorize_audited(req)).await?;
        Ok(resp.into_inner().allowed)
    }

    async fn list_model_credentials(&self, caller: &CallerCredential, scope_prn: &str) -> Result<Vec<CredentialSummary>, IamError> {
        let req = list_credentials_request(caller, scope_prn)?;
        let mut models = self.models.clone();
        let resp = bounded(self.call_timeout, Duration::ZERO, models.list_model_credentials(req)).await?;
        resp.into_inner().credentials.iter().map(credential_summary).collect()
    }

    async fn health(&self) -> Result<IamHealth, IamError> {
        let mut health = self.health.clone();
        // Not `with_correlation`: the health call is not part of a request (SMA-937 D10).
        let resp = bounded(self.call_timeout, Duration::ZERO, health.check(Request::new(HealthCheckRequest { service: String::new() }))).await?;
        Ok(iam_health_from_status(resp.into_inner().status))
    }
}

/// The extra time of `authorize_audited`: IAM waits up to this long for its audit insert AFTER it
/// has decided (`AUDIT_WRITE_TIMEOUT` in `paigasus-iam/src/adapters/grpc/authz.rs`, 2 s). A limit of
/// `iam.call_timeout_ms` alone could give a 503 after IAM committed an `Allowed` row, and a retry
/// would add a second row. Keep it equal to the IAM constant. The export route has its own
/// deadline (`decision_log.export.timeout_secs`), which wraps this call and stays the upper limit.
const AUDIT_WRITE_ALLOWANCE: Duration = Duration::from_secs(2);

/// Bound one whole unary call by `limit`. This is the only timer of a call. The endpoint has no
/// `timeout`, and it must not get one. The `GrpcTimeout` of tonic stops when the response HEADERS
/// arrive, so the generated client could then decode the message and read the trailers with no
/// bound. A second timer of the same length also races this one: when a poll is late, both timers
/// are due, and the endpoint timer can win with `Cancelled`, which the callers do not treat as an
/// IAM outage. The limit is `call_timeout` plus `allowance`. The allowance is zero, except for the
/// audited call ([`AUDIT_WRITE_ALLOWANCE`]). On expiry the call is dropped, and the result is
/// `Status::deadline_exceeded`. The text names the key, its value and the allowance that applied.
/// It holds no secret.
async fn bounded<T>(call_timeout: Duration, allowance: Duration, call: impl std::future::Future<Output = Result<T, tonic::Status>>) -> Result<T, IamError> {
    match tokio::time::timeout(call_timeout + allowance, call).await {
        Ok(result) => result.map_err(IamError::from),
        Err(_) => {
            let text = if allowance.is_zero() {
                format!("the IAM call did not end within iam.call_timeout_ms ({} ms)", call_timeout.as_millis())
            } else {
                format!(
                    "the IAM call did not end within iam.call_timeout_ms ({} ms) plus {} ms for the audit write",
                    call_timeout.as_millis(),
                    allowance.as_millis()
                )
            };
            Err(IamError::Rpc(tonic::Status::deadline_exceeded(text)))
        }
    }
}

/// Attach the ambient correlation id to an outbound IAM call, so one id spans both services'
/// logs and IAM's audit rows (§4.4). A `None` scope (background work) attaches nothing rather
/// than a nil UUID — IAM then mints its own. The request id is deliberately NOT forwarded: IAM
/// mints its own per hop, which is what keeps the two distinguishable in a stitched trace.
pub(crate) fn with_correlation<T>(mut req: Request<T>) -> Request<T> {
    if let Some(ids) = paigasus_observability::current_ids()
        && let Ok(value) = ids.correlation_id.to_string().parse()
    {
        req.metadata_mut().insert(paigasus_observability::correlation::CORRELATION_ID_HEADER, value);
    }
    req
}

/// Build the `IntrospectApiKey` request. **No `authorization` metadata** — the introspect call is
/// bearer-exempt (the token is the body). Extracted so its bearer-exemption is unit-testable
/// without a live server.
fn introspect_request(token: &str) -> Request<IntrospectApiKeyRequest> {
    with_correlation(Request::new(IntrospectApiKeyRequest { token: token.to_owned() }))
}

/// Build the `Introspect` request: the token and the optional DPoP context in the body, **no**
/// `authorization` metadata (bearer-exempt). The third `with_correlation` site, extracted so a
/// unit test reaches it.
fn token_introspect_request(token: &str, dpop: Option<DpopContext>) -> Request<IntrospectRequest> {
    with_correlation(Request::new(IntrospectRequest { token: token.to_owned(), dpop }))
}

/// Build the self-query `IsAuthorized` request: the message carries the caller's own SA PRN as
/// `principal_prn`, and the caller's own credential rides in the `authorization` metadata
/// (IAM resolves that credential to the SAME principal — that pairing is exactly what makes it a
/// *self* query with no cross-principal gate). `context` is empty (M0 sends no ABAC attributes).
///
/// SMA-700: a DPoP caller adds one `dpop` entry.
///
/// A credential that cannot form a valid metadata value → [`IamError::Connect`] (a plumbing
/// failure, not a live-call `Status`; it should not occur for a key that already passed the
/// inbound bearer parse). Extracted so the D9 wiring — metadata AND body — is unit-testable
/// without a live server.
fn self_authorize_request(caller: &CallerCredential, principal_prn: &str, action: &str, resource_prn: &str) -> Result<Request<IsAuthorizedRequest>, IamError> {
    let mut req = with_correlation(Request::new(IsAuthorizedRequest {
        principal_prn: principal_prn.to_owned(),
        action: action.to_owned(),
        resource_prn: resource_prn.to_owned(),
        context: Default::default(),
    }));
    attach_credential(&mut req, caller)?;
    Ok(req)
}

/// Build the self-query `AuthorizeAudited` request (SMA-802). The caller's credential rides in
/// the metadata exactly as in [`self_authorize_request`]; `detail` is the audit detail map.
fn audited_request(caller: &CallerCredential, principal_prn: &str, action: &str, resource_prn: &str, detail: &BTreeMap<String, String>) -> Result<Request<AuthorizeAuditedRequest>, IamError> {
    let mut req = with_correlation(Request::new(AuthorizeAuditedRequest {
        principal_prn: principal_prn.to_owned(),
        action: action.to_owned(),
        resource_prn: resource_prn.to_owned(),
        detail: detail.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
    }));
    attach_credential(&mut req, caller)?;
    Ok(req)
}

/// Build the `ListModelCredentials` request (SMA-995). The caller's credential rides in the
/// metadata exactly as in [`self_authorize_request`].
fn list_credentials_request(caller: &CallerCredential, scope_prn: &str) -> Result<Request<ListModelCredentialsRequest>, IamError> {
    let mut req = with_correlation(Request::new(ListModelCredentialsRequest { scope_prn: scope_prn.to_owned() }));
    attach_credential(&mut req, caller)?;
    Ok(req)
}

/// One row of `ListModelCredentials`. A wrong shape is an `Internal` status; its text names the
/// field and no value.
fn credential_summary(row: &ModelCredential) -> Result<CredentialSummary, IamError> {
    let malformed = |why: &str| IamError::Rpc(tonic::Status::internal(format!("malformed IAM credential row: {why}")));
    Ok(CredentialSummary {
        id: Uuid::try_parse(&row.id).map_err(|_| malformed("the id is not a UUID"))?,
        state: state_of(row.state).map_err(|_| malformed("the state is unspecified or unknown"))?,
        generation: row.generation,
    })
}

/// Put the caller's own credential in the `authorization` metadata (and the `dpop` proof for a
/// DPoP caller). Shared by every request that acts as the caller.
fn attach_credential<T>(req: &mut Request<T>, caller: &CallerCredential) -> Result<(), IamError> {
    let (authorization, proof) = match caller {
        CallerCredential::ApiKey(secret) | CallerCredential::Bearer(secret) => (format!("Bearer {secret}"), None),
        CallerCredential::Dpop { token, proof } => (format!("DPoP {token}"), Some(proof)),
    };
    // The error text of `try_from` names no value, so no credential reaches the message.
    let authorization = MetadataValue::try_from(authorization).map_err(|e| IamError::Connect(format!("the caller credential is not a valid `authorization` metadata value: {e}")))?;
    req.metadata_mut().insert("authorization", authorization);
    if let Some(proof) = proof {
        let proof = MetadataValue::try_from(proof.as_str()).map_err(|e| IamError::Connect(format!("the DPoP proof is not a valid `dpop` metadata value: {e}")))?;
        req.metadata_mut().insert("dpop", proof);
    }
    Ok(())
}

/// The time of an idle HTTP/2 connection before the client sends a keep-alive PING.
const KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(10);
/// The time the client waits for the answer to a PING before it closes the connection.
const KEEP_ALIVE_TIMEOUT: Duration = Duration::from_secs(5);

/// Build the shared tonic [`Channel`] from config. `connect_lazy` defers the TCP handshake to the
/// first RPC, so an IAM that is unreachable at boot doesn't fail startup. TLS material, however,
/// IS assembled eagerly here (tonic builds the TLS connector when `tls_config` is called), so a
/// malformed cert/key or missing trust store fails fast at boot rather than silently on the first
/// request.
pub(crate) fn build_channel(cfg: &IamClientConfig) -> Result<Channel, IamError> {
    build_link_channel("iam", &cfg.grpc_addr, &cfg.tls, cfg.call_timeout_ms).map_err(IamError::Connect)
}

/// The channel of one gRPC link: IAM, or the agent host (SMA-1063). `table` is the config table of the
/// link, for the error text. The caller ran `config::validate_grpc_link` for the address.
pub(crate) fn build_link_channel(table: &str, grpc_addr: &str, tls: &IamTlsConfig, call_timeout_ms: u64) -> Result<Channel, String> {
    let endpoint = Channel::from_shared(grpc_addr.to_owned()).map_err(|e| format!("invalid {table}.grpc_addr {grpc_addr:?}: {e}"))?;
    // `bounded` is the only timer of a call. Do not add `Endpoint::timeout` here: it has the same
    // length, and under load it wins the race with `Cancelled` instead of `DeadlineExceeded`.
    // `connect_timeout` ends the background connect attempt of the channel. `bounded` already ends
    // each request. Without this limit the attempt would run until the TCP connect timeout of the
    // OS (about 75 s on macOS, about 2 min on Linux). It is also the only connect bound of
    // `IamPolicySource`, which shares this channel and has no `bounded` call.
    let call_timeout = Duration::from_millis(call_timeout_ms);
    let endpoint = endpoint.connect_timeout(call_timeout);
    // HTTP/2 keep-alive. After a silent connection loss (a peer or a NAT that drops state with no
    // FIN or RST) every call would hit `bounded` until TCP gives up, which takes minutes.
    // `keep_alive_while_idle` is required: `bounded` drops the stream (2 s by default) before a PING
    // is due, so the connection looks idle. Without it hyper sends no PING. With it, hyper sends a
    // PING after `KEEP_ALIVE_INTERVAL` of silence and closes the connection when no answer comes
    // within `KEEP_ALIVE_TIMEOUT`. The channel then reconnects on the next call. The peer is our
    // IAM (tonic), which does not limit PINGs. A proxy in between that limits PINGs must allow one
    // per 10 s. `IamPolicySource` shares this channel and gains the same recovery. There is no
    // config key.
    let endpoint = endpoint
        .http2_keep_alive_interval(KEEP_ALIVE_INTERVAL)
        .keep_alive_timeout(KEEP_ALIVE_TIMEOUT)
        .keep_alive_while_idle(true);

    let endpoint = match tls {
        // Explicit loopback opt-out (G3's `validate` already proved the host is loopback): plain
        // h2c, no TLS. The channel scheme still comes from `grpc_addr` (e.g. `http://`).
        IamTlsConfig::LoopbackInsecure => endpoint,
        IamTlsConfig::Tls {
            ca_cert_path,
            client_cert_path,
            client_key_path,
        } => {
            let tls = build_tls_config(table, ca_cert_path, client_cert_path, client_key_path, call_timeout)?;
            endpoint.tls_config(tls).map_err(|e| format!("invalid {table}.tls config: {e}"))?
        }
    };

    Ok(endpoint.connect_lazy())
}

/// Assemble the [`ClientTlsConfig`] (D8) — aws-lc-rs-backed rustls via the crate's `tls-aws-lc` feature.
///
/// Trust anchors: a configured `ca_cert_path` **pins** trust to that CA alone — the typical
/// private-CA / self-signed posture for an internal IAM link carrying raw API keys (narrower, and
/// therefore stronger, than also honouring every public root). With no `ca_cert_path` we fall
/// back to the platform trust store (`with_native_roots`, the crate's `tls-native-roots` feature)
/// for a publicly-issued server cert.
///
/// mTLS: a client [`Identity`] is added only when BOTH the client cert and key are configured;
/// exactly one of the two is a misconfiguration and is rejected (both-or-neither). The pairing is
/// checked BEFORE any file I/O so a mismatched config fails the same way whether or not the
/// referenced files exist.
///
/// `handshake_timeout` bounds the TLS handshake.
fn build_tls_config(table: &str, ca_cert_path: &Option<String>, client_cert_path: &Option<String>, client_key_path: &Option<String>, handshake_timeout: Duration) -> Result<ClientTlsConfig, String> {
    // Both-or-neither client cert/key pairing — validated first (fail fast, before file I/O).
    let identity = match (client_cert_path, client_key_path) {
        (Some(cert_path), Some(key_path)) => {
            let cert = std::fs::read(cert_path).map_err(|e| format!("failed to read {table}.tls client_cert_path {cert_path:?}: {e}"))?;
            let key = std::fs::read(key_path).map_err(|e| format!("failed to read {table}.tls client_key_path {key_path:?}: {e}"))?;
            Some(Identity::from_pem(cert, key))
        }
        (None, None) => None,
        (Some(_), None) | (None, Some(_)) => {
            return Err(format!(
                "{table}.tls client_cert_path and client_key_path must be set together (mTLS needs \
                 both the client certificate and its private key, or neither)"
            ));
        }
    };

    let mut tls = match ca_cert_path {
        Some(path) => {
            let pem = std::fs::read(path).map_err(|e| format!("failed to read {table}.tls ca_cert_path {path:?}: {e}"))?;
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

/// Test helper, shared with the HTTP tests: an h2c server that answers every gRPC call with `200`
/// and `application/grpc` headers, and then sends no message and no trailers. Only the whole-call
/// bound can end such a call.
#[cfg(test)]
pub(crate) async fn headers_then_stall_server() -> std::net::SocketAddr {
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

#[cfg(test)]
mod tests {
    #[test]
    fn the_audited_request_carries_the_caller_credential_and_the_detail() {
        let detail = BTreeMap::from([("since".to_owned(), "2026-11-01T00:00:00Z".to_owned())]);
        let req = audited_request(&CallerCredential::Bearer("tok".into()), "prn:p", "ExportToolDecisions", "prn:o", &detail).unwrap();
        assert_eq!(req.metadata().get("authorization").unwrap(), "Bearer tok");
        assert_eq!(req.get_ref().detail["since"], "2026-11-01T00:00:00Z");
        assert_eq!(req.get_ref().action, "ExportToolDecisions");
        assert_eq!(req.get_ref().principal_prn, "prn:p");
        assert_eq!(req.get_ref().resource_prn, "prn:o");
    }

    #[test]
    fn the_audited_request_sends_a_dpop_proof_and_rejects_a_bad_credential() {
        let detail = BTreeMap::new();
        let dpop = CallerCredential::Dpop {
            token: "t".into(),
            proof: "pr".into(),
        };
        let req = audited_request(&dpop, "p", "ExportToolDecisions", "o", &detail).unwrap();
        assert_eq!(req.metadata().get("authorization").unwrap(), "DPoP t");
        assert_eq!(req.metadata().get("dpop").unwrap(), "pr");
        let bad = CallerCredential::Bearer("a\nb".into());
        assert!(matches!(audited_request(&bad, "p", "a", "o", &detail), Err(IamError::Connect(_))));
    }

    use super::*;

    // ---- request-builder unit tests (no live IAM server; that's G7's mock) -------------------

    #[tokio::test]
    async fn self_authorize_request_sets_bearer_and_body() {
        // The D9 self-query wiring proof at the unit level: the caller's OWN key becomes the
        // `authorization: Bearer <key>` metadata AND the message body carries exactly the args
        // (principal/action/resource) G5 passes — never a substituted principal. Also covers the
        // SECOND of `with_correlation`'s three call sites (SMA-504): entered inside a correlation
        // scope so the same assertions `outbound_requests_carry_the_ambient_correlation_id` makes
        // for `introspect_request` are proven here too, rather than assumed from symmetry.
        let caller_key = "sk-caller-abc123";
        let ids = paigasus_observability::RequestIds {
            request_id: uuid::Uuid::from_u128(3),
            correlation_id: uuid::Uuid::from_u128(4),
        };
        let req = paigasus_observability::correlation::scope_for_test(ids, async {
            self_authorize_request(
                &CallerCredential::ApiKey(caller_key.to_owned()),
                "prn:paigasus:iam:default:sa/gw-caller",
                "InvokeModel",
                "prn:paigasus:iam:default:scope/team-a",
            )
            .expect("valid metadata")
        })
        .await;

        let bearer = req.metadata().get("authorization").expect("authorization metadata must be present").to_str().expect("ascii metadata");
        assert_eq!(bearer, format!("Bearer {caller_key}"));

        let body = req.get_ref();
        assert_eq!(body.principal_prn, "prn:paigasus:iam:default:sa/gw-caller");
        assert_eq!(body.action, "InvokeModel");
        assert_eq!(body.resource_prn, "prn:paigasus:iam:default:scope/team-a");
        assert!(body.context.is_empty(), "M0 sends no ABAC context attributes");

        assert_eq!(req.metadata().get("paigasus-correlation-id").unwrap().to_str().unwrap(), ids.correlation_id.to_string());
        assert!(req.metadata().get("paigasus-request-id").is_none(), "the request id is per-hop and is not forwarded");
    }

    #[test]
    fn a_bearer_caller_sends_the_bearer_scheme_and_no_proof() {
        let req = self_authorize_request(&CallerCredential::Bearer("user-token".into()), "p", "InvokeModel", "r").expect("valid metadata");
        assert_eq!(req.metadata().get("authorization").unwrap().to_str().unwrap(), "Bearer user-token");
        assert!(req.metadata().get("dpop").is_none());
    }

    #[test]
    fn a_dpop_caller_sends_the_dpop_scheme_and_one_proof() {
        // SMA-700 4.10: the IsAuthorized follow-up metadata.
        let caller = CallerCredential::Dpop {
            token: "bound-token".into(),
            proof: "a.b.c".into(),
        };
        let req = self_authorize_request(&caller, "p", "InvokeModel", "r").expect("valid metadata");
        assert_eq!(req.metadata().get("authorization").unwrap().to_str().unwrap(), "DPoP bound-token");
        assert_eq!(
            req.metadata().get_all("dpop").iter().map(|v| v.to_str().unwrap().to_owned()).collect::<Vec<_>>(),
            vec!["a.b.c".to_owned()]
        );
    }

    #[test]
    fn a_dpop_proof_that_is_not_a_metadata_value_is_a_connect_error_without_the_secret() {
        let caller = CallerCredential::Dpop {
            token: "bound-token".into(),
            proof: "bad\nproof-secret".into(),
        };
        let err = self_authorize_request(&caller, "p", "InvokeModel", "r").expect_err("a newline is not valid metadata");
        assert!(matches!(err, IamError::Connect(_)));
        assert!(!err.to_string().contains("proof-secret"), "{err}");
    }

    #[test]
    fn a_token_introspect_carries_the_dpop_context_and_no_authorization() {
        let context = DpopContext {
            proof: "a.b.c".into(),
            method: "POST".into(),
            path: "/v1/chat/completions".into(),
        };
        let req = token_introspect_request("tok", Some(context.clone()));
        assert!(req.metadata().get("authorization").is_none(), "Introspect is bearer-exempt");
        assert_eq!(req.get_ref().token, "tok");
        assert_eq!(req.get_ref().dpop, Some(context));
        assert_eq!(token_introspect_request("tok", None).get_ref().dpop, None);
    }

    #[test]
    fn caller_credential_debug_prints_no_secret() {
        let printed = format!(
            "{:?} {:?} {:?}",
            CallerCredential::ApiKey("key-secret".into()),
            CallerCredential::Bearer("tok-secret".into()),
            CallerCredential::Dpop {
                token: "tok-secret".into(),
                proof: "proof-secret".into()
            }
        );
        assert!(!printed.contains("secret"), "{printed}");
    }

    #[test]
    fn introspect_request_has_no_authorization_metadata() {
        // Introspect is bearer-EXEMPT — the token is the body, and NO authorization metadata is
        // attached (attaching it would be a protocol error against IAM's introspect path).
        let req = introspect_request("some-opaque-token");
        assert!(req.metadata().get("authorization").is_none(), "introspect must NOT carry authorization metadata (it is bearer-exempt)");
        assert_eq!(req.get_ref().token, "some-opaque-token");
    }

    /// §4.4: the correlation id crosses the gateway→IAM hop, so ONE id stitches both services'
    /// logs and (via D9) IAM's audit rows. The request id is deliberately NOT forwarded — IAM
    /// mints its own for its own hop, which is what keeps the two distinguishable.
    #[tokio::test]
    async fn outbound_requests_carry_the_ambient_correlation_id() {
        let ids = paigasus_observability::RequestIds {
            request_id: uuid::Uuid::from_u128(1),
            correlation_id: uuid::Uuid::from_u128(2),
        };
        let req = paigasus_observability::correlation::scope_for_test(ids, async { introspect_request("tok") }).await;
        assert_eq!(req.metadata().get("paigasus-correlation-id").unwrap().to_str().unwrap(), ids.correlation_id.to_string());
        assert!(req.metadata().get("paigasus-request-id").is_none(), "the request id is per-hop and is not forwarded");
    }

    // ---- channel / TLS-config construction (lazy — no network) -------------------------------

    #[tokio::test]
    async fn connect_succeeds_for_loopback_insecure() {
        let cfg = IamClientConfig {
            grpc_addr: "http://127.0.0.1:9090".to_string(),
            tls: IamTlsConfig::LoopbackInsecure,
            service_credential_file: None,
            call_timeout_ms: 2000,
        };
        assert!(IamClient::connect(&cfg).await.is_ok(), "loopback-insecure connect is lazy and must not fail without a live server");
    }

    #[tokio::test]
    async fn connect_succeeds_for_default_tls_system_trust() {
        // Default config = TLS with no custom CA and no mTLS identity → the platform trust store
        // (`with_native_roots`). `connect_lazy` defers the handshake, but tonic assembles the TLS
        // connector eagerly, so this also exercises native-root loading.
        let cfg = IamClientConfig::default();
        assert!(matches!(cfg.tls, IamTlsConfig::Tls { .. }));
        assert!(
            IamClient::connect(&cfg).await.is_ok(),
            "default (system-trust) TLS connect is lazy and must not fail without a live server"
        );
    }

    #[tokio::test]
    async fn connect_fails_for_mtls_with_only_client_cert() {
        // The both-or-neither mTLS pairing check: a client cert without its key is a
        // misconfiguration → IamError::Connect (independent of whether the file exists).
        let cfg = IamClientConfig {
            grpc_addr: "https://iam.internal.example.com:9090".to_string(),
            tls: IamTlsConfig::Tls {
                ca_cert_path: None,
                client_cert_path: Some("does-not-need-to-exist-client.pem".to_string()),
                client_key_path: None,
            },
            service_credential_file: None,
            call_timeout_ms: 2000,
        };
        let err = IamClient::connect(&cfg).await.expect_err("a client cert without a key must be rejected");
        assert!(matches!(err, IamError::Connect(_)), "expected IamError::Connect for the mTLS pairing violation, got {err:?}");
    }

    // ---- the time bounds of one call (`iam.call_timeout_ms`) -------------------------------------

    /// `call_timeout_ms` in the bound tests. It is far below the TCP connect timeout of the OS.
    const SHORT_MS: u64 = 200;
    /// The time a bounded call may take. It is a limit for a hang, not a measure of speed.
    const BUDGET: std::time::Duration = std::time::Duration::from_secs(10);

    fn loopback(addr: impl std::fmt::Display) -> IamClientConfig {
        IamClientConfig {
            grpc_addr: format!("http://{addr}"),
            tls: IamTlsConfig::LoopbackInsecure,
            service_credential_file: None,
            call_timeout_ms: SHORT_MS,
        }
    }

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
            match std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(200)) {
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

    /// Run one IAM call with `call_timeout_ms = SHORT_MS`. It must end within `BUDGET`, with an error.
    async fn bounded_call(cfg: IamClientConfig) -> tonic::Code {
        let client = IamClient::connect(&cfg).await.expect("lazy connect");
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
        // test would pass with no bound at all. Where it does not hang, the test cannot prove
        // the bound, so it ends here.
        let probe = tokio::time::timeout(std::time::Duration::from_millis(500), tokio::net::TcpStream::connect(target.addr)).await;
        if probe.is_ok() {
            eprintln!("skipped: a TCP connect to {} does not hang on this host ({probe:?})", target.addr);
            return;
        }
        let code = bounded_call(loopback(target.addr)).await;
        assert!(matches!(code, tonic::Code::Unavailable | tonic::Code::DeadlineExceeded), "{code:?}");
    }

    #[tokio::test]
    async fn the_call_timeout_bounds_a_tls_handshake_that_hangs() {
        let addr = silent_server().await;
        let mut cfg = loopback(addr);
        cfg.grpc_addr = format!("https://{addr}");
        cfg.tls = IamTlsConfig::Tls {
            ca_cert_path: None,
            client_cert_path: None,
            client_key_path: None,
        };
        let code = bounded_call(cfg).await;
        assert!(matches!(code, tonic::Code::Unavailable | tonic::Code::DeadlineExceeded), "{code:?}");
    }

    #[tokio::test]
    async fn the_call_timeout_bounds_a_silent_h2c_server() {
        let addr = silent_server().await;
        assert_eq!(bounded_call(loopback(addr)).await, tonic::Code::DeadlineExceeded);
    }

    /// The whole-call bound is the only timer of a call. The thread is blocked past the bound, so
    /// every timer of the call is due at the next poll. A second timer in the endpoint would win
    /// with `Cancelled`.
    #[tokio::test]
    async fn a_late_poll_still_gives_deadline_exceeded() {
        let addr = silent_server().await;
        let call = tokio::spawn(bounded_call(loopback(addr)));
        tokio::time::sleep(std::time::Duration::from_millis(SHORT_MS / 2)).await;
        std::thread::sleep(std::time::Duration::from_millis(2 * SHORT_MS));
        assert_eq!(call.await.expect("the call task"), tonic::Code::DeadlineExceeded);
    }

    /// The error text names the key and the limit, and no secret.
    #[tokio::test]
    async fn the_deadline_text_names_the_key_and_the_limit_and_no_secret() {
        let addr = headers_then_stall_server().await;
        let client = IamClient::connect(&loopback(addr)).await.expect("lazy connect");
        let caller = CallerCredential::Bearer("tok-secret".into());
        let err = tokio::time::timeout(BUDGET, client.is_authorized_self(&caller, "p", "a", "r"))
            .await
            .expect("must end within the budget")
            .expect_err("a stalled call is an error");
        let IamError::Rpc(status) = err else { panic!("expected Rpc") };
        assert_eq!(status.code(), tonic::Code::DeadlineExceeded);
        assert!(status.message().contains("iam.call_timeout_ms") && status.message().contains("200"), "{status:?}");
        assert!(!status.message().contains("secret"), "{status:?}");
    }

    /// Each of the four `Iam` methods has its own `bounded` call. The server answers with the
    /// headers and then stalls, so only the whole-call bound can end a call. A method with no
    /// bound runs into `BUDGET` and fails its own test.
    async fn stalled_client() -> IamClient {
        let addr = headers_then_stall_server().await;
        IamClient::connect(&loopback(addr)).await.expect("lazy connect")
    }

    fn expect_deadline<T: std::fmt::Debug>(name: &str, outcome: Result<Result<T, IamError>, tokio::time::error::Elapsed>) {
        let result = outcome.unwrap_or_else(|_| panic!("{name} did not end within {BUDGET:?}: it has no bound"));
        match result {
            Err(IamError::Rpc(status)) => assert_eq!(status.code(), tonic::Code::DeadlineExceeded, "{name}: {status:?}"),
            other => panic!("{name}: expected a DeadlineExceeded Rpc error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn introspect_api_key_is_bounded() {
        let client = stalled_client().await;
        expect_deadline("introspect_api_key", tokio::time::timeout(BUDGET, client.introspect_api_key("tok")).await);
    }

    #[tokio::test]
    async fn introspect_token_is_bounded() {
        let client = stalled_client().await;
        expect_deadline("introspect_token", tokio::time::timeout(BUDGET, client.introspect_token("tok", None)).await);
    }

    #[tokio::test]
    async fn is_authorized_self_is_bounded() {
        let client = stalled_client().await;
        let caller = CallerCredential::ApiKey("k".into());
        expect_deadline("is_authorized_self", tokio::time::timeout(BUDGET, client.is_authorized_self(&caller, "p", "a", "r")).await);
    }

    #[tokio::test]
    async fn authorize_audited_is_bounded() {
        let client = stalled_client().await;
        let caller = CallerCredential::ApiKey("k".into());
        expect_deadline(
            "authorize_audited",
            tokio::time::timeout(BUDGET, client.authorize_audited(&caller, "p", "a", "r", &BTreeMap::new())).await,
        );
    }

    /// An h2c gRPC server that answers every call after `delay` with one empty message (every
    /// field at its default, so `allowed = false`) and `grpc-status: 0`.
    async fn delayed_answer_server(delay: Duration) -> std::net::SocketAddr {
        use axum::body::Body;
        use axum::http::{Response, header};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let app = axum::Router::new().fallback(move || async move {
            tokio::time::sleep(delay).await;
            Response::builder()
                .status(200)
                .header(header::CONTENT_TYPE, "application/grpc")
                .header("grpc-status", "0")
                .body(Body::from(vec![0u8; 5]))
                .expect("a valid response")
        });
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        addr
    }

    /// A TCP proxy to `target`. [`BlackholeProxy::black_hole`] stops the forwarding of every
    /// EXISTING connection in both directions and keeps its sockets open (no FIN, no RST). That is
    /// a silent connection loss. A NEW connection forwards normally.
    struct BlackholeProxy {
        addr: std::net::SocketAddr,
        accepted: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        epoch: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }

    impl BlackholeProxy {
        async fn start(target: std::net::SocketAddr) -> Self {
            use std::sync::Arc;
            use std::sync::atomic::{AtomicUsize, Ordering};
            use tokio::io::{AsyncReadExt, AsyncWriteExt};

            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let addr = listener.local_addr().expect("addr");
            let accepted = Arc::new(AtomicUsize::new(0));
            let epoch = Arc::new(AtomicUsize::new(0));
            let (accepted_in, epoch_in) = (accepted.clone(), epoch.clone());
            tokio::spawn(async move {
                while let Ok((client, _)) = listener.accept().await {
                    accepted_in.fetch_add(1, Ordering::SeqCst);
                    let born = epoch_in.load(Ordering::SeqCst);
                    let Ok(upstream) = tokio::net::TcpStream::connect(target).await else { continue };
                    let (mut client_r, mut client_w) = client.into_split();
                    let (mut up_r, mut up_w) = upstream.into_split();
                    let (e1, e2) = (epoch_in.clone(), epoch_in.clone());
                    tokio::spawn(async move {
                        let mut buf = vec![0u8; 16 * 1024];
                        while let Ok(n) = client_r.read(&mut buf).await {
                            if n == 0 {
                                break;
                            }
                            if e1.load(Ordering::SeqCst) != born {
                                // Black hole: drop the data and hold both sockets open.
                                let _hold = (client_r, up_w);
                                std::future::pending::<()>().await;
                                return;
                            }
                            if up_w.write_all(&buf[..n]).await.is_err() {
                                break;
                            }
                        }
                    });
                    tokio::spawn(async move {
                        let mut buf = vec![0u8; 16 * 1024];
                        while let Ok(n) = up_r.read(&mut buf).await {
                            if n == 0 {
                                break;
                            }
                            if e2.load(Ordering::SeqCst) != born {
                                let _hold = (up_r, client_w);
                                std::future::pending::<()>().await;
                                return;
                            }
                            if client_w.write_all(&buf[..n]).await.is_err() {
                                break;
                            }
                        }
                    });
                }
            });
            Self { addr, accepted, epoch }
        }

        fn black_hole(&self) {
            self.epoch.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }

        fn accepted(&self) -> usize {
            self.accepted.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    /// After a silent connection loss, the keep-alive PING must close the idle connection, and the
    /// channel must reconnect on the next call. The test runs in real time through
    /// `IamClient::connect`, and it makes NO call during the wait: `bounded` has dropped the
    /// stream of the last call, so the connection is idle and only `keep_alive_while_idle` lets
    /// the PING go out.
    #[tokio::test]
    async fn a_silently_lost_connection_is_replaced_after_the_keep_alive_timeout() {
        let server = delayed_answer_server(Duration::ZERO).await;
        let proxy = BlackholeProxy::start(server).await;
        // More than `SHORT_MS`, because a slow CI host must still answer in time. One retry window
        // plus one call must stay below `KEEP_ALIVE_TIMEOUT` (see the window below).
        let mut cfg = loopback(proxy.addr);
        cfg.call_timeout_ms = 1000;
        let client = IamClient::connect(&cfg).await.expect("lazy connect");

        client.introspect_api_key("tok").await.expect("the first call must succeed");
        assert_eq!(proxy.accepted(), 1, "one connection so far");

        proxy.black_hole();
        let lost = client.introspect_api_key("tok").await;
        match lost {
            Err(IamError::Rpc(status)) => assert_eq!(status.code(), tonic::Code::DeadlineExceeded, "the loss must be silent: {status:?}"),
            other => panic!("the loss must be silent (DeadlineExceeded), got {other:?}"),
        }
        assert_eq!(proxy.accepted(), 1, "no new connection yet");

        tokio::time::sleep(KEEP_ALIVE_INTERVAL + KEEP_ALIVE_TIMEOUT + Duration::from_secs(3)).await;

        // The retry window must be SHORTER than `KEEP_ALIVE_TIMEOUT`. Else a first call after the
        // wait could start a PING itself (the interval has passed), and that PING would close the
        // connection inside the window with `keep_alive_while_idle(false)`. The test would then
        // pass without the idle PING.
        let window = KEEP_ALIVE_TIMEOUT - Duration::from_secs(2);
        let deadline = std::time::Instant::now() + window;
        let mut last = None;
        let recovered = loop {
            match client.introspect_api_key("tok").await {
                Ok(_) => break true,
                Err(err) => last = Some(err),
            }
            if std::time::Instant::now() >= deadline {
                break false;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        };
        assert!(recovered, "the channel did not recover after the keep-alive timeout: {last:?}");
        assert_eq!(proxy.accepted(), 2, "recovery needs a second connection through the proxy");
    }

    /// IAM can wait up to `AUDIT_WRITE_ALLOWANCE` for its audit insert after the decision. A
    /// gateway limit of `call_timeout` alone would give a 503 after IAM committed the row.
    #[tokio::test]
    async fn authorize_audited_waits_for_the_audit_write_allowance() {
        let addr = delayed_answer_server(Duration::from_millis(3 * SHORT_MS)).await;
        let client = IamClient::connect(&loopback(addr)).await.expect("lazy connect");
        let caller = CallerCredential::ApiKey("k".into());
        let answer = tokio::time::timeout(BUDGET, client.authorize_audited(&caller, "p", "a", "r", &BTreeMap::new()))
            .await
            .expect("must end within the budget");
        assert!(matches!(answer, Ok(false)), "an answer after call_timeout but within the allowance must succeed: {answer:?}");
    }

    /// The same delay on a call without an audit write is a `DeadlineExceeded`.
    #[tokio::test]
    async fn is_authorized_self_gets_no_audit_write_allowance() {
        let addr = delayed_answer_server(Duration::from_millis(3 * SHORT_MS)).await;
        let client = IamClient::connect(&loopback(addr)).await.expect("lazy connect");
        let caller = CallerCredential::ApiKey("k".into());
        expect_deadline("is_authorized_self", tokio::time::timeout(BUDGET, client.is_authorized_self(&caller, "p", "a", "r")).await);
    }

    /// SMA-1040: the question of the agent route on the wire.
    #[tokio::test]
    async fn can_invoke_agent_sends_the_action_the_agent_and_the_entry_path() {
        use prost::Message as _;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let app = axum::Router::new().fallback(move |request: axum::extract::Request| {
            let tx = tx.clone();
            async move {
                let token = request.headers()["authorization"].clone();
                let body = axum::body::to_bytes(request.into_body(), 10_000).await.expect("a body");
                // A gRPC frame: 5 bytes and the message.
                tx.send((token, paigasus_proto::paigasus::iam::v1::IsAuthorizedRequest::decode(&body[5..]).expect("a request")))
                    .expect("send");
                axum::http::Response::builder()
                    .header("content-type", "application/grpc")
                    .header("grpc-status", "0")
                    .body(axum::body::Body::from(vec![0u8; 5]))
                    .expect("a response")
            }
        });
        tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
        let client = IamClient::connect(&loopback(addr)).await.expect("lazy connect");
        let _ = client.can_invoke_agent(&CallerCredential::ApiKey("key".into()), "the-principal", "the-agent", "interactive").await;
        let (token, asked) = rx.recv().await.expect("one call");
        assert_eq!(token, "Bearer key");
        assert_eq!(
            (asked.principal_prn.as_str(), asked.action.as_str(), asked.resource_prn.as_str()),
            ("the-principal", "InvokeAgent", "the-agent")
        );
        assert_eq!(asked.context, std::collections::HashMap::from([("entry_path".to_owned(), "interactive".to_owned())]));
    }

    /// The text of an audited call names the real limit that applied: the key, its value and the allowance.
    #[tokio::test]
    async fn the_audited_deadline_text_names_the_real_limit() {
        let client = stalled_client().await;
        let caller = CallerCredential::ApiKey("k".into());
        let err = tokio::time::timeout(BUDGET, client.authorize_audited(&caller, "p", "a", "r", &BTreeMap::new()))
            .await
            .expect("must end within the budget")
            .expect_err("a stalled call is an error");
        let IamError::Rpc(status) = err else { panic!("expected Rpc") };
        assert_eq!(status.code(), tonic::Code::DeadlineExceeded);
        let allowance = AUDIT_WRITE_ALLOWANCE.as_millis().to_string();
        assert!(status.message().contains("iam.call_timeout_ms (200 ms)") && status.message().contains(&allowance), "{status:?}");
    }

    // ---- the connect limit and the handshake limit, with no `bounded` -----------------------

    /// One raw generated call on the channel of `build_channel`, with no `bounded` around it. The
    /// stop is a limit for a hang, not a measure of speed.
    async fn raw_call(cfg: &IamClientConfig) -> Result<(), tonic::Status> {
        let channel = build_channel(cfg).expect("lazy channel");
        let mut authn = AuthnServiceClient::new(channel);
        let outcome = tokio::time::timeout(BUDGET, authn.introspect_api_key(introspect_request("tok"))).await;
        outcome
            .unwrap_or_else(|_| panic!("the raw call to {} did not end within {BUDGET:?}: the channel has no bound", cfg.grpc_addr))
            .map(|_| ())
    }

    #[tokio::test]
    async fn the_channel_connect_limit_ends_a_connect_that_hangs() {
        let target = hanging_tcp_target();
        let probe = tokio::time::timeout(Duration::from_millis(500), tokio::net::TcpStream::connect(target.addr)).await;
        if probe.is_ok() {
            eprintln!("skipped: a TCP connect to {} does not hang on this host ({probe:?})", target.addr);
            return;
        }
        let status = raw_call(&loopback(target.addr)).await.expect_err("a hanging connect is an error");
        assert_eq!(status.code(), tonic::Code::Unavailable, "{status:?}");
    }

    #[tokio::test]
    async fn the_channel_handshake_limit_ends_a_tls_handshake_that_hangs() {
        let addr = silent_server().await;
        let mut cfg = loopback(addr);
        cfg.grpc_addr = format!("https://{addr}");
        cfg.tls = IamTlsConfig::Tls {
            ca_cert_path: None,
            client_cert_path: None,
            client_key_path: None,
        };
        let status = raw_call(&cfg).await.expect_err("a hanging handshake is an error");
        assert_eq!(status.code(), tonic::Code::Unavailable, "{status:?}");
    }

    #[tokio::test]
    async fn list_model_credentials_is_bounded() {
        let addr = headers_then_stall_server().await;
        let client = IamClient::connect(&loopback(addr)).await.expect("lazy connect");
        let caller = CallerCredential::Bearer("tok".into());
        let outcome = tokio::time::timeout(BUDGET, client.list_model_credentials(&caller, "s")).await.expect("must end within the budget");
        match outcome {
            Err(IamError::Rpc(status)) => assert_eq!(status.code(), tonic::Code::DeadlineExceeded, "{status:?}"),
            other => panic!("expected a DeadlineExceeded Rpc error, got {other:?}"),
        }
    }

    #[test]
    fn rpc_error_preserves_status_code() {
        // G5 maps by `.code()`, so the adapter must keep the Status intact (via `#[from]`),
        // never flatten it to a string.
        let err: IamError = tonic::Status::unavailable("iam is down").into();
        match err {
            IamError::Rpc(status) => {
                assert_eq!(status.code(), tonic::Code::Unavailable);
                assert_eq!(status.message(), "iam is down");
            }
            other => panic!("expected IamError::Rpc, got {other:?}"),
        }
    }

    // ---- the health call (SMA-937) -----------------------------------------------------------

    #[test]
    fn the_health_status_maps_only_serving_to_serving() {
        use tonic_health::pb::health_check_response::ServingStatus;
        assert_eq!(iam_health_from_status(ServingStatus::Serving as i32), IamHealth::Serving);
        for status in [ServingStatus::NotServing as i32, ServingStatus::Unknown as i32, ServingStatus::ServiceUnknown as i32, 99] {
            assert_eq!(iam_health_from_status(status), IamHealth::NotServing, "status {status}");
        }
    }

    #[tokio::test]
    async fn the_health_call_reads_a_real_health_server() {
        use tonic_health::ServingStatus;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let incoming = tokio_stream::wrappers::TcpListenerStream::new(listener);
        let (reporter, service) = tonic_health::server::health_reporter();
        let server = tokio::spawn(async move {
            let _ = tonic::transport::Server::builder().add_service(service).serve_with_incoming(incoming).await;
        });
        let mut cfg = loopback(addr);
        cfg.call_timeout_ms = 1000;
        let client = IamClient::connect(&cfg).await.expect("lazy connect");

        reporter.set_service_status("", ServingStatus::Serving).await;
        assert_eq!(client.health().await.expect("a serving answer"), IamHealth::Serving);
        reporter.set_service_status("", ServingStatus::NotServing).await;
        assert_eq!(client.health().await.expect("a not-serving answer"), IamHealth::NotServing);
        server.abort();
    }

    #[tokio::test]
    async fn a_hung_health_call_ends_at_the_call_timeout() {
        let addr = headers_then_stall_server().await;
        let client = IamClient::connect(&loopback(addr)).await.expect("lazy connect");
        let outcome = tokio::time::timeout(BUDGET, client.health()).await.expect("must end within the budget");
        match outcome {
            Err(IamError::Rpc(status)) => assert_eq!(status.code(), tonic::Code::DeadlineExceeded, "{status:?}"),
            other => panic!("expected a DeadlineExceeded Rpc error, got {other:?}"),
        }
    }
}
