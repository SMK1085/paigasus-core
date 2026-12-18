// SPDX-License-Identifier: Apache-2.0

//! The checked upstream connector, the upstream pool and the client TLS config (SMA-921, spec
//! §8.3, §8.4 items 3 and 4, §8.6). No Docker: the HTTPS test server runs on 127.0.0.1, a test
//! resolver maps the test names to it, and a test policy allows the loopback address.

mod support;

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http::{Method, Request, StatusCode, Version};
use http_body_util::{BodyExt as _, Empty};
use ipnet::IpNet;
use paigasus_egress_core::address::AddressDenial;
use paigasus_egress_proxy::net::{AddressPolicy, IanaAddressPolicy, Resolver};
use paigasus_egress_proxy::upstream::{BoxBody, CheckedConnector, ConnectError, PoolKey, UpstreamClient, UpstreamError, UpstreamPool, client_tls, connect_error, websocket_handshake};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tower::Service as _;
use uuid::Uuid;

use support::https_server::HttpsServer;

const H1: &[&[u8]] = &[b"http/1.1"];
const H2_AND_H1: &[&[u8]] = &[b"h2", b"http/1.1"];
const LOOPBACK: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

/// Maps a name to fixed addresses, and records each lookup.
#[derive(Default)]
struct TestResolver {
    names: HashMap<String, Vec<IpAddr>>,
    lookups: Mutex<Vec<String>>,
}

impl TestResolver {
    fn with(entries: &[(&str, &[IpAddr])]) -> Arc<TestResolver> {
        Arc::new(TestResolver {
            names: entries.iter().map(|(n, a)| ((*n).to_owned(), a.to_vec())).collect(),
            lookups: Mutex::new(Vec::new()),
        })
    }

    fn lookups(&self) -> Vec<String> {
        self.lookups.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl Resolver for TestResolver {
    async fn resolve(&self, host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
        self.lookups.lock().unwrap().push(host.to_owned());
        let addrs = self.names.get(host).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "unknown test name"))?;
        Ok(addrs.iter().map(|ip| SocketAddr::new(*ip, port)).collect())
    }
}

/// Allows only the listed addresses, and records the private ranges it was given.
struct AllowOnly {
    allowed: Vec<IpAddr>,
    seen_private: Mutex<Vec<Vec<IpNet>>>,
}

impl AllowOnly {
    fn new(allowed: &[IpAddr]) -> Arc<AllowOnly> {
        Arc::new(AllowOnly {
            allowed: allowed.to_vec(),
            seen_private: Mutex::new(Vec::new()),
        })
    }
}

impl AddressPolicy for AllowOnly {
    fn check(&self, ip: IpAddr, private_allow: &[IpNet]) -> Result<(), AddressDenial> {
        self.seen_private.lock().unwrap().push(private_allow.to_vec());
        if self.allowed.contains(&ip) { Ok(()) } else { Err(AddressDenial::NotGlobal) }
    }
}

fn connector(resolver: Arc<dyn Resolver>, policy: Arc<dyn AddressPolicy>, private_allow: &[IpNet], ca: Option<&str>, alpn: &[&[u8]]) -> CheckedConnector {
    CheckedConnector::new(resolver, policy, private_allow.into(), client_tls(ca, alpn).expect("client TLS"))
}

/// The usual connector of these tests: `api.test` and `other.test` are the server, loopback is
/// allowed, the server CA is trusted.
fn loopback_connector(server: &HttpsServer, alpn: &[&[u8]]) -> CheckedConnector {
    let resolver = TestResolver::with(&[("api.test", &[LOOPBACK]), ("other.test", &[LOOPBACK])]);
    connector(resolver, AllowOnly::new(&[LOOPBACK]), &[], Some(&server.ca_pem), alpn)
}

fn empty() -> BoxBody {
    Empty::<Bytes>::new().map_err(|never| match never {}).boxed_unsync()
}

async fn get(client: &UpstreamClient, uri: &str) -> Result<http::Response<hyper::body::Incoming>, hyper_util::client::legacy::Error> {
    client.request(Request::get(uri).body(empty()).unwrap()).await
}

