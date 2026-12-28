// SPDX-License-Identifier: Apache-2.0

//! The upstream model clients and their pool (SMA-986 spec § 5.5 steps 8 and 9).
//!
//! A client holds no key: each request brings its
//! [`UpstreamKey`](crate::application::model_routes::UpstreamKey), and the pool never holds one.
//! The pool keeps one [`ProviderClient`] for each `(base_url, provider, address class, scheme)`.
//! The address class is [`AddressClass::Global`] for an org with no `[[models.private_target]]`
//! and [`AddressClass::PrivateTarget`] for an org with one (plan decision 4). So a client that may
//! reach the private addresses of one org is never given to another org (Review Focus 1).
//!
//! The `reqwest` clients are built once, at boot, by
//! [`EgressGuard`](crate::adapters::egress_guard::EgressGuard), the same code that builds the MCP
//! clients, for each provider family (the OpenAI family uses `upstream.openai.extra_ca_bundle_path`,
//! Anthropic its own):
//! - one shared `https` client for the orgs with no private target: global addresses only;
//! - for each org with a private target, one `https` client (global addresses and the org's CIDRs)
//!   and one `http` client (the org's CIDRs only, C20).
//!
//! Each of them has no proxy (a proxy from `HTTPS_PROXY` would bypass the address check), follows
//! no redirect, and resolves names through a filtering resolver. Every policy refuses the
//! addresses of the gateway's own dependencies, also inside a private target. An IP-literal host
//! does not reach a resolver, so [`ModelClients::client_for`] checks it against the same policy.
//!
//! A base URL from IAM goes through these rules. The operator's default base URLs
//! (`upstream.openai.base_url`, `upstream.anthropic.base_url`) do not (ruling F4): the operator is
//! trusted, and their clients are the ones the gateway used before SMA-986.
//!
//! The pool holds at most [`MAX_POOLED_CLIENTS`] entries. A new entry in a full pool removes one
//! arbitrary entry. An entry is a cheap wrapper: the `reqwest` client and its connections belong to
//! the boot-time client it wraps, so an eviction closes no connection.

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use paigasus_iam_core::model_registry::ModelProvider;
use paigasus_net_guard::{Lookup, literal_ip};
use reqwest::header::{HeaderMap, HeaderValue};
use reqwest::{StatusCode, Url};
use uuid::Uuid;

use crate::adapters::anthropic::{AnthropicClient, Forward};
use crate::adapters::deny_list::DenyList;
use crate::adapters::egress_guard::{EgressGuard, GuardedClients, SchemeRefused};
use crate::adapters::openai::OpenAiClient;
use crate::adapters::upstream::{Provider, UpstreamError, build_client, build_configured_client};
use crate::application::model_routes::UpstreamKey;
use crate::config::{AnthropicConfig, GatewayConfig, OpenAiConfig, PrivateTarget};

/// The most clients the pool holds.
pub const MAX_POOLED_CLIENTS: usize = 1024;
/// The defaults of `[upstream.anthropic]`, for an Anthropic route when the table is absent.
const ANTHROPIC_BASE_URL: &str = "https://api.anthropic.com";
const ANTHROPIC_VERSION: &str = "2023-06-01";
const ANTHROPIC_NON_STREAM_TIMEOUT: Duration = Duration::from_secs(600);

/// Which addresses a client may reach.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AddressClass {
    /// Global addresses only.
    Global,
    /// The global addresses and the CIDRs of the `[[models.private_target]]` of this org.
    PrivateTarget(Uuid),
}

/// The scheme of a base URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Scheme {
    Http,
    Https,
}

/// The client of one upstream API.
#[derive(Debug)]
pub enum ProviderClient {
    /// `openai` and `openai_compatible`.
    OpenAi(OpenAiClient),
    Anthropic(AnthropicClient),
}

impl ProviderClient {
    /// The status of the model list request with `key` (SMA-995).
    ///
    /// # Errors
    /// As the `probe_models` of the client.
    pub async fn probe_models(&self, key: &UpstreamKey, timeout: Duration) -> Result<StatusCode, UpstreamError> {
        match self {
            ProviderClient::OpenAi(c) => c.probe_models(key, timeout).await,
            ProviderClient::Anthropic(c) => c.probe_models(key, timeout).await,
        }
    }

    /// The base URL of the client. It can hold user info: do not log it.
    pub fn base_url(&self) -> &str {
        match self {
            ProviderClient::OpenAi(c) => c.base_url(),
            ProviderClient::Anthropic(c) => c.base_url(),
        }
    }
}

