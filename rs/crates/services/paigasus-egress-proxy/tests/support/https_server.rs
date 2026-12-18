// SPDX-License-Identifier: Apache-2.0

//! The HTTPS test server of the upstream tests (SMA-921). It has its own CA (rcgen) and a leaf for
//! the names it is started with, serves HTTP/1.1 and HTTP/2 on 127.0.0.1, and records every TCP
//! accept and every request.
//!
//! Routes:
//! - `/whoami`: 200. With a required header set (`require_header`), 401 when the request does not
//!   carry that exact value. The 401 carries the `WWW-Authenticate` of `set_unauthorized_challenge`.
//! - `/echo`: 200 with the request body, and the request `content-type`.
//! - `/gzip-echo`: as `/echo`, with `content-encoding: gzip` (the body is not compressed).
//! - `/redirect`: 302 to `https://elsewhere.test/`.
//! - `/token`: an OAuth token endpoint. Its answer follows `TokenMode` and `set_token_expires_in`.
//! - `/repo.git/info/refs?service=git-upload-pack`: the ref advertisement of a git smart-HTTP
//!   server (SMA-925). It uses the `require_header` rule of `/whoami`. The refs are fixed.
//! - `/slow`: 200 after 100 ms. The server counts the `/slow` requests in flight and keeps the
//!   peak (`slow_peak`), so a test can see how many connections a client held at once (SMA-925).
//!   With `hold_slow_until(n)`, a request waits first until the peak is `n` (at most 5 s).
//! - `/ws`: an HTTP/1.1 `Upgrade: websocket` gets 101, then every byte is echoed back.
//!
//! A new route or token mode goes into `route` and `TokenMode`; nothing else changes.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http::header::{CONTENT_TYPE, LOCATION};
use http::{HeaderMap, HeaderName, HeaderValue, Method, Request, Response, StatusCode, Version};
use http_body_util::{BodyExt as _, Full};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto;
use rcgen::{BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair, KeyUsagePurpose};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;

/// The ALPN protocols of the server when the test does not choose.
pub const H2_AND_H1: &[&[u8]] = &[b"h2", b"http/1.1"];

/// One request the server got.
#[derive(Debug, Clone)]
pub struct Recorded {
    pub method: Method,
    pub path: String,
    /// The URI authority: `:authority` over h2, `None` for an origin-form h1 request.
    pub authority: Option<String>,
    pub version: Version,
    pub headers: HeaderMap,
    pub body: Bytes,
    /// The SNI of the TLS connection that carried the request.
    pub sni: Option<String>,
}

/// How `/token` answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenMode {
    /// A new access token and a new refresh token on every call (`access-token-00000001`, …).
    Rotate,
    /// 400 with `{"error":"invalid_grant"}`.
    InvalidGrant,
    /// Wait, then answer as `Rotate`.
    Slow(Duration),
    /// 500 with a JSON body that holds [`TOKEN_ERROR_DETAIL`].
    ServerError,
    /// 200 with a new refresh token and an access token of 5 bytes (refused by decision D7).
    ShortToken,
}

/// The text in the body of a `ServerError` token answer. No log line and no stored error may hold it.
pub const TOKEN_ERROR_DETAIL: &str = "idp-error-detail-text";

struct State {
    accepts: AtomicUsize,
    token_calls: AtomicUsize,
    requests: Mutex<Vec<Recorded>>,
    required_header: Mutex<Option<(HeaderName, HeaderValue)>>,
    token_mode: Mutex<TokenMode>,
    /// `None` leaves `expires_in` out of the token answer.
    token_expires_in: Mutex<Option<u64>>,
    /// The `WWW-Authenticate` value of a 401 from `/whoami`.
    challenge: Mutex<Option<HeaderValue>>,
    /// A 401 from `/whoami` waits until this many requests to `/whoami` were recorded.
    unauthorized_barrier: Mutex<Option<usize>>,
    /// While set, `/token` waits for a release before it answers.
    token_gate: Mutex<Option<Arc<tokio::sync::Notify>>>,
    /// The `/slow` requests in flight now, and the most at one time.
    slow_inflight: AtomicUsize,
    slow_peak: AtomicUsize,
    /// A `/slow` request waits until the peak is this value (at most 5 s).
    slow_barrier: Mutex<Option<usize>>,
}

/// A running HTTPS test server. It stops when dropped.
pub struct HttpsServer {
    pub addr: SocketAddr,
    /// The CA that signed the server certificate.
    pub ca_pem: String,
    state: Arc<State>,
    task: JoinHandle<()>,
}

impl Drop for HttpsServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl HttpsServer {
    /// Start with a certificate for `names` and the ALPN protocols `h2` and `http/1.1`.
    pub async fn start(names: &[&str]) -> HttpsServer {
        Self::start_with(names, H2_AND_H1).await
    }

