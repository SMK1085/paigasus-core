// SPDX-License-Identifier: Apache-2.0

//! The address check of the MCP upstream client (SMA-756 § 5.8, Review Focus 4). Every fake MCP
//! server listens on loopback. A test reaches it only through a private target (`::1/128`) with
//! plain `http`, so no test needs TLS. The injected lookup maps the test names to fixed addresses.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use futures::future::BoxFuture;
use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};
use paigasus_gateway::adapters::mcp::client::McpParamHeaders;
use paigasus_gateway::adapters::mcp::{McpClients, UpstreamRequest};
use paigasus_gateway::config::{McpConfig, PrivateTarget};
use paigasus_gateway::domain::mcp::{Refusal, StatusOutcome};
use paigasus_net_guard::Lookup;
use paigasus_observability::names;
use reqwest::header::HeaderValue;
use reqwest::{Method, Url};
use secrecy::SecretString;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use uuid::Uuid;

const ORG_A: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000a1);
const ORG_B: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000b2);
const ORG_C: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000c3);
const NAME: &str = "mcp.example.test";
const SECRET: &str = "Bearer upstream-secret-7f3a";

/// A lookup with fixed answers. It records each name it was asked for.
#[derive(Default)]
struct MapLookup {
    answers: HashMap<String, Vec<IpAddr>>,
    calls: Mutex<Vec<String>>,
}

impl MapLookup {
    fn with(answers: &[(&str, &[&str])]) -> Arc<Self> {
        Arc::new(MapLookup {
            answers: answers.iter().map(|(n, ips)| ((*n).to_string(), ips.iter().map(|ip| ip.parse().unwrap()).collect())).collect(),
            calls: Mutex::new(Vec::new()),
        })
    }