/// Why [`ModelClients::client_for`] gives no client. The pipeline answers 503
/// `model-credential-unavailable`; the log reason is [`ClientRefused::as_reason`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ClientRefused {
    /// Not `https`, and not `http` to a private target of the org (C20). A base URL that does not
    /// parse as an absolute URL is refused here too.
    #[error("the model base URL has a scheme that the gateway refuses for this organization")]
    Scheme,
    /// An IP-literal host that the policy of the org does not permit.
    #[error("the model base URL has an address that the gateway refuses for this organization")]
    Address,
    /// The gateway built no client for this provider family: the Anthropic clients exist only
    /// with `[messages] enabled = true`.
    #[error("the gateway has no client for the provider of this model")]
    ProviderOff,
}

impl ClientRefused {
    /// The reason class for a log line.
    #[must_use]
    pub fn as_reason(self) -> &'static str {
        match self {
            ClientRefused::Scheme => "scheme",
            ClientRefused::Address => "address",
            ClientRefused::ProviderOff => "provider_off",
        }
    }
}

/// The three timeouts of the upstream clients: `connect_timeout_secs`, `first_byte_timeout_secs`
/// and `stream_idle_timeout_secs`.
#[derive(Debug, Clone, Copy)]
pub struct UpstreamTimeouts {
    pub connect: Duration,
    pub first_byte: Duration,
    pub stream_idle: Duration,
}

impl UpstreamTimeouts {
    /// The timeouts of `cfg`.
    #[must_use]
    pub fn of(cfg: &GatewayConfig) -> Self {
        UpstreamTimeouts {
            connect: Duration::from_secs(cfg.connect_timeout_secs),
            first_byte: Duration::from_secs(cfg.first_byte_timeout_secs),
            stream_idle: Duration::from_secs(cfg.stream_idle_timeout_secs),
        }
    }
}

/// What an Anthropic client needs besides its `reqwest` client.
struct AnthropicSettings {
    default_version: HeaderValue,
    non_stream_timeout: Duration,
}

type PoolKey = (String, ModelProvider, AddressClass, Scheme);

/// The Anthropic clients: the operator client and the guarded clients.
struct AnthropicClients {
    default: Arc<ProviderClient>,
    guarded: GuardedClients,
}

/// The upstream model clients (SMA-986). Build once at boot.
pub struct ModelClients {
    openai_default: Arc<ProviderClient>,
    openai: GuardedClients,
    /// `None` when the gateway builds no Anthropic client ([`ModelClients::build`] with
    /// `[messages] enabled = false`).
    anthropic: Option<AnthropicClients>,
    anthropic_settings: AnthropicSettings,
    timeouts: UpstreamTimeouts,
    private_orgs: HashSet<Uuid>,
    pool: Mutex<HashMap<PoolKey, Arc<ProviderClient>>>,
}

/// Shows the size of the pool only: no key, no base URL.
impl std::fmt::Debug for ModelClients {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelClients")
            .field("private_orgs", &self.private_orgs.len())
            .field("pooled", &self.pooled())
            .finish_non_exhaustive()
    }
}

impl ModelClients {
    /// Build the clients from the config. `deps` are the addresses of the gateway's own
    /// dependencies; every guarded client refuses them. The Anthropic clients exist only with
    /// `[messages] enabled = true`, as before SMA-986: with the route off, the gateway builds no
    /// Anthropic client, so a missing trust store for that family does not stop the boot.
    ///
    /// # Errors
    /// [`UpstreamError`] when an extra CA bundle is unreadable or empty, a client does not build,
    /// or `upstream.anthropic.default_version` is not a header value.
    pub fn build(cfg: &GatewayConfig, deps: Vec<IpAddr>, lookup: Arc<dyn Lookup>) -> Result<Self, UpstreamError> {
        Self::build_with(cfg, deps, None, lookup)
    }

    /// [`ModelClients::build`], and every guarded client also refuses the addresses of `denied`
    /// (SMA-1040).
    ///
    /// # Errors
    /// As [`ModelClients::build`].
    pub fn build_with(cfg: &GatewayConfig, deps: Vec<IpAddr>, denied: Option<Arc<DenyList>>, lookup: Arc<dyn Lookup>) -> Result<Self, UpstreamError> {
        let anthropic = cfg.upstream.anthropic.as_ref().filter(|_| cfg.messages.enabled);
        Self::assemble(
            &cfg.upstream.openai,
            anthropic,
            cfg.messages.enabled,
            UpstreamTimeouts::of(cfg),
            &cfg.models.private_target,
            EgressGuard::new(deps, lookup).with_deny_list(denied),
        )
    }