fn connect_error_of(err: &hyper_util::client::legacy::Error) -> ConnectError {
    *connect_error(err).unwrap_or_else(|| panic!("not a connect error: {err:?}"))
}

#[tokio::test]
async fn git_ls_remote_route_advertises_refs() {
    let server = HttpsServer::start(&["api.test"]).await;
    server.require_header("authorization", "Bearer git-secret");
    let client = UpstreamPool::default().client(PoolKey::Egress, || loopback_connector(&server, H1));
    let uri = format!("https://api.test:{}/repo.git/info/refs?service=git-upload-pack", server.port());

    let with_credential = Request::get(&uri).header("authorization", "Bearer git-secret").body(empty()).unwrap();
    let ok = client.request(with_credential).await.expect("the advertisement");
    assert_eq!(ok.status(), StatusCode::OK);
    assert_eq!(ok.headers()["content-type"], "application/x-git-upload-pack-advertisement");
    let body = ok.into_body().collect().await.expect("the body").to_bytes();
    let text = std::str::from_utf8(&body).expect("pkt-lines are text here");
    assert!(text.starts_with("001e# service=git-upload-pack\n0000"), "the service line and a flush: {text:?}");
    let rest = text["001e# service=git-upload-pack\n0000".len()..].strip_suffix("0000").expect("the closing flush");
    let refs: Vec<&str> = rest.split_inclusive('\n').collect();
    assert_eq!(refs.len(), 2, "one HEAD line and one branch line: {refs:?}");
    // Each line is a 4-digit hex length, 40 hex of object id, a name. The length counts itself.
    for line in &refs {
        let len = usize::from_str_radix(&line[..4], 16).expect("a hex length");
        assert_eq!(len, line.len(), "the length prefix of {line:?}");
    }
    assert!(refs[0][4..44].bytes().all(|b| b.is_ascii_hexdigit()));
    assert!(refs[0][44..].starts_with(" HEAD\0side-band-64k\n"), "{:?}", refs[0]);
    assert!(refs[1][4..44].bytes().all(|b| b.is_ascii_hexdigit()));
    assert!(refs[1][44..].starts_with(" refs/heads/main\n"), "{:?}", refs[1]);

    let refused = get(&client, &uri).await.expect("an answer without the credential");
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(server.requests().len(), 2, "both requests are recorded");
}

/// SMA-925: `/slow` answers 200 and counts its requests in flight. Three concurrent requests on
/// three connections give a peak of 3; one later request does not raise it.
#[tokio::test]
async fn the_slow_route_counts_its_peak_in_flight() {
    let server = HttpsServer::start(&["api.test"]).await;
    let uri = format!("https://api.test:{}/slow", server.port());
    // A late third request must still overlap the first two: the server holds each answer until
    // three requests are in flight (or 5 s pass, and the peak assertion fails).
    server.hold_slow_until(3);
    let mut tasks = Vec::new();
    for _ in 0..3 {
        // One pool per request, so each request has its own connection.
        let client = UpstreamPool::default().client(PoolKey::Egress, || loopback_connector(&server, H1));
        let uri = uri.clone();
        tasks.push(tokio::spawn(async move { get(&client, &uri).await.expect("an answer").status() }));
    }
    for task in tasks {
        assert_eq!(task.await.expect("the request task"), StatusCode::OK);
    }
    assert_eq!(server.slow_peak(), 3, "three requests were in flight at once");
    let client = UpstreamPool::default().client(PoolKey::Egress, || loopback_connector(&server, H1));
    assert_eq!(get(&client, &uri).await.expect("an answer").status(), StatusCode::OK);
    assert_eq!(server.slow_peak(), 3, "one request alone does not raise the peak");
}

#[tokio::test]
async fn the_extra_ca_is_trusted_and_the_name_is_verified() {
    let server = HttpsServer::start(&["api.test"]).await;
    let client = UpstreamPool::default().client(PoolKey::Egress, || loopback_connector(&server, H1));

    let ok = get(&client, &format!("https://api.test:{}/whoami", server.port())).await.expect("api.test");
    assert_eq!(ok.status(), StatusCode::OK);
    assert_eq!(server.requests()[0].sni.as_deref(), Some("api.test"), "the SNI is the URI host");

    let err = get(&client, &format!("https://other.test:{}/whoami", server.port())).await.expect_err("a certificate for another name");
    assert_eq!(connect_error_of(&err), ConnectError::Tls);
    assert_eq!(server.requests().len(), 1, "no request went over the refused connection");
}

