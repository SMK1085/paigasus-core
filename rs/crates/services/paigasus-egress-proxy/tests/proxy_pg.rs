// SPDX-License-Identifier: Apache-2.0

//! The run proxy (SMA-921, spec §8.1-§8.6, §8.8-§8.10) end to end: a real Postgres for the
//! registration, the HTTPS test server as every upstream host, an injected resolver (every name
//! goes to the test server, port 443 included) and an injected address policy. The sandbox side
//! connects to the run socket, sends `CONNECT`, does TLS with the run CA as the only root, and
//! speaks HTTP/1.1 or HTTP/2.

mod support;

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use chrono::Utc;
use http::{HeaderValue, Method, Request, StatusCode, Version};
use http_body_util::Full;
use ipnet::IpNet;
use paigasus_egress_core::address::AddressDenial;
use paigasus_egress_core::{ClientAuth, CredentialKind, HeaderFormat, HeaderPolicy, mask_forms};
use paigasus_egress_proxy::config::EgressLimits;
use paigasus_egress_proxy::forward::UPSTREAM_ALPN;
use paigasus_egress_proxy::net::{AddressPolicy, IanaAddressPolicy, Resolver};
use paigasus_egress_proxy::proxy::ProxyDeps;
use paigasus_egress_proxy::registry::{RegisterRunArgs, RunRegistry};
use paigasus_egress_proxy::store::PgEgressStore;
use paigasus_egress_proxy::upstream::client_tls;
use paigasus_logging::test_support::{LogBuffer, capture_logs, capture_logs_at};
use sea_orm::DatabaseConnection;
use testcontainers::ContainerAsync;
use testcontainers_modules::postgres::Postgres;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use uuid::Uuid;

use support::credentials::{Plain, SECRET, sealed_for};
use support::https_server::{HttpsServer, TokenMode};
use support::sandbox_client::{self as sandbox, H1, H2};
use support::schema::{Seed, seed_run, seed_sealed_credential, sql};

/// Every name the test server has a certificate for.
const NAMES: &[&str] = &["api.test", "raw.test", "basic.test", "echo.test", "pass.test", "elsewhere.test"];
/// `Bearer <SECRET>`.
const BEARER: &str = "Bearer a-secret-value-of-24-byte";
/// `Basic base64(robot:<SECRET>)`.
const BASIC: &str = "Basic cm9ib3Q6YS1zZWNyZXQtdmFsdWUtb2YtMjQtYnl0ZQ==";

/// Every name goes to `default`, except the names in `names`. It counts its calls.
struct TestResolver {
    default: SocketAddr,
    names: Mutex<HashMap<String, Vec<SocketAddr>>>,
    calls: AtomicUsize,
}

#[async_trait::async_trait]
impl Resolver for TestResolver {
    async fn resolve(&self, host: &str, _port: u16) -> io::Result<Vec<SocketAddr>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.names.lock().unwrap().get(host).cloned().unwrap_or_else(|| vec![self.default]))
    }

    /// The answers carry the port of a test server, not the fixed 443 of an egress domain.
    fn honours_answer_port(&self) -> bool {
        true
    }
}

/// The real policy, except that 127.0.0.1 passes when `loopback` is set. It records the private
/// ranges of each call.
struct TestPolicy {
    loopback: bool,
    real: IanaAddressPolicy,
    seen_private: Mutex<Vec<Vec<IpNet>>>,
}

impl AddressPolicy for TestPolicy {
    fn check(&self, ip: IpAddr, private_allow: &[IpNet]) -> Result<(), AddressDenial> {
        self.seen_private.lock().unwrap().push(private_allow.to_vec());
        if self.loopback && ip == IpAddr::V4(Ipv4Addr::LOCALHOST) {
            return Ok(());
        }
        self.real.check(ip, private_allow)
    }
}

/// The settings of one test.
struct Case {
    /// The egress domains of the agent; the operator list allows the same names.
    egress: &'static [&'static str],
    /// The operator's `allow_private_cidrs`.
    operator_private: &'static [&'static str],
    /// Let 127.0.0.1 pass the address policy.
    loopback: bool,
    max_connections: usize,
    /// Added to the own uid to give `worker_uid`.
    uid_offset: u32,
    /// Capture logs at TRACE, not INFO.
    trace: bool,
}

impl Default for Case {
    fn default() -> Case {
        Case {
            egress: &["pass.test"],
            operator_private: &["10.0.0.0/8"],
            loopback: true,
            max_connections: 64,
            uid_offset: 0,
            trace: false,
        }
    }
}

struct Harness {
    _node: ContainerAsync<Postgres>,
    db: DatabaseConnection,
    seed: Seed,
    server: HttpsServer,
    resolver: Arc<TestResolver>,
    policy: Arc<TestPolicy>,
    suspended: Arc<AtomicBool>,
    case: Case,
    _dir: tempfile::TempDir,
    runs_dir: PathBuf,
    registry: Option<Arc<RunRegistry>>,
    socket: PathBuf,
    ca_pem: String,
    logs: LogBuffer,
    _guard: tracing::subscriber::DefaultGuard,
}

