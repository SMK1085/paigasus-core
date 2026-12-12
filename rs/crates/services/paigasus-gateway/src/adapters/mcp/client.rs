// SPDX-License-Identifier: Apache-2.0

//! The upstream MCP client (SMA-756 § 5.2.6, § 5.8).
//!
//! Every client has no proxy (a proxy from `HTTPS_PROXY` would bypass the address check), follows
//! no redirect, and resolves names through a [`FilteringResolver`]. An IP-literal host does not
//! reach a resolver, so [`McpClients::send`] checks it against the same policy before the send.
//!
//! The clients (plan decision P-2):
//! - one shared `https` client for the orgs with no private target: global addresses only;
//! - for each org with a private target, one `https` client (global addresses and the org's CIDRs)
//!   and one `http` client (the org's CIDRs only).
//!
//! Every policy refuses the addresses of the gateway's own dependencies, also inside a private
//! target. The check is by IP only, not by port (spec conflict C4). Plain `http` for an org with no
//! private target is refused before the send. So the resolver never needs the scheme or the org.
//!
//! A log shows a target only through [`redact_url`]. The upstream credential never appears in a
//! log or in `Debug` output.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use paigasus_net_guard::{AddressPolicy, Cidr, FilteringResolver, Lookup, TargetRefused, canonical, literal_ip, redact_url};
use paigasus_observability::names;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_LENGTH, CONTENT_TYPE, HeaderMap, HeaderValue, RETRY_AFTER};
use reqwest::redirect::Policy;
use reqwest::{Method, Url};
use secrecy::{ExposeSecret, SecretString};
use tokio::time::Instant;
use uuid::Uuid;

use crate::adapters::upstream::{ExtraCaError, build_extra_ca_client};
use crate::config::McpConfig;
use crate::domain::mcp::{Refusal, StatusOutcome, map_status};

/// The config key of the MCP CA bundle, for the error text of a failed build.
pub const MCP_CA_KEY: &str = "mcp.extra_ca_bundle_path";
/// The header of the MCP session (§ 5.2.4).
pub const MCP_SESSION_ID: &str = "mcp-session-id";
/// The header of the negotiated MCP version (§ 5.2.4).
pub const MCP_PROTOCOL_VERSION: &str = "mcp-protocol-version";
/// The one request id header that the gateway sends to the server (§ 5.2.4).
pub const REQUEST_ID: &str = "paigasus-request-id";
const LOOPBACK_V4: &str = "127.0.0.0/8";
const LOOPBACK_V6: &str = "::1/128";

/// One request to an MCP server. Only the § 5.2.4 headers exist here, so no other client header
/// can reach the server.
pub struct UpstreamRequest {
    pub method: Method,
    pub body: Option<Bytes>,
    pub accept: Option<HeaderValue>,
    pub content_type: Option<HeaderValue>,
    pub session: Option<HeaderValue>,
    pub version: Option<HeaderValue>,
    /// The value of `paigasus-upstream-authorization`, sent as `Authorization` to this server only.
    pub authorization: Option<SecretString>,
    pub request_id: Uuid,
}

impl std::fmt::Debug for UpstreamRequest {
    // Manual: the credential prints as `<redacted>` (SMA-760 rule).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UpstreamRequest")
            .field("method", &self.method)
            .field("body_len", &self.body.as_ref().map(Bytes::len))
            .field("accept", &self.accept)
            .field("content_type", &self.content_type)
            .field("session", &self.session)
            .field("version", &self.version)
            .field("authorization", &self.authorization.as_ref().map(|_| format_args!("<redacted>")))
            .field("request_id", &self.request_id)
            .finish()
    }
}

/// The server headers that the gateway may pass on: `Content-Type` and `Mcp-Session-Id` (§ 5.2.4),
/// and `Retry-After` for a 429 (§ 5.2.5).
#[derive(Debug, Clone, Default)]
pub struct McpResponseHead {
    pub content_type: Option<HeaderValue>,
    pub session: Option<HeaderValue>,
    pub retry_after: Option<HeaderValue>,
}