    /// The clients of the `[upstream]` tables only: no private target, no denied dependency, and
    /// the system resolver. For tests and tools that build no [`GatewayConfig`].
    ///
    /// # Errors
    /// As [`ModelClients::build`].
    pub fn operator(openai: &OpenAiConfig, anthropic: Option<&AnthropicConfig>, timeouts: UpstreamTimeouts) -> Result<Self, UpstreamError> {
        Self::from_parts(openai, anthropic, timeouts, &[], Vec::new(), Arc::new(paigasus_net_guard::SystemLookup))
    }

    /// Build the clients from their parts. A private-target CIDR that does not parse is left out
    /// (the config validation refuses it at boot), so a bad block only narrows what the org may reach.
    ///
    /// # Errors
    /// As [`ModelClients::build`].
    pub fn from_parts(
        openai: &OpenAiConfig,
        anthropic: Option<&AnthropicConfig>,
        timeouts: UpstreamTimeouts,
        private_targets: &[PrivateTarget],
        deps: Vec<IpAddr>,
        lookup: Arc<dyn Lookup>,
    ) -> Result<Self, UpstreamError> {
        Self::assemble(openai, anthropic, true, timeouts, private_targets, EgressGuard::new(deps, lookup))
    }

    /// [`ModelClients::from_parts`], with the Anthropic clients only when `anthropic_on`.
    fn assemble(
        openai: &OpenAiConfig,
        anthropic: Option<&AnthropicConfig>,
        anthropic_on: bool,
        timeouts: UpstreamTimeouts,
        private_targets: &[PrivateTarget],
        guard: EgressGuard,
    ) -> Result<Self, UpstreamError> {
        let anthropic_settings = AnthropicSettings {
            default_version: match anthropic {
                Some(a) => HeaderValue::from_str(&a.default_version).map_err(|_| UpstreamError::InvalidHeaderValue {
                    provider: Provider::Anthropic,
                    setting: "default_version",
                })?,
                None => HeaderValue::from_static(ANTHROPIC_VERSION),
            },
            non_stream_timeout: anthropic.map_or(ANTHROPIC_NON_STREAM_TIMEOUT, |a| Duration::from_secs(a.non_stream_timeout_secs)),
        };
        let openai_ca = openai.extra_ca_bundle_path.as_deref();
        let anthropic_ca = anthropic.and_then(|a| a.extra_ca_bundle_path.as_deref());
        // The read timeouts of the two families (§ 5): OpenAI waits `stream_idle` between bytes;
        // Anthropic also lets a slow non-stream head arrive.
        let openai_read = timeouts.stream_idle;
        let anthropic_read = timeouts.stream_idle.max(anthropic_settings.non_stream_timeout);

        // The operator clients, as before SMA-986 (ruling F4: no address rule).
        let openai_http = build_client(Provider::OpenAi, openai_ca, timeouts.connect, openai_read)?;
        let openai_default = Arc::new(ProviderClient::OpenAi(OpenAiClient::new(&openai.base_url, openai_http, timeouts.first_byte)));

        // The guarded clients (shared with the MCP clients): the read timeout of the family, its CA
        // bundle, then the guard options.
        let openai_set = guard.build(private_targets, |options| {
            build_configured_client(Provider::OpenAi, openai_ca, timeouts.connect, |b| options(b.read_timeout(openai_read)))
        })?;
        let anthropic_clients = if anthropic_on {
            let anthropic_http = build_client(Provider::Anthropic, anthropic_ca, timeouts.connect, anthropic_read)?;
            let anthropic_base = anthropic.map_or(ANTHROPIC_BASE_URL, |a| a.base_url.as_str());
            let default = Arc::new(ProviderClient::Anthropic(AnthropicClient::new(
                anthropic_base,
                anthropic_http,
                anthropic_settings.default_version.clone(),
                anthropic_settings.non_stream_timeout,
                timeouts.stream_idle,
            )));
            let guarded = guard.build(private_targets, |options| {
                build_configured_client(Provider::Anthropic, anthropic_ca, timeouts.connect, |b| options(b.read_timeout(anthropic_read)))
            })?;
            Some(AnthropicClients { default, guarded })
        } else {
            None
        };

        Ok(ModelClients {
            openai_default,
            openai: openai_set,
            anthropic: anthropic_clients,
            anthropic_settings,
            timeouts,
            private_orgs: private_targets.iter().map(|t| t.org).collect(),
            pool: Mutex::new(HashMap::new()),
        })
    }