#[tokio::test]
async fn without_the_extra_ca_the_test_server_is_refused() {
    let server = HttpsServer::start(&["api.test"]).await;
    let resolver = TestResolver::with(&[("api.test", &[LOOPBACK])]);
    let client = UpstreamPool::default().client(PoolKey::Egress, || connector(resolver, AllowOnly::new(&[LOOPBACK]), &[], None, H1));

    let err = get(&client, &format!("https://api.test:{}/whoami", server.port())).await.expect_err("no trust for the test CA");
    assert_eq!(connect_error_of(&err), ConnectError::Tls);
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn a_denied_address_is_never_connected() {
    let server = HttpsServer::start(&["api.test"]).await;
    let resolver = TestResolver::with(&[("api.test", &[LOOPBACK])]);
    // The real policy: loopback is refused, also inside the private ranges.
    let policy = Arc::new(IanaAddressPolicy { deny: Vec::new() });
    let mut conn = connector(resolver, policy, &["127.0.0.0/8".parse().unwrap()], Some(&server.ca_pem), H1);

    let uri = format!("https://api.test:{}/", server.port()).parse().unwrap();
    let err = conn.call(uri).await.err().expect("a refused address");
    assert_eq!(err, ConnectError::AddressDenied);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(server.accepts(), 0, "the server saw no TCP accept");
}

#[tokio::test]
async fn metadata_and_transition_addresses_are_refused_even_inside_the_private_ranges() {
    let metadata: IpAddr = "169.254.169.254".parse().unwrap();
    let azure: IpAddr = "168.63.129.16".parse().unwrap();
    let mapped: IpAddr = "::ffff:10.0.0.1".parse().unwrap();
    let nat64: IpAddr = "64:ff9b::a00:1".parse().unwrap();
    let resolver = TestResolver::with(&[("metadata.test", &[metadata]), ("azure.test", &[azure]), ("mapped.test", &[mapped]), ("nat64.test", &[nat64])]);
    let policy = Arc::new(IanaAddressPolicy { deny: Vec::new() });
    let everything: [IpNet; 2] = ["0.0.0.0/0".parse().unwrap(), "::/0".parse().unwrap()];
    let conn = connector(resolver, policy, &everything, None, H1);

    for name in ["metadata.test", "azure.test", "mapped.test", "nat64.test"] {
        let uri = format!("https://{name}/").parse().unwrap();
        let err = conn.clone().call(uri).await.err().unwrap_or_else(|| panic!("{name} must be refused"));
        assert_eq!(err, ConnectError::AddressDenied, "{name}");
    }
}

#[tokio::test]
async fn an_operator_deny_range_is_refused_for_a_global_address() {
    let global: IpAddr = "8.8.8.8".parse().unwrap();
    let resolver = TestResolver::with(&[("dns.test", &[global])]);
    let policy = Arc::new(IanaAddressPolicy {
        deny: vec!["8.8.8.0/24".parse().unwrap()],
    });
    let mut conn = connector(resolver, policy, &[], None, H1);

    let err = conn.call("https://dns.test/".parse().unwrap()).await.err().expect("an operator deny range");
    assert_eq!(err, ConnectError::AddressDenied);
}

/// Answers every name with loopback and a fixed port, not the asked one.
struct OtherPortResolver {
    port: u16,
    opt_in: bool,
}

#[async_trait::async_trait]
impl Resolver for OtherPortResolver {
    async fn resolve(&self, _host: &str, _port: u16) -> io::Result<Vec<SocketAddr>> {
        Ok(vec![SocketAddr::new(LOOPBACK, self.port)])
    }

    fn honours_answer_port(&self) -> bool {
        self.opt_in
    }
}

#[tokio::test]
async fn a_resolver_cannot_redirect_the_port() {
    let server = HttpsServer::start(&["api.test"]).await;
    // A trap on another port: the resolver answers with that port.
    let trap = tokio::net::TcpListener::bind((LOOPBACK, 0)).await.expect("bind the trap");
    let trap_port = trap.local_addr().unwrap().port();
    let trapped = Arc::new(AtomicUsize::new(0));
    let trap_count = Arc::clone(&trapped);
    let trap_task = tokio::spawn(async move {
        // Accept and drop: the TLS handshake of a trapped connection fails.
        while trap.accept().await.is_ok() {
            trap_count.fetch_add(1, Ordering::SeqCst);
        }
    });
    let uri = format!("https://api.test:{}/whoami", server.port());

    // Without the opt-in the connector dials the URI port, which the route checked.
    let resolver = Arc::new(OtherPortResolver { port: trap_port, opt_in: false });
    let client = UpstreamPool::default().client(PoolKey::Egress, || connector(resolver, AllowOnly::new(&[LOOPBACK]), &[], Some(&server.ca_pem), H1));
    let ok = get(&client, &uri).await.expect("the URI port");
    assert_eq!(ok.status(), StatusCode::OK);
    assert_eq!(trapped.load(Ordering::SeqCst), 0, "the port of the answer was dialled");

    // The control: with the opt-in the same answer reaches the trap.
    let resolver = Arc::new(OtherPortResolver { port: trap_port, opt_in: true });
    let client = UpstreamPool::default().client(PoolKey::Egress, || connector(resolver, AllowOnly::new(&[LOOPBACK]), &[], Some(&server.ca_pem), H1));
    let _ = get(&client, &uri).await.expect_err("the trap speaks no TLS");
    assert_eq!(trapped.load(Ordering::SeqCst), 1, "the control: the opt-in dials the port of the answer");
    assert_eq!(server.accepts(), 1);
    trap_task.abort();
}

/// Answers with fixed socket addresses (ports included), and counts the lookups.
struct FixedAnswers {
    answers: Vec<SocketAddr>,
    lookups: AtomicUsize,
}

impl FixedAnswers {
    fn new(answers: Vec<SocketAddr>) -> FixedAnswers {
        FixedAnswers {
            answers,
            lookups: AtomicUsize::new(0),
        }
    }
}

#[async_trait::async_trait]
impl Resolver for FixedAnswers {
    async fn resolve(&self, _host: &str, _port: u16) -> io::Result<Vec<SocketAddr>> {
        self.lookups.fetch_add(1, Ordering::SeqCst);
        Ok(self.answers.clone())
    }

    fn honours_answer_port(&self) -> bool {
        true
    }
}

/// A loopback listener that accepts and drops every connection: the TLS handshake fails.
async fn trap() -> (SocketAddr, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind((LOOPBACK, 0)).await.expect("bind the trap");
    let addr = listener.local_addr().unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&count);
    let task = tokio::spawn(async move {
        while listener.accept().await.is_ok() {
            seen.fetch_add(1, Ordering::SeqCst);
        }
    });
    (addr, count, task)
}

