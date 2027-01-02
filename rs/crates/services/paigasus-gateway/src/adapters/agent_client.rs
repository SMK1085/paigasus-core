// SPDX-License-Identifier: Apache-2.0

//! The client of the external agents (SMA-1040, spec SMA-1038 section 8.6).
//!
//! It is built with [`EgressGuard`], as the MCP client is: no proxy, no redirect, `https` to global
//! addresses only, and private addresses only through `[[agents.private_target]]`. It refuses each address
//! of the [`DenyList`], and it makes no call before that list is ready. A target that can be a server whose name did not
//! resolve yet is refused ([`DenyList::holds_back`]). It keeps no idle connection, so
//! each call makes a new connection and the address check runs each time. It never sends a call again: by
//! default, `reqwest` does this for some HTTP/2 errors.
//!
//! The request holds only what [`AgentClients::start`] sets. The `authorization` header holds the credential of
//! the agent from the registry (SMA-1045), and an agent with no credential gets no such header. The header goes
//! over plain `http` too, when a private target permits `http`. No value of an answer header leaves this file.
//! An error holds a class only: no address, no URL and no text of the agent.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use futures::stream::BoxStream;
use futures::{StreamExt, TryStreamExt};
use paigasus_gateway_core::framework::MAX_BODY_BYTES;
use paigasus_net_guard::{Lookup, literal_ip};
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, USER_AGENT};
use reqwest::{StatusCode, Url};
use uuid::Uuid;

use crate::adapters::deny_list::DenyList;
use crate::adapters::egress_guard::{EgressGuard, Guarded, GuardedClients, chain_holds, refused_by_resolver};
use crate::adapters::upstream::{ExtraCaError, build_extra_ca_client};
use crate::application::agent_credential::AgentBearer;
use crate::config::AgentsConfig;
use crate::domain::agent_call::CallReason;
use crate::domain::agent_probe::{AgentFetcher, AgentProber, Fetched, ProbeEnd, ProbeFailure, ProbeKind, ProbeResult, ProbeWork};

/// The config key of the CA bundle, for the error text of a failed build.
const CA_KEY: &str = "agents.extra_ca_bundle_path";
/// The `user-agent` of a call.
const GATEWAY_USER_AGENT: &str = "paigasus-gateway";
/// The `user-agent` of a probe (SMA-1047).
const PROBE_USER_AGENT: &str = "paigasus-gateway-probe";
const EVENT_STREAM: &str = "text/event-stream";

/// Why a call to an agent gave no stream. The client of the gateway sees three reasons only.
/// `agent-credential-refused` and `agent-unavailable` come from this type. `agent-credential-unavailable` comes
/// before the call, when the credential of the agent does not open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentCallError {
    /// The scheme or the address is not permitted for the org, or the URL has user info.
    Address,
    Connect,
    /// No answer headers in `agents.first_byte_timeout_ms`.
    Timeout,
    Redirect,
    /// 401 or 403.
    Credential,
    /// Each other status that is not 200.
    Status,
    /// 200 with a type that is not `text/event-stream`.
    NotSse,
}

impl AgentCallError {
    /// The value of the label `outcome` and of the log field.
    #[must_use]
    pub fn outcome(self) -> &'static str {
        match self {
            Self::Address => "address",
            Self::Connect => "connect",
            Self::Timeout => "timeout",
            Self::Redirect => "redirect",
            Self::Credential => "credential",
            Self::Status => "status",
            Self::NotSse => "not_sse",
        }
    }

    /// The reason in the record of the call.
    #[must_use]
    pub fn reason(self) -> CallReason {
        match self {
            Self::Address => CallReason::AddressRefused,
            Self::Connect => CallReason::Connect,
            Self::Timeout => CallReason::Timeout,
            Self::Redirect => CallReason::Redirect,
            Self::Credential => CallReason::CredentialRefused,
            Self::Status => CallReason::UpstreamStatus,
            Self::NotSse => CallReason::NotSse,
        }
    }
}

/// The connection to the agent broke. It holds no detail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamBroken;

/// The bytes of an answer. A drop closes the connection to the agent.
pub type AgentStream = BoxStream<'static, Result<Bytes, StreamBroken>>;