impl McpResponseHead {
    fn from_headers(headers: &HeaderMap) -> Self {
        McpResponseHead {
            content_type: headers.get(CONTENT_TYPE).cloned(),
            session: headers.get(MCP_SESSION_ID).cloned(),
            retry_after: headers.get(RETRY_AFTER).cloned(),
        }
    }
}

/// An upstream answer whose status the gateway handles: `Handle`, `Accepted202`, `PassThrough` or
/// `TooMany`. The other statuses are a [`Refusal`].
pub struct UpstreamResponse {
    pub status: u16,
    pub outcome: StatusOutcome,
    pub head: McpResponseHead,
    /// The end of `[mcp] json_timeout_ms`, counted from the start of the send.
    deadline: Instant,
    response: reqwest::Response,
}

impl std::fmt::Debug for UpstreamResponse {
    // Manual: `reqwest::Response` prints the full URL, and a log shows a URL only through `redact_url`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UpstreamResponse")
            .field("status", &self.status)
            .field("outcome", &self.outcome)
            .field("head", &self.head)
            .finish_non_exhaustive()
    }
}

impl UpstreamResponse {
    /// Read a JSON answer. The cap applies while the body is read (SMA-759): a declared
    /// `Content-Length` over `max_bytes` stops before the first chunk, and the read stops at the
    /// chunk that passes the cap. The `json_timeout_ms` deadline of the send also covers the read.
    ///
    /// # Errors
    /// [`Refusal::Cap`] over the cap, [`Refusal::Timeout`] after the deadline, [`Refusal::Connect`]
    /// when the body read fails.
    pub async fn read_capped(self, max_bytes: usize) -> Result<Bytes, Refusal> {
        let UpstreamResponse { deadline, mut response, .. } = self;
        let declared = response.headers().get(CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok());
        if declared.is_some_and(|n| n > max_bytes as u64) {
            return Err(counted(Refusal::Cap));
        }
        let mut buf: Vec<u8> = Vec::new();
        loop {
            match tokio::time::timeout_at(deadline, response.chunk()).await {
                Err(_) => return Err(counted(Refusal::Timeout)),
                Ok(Err(e)) => return Err(counted(classify(&e))),
                Ok(Ok(None)) => return Ok(Bytes::from(buf)),
                Ok(Ok(Some(chunk))) => {
                    if buf.len() + chunk.len() > max_bytes {
                        return Err(counted(Refusal::Cap));
                    }
                    buf.extend_from_slice(&chunk);
                }
            }
        }
    }

    /// The unbuffered body, for an SSE answer. The caller applies the SSE idle time and stream time.
    /// Dropping the stream cancels the upstream request.
    pub fn into_stream(self) -> impl futures::Stream<Item = Result<Bytes, reqwest::Error>> + Send + 'static {
        self.response.bytes_stream()
    }
}

/// A client and the address policy of its resolver.
struct Guarded {
    client: reqwest::Client,
    policy: AddressPolicy,
}

/// The two clients of an org with a private target.
struct OrgClients {
    https: Guarded,
    http: Guarded,
}

/// The MCP upstream clients (P-2). Build once at boot.
pub struct McpClients {
    global: Guarded,
    orgs: HashMap<Uuid, OrgClients>,
    json_timeout: Duration,
}