async fn harness(case: Case) -> Option<Harness> {
    let (logs, guard) = if case.trace { capture_logs() } else { capture_logs_at(tracing::Level::INFO) };
    let (node, db) = support::migrated_postgres().await?;
    let seed = seed_run(&db, case.egress, "podA/1/0", 7, 60, "running", 7).await;
    let server = HttpsServer::start(NAMES).await;
    let resolver = Arc::new(TestResolver {
        default: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), server.port()),
        names: Mutex::new(HashMap::new()),
        calls: AtomicUsize::new(0),
    });
    let policy = Arc::new(TestPolicy {
        loopback: case.loopback,
        real: IanaAddressPolicy::default(),
        seen_private: Mutex::new(Vec::new()),
    });
    let dir = support::short_tempdir();
    let runs_dir = dir.path().join("runs");
    paigasus_egress_proxy::control::clear_runs_dir(&runs_dir).unwrap();
    Some(Harness {
        _node: node,
        db,
        seed,
        server,
        resolver,
        policy,
        suspended: Arc::new(AtomicBool::new(false)),
        case,
        _dir: dir,
        runs_dir,
        registry: None,
        socket: PathBuf::new(),
        ca_pem: String::new(),
        logs,
        _guard: guard,
    })
}

impl Harness {
    /// A sealed credential row `id` in `state`. Its upstream CA is the test server's.
    async fn credential(&self, id: u128, state: &str, plain: Plain) {
        let id = Uuid::from_u128(id);
        let hosts: Vec<String> = plain.binding.hosts.iter().map(ToString::to_string).collect();
        let hosts: Vec<&str> = hosts.iter().map(String::as_str).collect();
        let (key_id, blob) = sealed_for(&support::ring_of(9), &self.seed, id, 1, &plain.ca(&self.server.ca_pem).plaintext());
        seed_sealed_credential(&self.db, id, (self.seed.org, self.seed.principal), &id.to_string(), 1, state, &hosts, (&key_id, &blob)).await;
    }

    /// Map `host` to `ip` (port 443) in the resolver.
    fn resolve(&self, host: &str, ip: &str) {
        let addr = SocketAddr::new(ip.parse().unwrap(), 443);
        self.resolver.names.lock().unwrap().insert(host.to_owned(), vec![addr]);
    }

    /// Build the registry and register the run.
    async fn register(&mut self) {
        let limits = Arc::new(EgressLimits {
            allow_domains: self.case.egress.iter().map(|d| format!("{d}:443").parse().unwrap()).collect(),
            allowed_ports: vec![443],
            allow_private_cidrs: self.case.operator_private.iter().map(|c| c.parse().unwrap()).collect(),
            deny_cidrs: Vec::new(),
            strip_headers: Vec::new(),
            max_runs: 8,
            max_connections_per_run: self.case.max_connections,
        });
        let proxy = Arc::new(ProxyDeps {
            resolver: self.resolver.clone(),
            addresses: self.policy.clone(),
            limits: Arc::clone(&limits),
            worker_uid: nix::unistd::getuid().as_raw() + self.case.uid_offset,
            policy: Arc::new(HeaderPolicy::default()),
            suspended: Arc::clone(&self.suspended),
            egress_tls: client_tls(Some(&self.server.ca_pem), &UPSTREAM_ALPN).unwrap(),
            refresh: paigasus_egress_proxy::oauth::refresh::RefreshService::new(self.db.clone(), support::ring_of(9), Arc::clone(&limits), self.resolver.clone(), self.policy.clone()),
        });
        let mut deps = support::test_deps(Arc::new(PgEgressStore::new(self.db.clone())), self.runs_dir.clone());
        deps.limits = limits;
        deps.suspended = Arc::clone(&self.suspended);
        deps.proxy = proxy;
        let registry = RunRegistry::new(deps);
        let reply = registry
            .register(RegisterRunArgs {
                run_id: self.seed.run,
                inbox_id: self.seed.inbox,
                lease_token: 7,
                deadline: Utc::now() + chrono::Duration::minutes(10),
            })
            .await
            .expect("registered");
        self.socket = PathBuf::from(reply.socket_path);
        self.ca_pem = reply.ca_pem;
        self.registry = Some(registry);
    }

    async fn tunnel(&self, target: &str, name: &str, alpn: &[&[u8]]) -> sandbox::Tls {
        sandbox::tunnel(&self.socket, &self.ca_pem, target, name, alpn).await
    }

    async fn h1(&self, host: &str) -> hyper::client::conn::http1::SendRequest<Full<Bytes>> {
        sandbox::h1(self.tunnel(&format!("{host}:443"), host, H1).await).await
    }

    async fn h2(&self, host: &str) -> hyper::client::conn::http2::SendRequest<Full<Bytes>> {
        sandbox::h2(self.tunnel(&format!("{host}:443"), host, H2).await).await
    }

    async fn connect_status(&self, target: &str) -> Option<u16> {
        sandbox::connect(&self.socket, target).await.0
    }

    fn logs(&self) -> String {
        self.logs.text()
    }