/// What the check before a connection says about one URL.
enum Checked<'a> {
    /// The client for the URL.
    Permitted(&'a Guarded),
    /// The scheme or the address is not permitted for the org, or the URL has user info.
    Refused,
    /// The gateway cannot decide now: a name of the deny list did not resolve yet.
    NotReady,
}

/// Why a `GET` of a probe has no answer.
enum NoAnswer {
    Failed(ProbeFailure),
    /// A fault of the gateway.
    NotReady,
}

/// The clients of the external agents. Build one time at the start.
pub struct AgentClients {
    clients: GuardedClients,
    denied: Arc<DenyList>,
    first_byte: Duration,
}

impl AgentClients {
    /// # Errors
    /// [`ExtraCaError`] when `agents.extra_ca_bundle_path` cannot be used, or a build fails.
    pub fn build(cfg: &AgentsConfig, denied: Arc<DenyList>, lookup: Arc<dyn Lookup>) -> Result<Self, ExtraCaError> {
        let connect = Duration::from_millis(cfg.connect_timeout_ms);
        let no_deps: Vec<IpAddr> = Vec::new();
        let clients = EgressGuard::new(no_deps, lookup).with_deny_list(Some(Arc::clone(&denied))).build(&cfg.private_target, |guard| {
            build_extra_ca_client(CA_KEY, cfg.extra_ca_bundle_path.as_deref(), connect, |b| {
                guard(b).pool_max_idle_per_host(0).retry(reqwest::retry::never())
            })
        })?;
        Ok(Self {
            clients,
            denied,
            // The limit of the run counts from the start of the call too.
            first_byte: Duration::from_millis(cfg.first_byte_timeout_ms).min(Duration::from_secs(cfg.sse_max_stream_secs)),
        })
    }

