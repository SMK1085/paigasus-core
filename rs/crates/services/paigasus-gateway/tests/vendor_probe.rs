// SPDX-License-Identifier: Apache-2.0

//! The vendor probe of the credential test (SMA-995). Every fake vendor listens on loopback, and
//! the injected lookup answers the test names, so no test needs the internet.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::future::BoxFuture;
use paigasus_gateway::adapters::upstream_pool::{ModelClients, UpstreamTimeouts};
use paigasus_gateway::adapters::vendor_probe::ModelClientsProbe;
use paigasus_gateway::application::credential_test::{ProbeResult, VendorProbe};
use paigasus_gateway::application::model_routes::UpstreamKey;
use paigasus_gateway::config::{AnthropicConfig, OpenAiConfig, PrivateTarget};
use paigasus_iam_core::model_registry::ModelProvider;
use paigasus_net_guard::Lookup;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use uuid::Uuid;
use zeroize::Zeroizing;

/// The org with a private target on loopback, so it may reach a local server through a guarded
/// client with plain `http`.
const ORG_LOCAL: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000a1);
/// An org with no private target.
const ORG_GLOBAL: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000b2);
const SECRET: &str = "sk-probe-TOPSECRET-0123";
const OK: &str = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nContent-Type: application/json\r\n\r\n{}";

/// A lookup with fixed answers. Every other name fails.
struct MapLookup(HashMap<&'static str, IpAddr>);

impl Lookup for MapLookup {
    fn lookup(&self, host: &str, port: u16) -> BoxFuture<'static, std::io::Result<Vec<SocketAddr>>> {
        let found = self.0.get(host).map(|ip| vec![SocketAddr::new(*ip, port)]);
        Box::pin(async move { found.ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no such test name")) })
    }
}

/// A raw HTTP/1 server. It records what each request sent and answers with a fixed text.
struct Server {
    addr: SocketAddr,
    seen: Arc<Mutex<Vec<String>>>,
}

impl Server {
    /// `hold` keeps each connection open after the answer. An empty `answer` sends nothing.
    async fn start(answer: String, hold: bool) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let (log, answer) = (Arc::clone(&log), answer.clone());
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let mut buf = [0u8; 4096];
                    while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                        match socket.read(&mut buf).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => request.extend_from_slice(&buf[..n]),
                        }
                    }
                    // A body that came after the head would arrive in this window.
                    if let Ok(Ok(n)) = tokio::time::timeout(Duration::from_millis(50), socket.read(&mut buf)).await {
                        request.extend_from_slice(&buf[..n]);
                    }
                    log.lock().unwrap().push(String::from_utf8_lossy(&request).into_owned());
                    let _ = socket.write_all(answer.as_bytes()).await;
                    let _ = socket.flush().await;
                    if hold {
                        tokio::time::sleep(Duration::from_secs(30)).await;
                    }
                });
            }
        });
        Server { addr, seen }
    }

    fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn requests(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}

/// A probe whose operator defaults are `openai` and `anthropic`.
fn probe_with(openai: &str, anthropic: &str, timeout: Duration) -> ModelClientsProbe {
    let openai = OpenAiConfig {
        base_url: openai.to_owned(),
        extra_ca_bundle_path: None,
    };
    let anthropic = AnthropicConfig {
        base_url: anthropic.to_owned(),
        extra_ca_bundle_path: None,
        default_version: "2023-06-01".to_owned(),
        non_stream_timeout_secs: 600,
    };
    let targets = vec![PrivateTarget {
        org: ORG_LOCAL,
        cidrs: vec!["127.0.0.0/8".to_owned()],
    }];
    let timeouts = UpstreamTimeouts {
        connect: Duration::from_secs(5),
        first_byte: Duration::from_secs(30),
        stream_idle: Duration::from_secs(30),
    };
    let lookup = MapLookup(HashMap::from([("internal.test", IpAddr::from([10, 1, 2, 3])), ("local.test", IpAddr::from([127, 0, 0, 1]))]));
    let clients = ModelClients::from_parts(&openai, Some(&anthropic), timeouts, &targets, Vec::new(), Arc::new(lookup)).expect("clients build");
    ModelClientsProbe { clients: Arc::new(clients), timeout }
}

fn probe() -> ModelClientsProbe {
    probe_with("http://127.0.0.1:9", "http://127.0.0.1:9", Duration::from_secs(10))
}

fn key(secret: &str) -> UpstreamKey {
    UpstreamKey::new(Zeroizing::new(secret.to_owned()))
}

