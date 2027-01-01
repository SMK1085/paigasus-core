// SPDX-License-Identifier: Apache-2.0

//! SMA-1158: `[grpc_tls]` on the usage listener of the gateway process. It needs no Docker: a
//! read with no database gets a typed answer, which proves that the call reached the service.

mod support;

use std::time::{Duration, Instant};

use tokio::io::AsyncReadExt;

use paigasus_proto::paigasus::gateway::v1::usage_service_client::UsageServiceClient;
use rcgen::{CertificateParams, KeyPair};
use support::gateway_process::{ORG, closed_addr, upstream};
use support::model_iam::org_prn;
use support::usage_service::*;
use tonic::Code;
use tonic::transport::{Certificate, Channel, ClientTlsConfig};

struct Pair {
    cert: String,
    key: String,
}

fn pair() -> Pair {
    let key = KeyPair::generate().unwrap();
    let cert = CertificateParams::new(vec!["localhost".to_owned()]).unwrap().self_signed(&key).unwrap();
    Pair {
        cert: cert.pem(),
        key: key.serialize_pem(),
    }
}

struct Tls {
    dir: tempfile::TempDir,
}

impl Tls {
    fn new(cert: &str, key: &str) -> Self {
        let tls = Tls { dir: tempfile::tempdir().unwrap() };
        tls.write(cert, key);
        tls
    }

    fn write(&self, cert: &str, key: &str) {
        std::fs::write(self.dir.path().join("tls.crt"), cert).unwrap();
        std::fs::write(self.dir.path().join("tls.key"), key).unwrap();
    }

    fn table(&self) -> String {
        let dir = self.dir.path().display();
        format!("[grpc_tls]\ncert_path = \"{dir}/tls.crt\"\nkey_path = \"{dir}/tls.key\"\n")
    }
}

async fn start(tls: &Tls, iam: &support::model_iam::FakeModelIam, upstream: &str) -> UsageGateway {
    let url = format!("postgres://usage:u@{}/usage", closed_addr().await);
    spawn("grpc_addr = \"{grpc}\"", &format!("{}{}", usage_tables(&url), tls.table()), iam, upstream).await
}

/// A channel that trusts `ca` only, or an error.
async fn connect(grpc: std::net::SocketAddr, ca: &str) -> Result<Channel, tonic::transport::Error> {
    let tls = ClientTlsConfig::new().ca_certificate(Certificate::from_pem(ca)).domain_name("localhost");
    Channel::from_shared(format!("https://{grpc}")).expect("an endpoint").tls_config(tls)?.connect().await
}

async fn reaches_the_service(channel: Channel) -> bool {
    let answer = UsageServiceClient::new(channel).get_usage_report(bearer(ADMIN, report_of(org_prn(ORG), today()))).await;
    answer.is_err_and(|status| status.code() == Code::Unavailable && status.message() == "The usage store is not available.")
}

#[tokio::test]
async fn the_listener_serves_tls_only() {
    let (iam, upstream) = (fake_iam().await, upstream().await);
    let (server, other) = (pair(), pair());
    let tls = Tls::new(&server.cert, &server.key);
    let mut service = start(&tls, &iam, &upstream.base_url).await;
    service.gateway.wait_ready().await;
    let channel = connect(service.grpc, &server.cert).await.expect("the CA of the server");
    assert!(reaches_the_service(channel).await, "{}", service.gateway.log());
    assert!(connect(service.grpc, &other.cert).await.is_err(), "another CA");
    // Plain text.
    let plain = tonic::transport::Endpoint::from_shared(format!("http://{}", service.grpc)).expect("an endpoint").connect().await;
    if let Ok(channel) = plain {
        assert!(!reaches_the_service(channel).await, "plain text must not reach the service");
    }
    let log = service.gateway.log();
    // The control of the next line: this is the log of the listener.
    assert!(log.contains("the usage service listens on grpc_addr"), "{log}");
    assert!(!log.contains("BEGIN"), "{log}");
}