    /// The one check of a URL before a connection. A call and a probe use it, so their rules are equal.
    fn check(&self, org: Uuid, url: &Url) -> Checked<'_> {
        // `reqwest` makes an `Authorization` header of the user info.
        if !url.username().is_empty() || url.password().is_some() {
            return Checked::Refused;
        }
        let Ok((guarded, _)) = self.clients.pick(org, url.scheme()) else {
            return Checked::Refused;
        };
        // The route checks this first. An incomplete list must refuse here too.
        if !self.denied.ready() {
            return Checked::NotReady;
        }
        // A server whose name did not resolve yet: the list cannot refuse its address.
        if let (Some(host), Some(port)) = (url.host_str(), url.port_or_known_default())
            && self.denied.holds_back(host, port)
        {
            return Checked::NotReady;
        }
        // An IP literal does not reach the resolver.
        if literal_ip(url).is_some_and(|ip| !guarded.permits(ip)) {
            return Checked::Refused;
        }
        Checked::Permitted(guarded)
    }

    /// Each refused name that the gateway waits for resolved.
    #[must_use]
    pub fn ready(&self) -> bool {
        self.denied.ready()
    }

    /// One `GET` of `path` at the origin of `url`, with no credential, no cookie and no header of a caller.
    /// It follows no redirect. The limit counts to the headers of the answer.
    async fn get(&self, org: Uuid, url: &str, path: &str, limit: Duration) -> Result<reqwest::Response, NoAnswer> {
        let mut url = Url::parse(url).map_err(|_| NoAnswer::Failed(ProbeFailure::AddressRefused))?;
        let guarded = match self.check(org, &url) {
            Checked::Permitted(guarded) => guarded,
            Checked::Refused => return Err(NoAnswer::Failed(ProbeFailure::AddressRefused)),
            Checked::NotReady => return Err(NoAnswer::NotReady),
        };
        // `set_path` cannot change the host, and it encodes `?` and `#`.
        url.set_path(path);
        url.set_query(None);
        url.set_fragment(None);
        let request = guarded.client.get(url).header(ACCEPT, "*/*").header(USER_AGENT, PROBE_USER_AGENT);
        match tokio::time::timeout(limit, request.send()).await {
            Err(_) => Err(NoAnswer::Failed(ProbeFailure::Timeout)),
            Ok(Err(e)) => Err(NoAnswer::Failed(transport_failure(&e))),
            Ok(Ok(answer)) => Ok(answer),
        }
    }

    /// The health probe of one agent (SMA-1047): one [`Self::get`] that reads no body. With a health path,
    /// only a 2xx answer is "reachable". With no health path, the path is `/` and each answer is
    /// "reachable".
    pub async fn probe(&self, org: Uuid, url: &str, health_path: Option<&str>, limit: Duration) -> ProbeResult {
        // The answer is dropped with no read of its body.
        let status = match self.get(org, url, health_path.unwrap_or("/"), limit).await {
            Ok(answer) => answer.status(),
            Err(NoAnswer::Failed(failure)) => return ProbeResult::NotReachable(failure),
            Err(NoAnswer::NotReady) => return ProbeResult::GatewayNotReady,
        };
        if health_path.is_none() || status.is_success() {
            ProbeResult::Reachable
        } else if status.is_redirection() {
            ProbeResult::NotReachable(ProbeFailure::Redirect)
        } else {
            ProbeResult::NotReachable(ProbeFailure::HttpStatus(status.as_u16()))
        }
    }

    /// One request of the detection probe (SMA-1052): one [`Self::get`]. The limit is for the headers and the
    /// body together. It reads the body only of a 2xx answer, and it stops at [`MAX_BODY_BYTES`].
    pub async fn fetch(&self, org: Uuid, url: &str, path: &str, read_body: bool, limit: Duration) -> Fetched {
        let deadline = tokio::time::Instant::now() + limit;
        let answer = match self.get(org, url, path, limit).await {
            Ok(answer) => answer,
            Err(NoAnswer::Failed(failure)) => return Fetched::Failed(failure),
            Err(NoAnswer::NotReady) => return Fetched::GatewayNotReady,
        };
        let status = answer.status();
        if !read_body || !status.is_success() {
            return Fetched::Answer {
                status: status.as_u16(),
                body: Vec::new(),
            };
        }
        match tokio::time::timeout_at(deadline, limited_body(answer)).await {
            Err(_) => Fetched::Failed(ProbeFailure::Timeout),
            Ok(Err(e)) => Fetched::Failed(transport_failure(&e)),
            Ok(Ok(body)) => Fetched::Answer { status: status.as_u16(), body },
        }
    }

    /// Send `body` to the agent at `url`, with its credential when it has one, and return its event stream.
    ///
    /// # Errors
    /// The class of the failure.
    pub async fn start(&self, org: Uuid, url: &str, bearer: Option<&AgentBearer>, body: Vec<u8>) -> Result<AgentStream, AgentCallError> {
        let url = Url::parse(url).map_err(|_| AgentCallError::Address)?;
        let guarded = match self.check(org, &url) {
            Checked::Permitted(guarded) => guarded,
            Checked::Refused | Checked::NotReady => return Err(AgentCallError::Address),
        };
        let mut request = guarded
            .client
            .post(url)
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, EVENT_STREAM)
            .header(USER_AGENT, GATEWAY_USER_AGENT)
            .body(body);
        if let Some(bearer) = bearer {
            request = request.header(AUTHORIZATION, bearer.header_value());
        }
        let answer = match tokio::time::timeout(self.first_byte, request.send()).await {
            Err(_) => return Err(AgentCallError::Timeout),
            Ok(Err(e)) if refused_by_resolver(&e) => return Err(AgentCallError::Address),
            Ok(Err(e)) if e.is_timeout() => return Err(AgentCallError::Timeout),
            Ok(Err(_)) => return Err(AgentCallError::Connect),
            Ok(Ok(answer)) => answer,
        };
        match answer.status() {
            StatusCode::OK => {}
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => return Err(AgentCallError::Credential),
            status if status.is_redirection() => return Err(AgentCallError::Redirect),
            _ => return Err(AgentCallError::Status),
        }
        let is_sse = answer
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next())
            .is_some_and(|v| v.trim().eq_ignore_ascii_case(EVENT_STREAM));
        if !is_sse {
            return Err(AgentCallError::NotSse);
        }
        Ok(answer.bytes_stream().map_err(|_| StreamBroken).boxed())
    }
}