/// The request line, the lower-case header lines and the body of one recorded request.
fn parts(request: &str) -> (&str, Vec<String>, &str) {
    let (head, body) = request.split_once("\r\n\r\n").expect("a complete head");
    let mut lines = head.split("\r\n");
    let line = lines.next().expect("a request line");
    let headers = lines
        .map(|l| {
            let (name, value) = l.split_once(':').expect("a header line");
            format!("{}: {}", name.to_ascii_lowercase(), value.trim())
        })
        .collect();
    (line, headers, body)
}

fn assert_no_body(headers: &[String], body: &str) {
    assert_eq!(body, "", "no body");
    for name in ["content-length:", "content-type:", "transfer-encoding:"] {
        assert!(!headers.iter().any(|h| h.starts_with(name)), "{name} in {headers:?}");
    }
}

#[tokio::test]
async fn anthropic_sends_get_models_with_x_api_key_and_version() {
    // `None` is the operator client; a base URL from IAM is the guarded client, with a prefix path.
    let server = Server::start(OK.to_owned(), false).await;
    let probe = probe_with("http://127.0.0.1:9", &server.url(), Duration::from_secs(10));
    let prefixed = format!("{}/gw/", server.url());
    for (base_url, path) in [(None, "/v1/models"), (Some(prefixed.as_str()), "/gw/v1/models")] {
        let got = probe.probe(ORG_LOCAL, ModelProvider::Anthropic, base_url, &key(SECRET)).await;
        assert_eq!(got, ProbeResult::Answered { status: 200, vendor_address: false });
        let request = server.requests().pop().expect("one request");
        let (line, headers, body) = parts(&request);
        assert_eq!(line, format!("GET {path} HTTP/1.1"));
        for want in [format!("x-api-key: {SECRET}"), "anthropic-version: 2023-06-01".to_owned(), "accept: application/json".to_owned()] {
            assert!(headers.contains(&want), "{want} not in {headers:?}");
        }
        assert!(!headers.iter().any(|h| h.starts_with("authorization:")), "{headers:?}");
        assert_no_body(&headers, body);
    }
    assert_eq!(server.requests().len(), 2);
}

#[tokio::test]
async fn openai_sends_get_models_with_bearer() {
    let server = Server::start(OK.to_owned(), false).await;
    let probe = probe_with(&server.url(), "http://127.0.0.1:9", Duration::from_secs(10));
    let url = server.url();
    for (provider, base_url) in [(ModelProvider::OpenAi, None), (ModelProvider::OpenAiCompatible, Some(url.as_str()))] {
        let got = probe.probe(ORG_LOCAL, provider, base_url, &key(SECRET)).await;
        assert_eq!(got, ProbeResult::Answered { status: 200, vendor_address: false });
        let request = server.requests().pop().expect("one request");
        let (line, headers, body) = parts(&request);
        assert_eq!(line, "GET /v1/models HTTP/1.1");
        for want in [format!("authorization: Bearer {SECRET}"), "accept: application/json".to_owned()] {
            assert!(headers.contains(&want), "{want} not in {headers:?}");
        }
        assert!(!headers.iter().any(|h| h.starts_with("x-api-key:") || h.starts_with("anthropic-")), "{headers:?}");
        assert_no_body(&headers, body);
    }
}

#[tokio::test]
async fn an_error_status_of_the_vendor_is_an_answer() {
    for status in [401u16, 403, 404, 429, 503] {
        let server = Server::start(format!("HTTP/1.1 {status} X\r\nContent-Length: 0\r\n\r\n"), false).await;
        let got = probe().probe(ORG_LOCAL, ModelProvider::OpenAi, Some(&server.url()), &key(SECRET)).await;
        assert_eq!(got, ProbeResult::Answered { status, vendor_address: false });
    }
}

#[tokio::test]
async fn the_body_is_not_read() {
    let server = Server::start("HTTP/1.1 200 OK\r\nContent-Length: 1000000\r\nContent-Type: application/json\r\n\r\n".to_owned(), true).await;
    for provider in [ModelProvider::OpenAi, ModelProvider::Anthropic] {
        let started = Instant::now();
        let got = probe().probe(ORG_LOCAL, provider, Some(&server.url()), &key(SECRET)).await;
        assert_eq!(got, ProbeResult::Answered { status: 200, vendor_address: false });
        assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
    }
}