    /// Start with a certificate for `names` and the ALPN protocols `alpn`.
    pub async fn start_with(names: &[&str], alpn: &[&[u8]]) -> HttpsServer {
        let (ca_pem, chain, key) = certificates(names);
        let mut config = ServerConfig::builder_with_provider(paigasus_tls::provider())
            .with_safe_default_protocol_versions()
            .expect("protocol versions")
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .expect("server certificate");
        config.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind the test server");
        let addr = listener.local_addr().expect("local address");
        let state = Arc::new(State {
            accepts: AtomicUsize::new(0),
            token_calls: AtomicUsize::new(0),
            requests: Mutex::new(Vec::new()),
            required_header: Mutex::new(None),
            token_mode: Mutex::new(TokenMode::Rotate),
            token_expires_in: Mutex::new(Some(3600)),
            challenge: Mutex::new(None),
            unauthorized_barrier: Mutex::new(None),
            token_gate: Mutex::new(None),
            slow_inflight: AtomicUsize::new(0),
            slow_peak: AtomicUsize::new(0),
            slow_barrier: Mutex::new(None),
        });
        let task = tokio::spawn(accept_loop(listener, acceptor, Arc::clone(&state)));
        HttpsServer { addr, ca_pem, state, task }
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// The TCP connections the server accepted, before TLS.
    pub fn accepts(&self) -> usize {
        self.state.accepts.load(Ordering::SeqCst)
    }

    /// Every request so far, in order.
    pub fn requests(&self) -> Vec<Recorded> {
        self.state.requests.lock().expect("requests").clone()
    }

    /// `/whoami` answers 401 unless the request carries `name: value`.
    pub fn require_header(&self, name: &str, value: &str) {
        let name = HeaderName::from_bytes(name.as_bytes()).expect("a header name");
        let value = HeaderValue::from_str(value).expect("a header value");
        *self.state.required_header.lock().expect("required header") = Some((name, value));
    }

    /// A 401 from `/whoami` is held until `n` requests to `/whoami` reached the server, so
    /// concurrent requests all carry the token that was valid when they were sent.
    pub fn hold_unauthorized_until(&self, n: usize) {
        *self.state.unauthorized_barrier.lock().expect("barrier") = Some(n);
    }

    /// `/token` holds its answer until the returned gate is released with `notify_one`. A call
    /// that is not released in 30 s gets a 500, so a test never passes by the timeout.
    pub fn gate_token(&self) -> Arc<tokio::sync::Notify> {
        let gate = Arc::new(tokio::sync::Notify::new());
        *self.state.token_gate.lock().expect("gate") = Some(Arc::clone(&gate));
        gate
    }

    pub fn set_token_mode(&self, mode: TokenMode) {
        *self.state.token_mode.lock().expect("token mode") = mode;
    }

    /// `None` leaves `expires_in` out of the token answer.
    pub fn set_token_expires_in(&self, expires_in: Option<u64>) {
        *self.state.token_expires_in.lock().expect("token expiry") = expires_in;
    }

    /// The `WWW-Authenticate` value of a 401 from `/whoami`; `None` sends none.
    pub fn set_unauthorized_challenge(&self, value: Option<&str>) {
        *self.state.challenge.lock().expect("challenge") = value.map(|v| HeaderValue::from_str(v).expect("a header value"));
    }

    /// A `/slow` request is held until `n` requests to `/slow` were in flight at one time, or for
    /// at most 5 s. So concurrent requests overlap also when one of them starts late.
    pub fn hold_slow_until(&self, n: usize) {
        *self.state.slow_barrier.lock().expect("slow barrier") = Some(n);
    }

    /// The most `/slow` requests that were in flight at one time.
    pub fn slow_peak(&self) -> usize {
        self.state.slow_peak.load(Ordering::SeqCst)
    }

    /// The calls to `/token` so far.
    pub fn token_calls(&self) -> usize {
        self.state.token_calls.load(Ordering::SeqCst)
    }
}

/// A CA, and a leaf for `names` signed by it. The leaf is valid for one day: the Apple verifier
/// refuses a server certificate with a long validity.
fn certificates(names: &[&str]) -> (String, Vec<CertificateDer<'static>>, PrivateKeyDer<'static>) {
    let now = time::OffsetDateTime::now_utc();
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).expect("CA parameters");
    ca_params.distinguished_name.push(DnType::CommonName, "upstream test ca");
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    ca_params.not_before = now - time::Duration::hours(1);
    ca_params.not_after = now + time::Duration::days(1);
    let ca_key = KeyPair::generate().expect("CA key");
    let ca_cert = ca_params.self_signed(&ca_key).expect("CA certificate");
    let issuer = Issuer::new(ca_params, ca_key);