    /// True when an audit line holds `outcome`.
    fn logged(&self, outcome: &str) -> bool {
        self.logs().contains(&format!("outcome=\"{outcome}\""))
    }
}

/// An h1 request: origin form with `Host`.
fn get1(host: &str, path: &str) -> Request<Full<Bytes>> {
    Request::get(path).header("host", host).body(Full::new(Bytes::new())).unwrap()
}

/// An h2 request: `:authority` from the URI.
fn get2(host: &str, path: &str) -> Request<Full<Bytes>> {
    Request::get(format!("https://{host}{path}")).body(Full::new(Bytes::new())).unwrap()
}

/// The upstream saw exactly one `paigasus-agent-egress` header, with the value `1`.
fn assert_marked(recorded: &support::https_server::Recorded) {
    assert_eq!(recorded.headers.get_all("paigasus-agent-egress").iter().collect::<Vec<_>>(), [&"1"]);
}

#[tokio::test]
async fn injection_works_over_http1_and_http2() {
    let Some(mut h) = harness(Case::default()).await else { return };
    h.credential(100, "active", Plain::bearer(&["api.test:443"])).await;
    let raw = CredentialKind::StaticHeader {
        header: "x-service-token".into(),
        format: HeaderFormat::Raw,
    };
    h.credential(101, "active", Plain::bearer(&["raw.test:443"]).kind(raw)).await;
    let basic = CredentialKind::Basic { username: "robot".into() };
    h.credential(102, "active", Plain::bearer(&["basic.test:443"]).kind(basic)).await;
    h.register().await;

    for (host, header, value) in [("api.test", "authorization", BEARER), ("raw.test", "x-service-token", SECRET), ("basic.test", "authorization", BASIC)] {
        h.server.require_header(header, value);
        let (response, _) = sandbox::send_h1(&mut h.h1(host).await, get1(host, "/whoami")).await;
        assert_eq!(response.status(), StatusCode::OK, "{host} over h1");
        let (response, _) = sandbox::send_h2(&mut h.h2(host).await, get2(host, "/whoami")).await;
        assert_eq!(response.status(), StatusCode::OK, "{host} over h2");
        assert_eq!(response.version(), Version::HTTP_2);
        assert_marked(&h.server.requests().pop().expect("an h2 request upstream"));
    }
    // The control: the server refuses a request without the credential.
    h.server.require_header("authorization", "Bearer something-else");
    let (response, _) = sandbox::send_h1(&mut h.h1("api.test").await, get1("api.test", "/whoami")).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(h.logged("injected"));
}

#[tokio::test]
async fn the_agent_authorization_is_replaced() {
    let Some(mut h) = harness(Case::default()).await else { return };
    h.credential(100, "active", Plain::bearer(&["api.test:443"])).await;
    h.register().await;
    let mut request = get1("api.test", "/whoami");
    request.headers_mut().insert("authorization", HeaderValue::from_static("Bearer agent-own-key"));
    request.headers_mut().insert("x-api-key", HeaderValue::from_static("agent-own-key"));
    request.headers_mut().insert("proxy-authorization", HeaderValue::from_static("Basic agent-own-key"));
    let (response, _) = sandbox::send_h1(&mut h.h1("api.test").await, request).await;
    assert_eq!(response.status(), StatusCode::OK);

    let recorded = h.server.requests().pop().expect("a request upstream");
    let values: Vec<_> = recorded.headers.get_all("authorization").iter().collect();
    assert_eq!(values, [&HeaderValue::from_static(BEARER)], "exactly one Authorization, the injected one");
    // Ruling F20: the other agent credential headers are gone too.
    assert!(!recorded.headers.contains_key("x-api-key"));
    assert!(!recorded.headers.contains_key("proxy-authorization"));
    // The authority comes from the CONNECT target, and port 443 is left out of it (the upstream
    // speaks h2 here, so the authority is `:authority`).
    assert_eq!(recorded.version, Version::HTTP_2);
    assert_eq!(recorded.authority.as_deref(), Some("api.test"));
    assert_marked(&recorded);
}

#[tokio::test]
async fn each_authority_mismatch_gets_421() {
    let Some(mut h) = harness(Case::default()).await else { return };
    h.credential(100, "active", Plain::bearer(&["api.test:443"])).await;
    h.register().await;
    for (name, request) in [
        ("Host", "GET /whoami HTTP/1.1\r\nHost: evil.test\r\n\r\n"),
        ("absolute form", "GET https://evil.test/whoami HTTP/1.1\r\nHost: api.test\r\n\r\n"),
        ("two Host headers", "GET /whoami HTTP/1.1\r\nHost: api.test\r\nHost: api.test\r\n\r\n"),
    ] {
        let mut tls = h.tunnel("api.test:443", "api.test", H1).await;
        assert_eq!(sandbox::raw_h1(&mut tls, request).await, Some(421), "{name}");
    }
    let (response, _) = sandbox::send_h2(&mut h.h2("api.test").await, get2("evil.test", "/whoami")).await;
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST, ":authority");
    assert!(h.server.requests().is_empty(), "no mismatch reached the upstream");
    assert!(h.logged("denied_fronting"));
}