#[tokio::test]
async fn a_redirect_is_reported_and_not_followed() {
    let target = Server::start(OK.to_owned(), false).await;
    let answer = format!("HTTP/1.1 302 Found\r\nLocation: {}/v1/models\r\nContent-Length: 0\r\n\r\n", target.url());
    let server = Server::start(answer, false).await;
    let url = server.url();
    let probe = probe_with(&url, &url, Duration::from_secs(10));
    // The operator clients and the guarded clients of both families.
    for provider in [ModelProvider::OpenAi, ModelProvider::Anthropic] {
        for base_url in [None, Some(url.as_str())] {
            let got = probe.probe(ORG_LOCAL, provider, base_url, &key(SECRET)).await;
            assert_eq!(got, ProbeResult::Answered { status: 302, vendor_address: false }, "{provider:?} {base_url:?}");
        }
    }
    assert_eq!(server.requests().len(), 4);
    assert_eq!(target.requests().len(), 0, "the redirect is not followed");
}

#[tokio::test]
async fn no_answer_is_unreachable() {
    let server = Server::start(String::new(), true).await;
    let probe = probe_with("http://127.0.0.1:9", "http://127.0.0.1:9", Duration::from_millis(200));
    for provider in [ModelProvider::OpenAi, ModelProvider::Anthropic] {
        let got = probe.probe(ORG_LOCAL, provider, Some(&server.url()), &key(SECRET)).await;
        assert_eq!(got, ProbeResult::Unreachable { cause: "timeout" });
    }
}

#[tokio::test]
async fn the_cause_of_a_failed_connection_is_a_fixed_word() {
    // A port with no listener: bind one, then close it.
    let closed = TcpListener::bind("127.0.0.1:0").await.expect("bind").local_addr().expect("addr");
    // A server that sends plain HTTP as soon as it accepts, behind an `https` URL: the handshake
    // fails.
    let plain = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let plain_port = plain.local_addr().expect("addr").port();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = plain.accept().await {
            tokio::spawn(async move {
                let _ = socket.write_all(OK.as_bytes()).await;
                // Read to the end, so that the close sends no reset.
                let mut buf = [0u8; 4096];
                while matches!(socket.read(&mut buf).await, Ok(n) if n > 0) {}
            });
        }
    });
    let cases = [
        (format!("http://{closed}"), "connect"),
        ("https://unknown.test".to_owned(), "dns"),
        (format!("https://local.test:{plain_port}"), "tls"),
    ];
    for (base_url, cause) in cases {
        let got = probe().probe(ORG_LOCAL, ModelProvider::OpenAi, Some(&base_url), &key(SECRET)).await;
        assert_eq!(got, ProbeResult::Unreachable { cause }, "{base_url}");
    }
}

#[tokio::test]
async fn a_private_ip_is_refused_and_a_private_name_is_unreachable() {
    let probe = probe();
    for base_url in ["https://10.1.2.3", "https://127.0.0.1", "http://api.example.test", "ftp://api.example.test"] {
        let got = probe.probe(ORG_GLOBAL, ModelProvider::OpenAiCompatible, Some(base_url), &key(SECRET)).await;
        assert_eq!(got, ProbeResult::AddressRefused, "{base_url}");
    }
    let got = probe.probe(ORG_GLOBAL, ModelProvider::OpenAiCompatible, Some("https://internal.test"), &key(SECRET)).await;
    assert_eq!(got, ProbeResult::Unreachable { cause: "address_refused" });
}

#[tokio::test]
async fn a_key_with_a_newline_is_key_invalid() {
    let server = Server::start(OK.to_owned(), false).await;
    for provider in [ModelProvider::OpenAi, ModelProvider::Anthropic] {
        let got = probe().probe(ORG_LOCAL, provider, Some(&server.url()), &key("sk-a\nb")).await;
        assert_eq!(got, ProbeResult::KeyInvalid);
    }
    assert_eq!(server.requests().len(), 0, "nothing is sent");
}

#[tokio::test]
async fn the_probe_logs_no_key_and_no_url() {
    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    let server = Server::start(OK.to_owned(), false).await;
    let probe = probe();
    probe.probe(ORG_LOCAL, ModelProvider::OpenAi, Some(&server.url()), &key(SECRET)).await;
    probe.probe(ORG_GLOBAL, ModelProvider::OpenAi, Some("https://internal.test"), &key(SECRET)).await;
    let text = logs.text();
    assert!(!text.contains(SECRET), "{text}");
    // Libraries can log the address at a low level. The gateway itself must not.
    let address = server.addr.to_string();
    for line in text.lines().filter(|line| line.contains("paigasus_gateway")) {
        assert!(!line.contains(&address) && !line.contains("internal.test"), "{line}");
    }
    let debug = format!("{probe:?}");
    assert!(!debug.contains("127.0.0.1"), "{debug}");
}