/// The health probe of the worker: the clients of the calls, with the time limit of a probe.
pub struct GuardedProber {
    pub clients: Arc<AgentClients>,
    pub limit: Duration,
}

#[async_trait]
impl AgentProber for GuardedProber {
    fn kind(&self) -> ProbeKind {
        ProbeKind::Health
    }

    fn ready(&self) -> bool {
        self.clients.ready()
    }

    async fn probe(&self, work: &ProbeWork) -> ProbeEnd {
        let result = self.clients.probe(work.org, &work.url, work.health_path.as_deref(), self.limit).await;
        ProbeEnd::health(work, result)
    }
}

/// The requests of the detection probe, with the clients of the calls.
pub struct GuardedFetcher {
    pub clients: Arc<AgentClients>,
    /// The time limit of one request.
    pub limit: Duration,
}

#[async_trait]
impl AgentFetcher for GuardedFetcher {
    fn ready(&self) -> bool {
        self.clients.ready()
    }

    async fn fetch(&self, work: &ProbeWork, path: &'static str, read_body: bool) -> Fetched {
        self.clients.fetch(work.org, &work.url, path, read_body, self.limit).await
    }
}

/// The body, or an empty one when it is over [`MAX_BODY_BYTES`]. It does not read the rest.
async fn limited_body(mut answer: reqwest::Response) -> Result<Vec<u8>, reqwest::Error> {
    let mut body = Vec::new();
    while let Some(chunk) = answer.chunk().await? {
        if body.len() + chunk.len() > MAX_BODY_BYTES {
            return Ok(Vec::new());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// The class of a probe request that got no answer. The order matters: `is_dns` is also true for a
/// refusal of the resolver. The end of the connect time limit is `Timeout`.
fn transport_failure(error: &reqwest::Error) -> ProbeFailure {
    if refused_by_resolver(error) {
        ProbeFailure::AddressRefused
    } else if error.is_timeout() {
        ProbeFailure::Timeout
    } else if error.is_dns() {
        ProbeFailure::Dns
    } else if chain_holds::<rustls::Error>(error) {
        ProbeFailure::Tls
    } else {
        ProbeFailure::Connect
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::adapters::deny_list::DenyName;
    use crate::config::PrivateTarget;
    use futures::future::BoxFuture;
    use std::collections::HashMap;
    use std::io::{Read as _, Write as _};
    use std::net::SocketAddr;
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;

    struct NoNames;

    impl Lookup for NoNames {
        fn lookup(&self, _host: &str, _port: u16) -> BoxFuture<'static, std::io::Result<Vec<SocketAddr>>> {
            Box::pin(async { Err(std::io::Error::other("no such name")) })
        }
    }

    /// SMA-1148: while the store name is not resolved, a target on its port or with its host name gets no
    /// connection. Another target is called.
    #[tokio::test]
    async fn a_target_that_can_be_an_unresolved_server_is_not_called() {
        let store = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let other = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let (store_port, other_port) = (store.local_addr().expect("address").port(), other.local_addr().expect("address").port());
        let org = Uuid::from_u128(1);
        let cfg = AgentsConfig {
            private_target: vec![PrivateTarget {
                org,
                cidrs: vec!["127.0.0.0/8".to_owned()],
            }],
            ..AgentsConfig::default()
        };
        let name = DenyName {
            host: "db.example.test".to_owned(),
            port: store_port,
            origin: "usage.store.database_url".to_owned(),
            wait: false,
        };
        let denied = Arc::new(DenyList::new(vec![name], Vec::new(), Arc::new(NoNames)));
        let clients = AgentClients::build(&cfg, denied, Arc::new(NoNames)).expect("clients");

        for url in [format!("http://127.0.0.1:{store_port}/run"), format!("http://DB.Example.Test.:{other_port}/run")] {
            let result = clients.start(org, &url, None, Vec::new()).await;
            assert_eq!(result.err(), Some(AgentCallError::Address), "{url}");
        }

        let url = format!("http://127.0.0.1:{other_port}/run");
        let (result, connected) = tokio::join!(clients.start(org, &url, None, Vec::new()), async {
            tokio::time::timeout(Duration::from_secs(10), other.accept()).await.map(drop)
        });
        assert!(connected.is_ok(), "a connection to the other target");
        assert_eq!(result.err(), Some(AgentCallError::Connect));
        assert!(tokio::time::timeout(Duration::from_millis(100), store.accept()).await.is_err(), "a connection to the store port");
    }

    /// Each name of the map resolves to its address. Each other name fails.
    struct Names(HashMap<&'static str, IpAddr>);

    impl Lookup for Names {
        fn lookup(&self, host: &str, port: u16) -> BoxFuture<'static, std::io::Result<Vec<SocketAddr>>> {
            let found = self.0.get(host).map(|ip| vec![SocketAddr::new(*ip, port)]);
            Box::pin(async move { found.ok_or_else(|| std::io::Error::other("no such name")) })
        }
    }

    const ORG_A: Uuid = Uuid::from_u128(0xa);
    const ORG_B: Uuid = Uuid::from_u128(0xb);
    const LIMIT: Duration = Duration::from_secs(10);
    const SHORT: Duration = Duration::from_millis(200);

    fn names() -> Arc<Names> {
        Arc::new(Names(HashMap::from([
            ("permitted.test", "127.0.0.1".parse().expect("ip")),
            ("refused.test", "10.9.9.9".parse().expect("ip")),
        ])))
    }

    /// Org A has a private target with the loopback address and one address that the deny list holds.
    fn clients_with(denied_names: Vec<DenyName>) -> AgentClients {
        let cfg = AgentsConfig {
            private_target: vec![PrivateTarget {
                org: ORG_A,
                cidrs: vec!["127.0.0.1/32".to_owned(), "10.1.1.1/32".to_owned()],
            }],
            connect_timeout_ms: 2_000,
            first_byte_timeout_ms: 2_000,
            ..AgentsConfig::default()
        };
        let denied = Arc::new(DenyList::new(denied_names, vec!["10.1.1.1/32".parse().expect("cidr")], names()));
        AgentClients::build(&cfg, denied, names()).expect("clients")
    }

    fn clients() -> AgentClients {
        clients_with(Vec::new())
    }

    /// A server that reads the head of each request, sends `answer` and keeps the connection open. It
    /// records each head.
    async fn serve(answer: &'static str) -> (u16, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("address").port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&requests);
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.expect("accept");
                let seen = Arc::clone(&seen);
                tokio::spawn(async move {
                    let mut head = Vec::new();
                    let mut chunk = [0_u8; 1024];
                    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                        match stream.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => head.extend_from_slice(&chunk[..n]),
                        }
                    }
                    seen.lock().expect("requests").push(String::from_utf8_lossy(&head).into_owned());
                    let _ = stream.write_all(answer.as_bytes()).await;
                    std::future::pending::<()>().await;
                });
            }
        });
        (port, requests)
    }

    const OK: &str = "HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n";

    fn refused() -> ProbeResult {
        ProbeResult::NotReachable(ProbeFailure::AddressRefused)
    }

    /// SMA-1047 review focus 2: one function serves the two paths.
    #[tokio::test]
    async fn a_probe_is_refused_exactly_when_a_call_is_refused() {
        let (port, _) = serve(OK).await;
        let clients = clients();
        let rows = [
            ("the permitted name", ORG_A, format!("http://permitted.test:{port}/"), false),
            ("the permitted literal", ORG_A, format!("http://127.0.0.1:{port}/"), false),
            ("https to a private literal, no private target", ORG_B, format!("https://127.0.0.1:{port}/"), true),
            ("http with no private target", ORG_B, format!("http://permitted.test:{port}/"), true),
            ("http to a global address", ORG_A, "http://203.0.113.9/".to_owned(), true),
            ("user info", ORG_A, format!("http://user@127.0.0.1:{port}/"), true),
            ("a name with a refused address", ORG_A, "http://refused.test/".to_owned(), true),
            ("a literal in the deny list", ORG_A, "http://10.1.1.1/".to_owned(), true),
            ("the URL of org A for org B", ORG_B, format!("http://127.0.0.1:{port}/"), true),
            ("no URL", ORG_A, "not a url".to_owned(), true),
        ];
        assert!(rows.iter().any(|r| r.3) && rows.iter().any(|r| !r.3));
        for (name, org, url, want) in rows {
            let call = clients.start(org, &url, None, Vec::new()).await.err() == Some(AgentCallError::Address);
            let probe = clients.probe(org, &url, None, SHORT).await == refused();
            assert_eq!((call, probe), (want, want), "{name}");
        }
    }

    #[tokio::test]
    async fn a_refused_probe_makes_no_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("address").port();
        let result = clients().probe(ORG_B, &format!("https://127.0.0.1:{port}/"), None, SHORT).await;
        assert_eq!(result, refused());
        assert!(tokio::time::timeout(Duration::from_millis(100), listener.accept()).await.is_err(), "a connection");
    }

    #[tokio::test]
    async fn a_gateway_that_is_not_ready_gives_no_result() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("address").port();
        let url = format!("http://127.0.0.1:{port}/");
        // A name that is not resolved: one that the gateway waits for, and one on the port of the target.
        for (wait, name_port) in [(true, 1), (false, port)] {
            let clients = clients_with(vec![DenyName {
                host: "late.test".to_owned(),
                port: name_port,
                origin: "test.key".to_owned(),
                wait,
            }]);
            assert_eq!(clients.probe(ORG_A, &url, None, SHORT).await, ProbeResult::GatewayNotReady, "wait {wait}");
            assert_eq!(clients.start(ORG_A, &url, None, Vec::new()).await.err(), Some(AgentCallError::Address), "wait {wait}");
            assert_eq!(clients.ready(), !wait);
        }
        assert!(tokio::time::timeout(Duration::from_millis(100), listener.accept()).await.is_err(), "a connection");
    }

    #[tokio::test]
    async fn a_probe_is_a_plain_get() {
        let (port, requests) = serve(OK).await;
        let clients = clients();
        let base = format!("http://127.0.0.1:{port}");
        assert_eq!(clients.probe(ORG_A, &format!("{base}/a/b"), Some("/ping"), LIMIT).await, ProbeResult::Reachable);
        assert_eq!(clients.probe(ORG_A, &format!("{base}/a/b?q=1"), None, LIMIT).await, ProbeResult::Reachable);
        let requests = requests.lock().expect("requests").clone();
        assert_eq!(requests.len(), 2);
        for (request, line) in requests.iter().zip(["GET /ping HTTP/1.1", "GET / HTTP/1.1"]) {
            let mut lines = request.trim_end().split("\r\n");
            assert_eq!(lines.next(), Some(line));
            let mut headers: Vec<(String, &str)> = lines.map(|l| l.split_once(": ").expect("a header")).map(|(n, v)| (n.to_ascii_lowercase(), v)).collect();
            headers.sort();
            let host = format!("127.0.0.1:{port}");
            assert_eq!(
                headers,
                vec![("accept".to_owned(), "*/*"), ("host".to_owned(), host.as_str()), ("user-agent".to_owned(), "paigasus-gateway-probe")]
            );
        }
    }

    #[tokio::test]
    async fn the_health_path_cannot_change_the_host() {
        let (port, requests) = serve(OK).await;
        let clients = clients();
        for path in ["//other.test/x", "/x?y=1", "/x#y"] {
            assert_eq!(clients.probe(ORG_A, &format!("http://127.0.0.1:{port}/"), Some(path), LIMIT).await, ProbeResult::Reachable, "{path}");
        }
        let requests = requests.lock().expect("requests").clone();
        assert_eq!(requests.len(), 3, "each request reaches the listener of the claimed URL");
        for request in requests {
            let line = request.split("\r\n").next().expect("a line");
            assert!(!line.contains('?'), "{line}");
        }
    }

    #[tokio::test]
    async fn each_answer_gives_the_result_of_the_spec() {
        let status = |code| ProbeResult::NotReachable(ProbeFailure::HttpStatus(code));
        let clients = clients();
        for (path, answer, want) in [
            (Some("/ping"), OK, ProbeResult::Reachable),
            (Some("/ping"), "HTTP/1.1 204 No Content\r\n\r\n", ProbeResult::Reachable),
            (
                Some("/ping"),
                "HTTP/1.1 302 Found\r\nlocation: /other\r\ncontent-length: 0\r\n\r\n",
                ProbeResult::NotReachable(ProbeFailure::Redirect),
            ),
            (Some("/ping"), "HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\n\r\n", status(401)),
            (Some("/ping"), "HTTP/1.1 503 Unavailable\r\ncontent-length: 0\r\n\r\n", status(503)),
            (None, OK, ProbeResult::Reachable),
            (None, "HTTP/1.1 302 Found\r\nlocation: /other\r\ncontent-length: 0\r\n\r\n", ProbeResult::Reachable),
            (None, "HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\n\r\n", ProbeResult::Reachable),
            (None, "HTTP/1.1 405 Method Not Allowed\r\ncontent-length: 0\r\n\r\n", ProbeResult::Reachable),
            (None, "HTTP/1.1 503 Unavailable\r\ncontent-length: 0\r\n\r\n", ProbeResult::Reachable),
        ] {
            let (port, requests) = serve(answer).await;
            let got = clients.probe(ORG_A, &format!("http://127.0.0.1:{port}/"), path, LIMIT).await;
            assert_eq!(got, want, "{path:?} {answer}");
            assert_eq!(requests.lock().expect("requests").len(), 1, "no second request");
        }
    }

    /// A TLS server with a self-signed certificate for `127.0.0.1`. It takes one connection.
    fn self_signed_server() -> u16 {
        let key = rcgen::KeyPair::generate().expect("key");
        let certificate = rcgen::CertificateParams::new(vec!["127.0.0.1".to_owned()]).expect("params").self_signed(&key).expect("certificate");
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .expect("versions")
            .with_no_client_auth()
            .with_single_cert(vec![certificate.der().clone()], rustls::pki_types::PrivateKeyDer::Pkcs8(key.serialize_der().into()))
            .expect("config");
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("address").port();
        std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().expect("accept");
            let mut connection = rustls::ServerConnection::new(Arc::new(config)).expect("connection");
            // The client refuses the certificate and sends an alert. That ends the handshake.
            while connection.is_handshaking() {
                if connection.complete_io(&mut socket).is_err() {
                    break;
                }
            }
        });
        port
    }

    /// A listener that answers a TLS client with plain text.
    fn plain_text_server() -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("address").port();
        std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().expect("accept");
            let mut buffer = [0_u8; 1024];
            let _ = socket.read(&mut buffer);
            let _ = socket.write_all(b"HTTP/1.1 400 Bad Request\r\ncontent-length: 0\r\n\r\n");
            let _ = socket.read(&mut buffer);
        });
        port
    }

    #[tokio::test]
    async fn each_transport_fault_has_its_own_failure() {
        let closed = std::net::TcpListener::bind("127.0.0.1:0").expect("bind").local_addr().expect("address").port();
        let silent = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let silent_port = silent.local_addr().expect("address").port();
        let clients = clients();
        for (url, limit, want) in [
            ("http://unknown.test/".to_owned(), LIMIT, ProbeFailure::Dns),
            (format!("http://127.0.0.1:{closed}/"), LIMIT, ProbeFailure::Connect),
            (format!("https://127.0.0.1:{}/", plain_text_server()), LIMIT, ProbeFailure::Tls),
            (format!("https://127.0.0.1:{}/", self_signed_server()), LIMIT, ProbeFailure::Tls),
            (format!("http://127.0.0.1:{silent_port}/"), SHORT, ProbeFailure::Timeout),
        ] {
            assert_eq!(clients.probe(ORG_A, &url, None, limit).await, ProbeResult::NotReachable(want), "{url}");
        }
    }

    #[tokio::test]
    async fn a_body_that_does_not_end_does_not_hold_the_probe() {
        let (port, _) = serve("HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\n").await;
        let got = clients().probe(ORG_A, &format!("http://127.0.0.1:{port}/"), Some("/ping"), LIMIT).await;
        assert_eq!(got, ProbeResult::Reachable);
    }
}