#[tokio::test]
async fn a_failed_handshake_goes_on_to_the_next_address() {
    let server = HttpsServer::start(&["api.test"]).await;
    let (bad, bad_count, bad_task) = trap().await;
    let good = SocketAddr::new(LOOPBACK, server.port());
    let make = |answers: Vec<SocketAddr>| connector(Arc::new(FixedAnswers::new(answers)), AllowOnly::new(&[LOOPBACK]), &[], Some(&server.ca_pem), H1);
    let client = UpstreamPool::default().client(PoolKey::Egress, || make(vec![bad, good]));
    let ok = get(&client, &format!("https://api.test:{}/whoami", server.port())).await.expect("the second address");
    assert_eq!(ok.status(), StatusCode::OK);
    assert_eq!(bad_count.load(Ordering::SeqCst), 1, "the first address was tried");
    assert_eq!(server.accepts(), 1);

    // The control: when every address fails the handshake, the error is the TLS error.
    let client = UpstreamPool::default().client(PoolKey::Egress, || make(vec![bad, bad]));
    let err = get(&client, &format!("https://api.test:{}/whoami", server.port())).await.expect_err("both fail");
    assert_eq!(connect_error_of(&err), ConnectError::Tls);
    bad_task.abort();
}

#[tokio::test]
async fn only_a_passing_address_is_used() {
    let server = HttpsServer::start(&["api.test"]).await;
    // A trap on [::1] with its own port: a connection to a refused address shows there. It does
    // not need the port of the IPv4 server. Without an IPv6 loopback the test has nothing to
    // trap, so it ends here.
    let Ok(trap) = tokio::net::TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).await else {
        eprintln!("no IPv6 loopback: the trap cannot be bound; skipped");
        return;
    };
    let trap_port = trap.local_addr().unwrap().port();
    let trapped = Arc::new(AtomicUsize::new(0));
    let trap_count = Arc::clone(&trapped);
    let trap_task = tokio::spawn(async move {
        while trap.accept().await.is_ok() {
            trap_count.fetch_add(1, Ordering::SeqCst);
        }
    });

    // The answer lists a private address, the trap (denied) and the server (allowed). The ports
    // are the ones of the answer, so each address has its own.
    let ten = SocketAddr::new("10.0.0.1".parse().unwrap(), server.port());
    let denied_v6 = SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), trap_port);
    let allowed = SocketAddr::new(LOOPBACK, server.port());
    let resolver = Arc::new(FixedAnswers::new(vec![ten, denied_v6, allowed]));
    let policy = AllowOnly::new(&[LOOPBACK]);
    let conn = connector(Arc::clone(&resolver) as Arc<dyn Resolver>, policy, &[], Some(&server.ca_pem), H1);
    let client = UpstreamPool::default().client(PoolKey::Egress, || conn);

    let ok = get(&client, &format!("https://api.test:{}/whoami", server.port())).await.expect("the passing address");
    assert_eq!(ok.status(), StatusCode::OK);
    assert_eq!(server.accepts(), 1);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(trapped.load(Ordering::SeqCst), 0, "a refused address was connected");
    assert_eq!(resolver.lookups.load(Ordering::SeqCst), 1, "one lookup, no second resolution");
    trap_task.abort();
}

