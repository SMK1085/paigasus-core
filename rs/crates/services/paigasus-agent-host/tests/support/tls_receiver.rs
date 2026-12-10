// SPDX-License-Identifier: Apache-2.0

//! A local HTTPS receiver for the webhook tests. It has its own `rcgen` CA, and a leaf for
//! `receiver.test` and `127.0.0.1`. It answers each request with a set status and closes the
//! connection. It records every request.

use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

/// The host name in the receiver's certificate.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const HOST: &str = "receiver.test";

/// The largest request head or body that the receiver reads.
const MAX_BYTES: usize = 1 << 20;

/// One request as the receiver read it. Header names are lower case.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// The key exchange group that the handshake of this request negotiated.
    pub kx_group: Option<rustls::NamedGroup>,
}

#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
impl Request {
    /// The value of the first header with this lower-case name.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }
}

/// A running receiver. Dropping it stops the accept loop.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub struct TlsReceiver {
    port: u16,
    ca: CertificateDer<'static>,
    ca_pem: String,
    status: Arc<AtomicU16>,
    requests: Arc<Mutex<Vec<Request>>>,
    task: tokio::task::JoinHandle<()>,
}

#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
impl TlsReceiver {
    /// Start a receiver on a loopback port. It answers `status` until [`TlsReceiver::set_status`].
    /// A 3xx answer carries `location: /other`.
    pub async fn start(status: u16) -> TlsReceiver {
        TlsReceiver::start_with_provider(status, paigasus_tls::provider()).await
    }

    /// Like [`TlsReceiver::start`], but the server config uses this crypto provider. A test uses it
    /// to make a receiver that supports only some key exchange groups.
    pub async fn start_with_provider(status: u16, provider: Arc<rustls::crypto::CryptoProvider>) -> TlsReceiver {
        let mut ca_params = CertificateParams::new(Vec::new()).expect("ca params");
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca_params.distinguished_name.push(DnType::CommonName, "paigasus-test-webhook-ca");
        let ca_key = KeyPair::generate().expect("ca key");
        let ca_cert = ca_params.self_signed(&ca_key).expect("ca certificate");
        let ca = ca_cert.der().clone();
        let ca_pem = ca_cert.pem();
        let issuer = Issuer::new(ca_params, ca_key);

        let mut leaf_params = CertificateParams::new(vec![HOST.to_string(), "127.0.0.1".to_string()]).expect("leaf params");
        leaf_params.distinguished_name.push(DnType::CommonName, HOST);
        let leaf_key = KeyPair::generate().expect("leaf key");
        let leaf = leaf_params.signed_by(&leaf_key, &issuer).expect("leaf certificate");

        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("protocol versions")
            .with_no_client_auth()
            .with_single_cert(vec![leaf.der().clone()], PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf_key.serialize_der())))
            .expect("server config");
        let acceptor = TlsAcceptor::from(Arc::new(config));

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind a loopback port");
        let port = listener.local_addr().expect("local address").port();
        let status = Arc::new(AtomicU16::new(status));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (st, rq) = (status.clone(), requests.clone());
        // The accept loop owns its connection tasks, so dropping the receiver (which aborts the
        // loop) also aborts a connection that never finished its handshake.
        let task = tokio::spawn(async move {
            let mut connections = tokio::task::JoinSet::new();
            loop {
                let accepted = tokio::select! {
                    accepted = listener.accept() => accepted,
                    Some(_) = connections.join_next(), if !connections.is_empty() => continue,
                };
                let Ok((tcp, _)) = accepted else { return };
                let (acceptor, st, rq) = (acceptor.clone(), st.clone(), rq.clone());
                connections.spawn(async move {
                    let Ok(mut tls) = acceptor.accept(tcp).await else { return };
                    let kx_group = tls.get_ref().1.negotiated_key_exchange_group().map(|group| group.name());
                    let Some(mut request) = read_request(&mut tls).await else { return };
                    request.kx_group = kx_group;
                    rq.lock().unwrap_or_else(PoisonError::into_inner).push(request);
                    let code = st.load(Ordering::SeqCst);
                    let location = if (300..400).contains(&code) { "location: /other\r\n" } else { "" };
                    let head = format!("HTTP/1.1 {code} Status\r\ncontent-length: 0\r\nconnection: close\r\n{location}\r\n");
                    let _ = tls.write_all(head.as_bytes()).await;
                    let _ = tls.shutdown().await;
                });
            }
        });
        TlsReceiver {
            port,
            ca,
            ca_pem,
            status,
            requests,
            task,
        }
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// The CA certificate that signed the receiver's leaf.
    pub fn ca(&self) -> CertificateDer<'static> {
        self.ca.clone()
    }

    /// The CA certificate as PEM.
    pub fn ca_pem(&self) -> &str {
        &self.ca_pem
    }

    /// `https://receiver.test:<port><path>`.
    pub fn url(&self, path: &str) -> String {
        format!("https://{HOST}:{}{path}", self.port)
    }

    pub fn set_status(&self, status: u16) {
        self.status.store(status, Ordering::SeqCst);
    }

    /// Every request so far, oldest first.
    pub fn received(&self) -> Vec<Request> {
        self.requests.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// The number of requests so far.
    pub fn requests(&self) -> usize {
        self.received().len()
    }

    /// The number of requests to `path` so far.
    pub fn requests_to(&self, path: &str) -> usize {
        self.received().iter().filter(|r| r.path == path).count()
    }
}

impl Drop for TlsReceiver {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Read one HTTP/1.1 request: the head up to the blank line, then `content-length` bytes.
async fn read_request<S: tokio::io::AsyncRead + Unpin>(stream: &mut S) -> Option<Request> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if buf.len() > MAX_BYTES {
            return None;
        }
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8(buf[..head_end].to_vec()).ok()?;
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let (method, path) = (first.next()?.to_string(), first.next()?.to_string());
    let headers: Vec<(String, String)> = lines.filter_map(|l| l.split_once(':')).map(|(n, v)| (n.trim().to_ascii_lowercase(), v.trim().to_string())).collect();
    let length: usize = headers.iter().find(|(n, _)| n == "content-length").and_then(|(_, v)| v.parse().ok()).unwrap_or(0);
    if length > MAX_BYTES {
        return None;
    }
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < length {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(length);
    Some(Request {
        method,
        path,
        headers,
        body,
        kx_group: None,
    })
}