    fn calls(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

impl Lookup for MapLookup {
    fn lookup(&self, host: &str, port: u16) -> BoxFuture<'static, std::io::Result<Vec<SocketAddr>>> {
        self.calls.lock().unwrap().push(host.to_string());
        let found = self.answers.get(host).map(|ips| ips.iter().map(|ip| SocketAddr::new(*ip, port)).collect::<Vec<_>>());
        Box::pin(async move { found.ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no such test name")) })
    }
}

/// A fake HTTP/1.1 server. It counts accepted connections and requests, keeps the request heads,
/// and answers every request with one fixed response.
struct FakeServer {
    port: u16,
    accepts: Arc<AtomicUsize>,
    heads: Arc<Mutex<Vec<String>>>,
}

impl FakeServer {
    async fn start(listener: TcpListener, status: u16, extra_headers: &str, body: &str) -> Self {
        let port = listener.local_addr().unwrap().port();
        let accepts = Arc::new(AtomicUsize::new(0));
        let heads = Arc::new(Mutex::new(Vec::new()));
        let response = format!("HTTP/1.1 {status} X\r\ncontent-length: {}\r\n{extra_headers}connection: close\r\n\r\n{body}", body.len());
        let (a, h) = (accepts.clone(), heads.clone());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                a.fetch_add(1, Ordering::SeqCst);
                let (h, response) = (h.clone(), response.clone());
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match socket.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    }
                    h.lock().unwrap().push(String::from_utf8_lossy(&buf).to_lowercase());
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        FakeServer { port, accepts, heads }
    }

    async fn on(addr: &str, status: u16) -> Self {
        Self::start(TcpListener::bind(addr).await.unwrap(), status, "", "").await
    }

    fn accepts(&self) -> usize {
        self.accepts.load(Ordering::SeqCst)
    }

    fn requests(&self) -> usize {
        self.heads.lock().unwrap().len()
    }
}

fn config(targets: &[(Uuid, &[&str])]) -> McpConfig {
    McpConfig {
        connect_timeout_ms: 300,
        json_timeout_ms: 5_000,
        private_target: targets
            .iter()
            .map(|(org, cidrs)| PrivateTarget {
                org: *org,
                cidrs: cidrs.iter().map(|c| (*c).to_string()).collect(),
            })
            .collect(),
        ..McpConfig::default()
    }
}

fn clients(targets: &[(Uuid, &[&str])], deps: &[&str], lookup: Arc<MapLookup>) -> McpClients {
    McpClients::build(&config(targets), deps.iter().map(|d| d.parse().unwrap()).collect(), lookup).expect("build the MCP clients")
}

fn request() -> UpstreamRequest {
    UpstreamRequest {
        method: Method::POST,
        body: Some(bytes::Bytes::from_static(br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#)),
        accept: Some(HeaderValue::from_static("application/json, text/event-stream")),
        content_type: Some(HeaderValue::from_static("application/json")),
        session: Some(HeaderValue::from_static("session-1")),
        version: Some(HeaderValue::from_static("2025-11-25")),
        authorization: Some(SecretString::from(SECRET.to_string())),
        mcp_method: None,
        mcp_name: None,
        mcp_params: McpParamHeaders::default(),
        request_id: Uuid::from_u128(7),
    }
}

fn url(text: &str) -> Url {
    Url::parse(text).unwrap()
}

fn refusals(snapshotter: &Snapshotter, reason: &str) -> u64 {
    snapshotter
        .snapshot()
        .into_vec()
        .into_iter()
        .filter(|(key, ..)| key.key().name() == names::GATEWAY_MCP_UPSTREAM_REFUSALS_TOTAL && key.key().labels().any(|l| l.key() == "reason" && l.value() == reason))
        .map(|(.., value)| match value {
            DebugValue::Counter(n) => n,
            _ => 0,
        })
        .sum()
}

#[tokio::test]
async fn a_name_that_resolves_to_loopback_is_refused() {
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let server = FakeServer::on("127.0.0.1:0", 200).await;
    let lookup = MapLookup::with(&[(NAME, &["127.0.0.1"])]);
    let mcp = clients(&[], &[], lookup.clone());
    let got = mcp.send(ORG_B, &url(&format!("https://{NAME}:{}/mcp", server.port)), request()).await;
    assert_eq!(got.unwrap_err(), Refusal::Address);
    assert_eq!(lookup.calls(), 1, "the name went through the resolver");
    assert_eq!(server.accepts(), 0, "no connection to a loopback address");
    assert_eq!(refusals(&snapshotter, "address"), 1);
}

#[tokio::test]
async fn a_name_that_resolves_to_metadata_is_refused() {
    let lookup = MapLookup::with(&[(NAME, &["169.254.169.254"])]);
    let mcp = clients(&[], &[], lookup.clone());
    let got = mcp.send(ORG_B, &url(&format!("https://{NAME}/mcp")), request()).await;
    assert_eq!(got.unwrap_err(), Refusal::Address);
    assert_eq!(lookup.calls(), 1);
}

/// Review Focus 4. The answer holds a loopback address, a private address and `::1`. Only `::1` is
/// in the private target. `127.0.0.1` has an observer on the same port: it must see no connection.
#[tokio::test]
async fn a_mixed_answer_connects_only_to_the_global_address() {
    // Bind `[::1]:P` and `127.0.0.1:P` on the same free port.
    let (v6, v4) = loop {
        let v6 = TcpListener::bind("[::1]:0").await.unwrap();
        let port = v6.local_addr().unwrap().port();
        if let Ok(v4) = TcpListener::bind(("127.0.0.1", port)).await {
            break (v6, v4);
        }
    };
    let server = FakeServer::start(v6, 200, "content-type: application/json\r\nmcp-session-id: s-2\r\n", "{}").await;
    let observer = FakeServer::start(v4, 200, "", "").await;
    let lookup = MapLookup::with(&[(NAME, &["127.0.0.1", "10.0.0.1", "::1"])]);
    let mcp = clients(&[(ORG_A, &["::1/128"])], &[], lookup.clone());
    let got = mcp.send(ORG_A, &url(&format!("http://{NAME}:{}/mcp", server.port)), request()).await.expect("the request reaches ::1");
    assert_eq!(got.outcome, StatusOutcome::Handle);
    assert_eq!(got.head.session.as_ref().map(|v| v.to_str().unwrap()), Some("s-2"));
    assert_eq!(got.read_capped(1024).await.unwrap(), bytes::Bytes::from_static(b"{}"));
    assert_eq!(server.requests(), 1);
    assert_eq!(observer.accepts(), 0, "127.0.0.1 is not in the private target");
    // The § 5.2.4 headers and the credential reach the server of the route.
    let head = server.heads.lock().unwrap()[0].clone();
    for line in [
        format!("authorization: {}", SECRET.to_lowercase()),
        "mcp-session-id: session-1".to_string(),
        "mcp-protocol-version: 2025-11-25".to_string(),
        "content-type: application/json".to_string(),
        "paigasus-request-id: 00000000-0000-0000-0000-000000000007".to_string(),
        format!("host: {NAME}:{}", server.port),
    ] {
        assert!(head.contains(&line), "{line} missing from {head}");
    }
}

#[tokio::test]
async fn ip_literals_are_checked_before_the_send() {
    let server = FakeServer::on("127.0.0.1:0", 200).await;
    let lookup = MapLookup::with(&[]);
    let mcp = clients(&[(ORG_A, &["::1/128"])], &[], lookup.clone());
    let p = server.port;
    for target in [
        format!("http://10.0.0.5:{p}/"),
        format!("http://[::ffff:127.0.0.1]:{p}/"),
        format!("http://2130706433:{p}/"),
        format!("http://127.0.0.1:{p}/"),
        format!("https://127.0.0.1:{p}/"),
        format!("http://0.0.0.0:{p}/"),
        format!("http://[::]:{p}/"),
        format!("http://0x7f000001:{p}/"),
    ] {
        assert_eq!(mcp.send(ORG_A, &url(&target), request()).await.unwrap_err(), Refusal::Address, "{target}");
    }
    assert_eq!(server.accepts(), 0);
    assert_eq!(lookup.calls(), 0);
}

#[tokio::test]
async fn a_redirect_is_not_followed() {
    let target = FakeServer::on("[::1]:0", 200).await;
    let location = format!("location: http://[::1]:{}/elsewhere\r\n", target.port);
    let redirecting = FakeServer::start(TcpListener::bind("[::1]:0").await.unwrap(), 302, &location, "").await;
    let mcp = clients(&[(ORG_A, &["::1/128"])], &[], MapLookup::with(&[]));
    let got = mcp.send(ORG_A, &url(&format!("http://[::1]:{}/mcp", redirecting.port)), request()).await;
    assert_eq!(got.unwrap_err(), Refusal::Redirect);
    assert_eq!(redirecting.requests(), 1);
    assert_eq!(target.accepts(), 0, "the redirect target got no request");
}

#[tokio::test]
async fn https_proxy_is_ignored() {
    // The test sets process-wide variables. It is safe only with one test per process, which
    // nextest gives (the pattern of the agent host's `a_proxy_variable_is_ignored`). Under
    // `cargo test` the other tests of this binary share the process, so the test does nothing there.
    if std::env::var("NEXTEST_EXECUTION_MODE").as_deref() != Ok("process-per-test") {
        eprintln!("https_proxy_is_ignored runs only under cargo nextest (one test per process); skipped");
        return;
    }
    let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_url = format!("http://{}", proxy.local_addr().unwrap());
    let proxy = FakeServer::start(proxy, 502, "", "").await;
    // SAFETY: nextest runs each test in its own process (checked above). No other thread of this
    // process reads the environment while the test sets it, before the clients are built.
    unsafe {
        for name in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"] {
            std::env::set_var(name, &proxy_url);
        }
        std::env::remove_var("NO_PROXY");
        std::env::remove_var("no_proxy");
    }
    let server = FakeServer::on("[::1]:0", 200).await;
    let mcp = clients(&[(ORG_A, &["::1/128"])], &[], MapLookup::with(&[(NAME, &["::1"])]));
    let got = mcp.send(ORG_A, &url(&format!("http://{NAME}:{}/mcp", server.port)), request()).await;
    assert!(got.is_ok(), "{got:?}");
    assert_eq!(server.requests(), 1);
    // The global `https` client (an org with no private target). The name has no allowed address,
    // so the send fails at the resolver; through a proxy it would reach the proxy instead.
    let got = mcp.send(ORG_B, &url(&format!("https://{NAME}:{}/mcp", server.port)), request()).await;
    assert_eq!(got.unwrap_err(), Refusal::Address);
    // The `https` client of an org with a private target.
    let tls = mcp.send(ORG_A, &url(&format!("https://{NAME}:{}/mcp", server.port)), request()).await;
    assert!(tls.is_err(), "the fake server speaks no TLS");
    assert_eq!(server.accepts(), 2, "the org https client dialled the server directly");
    assert_eq!(proxy.accepts(), 0, "the proxy got a connection");
}

#[tokio::test]
async fn a_private_target_of_one_org_does_not_apply_to_another() {
    let server = FakeServer::on("[::1]:0", 200).await;
    let mcp = clients(&[(ORG_A, &["::1/128"]), (ORG_C, &["10.0.0.0/8"])], &[], MapLookup::with(&[(NAME, &["::1"])]));
    let named = url(&format!("http://{NAME}:{}/mcp", server.port));
    let tls = url(&format!("https://{NAME}:{}/mcp", server.port));
    let literal = url(&format!("http://[::1]:{}/mcp", server.port));
    for (org, target) in [(ORG_B, &named), (ORG_B, &tls), (ORG_B, &literal), (ORG_C, &named), (ORG_C, &tls), (ORG_C, &literal)] {
        assert_eq!(mcp.send(org, target, request()).await.unwrap_err(), Refusal::Address, "{org} {target}");
    }
    assert_eq!(server.accepts(), 0);
    assert!(mcp.send(ORG_A, &named, request()).await.is_ok());
    assert_eq!(server.requests(), 1);
}

/// The exact-IP rule. The dependency is not on loopback (TEST-NET-1), so the loopback range rule
/// does not apply. Without the rule the client dials `192.0.2.10` and fails with a connect error
/// or a timeout, not with `Address`.
#[tokio::test]
async fn a_dependency_ip_inside_a_private_target_is_refused() {
    let lookup = MapLookup::with(&[(NAME, &["192.0.2.10"])]);
    let mcp = clients(&[(ORG_A, &["::1/128", "192.0.2.0/24"])], &["192.0.2.10"], lookup.clone());
    for target in [format!("http://{NAME}:9/mcp"), "http://192.0.2.10:9/mcp".to_string(), format!("https://{NAME}:9/mcp")] {
        assert_eq!(mcp.send(ORG_A, &url(&target), request()).await.unwrap_err(), Refusal::Address, "{target}");
    }
    assert_eq!(lookup.calls(), 2);
}

/// A dependency on loopback denies the whole loopback range: a dependency bound to `0.0.0.0`
/// answers on `127.0.0.2` too, also when a private target covers `127.0.0.0/8`.
#[tokio::test]
async fn a_loopback_dependency_denies_the_whole_loopback_range() {
    let v4 = FakeServer::on("127.0.0.1:0", 200).await;
    let v6 = FakeServer::on("[::1]:0", 200).await;
    let lookup = MapLookup::with(&[(NAME, &["127.0.0.2", "::1"])]);
    let mcp = clients(&[(ORG_A, &["127.0.0.0/8", "::1/128"])], &["127.0.0.1"], lookup.clone());
    for target in [
        format!("http://127.0.0.2:{}/", v4.port),
        format!("http://127.0.0.1:{}/", v4.port),
        format!("http://[::ffff:127.0.0.2]:{}/", v4.port),
        format!("http://[::1]:{}/", v6.port),
        format!("http://{NAME}:{}/", v6.port),
    ] {
        assert_eq!(mcp.send(ORG_A, &url(&target), request()).await.unwrap_err(), Refusal::Address, "{target}");
    }
    assert_eq!(v4.accepts() + v6.accepts(), 0);
}

/// A dependency on native `::1` also denies the whole loopback range: `canonical(::1)` is `0.0.0.1`, which is not
/// loopback, so the check reads the address as it is as well.
#[tokio::test]
async fn an_ipv6_loopback_dependency_denies_the_whole_loopback_range() {
    let v4 = FakeServer::on("127.0.0.1:0", 200).await;
    let lookup = MapLookup::with(&[]);
    let mcp = clients(&[(ORG_A, &["127.0.0.0/8", "::1/128"])], &["::1"], lookup);
    let target = format!("http://127.0.0.2:{}/", v4.port);
    assert_eq!(mcp.send(ORG_A, &url(&target), request()).await.unwrap_err(), Refusal::Address, "{target}");
    assert_eq!(v4.accepts(), 0);
}

/// The resolver of each client keeps exactly the addresses of its policy: global for the shared
/// `https` client, global plus the org's CIDRs for the org's `https` client, the org's CIDRs only
/// for its `http` client. A dependency inside a CIDR is dropped everywhere.
#[tokio::test]
async fn each_client_resolver_keeps_only_its_addresses() {
    use reqwest::dns::Resolve as _;
    let answer: &[&str] = &["::1", "10.0.0.1", "10.0.0.2", "93.184.215.14", "127.0.0.5"];
    let lookup = MapLookup::with(&[(NAME, answer)]);
    let mcp = clients(&[(ORG_A, &["::1/128", "10.0.0.0/8"])], &["10.0.0.1"], lookup.clone());
    let resolve = |policy: &paigasus_net_guard::AddressPolicy| {
        let resolver = paigasus_net_guard::FilteringResolver::new(lookup.clone(), policy.clone());
        async move {
            match resolver.resolve(NAME.parse().unwrap()).await {
                Ok(addrs) => addrs.map(|a| a.ip().to_string()).collect::<Vec<_>>(),
                Err(_) => Vec::new(),
            }
        }
    };
    assert_eq!(resolve(mcp.policy_for(ORG_B, "https").unwrap()).await, ["93.184.215.14"]);
    assert_eq!(resolve(mcp.policy_for(ORG_A, "https").unwrap()).await, ["::1", "10.0.0.2", "93.184.215.14"]);
    assert_eq!(resolve(mcp.policy_for(ORG_A, "http").unwrap()).await, ["::1", "10.0.0.2"]);
    assert!(mcp.policy_for(ORG_B, "http").is_none());
    assert!(mcp.policy_for(ORG_A, "ftp").is_none());
    // A loopback dependency removes `::1` from the org's clients too.
    let mcp = clients(&[(ORG_A, &["::1/128", "10.0.0.0/8"])], &["127.0.0.1"], lookup.clone());
    assert_eq!(resolve(mcp.policy_for(ORG_A, "http").unwrap()).await, ["10.0.0.1", "10.0.0.2"]);
}

#[tokio::test]
async fn plain_http_needs_a_private_target() {
    let server = FakeServer::on("[::1]:0", 200).await;
    let lookup = MapLookup::with(&[(NAME, &["::1", "93.184.215.14"])]);
    let mcp = clients(&[], &[], lookup.clone());
    for target in [
        format!("http://[::1]:{}/mcp", server.port),
        format!("http://{NAME}:{}/mcp", server.port),
        "http://93.184.215.14/mcp".to_string(),
        format!("ftp://{NAME}/mcp"),
    ] {
        assert_eq!(mcp.send(ORG_B, &url(&target), request()).await.unwrap_err(), Refusal::Address, "{target}");
    }
    assert_eq!(server.accepts(), 0);
    assert_eq!(lookup.calls(), 0, "refused before the send");
}

#[tokio::test]
async fn upstream_statuses_map_to_refusals() {
    let mcp = clients(&[(ORG_A, &["::1/128"])], &[], MapLookup::with(&[]));
    for (status, want) in [
        (401, Err(Refusal::Status(401))),
        (403, Err(Refusal::Status(403))),
        (500, Err(Refusal::Status(500))),
        (503, Err(Refusal::Status(503))),
        (202, Ok(StatusOutcome::Accepted202)),
        (404, Ok(StatusOutcome::PassThrough(404))),
        (429, Ok(StatusOutcome::TooMany)),
    ] {
        let server = FakeServer::on("[::1]:0", status).await;
        let got = mcp.send(ORG_A, &url(&format!("http://[::1]:{}/mcp", server.port)), request()).await.map(|r| r.outcome);
        assert_eq!(got, want, "status {status}");
    }
}

#[tokio::test]
async fn a_body_over_the_cap_is_refused() {
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let body = "x".repeat(100);
    let server = FakeServer::start(TcpListener::bind("[::1]:0").await.unwrap(), 200, "", &body).await;
    let mcp = clients(&[(ORG_A, &["::1/128"])], &[], MapLookup::with(&[]));
    let target = url(&format!("http://[::1]:{}/mcp", server.port));
    assert_eq!(mcp.send(ORG_A, &target, request()).await.unwrap().read_capped(99).await.unwrap_err(), Refusal::Cap);
    assert_eq!(mcp.send(ORG_A, &target, request()).await.unwrap().read_capped(100).await.unwrap().len(), 100);
    assert_eq!(refusals(&snapshotter, "cap"), 1);
}

#[test]
fn debug_redacts_the_upstream_credential() {
    let text = format!("{:?}", request());
    assert!(text.contains("authorization: Some(<redacted>)"), "{text}");
    assert!(!text.contains("upstream-secret"), "{text}");
}