    let mut leaf_params = CertificateParams::new(names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>()).expect("leaf parameters");
    leaf_params.distinguished_name.push(DnType::CommonName, names.first().copied().unwrap_or("upstream"));
    leaf_params.is_ca = IsCa::NoCa;
    leaf_params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    leaf_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    leaf_params.not_before = now - time::Duration::hours(1);
    leaf_params.not_after = now + time::Duration::days(1);
    let leaf_key = KeyPair::generate().expect("leaf key");
    let leaf = leaf_params.signed_by(&leaf_key, &issuer).expect("leaf certificate");
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf_key.serialize_der()));
    (ca_cert.pem(), vec![leaf.der().clone()], key)
}

async fn accept_loop(listener: TcpListener, acceptor: TlsAcceptor, state: Arc<State>) {
    loop {
        let Ok((tcp, _)) = listener.accept().await else { continue };
        state.accepts.fetch_add(1, Ordering::SeqCst);
        let acceptor = acceptor.clone();
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            let Ok(tls) = acceptor.accept(tcp).await else { return };
            let sni = tls.get_ref().1.server_name().map(str::to_owned);
            let h2 = tls.get_ref().1.alpn_protocol() == Some(b"h2".as_slice());
            let service = service_fn(move |req| handle(req, Arc::clone(&state), sni.clone()));
            let io = TokioIo::new(tls);
            // Serve the protocol that ALPN chose, as a real server does. The auto builder reads
            // the preface and would accept HTTP/1.1 on an `h2` connection; `http2_only` does not
            // apply to `serve_connection_with_upgrades`, so an `h2` connection uses the plain
            // h2 server. Upgrades exist only in HTTP/1.1.
            if h2 {
                let _ = hyper::server::conn::http2::Builder::new(TokioExecutor::new()).serve_connection(io, service).await;
            } else {
                let _ = auto::Builder::new(TokioExecutor::new()).serve_connection_with_upgrades(io, service).await;
            }
        });
    }
}

async fn handle(mut req: Request<Incoming>, state: Arc<State>, sni: Option<String>) -> Result<Response<Full<Bytes>>, Infallible> {
    let on_upgrade = hyper::upgrade::on(&mut req);
    let (parts, body) = req.into_parts();
    let body = body.collect().await.map(|b| b.to_bytes()).unwrap_or_default();
    state.requests.lock().expect("requests").push(Recorded {
        method: parts.method.clone(),
        path: parts.uri.path().to_owned(),
        authority: parts.uri.authority().map(|a| a.as_str().to_owned()),
        version: parts.version,
        headers: parts.headers.clone(),
        body: body.clone(),
        sni,
    });
    Ok(route(&parts, body, &state, on_upgrade).await)
}