impl McpClients {
    /// Build the clients. `deps` are the addresses of the gateway's own dependencies (P-6); every
    /// client refuses them. When one of them is a loopback address, every client refuses the whole
    /// loopback range (`127.0.0.0/8` and `::1/128`): a dependency bound to `0.0.0.0` answers on every
    /// loopback address, so a private target that covers `127.0.0.0/8` would reach it through
    /// `127.0.0.2`. A private-target CIDR that does not parse is left out (the config
    /// validation refuses it at boot), so a bad block only narrows what the org may reach.
    ///
    /// # Errors
    /// [`ExtraCaError`] when `[mcp] extra_ca_bundle_path` is unreadable or empty, or a build fails.
    pub fn build(cfg: &McpConfig, deps: Vec<IpAddr>, lookup: Arc<dyn Lookup>) -> Result<Self, ExtraCaError> {
        let connect_timeout = Duration::from_millis(cfg.connect_timeout_ms);
        let make = |policy: AddressPolicy, https_only: bool| -> Result<Guarded, ExtraCaError> {
            let resolver_policy = policy.clone();
            let lookup = lookup.clone();
            let client = build_extra_ca_client(MCP_CA_KEY, cfg.extra_ca_bundle_path.as_deref(), connect_timeout, move |b| {
                b.no_proxy()
                    .redirect(Policy::none())
                    .https_only(https_only)
                    .dns_resolver(Arc::new(FilteringResolver::new(lookup.clone(), resolver_policy.clone())))
            })?;
            Ok(Guarded { client, policy })
        };
        let denied_nets: Vec<Cidr> = if deps.iter().any(|ip| ip.is_loopback() || canonical(*ip).is_loopback()) {
            vec![LOOPBACK_V4.parse().expect("a built-in CIDR"), LOOPBACK_V6.parse().expect("a built-in CIDR")]
        } else {
            Vec::new()
        };
        let policy = |allow_global: bool, allowed: Vec<Cidr>| AddressPolicy {
            allow_global,
            allowed,
            denied: deps.clone(),
            denied_nets: denied_nets.clone(),
        };
        let global = make(policy(true, Vec::new()), true)?;
        let mut orgs = HashMap::new();
        for target in &cfg.private_target {
            let cidrs: Vec<Cidr> = target.cidrs.iter().filter_map(|c| c.parse().ok()).collect();
            let https = make(policy(true, cidrs.clone()), true)?;
            let http = make(policy(false, cidrs), false)?;
            orgs.insert(target.org, OrgClients { https, http });
        }
        Ok(McpClients {
            global,
            orgs,
            json_timeout: Duration::from_millis(cfg.json_timeout_ms),
        })
    }

    /// Send `req` to `url` for `org`. The `json_timeout_ms` limit applies until the response
    /// headers arrive; [`UpstreamResponse::read_capped`] keeps the same deadline.
    ///
    /// # Errors
    /// A [`Refusal`]. Each one with a metric reason adds 1 to `gateway_mcp_upstream_refusals_total`.
    /// Every request records `gateway_mcp_upstream_duration_seconds{outcome}`: `ok` or the refusal (`address`, `redirect`, `status`, `connect`, `timeout`).
    pub async fn send(&self, org: Uuid, url: &Url, req: UpstreamRequest) -> Result<UpstreamResponse, Refusal> {
        let started = Instant::now();
        let result = self.send_checked(org, url, req).await;
        // The time to the response headers (the body read is not in it), or to the failure.
        let outcome = match &result {
            Ok(_) => "ok",
            Err(refusal) => refusal.duration_outcome(),
        };
        metrics::histogram!(names::GATEWAY_MCP_UPSTREAM_DURATION_SECONDS, "outcome" => outcome).record(started.elapsed().as_secs_f64());
        if let Err(refusal) = &result {
            tracing::warn!(target_url = %redact_url(url.as_str()), refusal = ?refusal, "MCP upstream request refused");
            counted(*refusal);
        }
        result
    }

    /// `[mcp] json_timeout_ms`.
    #[must_use]
    pub fn json_timeout(&self) -> Duration {
        self.json_timeout
    }

    /// The address policy that the client for `org` and `scheme` gives its resolver and its
    /// IP-literal check, or `None` when [`McpClients::send`] refuses the scheme for the org before the
    /// send. The tests use it to run the resolver of each client.
    #[must_use]
    pub fn policy_for(&self, org: Uuid, scheme: &str) -> Option<&AddressPolicy> {
        self.pick_scheme(org, scheme).ok().map(|g| &g.policy)
    }

    /// The client for the scheme and the org. Plain `http` exists only for an org with a private target.
    fn pick_scheme(&self, org: Uuid, scheme: &str) -> Result<&Guarded, Refusal> {
        match scheme {
            "https" => Ok(self.orgs.get(&org).map_or(&self.global, |o| &o.https)),
            "http" => self.orgs.get(&org).map(|o| &o.http).ok_or(Refusal::Address),
            _ => Err(Refusal::Address),
        }
    }