    /// The client for a route of `org` with `provider` and `base_url`. With no `base_url`, the
    /// operator client of the provider (`upstream.openai` for `openai` and `openai_compatible`).
    ///
    /// # Errors
    /// [`ClientRefused::Scheme`] for a scheme that the org may not use (C20), or a base URL that
    /// does not parse; [`ClientRefused::Address`] for an IP-literal host that the org's policy
    /// does not permit; [`ClientRefused::ProviderOff`] for `anthropic` when the gateway built no
    /// Anthropic client. A refusal adds nothing to the pool.
    pub fn client_for(&self, org: Uuid, provider: ModelProvider, base_url: Option<&str>) -> Result<Arc<ProviderClient>, ClientRefused> {
        let (default, set) = match provider {
            ModelProvider::Anthropic => {
                let a = self.anthropic.as_ref().ok_or(ClientRefused::ProviderOff)?;
                (&a.default, &a.guarded)
            }
            ModelProvider::OpenAi | ModelProvider::OpenAiCompatible => (&self.openai_default, &self.openai),
        };
        let Some(raw) = base_url else {
            return Ok(Arc::clone(default));
        };
        let url = Url::parse(raw).map_err(|_| ClientRefused::Scheme)?;
        let scheme = match url.scheme() {
            "https" => Scheme::Https,
            "http" => Scheme::Http,
            _ => return Err(ClientRefused::Scheme),
        };
        let (guarded, private) = set.pick(org, url.scheme()).map_err(|SchemeRefused| ClientRefused::Scheme)?;
        let class = if private { AddressClass::PrivateTarget(org) } else { AddressClass::Global };
        // An IP literal does not reach the resolver: check it here, with the same policy.
        if let Some(ip) = literal_ip(&url)
            && !guarded.permits(ip)
        {
            return Err(ClientRefused::Address);
        }
        let base = raw.trim_end_matches('/');
        let key: PoolKey = (base.to_owned(), provider, class, scheme);
        let mut pool = self.pool.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(client) = pool.get(&key) {
            return Ok(Arc::clone(client));
        }
        if pool.len() >= MAX_POOLED_CLIENTS
            && let Some(victim) = pool.keys().next().cloned()
        {
            pool.remove(&victim);
        }
        let client = Arc::new(match provider {
            ModelProvider::Anthropic => ProviderClient::Anthropic(AnthropicClient::new(
                base,
                guarded.client.clone(),
                self.anthropic_settings.default_version.clone(),
                self.anthropic_settings.non_stream_timeout,
                self.timeouts.stream_idle,
            )),
            ModelProvider::OpenAi | ModelProvider::OpenAiCompatible => ProviderClient::OpenAi(OpenAiClient::new(base, guarded.client.clone(), self.timeouts.first_byte)),
        });
        pool.insert(key, Arc::clone(&client));
        Ok(client)
    }

    /// What to forward of a caller's Anthropic request: the `anthropic-*` headers and the query,
    /// with `upstream.anthropic.default_version` when the caller sent no `anthropic-version`.
    #[must_use]
    pub fn anthropic_forward(&self, headers: &HeaderMap, query: Option<&str>) -> Forward {
        Forward::pick(headers, query, &self.anthropic_settings.default_version)
    }