async fn route(parts: &http::request::Parts, body: Bytes, state: &State, on_upgrade: hyper::upgrade::OnUpgrade) -> Response<Full<Bytes>> {
    match parts.uri.path() {
        "/whoami" => {
            let required = state.required_header.lock().expect("required header").clone();
            match required {
                Some((name, value)) if parts.headers.get(&name) != Some(&value) => {
                    let barrier = *state.unauthorized_barrier.lock().expect("barrier");
                    if let Some(n) = barrier {
                        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
                        while state.requests.lock().expect("requests").iter().filter(|r| r.path == "/whoami").count() < n && tokio::time::Instant::now() < deadline {
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                    }
                    let mut response = answer(StatusCode::UNAUTHORIZED, "unauthorized");
                    if let Some(challenge) = state.challenge.lock().expect("challenge").clone() {
                        response.headers_mut().insert(http::header::WWW_AUTHENTICATE, challenge);
                    }
                    response
                }
                _ => answer(StatusCode::OK, "whoami"),
            }
        }
        "/echo" => {
            let mut response = Response::new(Full::new(body));
            if let Some(content_type) = parts.headers.get(CONTENT_TYPE) {
                response.headers_mut().insert(CONTENT_TYPE, content_type.clone());
            }
            response
        }
        "/gzip-echo" => {
            let mut response = Response::new(Full::new(body));
            response.headers_mut().insert(http::header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
            response
        }
        "/redirect" => {
            let mut response = answer(StatusCode::FOUND, "");
            response.headers_mut().insert(LOCATION, HeaderValue::from_static("https://elsewhere.test/"));
            response
        }
        "/token" => token(state).await,
        "/slow" => slow(state).await,
        "/repo.git/info/refs" if parts.uri.query() == Some("service=git-upload-pack") => git_advertisement(parts, state),
        "/ws" => websocket(parts, on_upgrade),
        _ => answer(StatusCode::NOT_FOUND, "not found"),
    }
}

/// The ref advertisement of `git-upload-pack`: a service line, a flush, the refs, a flush. The
/// answer is 401 when the `require_header` rule fails. The server records the request before.
fn git_advertisement(parts: &http::request::Parts, state: &State) -> Response<Full<Bytes>> {
    let required = state.required_header.lock().expect("required header").clone();
    if let Some((name, value)) = required
        && parts.headers.get(&name) != Some(&value)
    {
        return answer(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let object_id = "0123456789abcdef0123456789abcdef01234567";
    let mut body = pkt_line("# service=git-upload-pack\n");
    body.push_str("0000");
    body.push_str(&pkt_line(&format!("{object_id} HEAD\0side-band-64k\n")));
    body.push_str(&pkt_line(&format!("{object_id} refs/heads/main\n")));
    body.push_str("0000");
    let mut response = Response::new(Full::new(Bytes::from(body)));
    response.headers_mut().insert(CONTENT_TYPE, HeaderValue::from_static("application/x-git-upload-pack-advertisement"));
    response
}

/// One pkt-line: four hex digits of the length (the digits included), then the text.
fn pkt_line(text: &str) -> String {
    format!("{:04x}{text}", text.len() + 4)
}

async fn token(state: &State) -> Response<Full<Bytes>> {
    let call = state.token_calls.fetch_add(1, Ordering::SeqCst) + 1;
    let gate = state.token_gate.lock().expect("gate").clone();
    if let Some(gate) = gate
        && tokio::time::timeout(Duration::from_secs(30), gate.notified()).await.is_err()
    {
        return json(StatusCode::INTERNAL_SERVER_ERROR, serde_json::json!({"error": "gate_not_released"}));
    }
    let mode = *state.token_mode.lock().expect("token mode");
    match mode {
        TokenMode::InvalidGrant => return json(StatusCode::BAD_REQUEST, serde_json::json!({"error": "invalid_grant"})),
        TokenMode::ServerError => {
            return json(StatusCode::INTERNAL_SERVER_ERROR, serde_json::json!({"error": "server_error", "error_description": TOKEN_ERROR_DETAIL}));
        }
        TokenMode::ShortToken => {
            return json(
                StatusCode::OK,
                serde_json::json!({"access_token": "short", "token_type": "Bearer", "refresh_token": format!("refresh-token-{call:08}")}),
            );
        }
        TokenMode::Slow(delay) => tokio::time::sleep(delay).await,
        TokenMode::Rotate => {}
    }
    let mut answer = serde_json::json!({
        "access_token": format!("access-token-{call:08}"),
        "token_type": "Bearer",
        "refresh_token": format!("refresh-token-{call:08}"),
    });
    if let Some(expires_in) = *state.token_expires_in.lock().expect("token expiry") {
        answer["expires_in"] = serde_json::json!(expires_in);
    }
    json(StatusCode::OK, answer)
}

/// 200 after 100 ms. The in-flight count goes down also when the connection drops the request.
async fn slow(state: &State) -> Response<Full<Bytes>> {
    struct InFlight<'a>(&'a AtomicUsize);
    impl Drop for InFlight<'_> {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }
    let now = state.slow_inflight.fetch_add(1, Ordering::SeqCst) + 1;
    let _inflight = InFlight(&state.slow_inflight);
    state.slow_peak.fetch_max(now, Ordering::SeqCst);
    let barrier = *state.slow_barrier.lock().expect("slow barrier");
    if let Some(n) = barrier {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while state.slow_peak.load(Ordering::SeqCst) < n && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    answer(StatusCode::OK, "slow")
}

/// 101 for an HTTP/1.1 `Upgrade: websocket`, then an echo of every byte. Anything else gets 400.
fn websocket(parts: &http::request::Parts, on_upgrade: hyper::upgrade::OnUpgrade) -> Response<Full<Bytes>> {
    let is_websocket = parts.headers.get(http::header::UPGRADE).is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"websocket"));
    if parts.version != Version::HTTP_11 || !is_websocket {
        return answer(StatusCode::BAD_REQUEST, "not a websocket handshake");
    }
    tokio::spawn(async move {
        let Ok(upgraded) = on_upgrade.await else { return };
        let (mut read, mut write) = tokio::io::split(TokioIo::new(upgraded));
        let _ = tokio::io::copy(&mut read, &mut write).await;
    });
    let mut response = answer(StatusCode::SWITCHING_PROTOCOLS, "");
    response.headers_mut().insert(http::header::UPGRADE, HeaderValue::from_static("websocket"));
    response.headers_mut().insert(http::header::CONNECTION, HeaderValue::from_static("upgrade"));
    response
}

fn answer(status: StatusCode, body: &'static str) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(Bytes::from_static(body.as_bytes())));
    *response.status_mut() = status;
    response
}

fn json(status: StatusCode, value: serde_json::Value) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(Bytes::from(value.to_string())));
    *response.status_mut() = status;
    response.headers_mut().insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    response
}
