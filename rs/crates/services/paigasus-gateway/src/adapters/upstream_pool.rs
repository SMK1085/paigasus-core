// SPDX-License-Identifier: Apache-2.0

//! The upstream model clients and their pool (SMA-986 spec § 5.5 steps 8 and 9).
//!
//! A client holds no key: each request brings its [`UpstreamKey`], and the pool never holds one.
//! The pool keeps one [`ProviderClient`] for each `(base_url, provider, address class, scheme)`.
//! The address class is [`AddressClass::Global`] for an org with no `[[models.private_target]]`
//! and [`AddressClass::PrivateTarget`] for an org with one (plan decision 4). So a client that may
//! reach the private addresses of one org is never given to another org (Review Focus 1).
//!
//! The `reqwest` clients are built once, at boot, as in
//! [`McpClients::build`](crate::adapters::mcp::client::McpClients::build), for each provider
//! family (the OpenAI family
//! uses `upstream.openai.extra_ca_bundle_path`, Anthropic its own):
//! - one shared `https` client for the orgs with no private target: global addresses only;
//! - for each org with a private target, one `https` client (global addresses and the org's CIDRs)
//!   and one `http` client (the org's CIDRs only, C20).
//!
//! Each of them has no proxy (a proxy from `HTTPS_PROXY` would bypass the address check), follows
//! no redirect, and resolves names through a [`FilteringResolver`]. Every policy refuses the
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
use paigasus_net_guard::{AddressPolicy, Cidr, FilteringResolver, Lookup, canonical, literal_ip};
use reqwest::Url;
use reqwest::header::{HeaderMap, HeaderValue};
use reqwest::redirect::Policy;
use secrecy::ExposeSecret;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::adapters::anthropic::{AnthropicClient, Forward};
use crate::adapters::openai::OpenAiClient;
use crate::adapters::upstream::{Provider, UpstreamError, build_client, build_configured_client};
use crate::application::model_routes::UpstreamKey;
use crate::config::{AnthropicConfig, GatewayConfig, OpenAiConfig, PrivateTarget};

/// The most clients the pool holds.
pub const MAX_POOLED_CLIENTS: usize = 1024;
const LOOPBACK_V4: &str = "127.0.0.0/8";
const LOOPBACK_V6: &str = "::1/128";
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
}