/// The binary reads the files every 60 seconds.
#[tokio::test]
async fn a_new_certificate_is_used_with_no_restart() {
    let (iam, upstream) = (fake_iam().await, upstream().await);
    let (first, second) = (pair(), pair());
    let tls = Tls::new(&first.cert, &first.key);
    let mut service = start(&tls, &iam, &upstream.base_url).await;
    service.gateway.wait_ready().await;
    assert!(connect(service.grpc, &first.cert).await.is_ok(), "{}", service.gateway.log());
    tls.write(&second.cert, &second.key);
    let deadline = Instant::now() + Duration::from_secs(90);
    while connect(service.grpc, &second.cert).await.is_err() {
        assert!(Instant::now() < deadline, "{}", service.gateway.log());
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    assert!(service.gateway.child.try_wait().unwrap().is_none());
}

#[tokio::test]
async fn a_key_of_another_certificate_stops_the_boot() {
    let (iam, upstream) = (fake_iam().await, upstream().await);
    let tls = Tls::new(&pair().cert, &pair().key);
    let mut service = start(&tls, &iam, &upstream.base_url).await;
    let deadline = Instant::now() + Duration::from_secs(30);
    let status = loop {
        if let Some(status) = service.gateway.child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "the gateway did not stop: {}", service.gateway.log());
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let log = service.gateway.log();
    let dir = tls.dir.path().display().to_string();
    assert!(!status.success() && log.contains("cannot use the certificate of grpc_tls"), "{status}: {log}");
    assert!(!log.contains(&dir) && !log.contains("BEGIN"), "no path and no file content: {log}");
}

/// The listener keeps this number of connections of one peer address. The test has one address.
const CONNECTIONS: usize = 64;

/// `true`: the server keeps the connection. It sends its HTTP/2 settings first, and a connection
/// above the limit gets its end.
async fn kept(stream: &mut tokio::net::TcpStream) -> bool {
    let mut first = [0u8; 9];
    matches!(tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut first)).await, Ok(Ok(_)))
}

#[tokio::test]
async fn the_listener_holds_at_most_64_connections_of_one_peer() {
    let (iam, upstream) = (fake_iam().await, upstream().await);
    let url = format!("postgres://usage:u@{}/usage", closed_addr().await);
    let mut service = spawn("grpc_addr = \"{grpc}\"", &usage_tables(&url), &iam, &upstream.base_url).await;
    service.gateway.wait_ready().await;
    let mut held = Vec::new();
    for n in 0..CONNECTIONS {
        let mut stream = tokio::net::TcpStream::connect(service.grpc).await.expect("connect");
        assert!(kept(&mut stream).await, "connection {n}: {}", service.gateway.log());
        held.push(stream);
    }
    let mut over = tokio::net::TcpStream::connect(service.grpc).await.expect("connect");
    assert!(!kept(&mut over).await, "a connection above the limit");
    // A closed connection gives its place back.
    held.pop();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let mut again = tokio::net::TcpStream::connect(service.grpc).await.expect("connect");
        if kept(&mut again).await {
            break;
        }
        assert!(Instant::now() < deadline, "{}", service.gateway.log());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The same limit with TLS: a connection counts after its handshake.
#[tokio::test]
async fn the_listener_holds_at_most_64_tls_connections_of_one_peer() {
    let (iam, upstream) = (fake_iam().await, upstream().await);
    let server = pair();
    let tls = Tls::new(&server.cert, &server.key);
    let mut service = start(&tls, &iam, &upstream.base_url).await;
    service.gateway.wait_ready().await;
    let mut held = Vec::new();
    for n in 0..CONNECTIONS {
        held.push(connect(service.grpc, &server.cert).await.unwrap_or_else(|error| panic!("connection {n}: {error}")));
    }
    assert!(reaches_the_service(held[0].clone()).await, "{}", service.gateway.log());
    let over = match connect(service.grpc, &server.cert).await {
        Ok(channel) => reaches_the_service(channel).await,
        Err(_) => false,
    };
    assert!(!over, "a connection above the limit");
    assert!(reaches_the_service(held[CONNECTIONS - 1].clone()).await);
}
