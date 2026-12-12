// SPDX-License-Identifier: Apache-2.0

//! The sandbox side of a run proxy test: connect to the run socket, send `CONNECT`, do TLS with
//! the run CA as the only root, and speak HTTP/1.1 or HTTP/2 inside the tunnel.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::{Request, Response};
use http_body_util::{BodyExt as _, Full};
use hyper::body::Incoming;
use hyper_util::rt::{TokioExecutor, TokioIo};
use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, RootCertStore};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::UnixStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

/// A read that waits longer than this has hung.
pub const READ_LIMIT: Duration = Duration::from_secs(15);

pub const H1: &[&[u8]] = &[b"http/1.1"];
pub const H2: &[&[u8]] = &[b"h2"];

pub type Tls = TlsStream<UnixStream>;

/// Connect to the run socket.
pub async fn dial(socket: &Path) -> UnixStream {
    UnixStream::connect(socket).await.expect("connect to the run socket")
}

/// Send `CONNECT target` on `stream` and read the status of the answer. `None`: the proxy
/// closed the connection with no answer.
pub async fn send_connect(stream: &mut UnixStream, target: &str) -> Option<u16> {
    let request = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n");
    stream.write_all(request.as_bytes()).await.ok()?;
    read_head(stream).await
}

/// The status of a response head. The head is read byte by byte, so no byte after it is lost.
pub async fn read_head(stream: &mut UnixStream) -> Option<u16> {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        match tokio::time::timeout(READ_LIMIT, stream.read(&mut byte)).await.expect("the read hung") {
            Ok(0) | Err(_) => return None,
            Ok(_) => head.push(byte[0]),
        }
    }
    let line = String::from_utf8_lossy(&head);
    line.split(' ').nth(1)?.parse().ok()
}

/// Dial and `CONNECT`; the status and the stream.
pub async fn connect(socket: &Path, target: &str) -> (Option<u16>, UnixStream) {
    let mut stream = dial(socket).await;
    let status = send_connect(&mut stream, target).await;
    (status, stream)
}

/// A client TLS config with `ca_pem` as the only root.
pub fn client_config(ca_pem: &str, alpn: &[&[u8]], sni: bool) -> Arc<ClientConfig> {
    let mut roots = RootCertStore::empty();
    for cert in CertificateDer::pem_slice_iter(ca_pem.as_bytes()) {
        roots.add(cert.expect("a PEM certificate")).expect("a root");
    }
    let mut config = ClientConfig::builder_with_provider(paigasus_tls::provider())
        .with_safe_default_protocol_versions()
        .expect("protocol versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
    config.enable_sni = sni;
    Arc::new(config)
}

/// A verifier that accepts every certificate: the SNI test then fails only when the proxy
/// closes the tunnel, not on the certificate name.
#[derive(Debug)]
struct AnyCertificate(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// TLS inside the tunnel with SNI `sni` and no certificate check.
pub async fn tls_any_certificate(stream: UnixStream, sni: &str) -> std::io::Result<Tls> {
    let provider = paigasus_tls::provider();
    let config = ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()
        .expect("protocol versions")
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AnyCertificate(provider)))
        .with_no_client_auth();
    let server_name = ServerName::try_from(sni.to_owned()).expect("a server name");
    tokio::time::timeout(READ_LIMIT, TlsConnector::from(Arc::new(config)).connect(server_name, stream))
        .await
        .expect("the TLS handshake hung")
}

/// TLS inside the tunnel with SNI `sni` (`None`: no SNI is sent; the name still verifies).
pub async fn tls(stream: UnixStream, ca_pem: &str, name: &str, sni: bool, alpn: &[&[u8]]) -> std::io::Result<Tls> {
    let server_name = ServerName::try_from(name.to_owned()).expect("a server name");
    tokio::time::timeout(READ_LIMIT, TlsConnector::from(client_config(ca_pem, alpn, sni)).connect(server_name, stream))
        .await
        .expect("the TLS handshake hung")
}

/// `CONNECT target`, expect 200, then TLS for `name` with SNI.
pub async fn tunnel(socket: &Path, ca_pem: &str, target: &str, name: &str, alpn: &[&[u8]]) -> Tls {
    let (status, stream) = connect(socket, target).await;
    assert_eq!(status, Some(200), "CONNECT {target}");
    tls(stream, ca_pem, name, true, alpn).await.expect("the TLS handshake of the tunnel")
}

/// An HTTP/1.1 client on the tunnel. Its connection task supports upgrades.
pub async fn h1(tls: Tls) -> hyper::client::conn::http1::SendRequest<Full<Bytes>> {
    let (sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tls)).await.expect("h1 handshake");
    tokio::spawn(async move {
        let _ = conn.with_upgrades().await;
    });
    sender
}

/// An HTTP/2 client on the tunnel (hyper).
pub async fn h2(tls: Tls) -> hyper::client::conn::http2::SendRequest<Full<Bytes>> {
    let (sender, conn) = hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(tls)).await.expect("h2 handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    sender
}

/// Send over h1 and read the whole answer.
pub async fn send_h1(sender: &mut hyper::client::conn::http1::SendRequest<Full<Bytes>>, req: Request<Full<Bytes>>) -> (Response<()>, Bytes) {
    let response = tokio::time::timeout(READ_LIMIT, sender.send_request(req)).await.expect("the h1 request hung").expect("an h1 answer");
    collect(response).await
}

/// Send over h2 and read the whole answer.
pub async fn send_h2(sender: &mut hyper::client::conn::http2::SendRequest<Full<Bytes>>, req: Request<Full<Bytes>>) -> (Response<()>, Bytes) {
    let response = tokio::time::timeout(READ_LIMIT, sender.send_request(req)).await.expect("the h2 request hung").expect("an h2 answer");
    collect(response).await
}

async fn collect(response: Response<Incoming>) -> (Response<()>, Bytes) {
    let (head, body) = response.into_parts();
    let body = tokio::time::timeout(READ_LIMIT, body.collect()).await.expect("the body hung").expect("a body").to_bytes();
    (Response::from_parts(head, ()), body)
}

/// Write raw HTTP/1.1 bytes into the tunnel and read the status of the answer.
pub async fn raw_h1(tls: &mut Tls, request: &str) -> Option<u16> {
    tls.write_all(request.as_bytes()).await.ok()?;
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        match tokio::time::timeout(READ_LIMIT, tls.read(&mut byte)).await.expect("the read hung") {
            Ok(0) | Err(_) => return None,
            Ok(_) => head.push(byte[0]),
        }
    }
    String::from_utf8_lossy(&head).split(' ').nth(1)?.parse().ok()
}