#[tokio::test]
async fn the_connector_gives_its_private_ranges_to_the_policy() {
    let resolver = TestResolver::with(&[("api.test", &[LOOPBACK])]);
    let policy = AllowOnly::new(&[]);
    let private: [IpNet; 1] = ["10.0.0.0/8".parse().unwrap()];
    let mut conn = connector(resolver, Arc::clone(&policy) as Arc<dyn AddressPolicy>, &private, None, H1);

    let err = conn.call("https://api.test/".parse().unwrap()).await.err().expect("refused");
    assert_eq!(err, ConnectError::AddressDenied);
    assert_eq!(*policy.seen_private.lock().unwrap(), vec![private.to_vec()]);
}

#[tokio::test]
async fn a_redirect_is_returned_not_followed() {
    let server = HttpsServer::start(&["api.test"]).await;
    let resolver = TestResolver::with(&[("api.test", &[LOOPBACK]), ("other.test", &[LOOPBACK])]);
    let conn = connector(Arc::clone(&resolver) as Arc<dyn Resolver>, AllowOnly::new(&[LOOPBACK]), &[], Some(&server.ca_pem), H1);
    let client = UpstreamPool::default().client(PoolKey::Egress, || conn);

    let response = get(&client, &format!("https://api.test:{}/redirect", server.port())).await.expect("redirect");
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(response.headers()["location"], "https://elsewhere.test/");
    assert_eq!(server.requests().len(), 1, "the client did not follow the redirect");
    // A client that tried the target would look it up first; a failed lookup would still leave
    // the request count at one, so the resolver is the witness.
    assert_eq!(resolver.lookups(), vec!["api.test".to_owned()], "the redirect target was not resolved");
}