#[tokio::test]
async fn a_wrong_sni_closes_the_tunnel() {
    let Some(mut h) = harness(Case::default()).await else { return };
    h.credential(100, "active", Plain::bearer(&["api.test:443"])).await;
    h.register().await;
    let (status, stream) = sandbox::connect(&h.socket, "api.test:443").await;
    assert_eq!(status, Some(200));
    // No certificate check: only the proxy closing the tunnel can fail this handshake.
    assert!(sandbox::tls_any_certificate(stream, "evil.test").await.is_err());
    // The control: the right SNI completes.
    let (_, stream) = sandbox::connect(&h.socket, "api.test:443").await;
    assert!(sandbox::tls_any_certificate(stream, "api.test").await.is_ok());
    assert!(h.logged("denied_fronting"));
}

#[tokio::test]
async fn no_sni_closes_the_tunnel() {
    let Some(mut h) = harness(Case::default()).await else { return };
    h.credential(100, "active", Plain::bearer(&["api.test:443"])).await;
    h.register().await;
    let (status, stream) = sandbox::connect(&h.socket, "api.test:443").await;
    assert_eq!(status, Some(200));
    assert!(sandbox::tls(stream, &h.ca_pem, "api.test", false, H1).await.is_err());
    assert!(h.logged("denied_fronting"));
}

#[tokio::test]
async fn trace_gets_405() {
    let Some(mut h) = harness(Case::default()).await else { return };
    h.credential(100, "active", Plain::bearer(&["api.test:443"])).await;
    h.register().await;
    let mut tls = h.tunnel("api.test:443", "api.test", H1).await;
    assert_eq!(sandbox::raw_h1(&mut tls, "TRACE /whoami HTTP/1.1\r\nHost: api.test\r\n\r\n").await, Some(405));
    assert!(h.server.requests().is_empty());
    assert!(h.logged("denied_method"));
}

#[tokio::test]
async fn a_plain_request_on_the_run_socket_gets_405() {
    let Some(mut h) = harness(Case::default()).await else { return };
    h.credential(100, "active", Plain::bearer(&["api.test:443"])).await;
    h.register().await;
    let mut stream = sandbox::dial(&h.socket).await;
    stream.write_all(b"GET http://api.test/whoami HTTP/1.1\r\nHost: api.test\r\n\r\n").await.unwrap();
    assert_eq!(sandbox::read_head(&mut stream).await, Some(405));
    assert!(h.logged("denied_method"));
}