impl ClientRefused {
    /// The reason class for a log line.
    #[must_use]
    pub fn as_reason(self) -> &'static str {
        match self {
            ClientRefused::Scheme => "scheme",
            ClientRefused::Address => "address",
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

/// The guarded clients of one provider family.
struct GuardedSet {
    global: Guarded,
    orgs: HashMap<Uuid, OrgClients>,
}

/// What an Anthropic client needs besides its `reqwest` client.
struct AnthropicSettings {
    default_version: HeaderValue,
    non_stream_timeout: Duration,
}

/// The keys of `upstream.openai.api_key` and `upstream.anthropic.api_key`. TRANSITIONAL: the
/// pipeline sends them until the routes of IAM give the key of each call (SMA-986 Task 19 removes
/// them with the config fields). They are not in the pool.
struct OperatorKeys {
    openai: UpstreamKey,
    anthropic: Option<UpstreamKey>,
}

type PoolKey = (String, ModelProvider, AddressClass, Scheme);

/// The upstream model clients (SMA-986). Build once at boot.
pub struct ModelClients {
    openai_default: Arc<ProviderClient>,
    anthropic_default: Arc<ProviderClient>,
    operator: OperatorKeys,
    openai: GuardedSet,
    anthropic: GuardedSet,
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
    /// dependencies; every guarded client refuses them. The Anthropic operator client uses
    /// `[upstream.anthropic]` only with `[messages] enabled = true`, as before SMA-986.
    ///
    /// # Errors
    /// [`UpstreamError`] when an extra CA bundle is unreadable or empty, a client does not build,
    /// or `upstream.anthropic.default_version` is not a header value.
    pub fn build(cfg: &GatewayConfig, deps: Vec<IpAddr>, lookup: Arc<dyn Lookup>) -> Result<Self, UpstreamError> {
        let anthropic = cfg.upstream.anthropic.as_ref().filter(|_| cfg.messages.enabled);
        Self::from_parts(&cfg.upstream.openai, anthropic, UpstreamTimeouts::of(cfg), &cfg.models.private_target, deps, lookup)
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
        let anthropic_http = build_client(Provider::Anthropic, anthropic_ca, timeouts.connect, anthropic_read)?;
        let anthropic_base = anthropic.map_or(ANTHROPIC_BASE_URL, |a| a.base_url.as_str());
        let anthropic_default = Arc::new(ProviderClient::Anthropic(AnthropicClient::new(
            anthropic_base,
            anthropic_http,
            anthropic_settings.default_version.clone(),
            anthropic_settings.non_stream_timeout,
            timeouts.stream_idle,
        )));

        let guards = Guards::new(deps, lookup, timeouts.connect);
        let openai_set = guards.set(Provider::OpenAi, openai_ca, openai_read, private_targets)?;
        let anthropic_set = guards.set(Provider::Anthropic, anthropic_ca, anthropic_read, private_targets)?;

        let operator = OperatorKeys {
            openai: operator_key(openai.api_key.expose_secret()),
            anthropic: anthropic.map(|a| operator_key(a.api_key.expose_secret())),
        };
        Ok(ModelClients {
            openai_default,
            anthropic_default,
            operator,
            openai: openai_set,
            anthropic: anthropic_set,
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
    /// does not permit. A refusal adds nothing to the pool.
    pub fn client_for(&self, org: Uuid, provider: ModelProvider, base_url: Option<&str>) -> Result<Arc<ProviderClient>, ClientRefused> {
        let Some(raw) = base_url else {
            return Ok(Arc::clone(match provider {
                ModelProvider::Anthropic => &self.anthropic_default,
                ModelProvider::OpenAi | ModelProvider::OpenAiCompatible => &self.openai_default,
            }));
        };
        let url = Url::parse(raw).map_err(|_| ClientRefused::Scheme)?;
        let scheme = match url.scheme() {
            "https" => Scheme::Https,
            "http" => Scheme::Http,
            _ => return Err(ClientRefused::Scheme),
        };
        let set = match provider {
            ModelProvider::Anthropic => &self.anthropic,
            ModelProvider::OpenAi | ModelProvider::OpenAiCompatible => &self.openai,
        };
        let (class, guarded) = match (set.orgs.get(&org), scheme) {
            (Some(o), Scheme::Https) => (AddressClass::PrivateTarget(org), &o.https),
            (Some(o), Scheme::Http) => (AddressClass::PrivateTarget(org), &o.http),
            (None, Scheme::Https) => (AddressClass::Global, &set.global),
            (None, Scheme::Http) => return Err(ClientRefused::Scheme),
        };
        // An IP literal does not reach the resolver: check it here, with the same policy.
        if let Some(ip) = literal_ip(&url)
            && !guarded.policy.permits(ip)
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

    /// TRANSITIONAL (SMA-986 Task 19 removes it): the configured `upstream.*.api_key` of the
    /// provider. `None` for Anthropic when the Anthropic client is off.
    #[must_use]
    pub fn operator_key(&self, provider: ModelProvider) -> Option<&UpstreamKey> {
        match provider {
            ModelProvider::Anthropic => self.operator.anthropic.as_ref(),
            ModelProvider::OpenAi | ModelProvider::OpenAiCompatible => Some(&self.operator.openai),
        }
    }

    /// The number of clients in the pool.
    #[must_use]
    pub fn pooled(&self) -> usize {
        self.pool.lock().unwrap_or_else(PoisonError::into_inner).len()
    }
}

fn operator_key(secret: &str) -> UpstreamKey {
    UpstreamKey::new(Zeroizing::new(secret.to_owned()))
}

/// What every guarded client shares: the denied addresses and the resolver.
struct Guards {
    deps: Vec<IpAddr>,
    denied_nets: Vec<Cidr>,
    lookup: Arc<dyn Lookup>,
    connect: Duration,
}

impl Guards {
    /// When a dependency is a loopback address, every client refuses the whole loopback range
    /// (`127.0.0.0/8` and `::1/128`): a dependency bound to `0.0.0.0` answers on every loopback
    /// address (as in `McpClients::build`).
    fn new(deps: Vec<IpAddr>, lookup: Arc<dyn Lookup>, connect: Duration) -> Self {
        let denied_nets: Vec<Cidr> = if deps.iter().any(|ip| ip.is_loopback() || canonical(*ip).is_loopback()) {
            vec![LOOPBACK_V4.parse().expect("a built-in CIDR"), LOOPBACK_V6.parse().expect("a built-in CIDR")]
        } else {
            Vec::new()
        };
        Guards { deps, denied_nets, lookup, connect }
    }

    fn policy(&self, allow_global: bool, allowed: Vec<Cidr>) -> AddressPolicy {
        AddressPolicy {
            allow_global,
            allowed,
            denied: self.deps.clone(),
            denied_nets: self.denied_nets.clone(),
        }
    }

    fn guarded(&self, provider: Provider, ca: Option<&str>, read: Duration, policy: AddressPolicy, https_only: bool) -> Result<Guarded, UpstreamError> {
        let resolver_policy = policy.clone();
        let lookup = Arc::clone(&self.lookup);
        let client = build_configured_client(provider, ca, self.connect, move |b| {
            b.read_timeout(read)
                .no_proxy()
                .redirect(Policy::none())
                .https_only(https_only)
                .dns_resolver(Arc::new(FilteringResolver::new(Arc::clone(&lookup), resolver_policy.clone())))
        })?;
        Ok(Guarded { client, policy })
    }

    fn set(&self, provider: Provider, ca: Option<&str>, read: Duration, targets: &[PrivateTarget]) -> Result<GuardedSet, UpstreamError> {
        let global = self.guarded(provider, ca, read, self.policy(true, Vec::new()), true)?;
        let mut orgs = HashMap::new();
        for target in targets {
            let cidrs: Vec<Cidr> = target.cidrs.iter().filter_map(|c| c.parse().ok()).collect();
            let https = self.guarded(provider, ca, read, self.policy(true, cidrs.clone()), true)?;
            let http = self.guarded(provider, ca, read, self.policy(false, cidrs), false)?;
            orgs.insert(target.org, OrgClients { https, http });
        }
        Ok(GuardedSet { global, orgs })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::net::SocketAddr;

    use secrecy::SecretString;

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
            api_key: SecretString::from("sk-operator".to_owned()),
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
            api_key: SecretString::from("sk-operator".to_owned()),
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
}