    async fn send_checked(&self, org: Uuid, url: &Url, req: UpstreamRequest) -> Result<UpstreamResponse, Refusal> {
        let guarded = self.pick_scheme(org, url.scheme())?;
        // An IP literal does not reach the resolver: check it here, with the same policy.
        if let Some(ip) = literal_ip(url)
            && !guarded.policy.permits(ip)
        {
            return Err(Refusal::Address);
        }
        let mut builder = guarded.client.request(req.method, url.clone());
        for (name, value) in [
            (ACCEPT.as_str(), req.accept),
            (CONTENT_TYPE.as_str(), req.content_type),
            (MCP_SESSION_ID, req.session),
            (MCP_PROTOCOL_VERSION, req.version),
        ] {
            if let Some(value) = value {
                builder = builder.header(name, value);
            }
        }
        if let Some(secret) = &req.authorization {
            // A value that is not a valid header value is not sent; the request fails as a build error.
            let mut value = HeaderValue::from_bytes(secret.expose_secret().as_bytes()).map_err(|_| Refusal::Connect)?;
            value.set_sensitive(true);
            builder = builder.header(AUTHORIZATION, value);
        }
        builder = builder.header(REQUEST_ID, req.request_id.hyphenated().to_string());
        if let Some(body) = req.body {
            builder = builder.body(body);
        }
        let deadline = Instant::now() + self.json_timeout;
        let response = match tokio::time::timeout_at(deadline, builder.send()).await {
            Err(_) => return Err(Refusal::Timeout),
            Ok(Err(e)) => {
                let refusal = classify(&e);
                if refusal == Refusal::Connect {
                    // The detail (for example a TLS failure) for the operator. `without_url`: the log
                    // shows the target only through `redact_url`.
                    tracing::warn!(target_url = %redact_url(url.as_str()), error = %ErrorChain(&e.without_url()), "MCP upstream connection failed");
                }
                return Err(refusal);
            }
            Ok(Ok(response)) => response,
        };
        let status = response.status();
        if status.is_redirection() {
            return Err(Refusal::Redirect);
        }
        let outcome = map_status(status.as_u16());
        if matches!(outcome, StatusOutcome::Unauthorized | StatusOutcome::Unavailable) {
            return Err(Refusal::Status(status.as_u16()));
        }
        Ok(UpstreamResponse {
            status: status.as_u16(),
            outcome,
            head: McpResponseHead::from_headers(response.headers()),
            deadline,
            response,
        })
    }
}

/// Add 1 to `gateway_mcp_upstream_refusals_total` when the refusal has a metric reason.
fn counted(refusal: Refusal) -> Refusal {
    if let Some(reason) = refusal.metric_reason() {
        metrics::counter!(names::GATEWAY_MCP_UPSTREAM_REFUSALS_TOTAL, "reason" => reason).increment(1);
    }
    refusal
}

/// A request-time error: a resolver refusal is `Address`, a timeout is `Timeout`, every other
/// failure is `Connect`.
fn classify(error: &reqwest::Error) -> Refusal {
    if refused_by_resolver(error) {
        Refusal::Address
    } else if error.is_timeout() {
        Refusal::Timeout
    } else {
        Refusal::Connect
    }
}

/// An error and its sources, joined with `: `.
struct ErrorChain<'a>(&'a (dyn std::error::Error + 'static));

impl std::fmt::Display for ErrorChain<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)?;
        let mut next = self.0.source();
        while let Some(e) = next {
            write!(f, ": {e}")?;
            next = e.source();
        }
        Ok(())
    }
}

/// True when the error chain holds the [`TargetRefused`] of the resolver.
fn refused_by_resolver(error: &reqwest::Error) -> bool {
    let mut next: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(e) = next {
        if e.is::<TargetRefused>() || e.downcast_ref::<std::io::Error>().and_then(|io| io.get_ref()).is_some_and(|inner| inner.is::<TargetRefused>()) {
            return true;
        }
        next = e.source();
    }
    false
}