#[tokio::test]
async fn h2_is_used_when_alpn_offers_it() {
    let server = HttpsServer::start(&["api.test"]).await;
    let h2 = UpstreamPool::default().client(PoolKey::Egress, || loopback_connector(&server, H2_AND_H1));
    let response = get(&h2, &format!("https://api.test:{}/whoami", server.port())).await.expect("h2");
    assert_eq!(response.version(), Version::HTTP_2);
    assert_eq!(server.requests()[0].version, Version::HTTP_2);

    // The control: with only `http/1.1` offered, the same server speaks HTTP/1.1.
    let h1 = UpstreamPool::default().client(PoolKey::Egress, || loopback_connector(&server, H1));
    let response = get(&h1, &format!("https://api.test:{}/whoami", server.port())).await.expect("h1");
    assert_eq!(response.version(), Version::HTTP_11);
    assert_eq!(server.requests()[1].version, Version::HTTP_11);
}

#[tokio::test]
async fn a_new_generation_never_reuses_a_connection() {
    let server = HttpsServer::start(&["api.test"]).await;
    let pool = UpstreamPool::default();
    let id = Uuid::new_v4();
    let made = AtomicUsize::new(0);
    let make = || {
        made.fetch_add(1, Ordering::SeqCst);
        loopback_connector(&server, H1)
    };
    let uri = format!("https://api.test:{}/whoami", server.port());

    let first = pool.client(PoolKey::Credential(id, 1), make);
    get(&first, &uri).await.unwrap().into_body().collect().await.unwrap();
    let again = pool.client(PoolKey::Credential(id, 1), make);
    get(&again, &uri).await.unwrap().into_body().collect().await.unwrap();
    assert_eq!(made.load(Ordering::SeqCst), 1, "the same key reuses its client");
    assert_eq!(server.accepts(), 1, "the same key reuses its connection");

    let replaced = pool.client(PoolKey::Credential(id, 2), make);
    get(&replaced, &uri).await.unwrap().into_body().collect().await.unwrap();
    assert_eq!(made.load(Ordering::SeqCst), 2, "a new generation gets a new client");
    assert_eq!(server.accepts(), 2, "a new generation gets a new connection");

    let egress = pool.client(PoolKey::Egress, make);
    get(&egress, &uri).await.unwrap().into_body().collect().await.unwrap();
    assert_eq!(made.load(Ordering::SeqCst), 3);
    assert_eq!(server.accepts(), 3, "the egress key never shares a credential connection");
}

#[tokio::test]
async fn a_websocket_handshake_uses_one_unpooled_http1_connection() {
    let server = HttpsServer::start(&["api.test"]).await;
    // The connector offers h2; the handshake must still speak HTTP/1.1 (decision D9).
    let conn = loopback_connector(&server, H2_AND_H1);
    let request = Request::builder()
        .method(Method::GET)
        .uri(format!("https://api.test:{}/ws", server.port()))
        .header("connection", "upgrade")
        .header("upgrade", "websocket")
        .header("sec-websocket-version", "13")
        .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
        .body(empty())
        .unwrap();

    let (response, upgraded) = websocket_handshake(&conn, request).await.expect("handshake");
    assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
    let recorded = &server.requests()[0];
    assert_eq!(recorded.version, Version::HTTP_11);
    assert_eq!(recorded.headers["host"], format!("api.test:{}", server.port()).as_str());

    let mut io = hyper_util::rt::TokioIo::new(upgraded.expect("an upgraded stream"));
    io.write_all(b"ping").await.unwrap();
    let mut echo = [0u8; 4];
    tokio::time::timeout(Duration::from_secs(5), io.read_exact(&mut echo)).await.expect("echo in time").unwrap();
    assert_eq!(&echo, b"ping");
}

#[tokio::test]
async fn a_refused_websocket_handshake_returns_the_answer_without_a_stream() {
    let server = HttpsServer::start(&["api.test"]).await;
    let conn = loopback_connector(&server, H1);
    // No `Upgrade` header: the server answers 400.
    let request = Request::get(format!("https://api.test:{}/ws", server.port())).body(empty()).unwrap();

    let (response, upgraded) = websocket_handshake(&conn, request).await.expect("an answer");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(upgraded.is_none());
}

#[test]
fn an_extra_ca_without_a_certificate_is_refused() {
    assert!(matches!(client_tls(Some(""), H1), Err(UpstreamError::InvalidCa)));
    assert!(matches!(client_tls(Some("not a pem"), H1), Err(UpstreamError::InvalidCa)));
}