#[tokio::test]
async fn an_h2_extended_connect_gets_405() {
    let Some(mut h) = harness(Case::default()).await else { return };
    h.credential(100, "active", Plain::bearer(&["api.test:443"])).await;
    h.register().await;
    let tls = h.tunnel("api.test:443", "api.test", H2).await;
    let (client, conn) = h2::client::handshake(tls).await.expect("h2 handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut client = client.ready().await.unwrap();
    // A normal request first, so the server settings have arrived.
    let (response, _) = client.send_request(Request::get("https://api.test/whoami").body(()).unwrap(), true).unwrap();
    assert_eq!(response.await.unwrap().status(), StatusCode::OK);
    let mut client = client.ready().await.unwrap();
    assert!(client.is_extended_connect_protocol_enabled());
    let mut request = Request::builder().method(Method::CONNECT).uri("https://api.test/ws").body(()).unwrap();
    request.extensions_mut().insert(h2::ext::Protocol::from_static("websocket"));
    let (response, _stream) = client.send_request(request, false).expect("an extended CONNECT is sent");
    let response = tokio::time::timeout(Duration::from_secs(10), response).await.unwrap().unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(h.server.requests().len(), 1, "only the normal request reached the upstream");
}

#[tokio::test]
async fn a_host_with_no_binding_gets_403_and_no_dns_query() {
    let Some(mut h) = harness(Case::default()).await else { return };
    h.register().await;
    assert_eq!(h.connect_status("nobody.test:443").await, Some(403));
    assert_eq!(h.resolver.calls.load(Ordering::SeqCst), 0);
    assert!(h.logged("denied_host"));
}

#[tokio::test]
async fn an_ip_literal_connect_gets_400() {
    let Some(mut h) = harness(Case::default()).await else { return };
    h.register().await;
    assert_eq!(h.connect_status("10.0.0.1:443").await, Some(400));
    assert_eq!(h.connect_status("[::1]:443").await, Some(400));
    assert!(h.logged("denied_host"));
}

#[tokio::test]
async fn a_connect_target_that_is_not_in_authority_form_gets_400() {
    let Some(mut h) = harness(Case::default()).await else { return };
    h.credential(100, "active", Plain::bearer(&["api.test:443"])).await;
    h.register().await;
    // The control: the authority form of the same host is accepted.
    assert_eq!(h.connect_status("api.test:443").await, Some(200), "positive control");
    for target in ["https://api.test:443/path", "https://api.test:443", "/path"] {
        assert_eq!(h.connect_status(target).await, Some(400), "CONNECT {target}");
    }
}

#[tokio::test]
async fn an_egress_domain_passes_without_injection() {
    let Some(mut h) = harness(Case::default()).await else { return };
    h.credential(100, "active", Plain::bearer(&["api.test:443"])).await;
    h.register().await;
    let mut request = get1("pass.test", "/whoami");
    request.headers_mut().insert("authorization", HeaderValue::from_static("Bearer agent-own-key"));
    let (response, _) = sandbox::send_h1(&mut h.h1("pass.test").await, request).await;
    assert_eq!(response.status(), StatusCode::OK);
    let recorded = h.server.requests().pop().unwrap();
    let values: Vec<_> = recorded.headers.get_all("authorization").iter().collect();
    assert_eq!(values, [&HeaderValue::from_static("Bearer agent-own-key")], "the agent's own header, unchanged");
    assert_eq!(recorded.sni.as_deref(), Some("pass.test"));
    assert_marked(&recorded);
    assert!(h.logged("passed"));
    assert!(!h.logged("injected"));
}

#[tokio::test]
async fn an_agent_marker_is_replaced() {
    let Some(mut h) = harness(Case::default()).await else { return };
    h.register().await;
    let mut request = get1("pass.test", "/whoami");
    request.headers_mut().insert("paigasus-agent-egress", HeaderValue::from_static("0"));
    let (response, _) = sandbox::send_h1(&mut h.h1("pass.test").await, request).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_marked(&h.server.requests().pop().unwrap());
}

#[tokio::test]
async fn a_fronting_attempt_on_an_egress_domain_gets_421() {
    let Some(mut h) = harness(Case::default()).await else { return };
    h.credential(100, "active", Plain::bearer(&["api.test:443"])).await;
    h.register().await;
    let mut tls = h.tunnel("pass.test:443", "pass.test", H1).await;
    assert_eq!(sandbox::raw_h1(&mut tls, "GET /whoami HTTP/1.1\r\nHost: api.test\r\n\r\n").await, Some(421));
    assert!(h.server.requests().is_empty());
}

#[tokio::test]
async fn an_egress_domain_never_gets_a_private_address() {
    // Ruling F14: the operator allows 10.0.0.0/8, but the egress path has no private range.
    let Some(mut h) = harness(Case::default()).await else { return };
    h.resolve("pass.test", "10.1.2.3");
    h.register().await;
    let (response, _) = sandbox::send_h1(&mut h.h1("pass.test").await, get1("pass.test", "/whoami")).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(h.logged("denied_ip"));
    let seen = h.policy.seen_private.lock().unwrap().clone();
    assert!(!seen.is_empty());
    assert!(seen.iter().all(Vec::is_empty), "the egress path gave a private range: {seen:?}");
}

#[tokio::test]
async fn a_websocket_handshake_gets_the_credential() {
    let Some(mut h) = harness(Case::default()).await else { return };
    h.credential(100, "active", Plain::bearer(&["api.test:443"])).await;
    h.register().await;
    let mut sender = h.h1("api.test").await;
    let request = Request::get("/ws")
        .header("host", "api.test")
        .header("connection", "upgrade")
        .header("upgrade", "websocket")
        .header("sec-websocket-version", "13")
        .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
        .body(Full::new(Bytes::new()))
        .unwrap();
    let mut response = sender.send_request(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
    let recorded = h.server.requests().pop().unwrap();
    assert_eq!(recorded.path, "/ws");
    assert_eq!(recorded.headers["authorization"], BEARER);
    assert_marked(&recorded);
    let upgraded = hyper::upgrade::on(&mut response).await.expect("an upgraded stream");
    let mut io = hyper_util::rt::TokioIo::new(upgraded);
    io.write_all(b"ping").await.unwrap();
    let mut echo = [0u8; 4];
    tokio::time::timeout(Duration::from_secs(10), io.read_exact(&mut echo)).await.unwrap().unwrap();
    assert_eq!(&echo, b"ping");
}

#[tokio::test]
async fn a_disabled_credential_host_that_is_also_an_egress_domain_is_refused() {
    let Some(mut h) = harness(Case::default()).await else { return };
    h.credential(100, "disabled", Plain::bearer(&["pass.test:443"])).await;
    h.credential(101, "disabled", Plain::bearer(&["api.test:443"])).await;
    h.register().await;
    assert_eq!(h.connect_status("pass.test:443").await, Some(403));
    assert_eq!(h.connect_status("api.test:443").await, Some(403));
    assert!(h.logged("credential_unusable"));
}

#[tokio::test]
async fn two_matching_credentials_get_403_ambiguous_binding() {
    let Some(mut h) = harness(Case::default()).await else { return };
    h.credential(100, "active", Plain::bearer(&["api.test:443"])).await;
    h.credential(101, "active", Plain::bearer(&["api.test:443"])).await;
    h.register().await;
    assert_eq!(h.connect_status("api.test:443").await, Some(403));
    assert!(h.logged("ambiguous_binding"));
}

#[tokio::test]
async fn an_oauth_credential_with_no_token_is_never_forwarded() {
    // Ruling F15: an OAuth credential whose refresh gives no token is never forwarded with no
    // injection, so the agent's own `Authorization` never reaches the credential host.
    let Some(mut h) = harness(Case::default()).await else { return };
    h.server.set_token_mode(TokenMode::InvalidGrant);
    let oauth = CredentialKind::OAuthRefresh {
        token_url: "https://api.test/token".into(),
        client_id: "client".into(),
        scopes: Vec::new(),
        client_auth: ClientAuth::default(),
    };
    h.credential(100, "active", Plain::bearer(&["api.test:443"]).kind(oauth)).await;
    h.register().await;
    let mut request = get1("api.test", "/whoami");
    request.headers_mut().insert("authorization", HeaderValue::from_static("Bearer agent-own-key"));
    let (response, _) = sandbox::send_h1(&mut h.h1("api.test").await, request).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(h.server.requests().iter().all(|r| r.path == "/token"), "only the token call reached the server");
    assert_eq!(h.server.token_calls(), 1);
    assert!(h.logged("credential_unusable"));
}

#[tokio::test]
async fn a_302_to_another_host_is_returned_and_the_next_connect_has_no_credential() {
    let Some(mut h) = harness(Case::default()).await else { return };
    h.credential(100, "active", Plain::bearer(&["api.test:443"])).await;
    h.register().await;
    let (response, _) = sandbox::send_h1(&mut h.h1("api.test").await, get1("api.test", "/redirect")).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(response.headers()["location"], "https://elsewhere.test/");
    assert_eq!(h.server.requests().len(), 1, "the proxy did not follow the redirect");
    let calls = h.resolver.calls.load(Ordering::SeqCst);
    assert_eq!(h.connect_status("elsewhere.test:443").await, Some(403));
    assert_eq!(h.resolver.calls.load(Ordering::SeqCst), calls, "no lookup for the redirect target");
}

#[tokio::test]
async fn an_echo_endpoint_gets_the_value_masked_with_the_same_length() {
    let secret = "Zk9/q+r?s&t=u~v-w_x.y!";
    let forms = mask_forms(secret.as_bytes(), None);
    // The secret, base64 (= base64url here), base64url without padding, percent upper and lower.
    assert_eq!(forms.len(), 5);
    let Some(mut h) = harness(Case::default()).await else { return };
    h.credential(100, "active", Plain::bearer(&["echo.test:443"]).secret(secret)).await;
    h.register().await;
    let mut body = Vec::new();
    for form in &forms {
        body.extend_from_slice(b"<");
        body.extend_from_slice(form);
        body.extend_from_slice(b">");
    }
    let request = Request::post("/echo").header("host", "echo.test").body(Full::new(Bytes::from(body.clone()))).unwrap();
    let (response, echoed) = sandbox::send_h1(&mut h.h1("echo.test").await, request).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(echoed.len(), body.len());
    assert_eq!(response.headers()["content-length"], body.len().to_string().as_str());
    for form in &forms {
        assert!(!echoed.windows(form.len()).any(|w| w == form.as_slice()), "a form left unmasked");
    }
    let stars = echoed.iter().filter(|b| **b == b'*').count();
    assert_eq!(stars, forms.iter().map(|f| f.len()).sum::<usize>());
    assert!(h.server.requests().pop().unwrap().headers["accept-encoding"] == "identity");
}

#[tokio::test]
async fn a_compressed_response_passes_unmasked_and_is_logged() {
    let Some(mut h) = harness(Case::default()).await else { return };
    h.credential(100, "active", Plain::bearer(&["echo.test:443"])).await;
    h.register().await;
    let request = Request::post("/gzip-echo").header("host", "echo.test").body(Full::new(Bytes::from(SECRET))).unwrap();
    let (response, echoed) = sandbox::send_h1(&mut h.h1("echo.test").await, request).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(&echoed[..], SECRET.as_bytes(), "a compressed body passes unmasked (R4)");
    assert!(h.logs().contains("mask_skipped=true"));
}

#[tokio::test]
async fn a_connect_host_in_upper_case_with_a_trailing_dot_matches_its_binding() {
    let Some(mut h) = harness(Case::default()).await else { return };
    h.credential(100, "active", Plain::bearer(&["api.test:443"])).await;
    h.register().await;
    h.server.require_header("authorization", BEARER);
    let tls = h.tunnel("API.Test.:443", "api.test", H1).await;
    let (response, _) = sandbox::send_h1(&mut sandbox::h1(tls).await, get1("api.test", "/whoami")).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(h.logged("injected"));
}

#[tokio::test]
async fn the_leaf_cap_gives_503_limited() {
    // Ruling F26: the leaf is minted before the 200, so CONNECTs with no TLS reach the cap.
    let Some(mut h) = harness(Case::default()).await else { return };
    h.credential(100, "active", Plain::bearer(&["*.wild.test:443"]).wildcard(true)).await;
    h.register().await;
    for n in 0..256 {
        assert_eq!(h.connect_status(&format!("h{n}.wild.test:443")).await, Some(200), "leaf {n}");
    }
    assert_eq!(h.connect_status("h256.wild.test:443").await, Some(503));
    // A cached host still gets its leaf.
    assert_eq!(h.connect_status("h0.wild.test:443").await, Some(200));
    assert!(h.logged("limited"));
}

#[tokio::test]
async fn the_connection_cap_stops_accepting() {
    let Some(mut h) = harness(Case {
        max_connections: 2,
        ..Case::default()
    })
    .await
    else {
        return;
    };
    h.credential(100, "active", Plain::bearer(&["api.test:443"])).await;
    h.register().await;
    let first = sandbox::dial(&h.socket).await;
    let mut second = sandbox::dial(&h.socket).await;
    assert_eq!(sandbox::send_connect(&mut second, "api.test:443").await, Some(200), "the second connection is served");
    let mut third = sandbox::dial(&h.socket).await;
    third.write_all(b"CONNECT api.test:443 HTTP/1.1\r\nHost: api.test:443\r\n\r\n").await.unwrap();
    assert!(tokio::time::timeout(Duration::from_millis(1500), sandbox::read_head(&mut third)).await.is_err(), "no answer at the cap");
    drop(first);
    assert_eq!(sandbox::read_head(&mut third).await, Some(200), "an answer once a connection closed");
}

#[tokio::test]
async fn the_h2_server_advertises_its_limits() {
    let Some(mut h) = harness(Case::default()).await else { return };
    h.credential(100, "active", Plain::bearer(&["api.test:443"])).await;
    h.register().await;
    let tls = h.tunnel("api.test:443", "api.test", H2).await;
    let (client, conn) = h2::client::handshake(tls).await.expect("h2 handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut client = client.ready().await.unwrap();
    let (response, _) = client.send_request(Request::get("https://api.test/whoami").body(()).unwrap(), true).unwrap();
    assert_eq!(response.await.unwrap().status(), StatusCode::OK);
    assert_eq!(client.current_max_send_streams(), 100);

    // `TRACE`: the layer answers 405 itself, so the upstream server and its own header limit
    // play no part.
    let send = |client: &mut h2::client::SendRequest<Bytes>, size: usize| {
        let request = Request::builder()
            .method(Method::TRACE)
            .uri("https://api.test/whoami")
            .header("x-big", "a".repeat(size))
            .body(())
            .unwrap();
        client.send_request(request, true).map(|(response, _)| response)
    };
    // The control: a header list under 64 KiB reaches the layer.
    let mut client = client.ready().await.unwrap();
    let small = send(&mut client, 60 * 1024).expect("sent");
    let status = tokio::time::timeout(Duration::from_secs(10), small).await.unwrap().expect("an answer").status();
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    let mut client = client.ready().await.unwrap();
    let big = match send(&mut client, 70 * 1024) {
        Err(_) => None,
        Ok(response) => Some(tokio::time::timeout(Duration::from_secs(10), response).await.unwrap()),
    };
    match big {
        None | Some(Err(_)) => {}
        Some(Ok(response)) => assert_eq!(response.status(), StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE),
    }
}

#[tokio::test]
async fn a_run_socket_peer_with_another_uid_is_dropped() {
    let Some(mut h) = harness(Case { uid_offset: 1, ..Case::default() }).await else {
        return;
    };
    h.credential(100, "active", Plain::bearer(&["api.test:443"])).await;
    h.register().await;
    assert_eq!(h.connect_status("api.test:443").await, None);
    assert!(h.logs().contains("a peer with another uid connected"));
}

#[tokio::test]
async fn an_address_check_failure_gets_403_denied_ip() {
    // The real policy: loopback is never allowed.
    let Some(mut h) = harness(Case { loopback: false, ..Case::default() }).await else {
        return;
    };
    h.credential(100, "active", Plain::bearer(&["api.test:443"])).await;
    h.register().await;
    let (response, _) = sandbox::send_h1(&mut h.h1("api.test").await, get1("api.test", "/whoami")).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(h.server.accepts(), 0, "no connect");
    assert!(h.logged("denied_ip"));
}

#[tokio::test]
async fn a_tampered_private_cidr_outside_the_operator_limit_has_no_effect() {
    let Some(mut h) = harness(Case {
        loopback: false,
        operator_private: &["192.168.0.0/16"],
        ..Case::default()
    })
    .await
    else {
        return;
    };
    h.credential(100, "active", Plain::bearer(&["api.test:443"]).private(&["10.0.0.0/8"])).await;
    h.resolve("api.test", "10.1.2.3");
    h.register().await;
    let (response, _) = sandbox::send_h1(&mut h.h1("api.test").await, get1("api.test", "/whoami")).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(h.logged("denied_ip"));
    let seen = h.policy.seen_private.lock().unwrap().clone();
    assert_eq!(seen, vec![Vec::<IpNet>::new()], "the sealed range did not reach the policy");
}

#[tokio::test]
async fn suspended_runs_answer_503() {
    let Some(mut h) = harness(Case::default()).await else { return };
    h.credential(100, "active", Plain::bearer(&["api.test:443"])).await;
    h.register().await;
    let mut open = h.h1("api.test").await;
    h.suspended.store(true, Ordering::SeqCst);
    let (response, _) = sandbox::send_h1(&mut open, get1("api.test", "/whoami")).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE, "a request in an open tunnel");
    assert_eq!(h.connect_status("api.test:443").await, Some(503), "a new CONNECT");
    assert!(h.server.requests().is_empty());
    assert!(h.logged("suspended"));
    // The control: the same tunnel serves again after the suspension.
    h.suspended.store(false, Ordering::SeqCst);
    let (response, _) = sandbox::send_h1(&mut open, get1("api.test", "/whoami")).await;
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn an_open_tunnel_stops_injecting_when_the_credential_is_disabled() {
    // Ruling F12: the bindings are read for each request, not once per tunnel.
    let Some(mut h) = harness(Case::default()).await else { return };
    h.credential(100, "active", Plain::bearer(&["api.test:443"])).await;
    h.register().await;
    let mut open = h.h1("api.test").await;
    let (response, _) = sandbox::send_h1(&mut open, get1("api.test", "/whoami")).await;
    assert_eq!(response.status(), StatusCode::OK);
    sql(&h.db, "UPDATE credential SET state = 'disabled'").await;
    let report = h.registry.as_ref().unwrap().recheck_all().await;
    assert_eq!(report.reloaded, 1);
    let (response, _) = sandbox::send_h1(&mut open, get1("api.test", "/whoami")).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN, "the keep-alive tunnel no longer injects");
    assert_eq!(h.server.requests().len(), 1);
    assert!(h.logged("credential_unusable"));
}

#[tokio::test]
async fn a_refused_target_with_userinfo_is_not_logged() {
    let Some(mut h) = harness(Case::default()).await else { return };
    h.credential(100, "active", Plain::bearer(&["api.test:443"])).await;
    h.register().await;
    let secret = "userinfo-secret-5c2e8d";
    // The userinfo forms and a target that does not parse: each is refused, and none is logged.
    for (target, expected) in [
        (format!("user:{secret}@api.test:443"), 400),
        (format!("{secret}@api.test:443"), 400),
        (format!("unparsable-{secret}"), 400),
    ] {
        let (status, _) = sandbox::connect(&h.socket, &target).await;
        assert_eq!(status, Some(expected), "CONNECT {target}");
    }
    let mut stream = sandbox::dial(&h.socket).await;
    let request = format!("GET http://user:{secret}@api.test/ HTTP/1.1\r\nHost: api.test\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    assert_eq!(sandbox::read_head(&mut stream).await, Some(405));
    let logs = h.logs();
    for form in mask_forms(secret.as_bytes(), None) {
        let form = String::from_utf8(form.to_vec()).unwrap();
        assert!(!logs.contains(&form), "a form of the secret in the logs: {form}");
    }
    // The control: the four lines are there, with the fixed host.
    assert_eq!(logs.matches("host=\"-\"").count(), 4, "{logs}");
    assert!(h.logged("denied_host") && h.logged("denied_method"));
}

#[tokio::test]
async fn an_absolute_form_connect_is_refused_with_no_tunnel() {
    let Some(mut h) = harness(Case::default()).await else { return };
    h.credential(100, "active", Plain::bearer(&["api.test:443"])).await;
    h.register().await;
    // The host and the port are bound, so only the form of the target can refuse these. The
    // proxy refuses a scheme or a path. It does not cut the authority out of the URI.
    for target in ["https://api.test:443", "https://api.test:443/", "http://api.test:443", "https://api.test/", "api.test:443/whoami"] {
        let (status, _) = sandbox::connect(&h.socket, target).await;
        assert_eq!(status, Some(400), "CONNECT {target}");
    }
    assert!(h.server.requests().is_empty(), "no request reached the upstream");
    assert!(h.logged("denied_host"));
    // The control: the authority form of the same target opens a tunnel.
    let (status, _) = sandbox::connect(&h.socket, "api.test:443").await;
    assert_eq!(status, Some(200), "CONNECT api.test:443");
}

#[tokio::test]
async fn log_lines_hold_no_secret_and_no_query() {
    let Some(mut h) = harness(Case { trace: true, ..Case::default() }).await else {
        return;
    };
    h.credential(100, "active", Plain::bearer(&["api.test:443"])).await;
    h.register().await;
    let query_secret = "query-secret-7f3a9c";
    let header_secret = "header-secret-91bd2e";
    let request = Request::get(format!("/whoami?token={query_secret}"))
        .header("host", "api.test")
        .header("x-agent-secret", header_secret)
        .body(Full::new(Bytes::new()))
        .unwrap();
    let (response, _) = sandbox::send_h1(&mut h.h1("api.test").await, request).await;
    assert_eq!(response.status(), StatusCode::OK);
    let logs = h.logs();
    assert!(logs.contains("path=\"/whoami\""), "the control: the request line is there");
    for secret in [query_secret, header_secret, SECRET] {
        // The secret, its base64 and base64url forms and its percent encodings.
        for form in mask_forms(secret.as_bytes(), None) {
            let form = String::from_utf8(form.to_vec()).unwrap();
            assert!(!logs.contains(&form), "a form of {secret} in the logs: {form}");
        }
    }
    assert!(!logs.contains("token="));
}