    /// The number of clients in the pool.
    #[must_use]
    pub fn pooled(&self) -> usize {
        self.pool.lock().unwrap_or_else(PoisonError::into_inner).len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::net::SocketAddr;

    use crate::config::{OpenAiConfig, PrivateTarget};

    const ORG_A: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000a1);
    const ORG_B: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000b2);

    /// A lookup that answers no name: these tests never connect.
    struct NoLookup;

    impl Lookup for NoLookup {
        fn lookup(&self, _host: &str, _port: u16) -> futures::future::BoxFuture<'static, std::io::Result<Vec<SocketAddr>>> {
            Box::pin(async { Err(std::io::Error::other("no lookup in this test")) })
        }
    }

    fn clients() -> ModelClients {
        let openai = OpenAiConfig {
            base_url: "https://api.openai.com".to_owned(),
            extra_ca_bundle_path: None,
        };
        let targets = vec![PrivateTarget {
            org: ORG_A,
            cidrs: vec!["10.20.0.0/16".to_owned()],
        }];
        let timeouts = UpstreamTimeouts {
            connect: Duration::from_secs(1),
            first_byte: Duration::from_secs(1),
            stream_idle: Duration::from_secs(1),
        };
        ModelClients::from_parts(&openai, None, timeouts, &targets, Vec::new(), Arc::new(NoLookup)).expect("clients build")
    }

    #[test]
    fn the_pool_reuses_a_client_for_the_same_key_tuple() {
        let c = clients();
        let one = c.client_for(ORG_B, ModelProvider::OpenAi, Some("https://api.example.com")).expect("global");
        let two = c.client_for(ORG_B, ModelProvider::OpenAi, Some("https://api.example.com/")).expect("global");
        assert!(Arc::ptr_eq(&one, &two), "the same tuple gives the same client");
        // Another org of the class `Global` shares it too: the key has no org for `Global`.
        let other_org = c.client_for(Uuid::from_u128(7), ModelProvider::OpenAi, Some("https://api.example.com")).expect("global");
        assert!(Arc::ptr_eq(&one, &other_org));
        // Another provider, another class or another base URL gives another client.
        let compatible = c.client_for(ORG_B, ModelProvider::OpenAiCompatible, Some("https://api.example.com")).expect("global");
        assert!(!Arc::ptr_eq(&one, &compatible));
        let private_class = c.client_for(ORG_A, ModelProvider::OpenAi, Some("https://api.example.com")).expect("org A");
        assert!(!Arc::ptr_eq(&one, &private_class), "org A has a private target, so its class is not `Global`");
        let anthropic = c.client_for(ORG_B, ModelProvider::Anthropic, Some("https://api.example.com")).expect("global");
        assert!(matches!(*anthropic, ProviderClient::Anthropic(_)));
        assert!(matches!(*one, ProviderClient::OpenAi(_)));
        assert!(matches!(*compatible, ProviderClient::OpenAi(_)));
        assert_eq!(c.pooled(), 4);
    }

    #[test]
    fn org_b_does_not_get_the_private_client_of_org_a() {
        let c = clients();
        // Org A first, so a pool keyed by `(base_url, provider)` alone would hand its client to org B.
        let a_http = c
            .client_for(ORG_A, ModelProvider::OpenAiCompatible, Some("http://10.20.0.5"))
            .expect("org A may use http to its target");
        let a_https = c
            .client_for(ORG_A, ModelProvider::OpenAiCompatible, Some("https://10.20.0.5"))
            .expect("org A may use https to its target");
        assert!(!Arc::ptr_eq(&a_http, &a_https));
        assert_eq!(c.client_for(ORG_B, ModelProvider::OpenAiCompatible, Some("http://10.20.0.5")).unwrap_err(), ClientRefused::Scheme);
        assert_eq!(c.client_for(ORG_B, ModelProvider::OpenAiCompatible, Some("https://10.20.0.5")).unwrap_err(), ClientRefused::Address);
        // Org A still gets its clients after the refusals.
        assert!(c.client_for(ORG_A, ModelProvider::OpenAiCompatible, Some("http://10.20.0.5")).is_ok());
        // An address outside the org's CIDRs is refused for org A too.
        assert_eq!(c.client_for(ORG_A, ModelProvider::OpenAiCompatible, Some("http://10.21.0.5")).unwrap_err(), ClientRefused::Address);
        // A host name passes `client_for` for both orgs; only the resolver checks its addresses. So
        // org B must get a client whose resolver permits global addresses only, never org A's.
        let a_named = c.client_for(ORG_A, ModelProvider::OpenAiCompatible, Some("https://llm.internal")).expect("org A");
        let b_named = c.client_for(ORG_B, ModelProvider::OpenAiCompatible, Some("https://llm.internal")).expect("org B");
        assert!(!Arc::ptr_eq(&a_named, &b_named), "org B must not get the client of org A's private target");
        // Plain `http` to a global address is not a private target: the org `http` client refuses it.
        assert_eq!(c.client_for(ORG_A, ModelProvider::OpenAiCompatible, Some("http://8.8.8.8")).unwrap_err(), ClientRefused::Address);
    }

    #[test]
    fn a_global_client_refuses_plain_http() {
        let c = clients();
        for url in ["http://api.example.com", "http://8.8.8.8", "ftp://api.example.com", "api.example.com", "not a url"] {
            let err = c.client_for(ORG_B, ModelProvider::OpenAi, Some(url)).expect_err(url);
            assert_eq!(err, ClientRefused::Scheme, "{url}");
        }
        assert_eq!(c.pooled(), 0, "a refusal adds no client");
    }

    #[test]
    fn refuses_a_loopback_literal() {
        let c = clients();
        for url in [
            "https://127.0.0.1",
            "https://127.0.0.2:8443",
            "https://[::1]",
            "https://[::ffff:127.0.0.1]",
            "https://10.20.0.5",
            "https://169.254.169.254",
        ] {
            assert_eq!(c.client_for(ORG_B, ModelProvider::OpenAi, Some(url)).unwrap_err(), ClientRefused::Address, "{url}");
        }
        // A private target does not open loopback.
        for url in ["https://127.0.0.1", "http://127.0.0.1"] {
            assert_eq!(c.client_for(ORG_A, ModelProvider::OpenAi, Some(url)).unwrap_err(), ClientRefused::Address, "{url}");
        }
    }

    #[test]
    fn a_dependency_address_is_refused_also_inside_a_private_target() {
        let openai = OpenAiConfig {
            base_url: "https://api.openai.com".to_owned(),
            extra_ca_bundle_path: None,
        };
        let targets = vec![PrivateTarget {
            org: ORG_A,
            cidrs: vec!["10.20.0.0/16".to_owned()],
        }];
        let timeouts = UpstreamTimeouts {
            connect: Duration::from_secs(1),
            first_byte: Duration::from_secs(1),
            stream_idle: Duration::from_secs(1),
        };
        let deps = vec!["10.20.0.9".parse().unwrap()];
        let c = ModelClients::from_parts(&openai, None, timeouts, &targets, deps, Arc::new(NoLookup)).expect("clients build");
        assert_eq!(c.client_for(ORG_A, ModelProvider::OpenAi, Some("http://10.20.0.9")).unwrap_err(), ClientRefused::Address);
        assert!(c.client_for(ORG_A, ModelProvider::OpenAi, Some("http://10.20.0.8")).is_ok());
    }

    #[test]
    fn no_base_url_gives_the_operator_default_client() {
        let c = clients();
        let one = c.client_for(ORG_A, ModelProvider::OpenAi, None).expect("default");
        let two = c.client_for(ORG_B, ModelProvider::OpenAiCompatible, None).expect("default");
        assert!(Arc::ptr_eq(&one, &two), "both use the `upstream.openai` client");
        let anthropic = c.client_for(ORG_B, ModelProvider::Anthropic, None).expect("default");
        assert!(matches!(*anthropic, ProviderClient::Anthropic(_)));
        assert_eq!(c.pooled(), 0, "the operator clients are not in the pool");
    }

    #[test]
    fn with_the_anthropic_family_off_no_anthropic_client_is_built() {
        // An unreadable CA bundle fails the build of a client that reads it. With the family off,
        // the gateway builds no Anthropic client, so the bundle is never read.
        let openai = OpenAiConfig {
            base_url: "https://api.openai.com".to_owned(),
            extra_ca_bundle_path: None,
        };
        let anthropic = AnthropicConfig {
            base_url: ANTHROPIC_BASE_URL.to_owned(),
            extra_ca_bundle_path: Some("/nonexistent/sma-986/anthropic-ca.pem".to_owned()),
            default_version: ANTHROPIC_VERSION.to_owned(),
            non_stream_timeout_secs: 60,
        };
        let timeouts = UpstreamTimeouts {
            connect: Duration::from_secs(1),
            first_byte: Duration::from_secs(1),
            stream_idle: Duration::from_secs(1),
        };
        let off = ModelClients::assemble(&openai, Some(&anthropic), false, timeouts, &[], EgressGuard::new(Vec::new(), Arc::new(NoLookup))).expect("clients build");
        assert!(off.client_for(ORG_A, ModelProvider::OpenAi, None).is_ok());
        assert_eq!(off.client_for(ORG_A, ModelProvider::Anthropic, None).unwrap_err(), ClientRefused::ProviderOff);
        assert_eq!(off.client_for(ORG_A, ModelProvider::Anthropic, Some("https://llm.test")).unwrap_err(), ClientRefused::ProviderOff);
        assert_eq!(off.pooled(), 0, "a refusal adds nothing to the pool");
        // The control: with the family on, the same config reads the bundle and fails.
        assert!(ModelClients::assemble(&openai, Some(&anthropic), true, timeouts, &[], EgressGuard::new(Vec::new(), Arc::new(NoLookup))).is_err());
    }

    #[test]
    fn the_pool_is_bounded() {
        let c = clients();
        for i in 0..(MAX_POOLED_CLIENTS + 10) {
            let url = format!("https://host-{i}.example.com");
            c.client_for(ORG_B, ModelProvider::OpenAi, Some(&url)).expect("global");
        }
        assert_eq!(c.pooled(), MAX_POOLED_CLIENTS);
    }

    #[test]
    fn debug_shows_no_key() {
        let c = clients();
        c.client_for(ORG_B, ModelProvider::OpenAi, Some("https://api.example.com")).expect("global");
        let rendered = format!("{c:?} {:?}", c.client_for(ORG_B, ModelProvider::OpenAi, None).expect("default"));
        assert!(!rendered.contains("sk-operator"), "{rendered}");
        assert_eq!(ClientRefused::Scheme.as_reason(), "scheme");
        assert_eq!(ClientRefused::Address.as_reason(), "address");
    }

    // ---- requests through the guarded clients (review I1) ----------------------------------

    /// A lookup that maps fixed names to fixed addresses and refuses every other name.
    struct MapLookup(HashMap<&'static str, IpAddr>);

    impl Lookup for MapLookup {
        fn lookup(&self, host: &str, port: u16) -> futures::future::BoxFuture<'static, std::io::Result<Vec<SocketAddr>>> {
            let found = self.0.get(host).map(|ip| vec![SocketAddr::new(*ip, port)]);
            Box::pin(async move { found.ok_or_else(|| std::io::Error::other("unknown name in this test")) })
        }
    }

    /// A TCP listener on 127.0.0.1 that counts the connections it accepts. It answers each one
    /// with a minimal HTTP `200` and the body `{}`. A refused request opens no connection, so the
    /// count is 0 also for a request that would have failed later (for example a TLS handshake
    /// against this plain listener).
    async fn counting_upstream() -> (u16, Arc<std::sync::atomic::AtomicUsize>) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let count = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&count);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("addr").port();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                seen.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = socket.read(&mut buf).await;
                    let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nContent-Type: application/json\r\n\r\n{}").await;
                });
            }
        });
        (port, count)
    }

    /// True when the error chain holds the [`TargetRefused`](paigasus_net_guard::TargetRefused) of
    /// the filtering resolver: the guard refused every address of the name, before any connection.
    fn refused_by_the_resolver(err: &(dyn std::error::Error + 'static)) -> bool {
        use paigasus_net_guard::TargetRefused;
        let mut next: Option<&(dyn std::error::Error + 'static)> = Some(err);
        while let Some(e) = next {
            if e.is::<TargetRefused>() || e.downcast_ref::<std::io::Error>().and_then(|io| io.get_ref()).is_some_and(|inner| inner.is::<TargetRefused>()) {
                return true;
            }
            next = e.source();
        }
        false
    }

    /// Org A has the private target `127.0.0.0/8`; there is no dependency, so loopback is not
    /// denied. `llm.test` maps to 127.0.0.1 and `public.test` to a global address.
    fn loopback_clients() -> ModelClients {
        let openai = OpenAiConfig {
            base_url: "https://api.openai.com".to_owned(),
            extra_ca_bundle_path: None,
        };
        let targets = vec![PrivateTarget {
            org: ORG_A,
            cidrs: vec!["127.0.0.0/8".to_owned()],
        }];
        let timeouts = UpstreamTimeouts {
            connect: Duration::from_secs(2),
            first_byte: Duration::from_secs(5),
            stream_idle: Duration::from_secs(5),
        };
        let lookup = MapLookup(HashMap::from([("llm.test", IpAddr::from([127, 0, 0, 1])), ("public.test", IpAddr::from([93, 184, 215, 14]))]));
        ModelClients::from_parts(&openai, None, timeouts, &targets, Vec::new(), Arc::new(lookup)).expect("clients build")
    }

    async fn chat(client: &ProviderClient) -> Result<crate::adapters::upstream::UpstreamResponse, crate::adapters::upstream::UpstreamError> {
        let ProviderClient::OpenAi(c) = client else { panic!("an OpenAI client") };
        let key = crate::application::model_routes::UpstreamKey::new(zeroize::Zeroizing::new("sk-x".to_owned()));
        c.send(
            crate::adapters::openai::UpstreamRoute::ChatCompletions,
            &key,
            bytes::Bytes::from_static(b"{}"),
            crate::adapters::upstream::Read::Full { max_bytes: 1024 },
        )
        .await
    }

    fn count(c: &std::sync::atomic::AtomicUsize) -> usize {
        c.load(std::sync::atomic::Ordering::SeqCst)
    }

    #[tokio::test]
    async fn org_a_reaches_its_private_target_by_name() {
        let (port, seen) = counting_upstream().await;
        let c = loopback_clients();
        let client = c
            .client_for(ORG_A, ModelProvider::OpenAiCompatible, Some(&format!("http://llm.test:{port}")))
            .expect("org A may use http to its target");
        chat(&client).await.expect("the request reaches the private target through the resolver");
        assert_eq!(count(&seen), 1);
    }

    #[tokio::test]
    async fn org_b_is_refused_for_the_same_name() {
        let (port, seen) = counting_upstream().await;
        let c = loopback_clients();
        // The scheme of org A's passing case: plain `http` exists only for a private target (C20).
        assert_eq!(
            c.client_for(ORG_B, ModelProvider::OpenAiCompatible, Some(&format!("http://llm.test:{port}"))).unwrap_err(),
            ClientRefused::Scheme
        );
        // `https` passes `client_for`. Without the guard, the request would open a connection to the
        // listener (and then fail its TLS handshake). The resolver of the global client refuses
        // 127.0.0.1 first, so no connection opens and the error is the resolver's refusal.
        let client = c
            .client_for(ORG_B, ModelProvider::OpenAiCompatible, Some(&format!("https://llm.test:{port}")))
            .expect("a global client");
        let err = chat(&client).await.expect_err("the resolver refuses the loopback address");
        assert!(refused_by_the_resolver(&err), "not the resolver's refusal: {err:?}");
        assert_eq!(count(&seen), 0, "no connection opened");
    }

    #[tokio::test]
    async fn an_http_url_to_a_non_private_name_is_refused() {
        let (port, seen) = counting_upstream().await;
        let c = loopback_clients();
        // The org `http` client permits the org's CIDRs only: a name that maps to a global address is
        // refused by its resolver, before any connection.
        let client = c
            .client_for(ORG_A, ModelProvider::OpenAiCompatible, Some(&format!("http://public.test:{port}")))
            .expect("the check is in the resolver");
        let err = chat(&client).await.expect_err("the resolver refuses a global address for plain http");
        assert!(refused_by_the_resolver(&err), "not the resolver's refusal: {err:?}");
        // The `https` clients are `https_only`: a plain `http` request through one is a builder error,
        // although the resolver of org A's `https` client permits 127.0.0.1. Without `https_only` it
        // would reach the listener.
        for client in [&c.openai.orgs[&ORG_A].https.client, &c.openai.global.client] {
            let err = client.get(format!("http://llm.test:{port}/")).send().await.expect_err("an https-only client refuses plain http");
            assert!(err.is_builder(), "not the https-only refusal: {err:?}");
            assert!(!refused_by_the_resolver(&err), "the scheme check comes before the resolver: {err:?}");
        }
        assert_eq!(count(&seen), 0, "no connection opened");
    }

    #[test]
    fn a_guarded_client_has_no_proxy() {
        // reqwest lists `proxies` in `Debug` when it reads the system proxy (`HTTPS_PROXY`); a
        // guarded client must not, or a proxy would bypass the address check.
        let c = loopback_clients();
        let a = &c.openai.orgs[&ORG_A];
        let anthropic = &c.anthropic.as_ref().expect("the anthropic clients").guarded;
        let b = &anthropic.orgs[&ORG_A];
        for client in [&c.openai.global.client, &a.https.client, &a.http.client, &anthropic.global.client, &b.https.client, &b.http.client] {
            let rendered = format!("{client:?}");
            assert!(!rendered.contains("proxies"), "{rendered}");
        }
        // The control: the operator client keeps the system proxy, and the probe sees it.
        let ProviderClient::OpenAi(operator) = c.openai_default.as_ref() else {
            panic!("an OpenAI client")
        };
        assert!(format!("{:?}", operator.http_for_tests()).contains("proxies"));
    }
}
