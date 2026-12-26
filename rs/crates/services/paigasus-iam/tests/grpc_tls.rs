// SPDX-License-Identifier: Apache-2.0

//! SMA-972: the TLS listener of the IAM gRPC server. No test needs Docker: the server holds the
//! boot routes over an empty slot, and `grpc.health.v1.Health/Check` answers there.
//!
//! The metrics recorder is local to the thread. `#[tokio::test]` runs every task of a test on one
//! thread, so the recorder sees the server tasks too.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};
use paigasus_iam::adapters::boot::{BootSlot, boot_grpc_routes};
use paigasus_iam::adapters::grpc::health_service;
use paigasus_iam::adapters::grpc::tls::accept::{AcceptLimits, server_config, tls_incoming};
use paigasus_iam::adapters::grpc::tls::reload::ReloadingCertificate;
use paigasus_iam::config::GrpcTlsConfig;
use paigasus_observability::names;
use rcgen::{CertificateParams, KeyPair};
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use rustls::{ClientConfig, ProtocolVersion, RootCertStore, ServerConfig};
use tempfile::TempDir;
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;
use tokio::sync::{Notify, watch};
use tokio::task::JoinSet;
use tokio_rustls::TlsConnector;
use tokio_stream::StreamExt;
use tonic::service::Routes;
use tonic::transport::server::TcpIncoming;
use tonic::transport::{Certificate, Channel, ClientTlsConfig, Endpoint};
use tonic_health::pb::{HealthCheckRequest, health_client::HealthClient};
use tower::ServiceExt;

/// The limit of a wait for something that must happen.
const PATIENCE: Duration = Duration::from_secs(20);

struct Pair {
    cert: String,
    key: String,
    der: CertificateDer<'static>,
}

fn pair() -> Pair {
    let key = KeyPair::generate().unwrap();
    let cert = CertificateParams::new(vec!["localhost".to_owned()]).unwrap().self_signed(&key).unwrap();
    Pair {
        cert: cert.pem(),
        key: key.serialize_pem(),
        der: cert.der().clone(),
    }
}

/// `tls.crt` and `tls.key` as plain files.
fn files(p: &Pair) -> (TempDir, GrpcTlsConfig) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("tls.crt"), &p.cert).unwrap();
    std::fs::write(dir.path().join("tls.key"), &p.key).unwrap();
    let cfg = config_in(dir.path());
    (dir, cfg)
}

fn config_in(dir: &Path) -> GrpcTlsConfig {
    GrpcTlsConfig {
        cert_path: dir.join("tls.crt"),
        key_path: dir.join("tls.key"),
    }
}

struct Server {
    addr: SocketAddr,
    shutdown: watch::Sender<()>,
    /// The accept driver and the gRPC server, as in `main.rs`.
    tasks: JoinSet<()>,
}

fn bind() -> (TcpIncoming, SocketAddr) {
    let incoming = TcpIncoming::bind("127.0.0.1:0".parse().unwrap()).unwrap().with_nodelay(Some(true));
    let addr = incoming.local_addr().unwrap();
    (incoming, addr)
}

async fn serve(config: Arc<ServerConfig>, limits: AcceptLimits) -> Server {
    let (reporter, health) = health_service().await;
    serve_routes(config, limits, boot_grpc_routes(BootSlot::new(reporter), health))
}

fn serve_routes(config: Arc<ServerConfig>, limits: AcceptLimits, routes: Routes) -> Server {
    let (incoming, addr) = bind();
    let (shutdown, rx) = watch::channel(());
    let (incoming, driver) = tls_incoming(incoming, config, limits, rx.clone());
    let mut tasks = JoinSet::new();
    tasks.spawn(driver);
    let mut rx = rx;
    tasks.spawn(async move {
        tonic::transport::Server::builder()
            .serve_with_incoming_shutdown(routes.prepare(), incoming, async move {
                let _ = rx.changed().await;
            })
            .await
            .expect("the gRPC server must not fail");
    });
    Server { addr, shutdown, tasks }
}

/// A server with the certificate `p` and no reload task.
async fn serve_pair(p: &Pair, limits: AcceptLimits) -> Server {
    let (_dir, cfg) = files(p);
    serve(server_config(ReloadingCertificate::boot(cfg).unwrap()).unwrap(), limits).await
}

/// A channel that trusts only `p`. It does one connection attempt now.
async fn tls_channel(addr: SocketAddr, p: &Pair) -> Result<Channel, tonic::transport::Error> {
    Endpoint::from_shared(format!("https://localhost:{}", addr.port()))
        .unwrap()
        .tls_config(ClientTlsConfig::new().ca_certificate(Certificate::from_pem(&p.cert)))
        .unwrap()
        .connect()
        .await
}

async fn check(channel: Channel) -> Result<(), tonic::Status> {
    HealthClient::new(channel).check(HealthCheckRequest { service: String::new() }).await.map(|_| ())
}

/// A new connection from a new client config, with no resumption. It trusts every pair of `trusted`.
async fn handshake(addr: SocketAddr, trusted: &[&Pair]) -> std::io::Result<tokio_rustls::client::TlsStream<TcpStream>> {
    let mut roots = RootCertStore::empty();
    for p in trusted {
        roots.add(p.der.clone()).unwrap();
    }
    let mut config = ClientConfig::builder_with_provider(paigasus_tls::provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"h2".to_vec()];
    let tcp = TcpStream::connect(addr).await?;
    TlsConnector::from(Arc::new(config)).connect(ServerName::try_from("localhost").unwrap(), tcp).await
}

/// The leaf that a new connection gets.
async fn served_leaf(addr: SocketAddr, trusted: &[&Pair]) -> CertificateDer<'static> {
    let tls = handshake(addr, trusted).await.expect("the handshake must pass");
    tls.get_ref().1.peer_certificates().unwrap()[0].clone().into_owned()
}

/// Reads until the server closes the socket.
async fn wait_for_close(socket: &mut TcpStream) {
    let mut byte = [0];
    let read = tokio::time::timeout(PATIENCE, socket.read(&mut byte)).await.expect("the server must close the socket");
    assert!(matches!(read, Ok(0) | Err(_)), "{read:?}");
}

/// Adds up the counters: a snapshot sets each counter back to zero.
struct Counters {
    snapshotter: Snapshotter,
    seen: std::collections::HashMap<String, u64>,
}

impl Counters {
    fn new(recorder: &DebuggingRecorder) -> Self {
        Self {
            snapshotter: recorder.snapshotter(),
            seen: Default::default(),
        }
    }

    /// The total of a handshake `reason`, or of the reload failures for `reload`.
    fn get(&mut self, name: &str) -> u64 {
        for (key, _, _, value) in self.snapshotter.snapshot().into_vec() {
            let DebugValue::Counter(n) = value else { continue };
            let name = match key.key().name() {
                names::IAM_GRPC_TLS_HANDSHAKE_FAILURES_TOTAL => key.key().labels().find(|l| l.key() == "reason").unwrap().value().to_owned(),
                names::IAM_GRPC_TLS_RELOAD_FAILURES_TOTAL => "reload".to_owned(),
                _ => continue,
            };
            *self.seen.entry(name).or_default() += n;
        }
        self.seen.get(name).copied().unwrap_or(0)
    }

    async fn wait_for(&mut self, name: &str, at_least: u64) {
        let reached = tokio::time::timeout(PATIENCE, async {
            while self.get(name) < at_least {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
        assert!(reached.is_ok(), "{name} must reach {at_least}: {:?}", self.seen);
    }
}

#[tokio::test]
async fn health_check_works_over_tls() {
    let p = pair();
    let server = serve_pair(&p, AcceptLimits::default()).await;
    check(tls_channel(server.addr, &p).await.unwrap()).await.unwrap();
}

#[tokio::test]
async fn the_connection_is_tls13_with_h2() {
    let p = pair();
    let server = serve_pair(&p, AcceptLimits::default()).await;
    let tls = handshake(server.addr, &[&p]).await.unwrap();
    let connection = tls.get_ref().1;
    assert_eq!(connection.protocol_version(), Some(ProtocolVersion::TLSv1_3));
    assert_eq!(connection.alpn_protocol(), Some(b"h2".as_slice()));
}

#[tokio::test]
async fn a_tls12_client_is_refused() {
    let p = pair();
    let server = serve_pair(&p, AcceptLimits::default()).await;
    let mut roots = RootCertStore::empty();
    roots.add(p.der.clone()).unwrap();
    let config = ClientConfig::builder_with_provider(paigasus_tls::provider())
        .with_protocol_versions(&[&rustls::version::TLS12])
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let tcp = TcpStream::connect(server.addr).await.unwrap();
    let refused = TlsConnector::from(Arc::new(config)).connect(ServerName::try_from("localhost").unwrap(), tcp).await;
    assert!(refused.is_err());
}

/// A resumed session shows the client the certificate of the old session, so a renewal would not
/// be checked. The two connections share one client config, which keeps tickets.
#[tokio::test]
async fn a_second_connection_does_not_resume_the_first() {
    let p = pair();
    let server = serve_pair(&p, AcceptLimits::default()).await;
    let mut roots = RootCertStore::empty();
    roots.add(p.der.clone()).unwrap();
    let mut config = ClientConfig::builder_with_provider(paigasus_tls::provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"h2".to_vec()];
    let connector = TlsConnector::from(Arc::new(config));
    for _ in 0..2 {
        let tcp = TcpStream::connect(server.addr).await.unwrap();
        let mut tls = connector.connect(ServerName::try_from("localhost").unwrap(), tcp).await.unwrap();
        // The HTTP/2 server speaks first. A ticket would come before its first bytes.
        tls.read_u8().await.unwrap();
        assert_eq!(tls.get_ref().1.handshake_kind(), Some(rustls::HandshakeKind::Full));
    }
}

#[tokio::test]
async fn a_plain_text_client_fails_and_the_next_tls_client_works() {
    let recorder = DebuggingRecorder::new();
    let _metrics = metrics::set_default_local_recorder(&recorder);
    let mut counters = Counters::new(&recorder);
    let p = pair();
    let server = serve_pair(&p, AcceptLimits::default()).await;

    let plain = Endpoint::from_shared(format!("http://{}", server.addr)).unwrap().connect_lazy();
    let refused = tokio::time::timeout(PATIENCE, check(plain)).await.expect("a plain-text call must end");
    assert!(refused.is_err());
    counters.wait_for("failed", 1).await;

    check(tls_channel(server.addr, &p).await.unwrap()).await.unwrap();
    assert_eq!((counters.get("timeout"), counters.get("evicted")), (0, 0));
}

#[tokio::test]
async fn silent_sockets_at_the_limit_do_not_block_a_client() {
    let recorder = DebuggingRecorder::new();
    let _metrics = metrics::set_default_local_recorder(&recorder);
    let mut counters = Counters::new(&recorder);
    let p = pair();
    let limits = AcceptLimits {
        max_pending: 4,
        handshake_timeout: Duration::from_secs(30),
    };
    let server = serve_pair(&p, limits).await;

    let mut silent = Vec::new();
    for _ in 0..8 {
        silent.push(TcpStream::connect(server.addr).await.unwrap());
    }
    tokio::time::timeout(Duration::from_secs(5), async {
        check(tls_channel(server.addr, &p).await.unwrap()).await.unwrap();
    })
    .await
    .expect("a real client must connect while silent sockets fill the limit");

    // Eight silent sockets and one client, with room for four: the five oldest are closed.
    counters.wait_for("evicted", 5).await;
    for socket in &mut silent[..5] {
        wait_for_close(socket).await;
    }
    for socket in &silent[5..] {
        let read = socket.try_read(&mut [0]);
        assert!(matches!(&read, Err(e) if e.kind() == std::io::ErrorKind::WouldBlock), "{read:?}");
    }
    assert_eq!((counters.get("evicted"), counters.get("failed"), counters.get("timeout")), (5, 0, 0));
}

#[tokio::test]
async fn a_silent_socket_times_out() {
    let recorder = DebuggingRecorder::new();
    let _metrics = metrics::set_default_local_recorder(&recorder);
    let mut counters = Counters::new(&recorder);
    let limits = AcceptLimits {
        handshake_timeout: Duration::from_millis(100),
        ..AcceptLimits::default()
    };
    let server = serve_pair(&pair(), limits).await;

    let mut silent = TcpStream::connect(server.addr).await.unwrap();
    wait_for_close(&mut silent).await;
    counters.wait_for("timeout", 1).await;
    assert_eq!((counters.get("timeout"), counters.get("failed"), counters.get("evicted")), (1, 0, 0));
}

/// Panics on the first handshake only.
#[derive(Debug)]
struct PanicsOnce {
    done: AtomicBool,
    then: Arc<ReloadingCertificate>,
}

impl ResolvesServerCert for PanicsOnce {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        assert!(self.done.swap(true, Ordering::SeqCst), "a test panic");
        self.then.resolve(hello)
    }
}

#[tokio::test]
async fn a_handshake_that_panics_does_not_stop_the_listener() {
    let recorder = DebuggingRecorder::new();
    let _metrics = metrics::set_default_local_recorder(&recorder);
    let mut counters = Counters::new(&recorder);
    let p = pair();
    let (_dir, cfg) = files(&p);
    let resolver = PanicsOnce {
        done: AtomicBool::new(false),
        then: ReloadingCertificate::boot(cfg).unwrap(),
    };
    let mut config = ServerConfig::builder_with_provider(paigasus_tls::provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(resolver));
    config.alpn_protocols = vec![b"h2".to_vec()];
    let server = serve(Arc::new(config), AcceptLimits::default()).await;

    assert!(handshake(server.addr, &[&p]).await.is_err());
    counters.wait_for("failed", 1).await;
    check(tls_channel(server.addr, &p).await.unwrap()).await.unwrap();
    assert_eq!(counters.get("failed"), 1);
}

/// `main.rs` treats a task that fails as an error of the process. So a normal shutdown must end
/// both tasks with no error, with an open connection and an unfinished handshake.
#[tokio::test]
async fn a_shutdown_ends_both_tasks_and_drops_unfinished_handshakes() {
    let recorder = DebuggingRecorder::new();
    let _metrics = metrics::set_default_local_recorder(&recorder);
    let mut counters = Counters::new(&recorder);
    let p = pair();
    let limits = AcceptLimits {
        handshake_timeout: Duration::from_secs(600),
        ..AcceptLimits::default()
    };
    let mut server = serve_pair(&p, limits).await;
    let mut silent = TcpStream::connect(server.addr).await.unwrap();
    // The server accepts in order, so the silent socket is a handshake now.
    let channel = tls_channel(server.addr, &p).await.unwrap();
    check(channel.clone()).await.unwrap();
    assert!(server.tasks.try_join_next().is_none(), "no task ends before the shutdown");

    server.shutdown.send(()).unwrap();
    tokio::time::timeout(PATIENCE, async {
        while let Some(ended) = server.tasks.join_next().await {
            ended.expect("no task panics");
        }
    })
    .await
    .expect("both tasks must end");
    wait_for_close(&mut silent).await;
    assert_eq!((counters.get("failed"), counters.get("timeout"), counters.get("evicted")), (0, 0, 0));
}

/// The empty slot has no call that stays open and then ends well. So this test has its own route,
/// which waits for the test before it answers.
#[tokio::test]
async fn a_request_in_flight_completes_in_the_shutdown_drain() {
    let p = pair();
    let (_dir, cfg) = files(&p);
    let (entered, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let slow = {
        let (entered, release) = (entered.clone(), release.clone());
        move || async move {
            entered.notify_one();
            release.notified().await;
            "done"
        }
    };
    let routes = Routes::from(axum::Router::new().route("/slow", axum::routing::get(slow)));
    let config = server_config(ReloadingCertificate::boot(cfg).unwrap()).unwrap();
    let mut server = serve_routes(config, AcceptLimits::default(), routes);
    let channel = tls_channel(server.addr, &p).await.unwrap();
    let request = axum::http::Request::builder().uri("/slow").body(tonic::body::Body::empty()).unwrap();
    let call = tokio::spawn(channel.oneshot(request));
    tokio::time::timeout(PATIENCE, entered.notified()).await.expect("the request must reach the route");

    server.shutdown.send(()).unwrap();
    // The accept driver ends first. The gRPC server waits for the request.
    let first = tokio::time::timeout(PATIENCE, server.tasks.join_next()).await.expect("the driver must end");
    first.unwrap().unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(100), server.tasks.join_next()).await.is_err(),
        "the server must wait for the request"
    );
    assert!(!call.is_finished());

    release.notify_one();
    let response = tokio::time::timeout(PATIENCE, call).await.expect("the request must complete").unwrap().unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = axum::body::to_bytes(axum::body::Body::new(response.into_body()), 64).await.unwrap();
    assert_eq!(&body[..], b"done");
    let last = tokio::time::timeout(PATIENCE, server.tasks.join_next()).await.expect("the server must end");
    last.unwrap().unwrap();
}

#[tokio::test]
async fn the_driver_ends_when_the_server_is_gone() {
    let (_dir, cfg) = files(&pair());
    let config = server_config(ReloadingCertificate::boot(cfg).unwrap()).unwrap();
    let (_shutdown, rx) = watch::channel(());
    let (incoming, driver) = tls_incoming(bind().0, config, AcceptLimits::default(), rx);
    drop(incoming);
    tokio::time::timeout(PATIENCE, driver).await.expect("the driver must end");
}

#[tokio::test]
async fn a_tls_connection_keeps_nodelay() {
    let p = pair();
    let (_dir, cfg) = files(&p);
    let config = server_config(ReloadingCertificate::boot(cfg).unwrap()).unwrap();
    let (incoming, addr) = bind();
    let (_shutdown, rx) = watch::channel(());
    let (incoming, driver) = tls_incoming(incoming, config, AcceptLimits::default(), rx);
    let _driver = tokio::spawn(driver);
    let mut incoming = std::pin::pin!(incoming);
    let _client = handshake(addr, &[&p]).await.unwrap();
    let accepted = tokio::time::timeout(PATIENCE, incoming.next()).await.unwrap().unwrap().unwrap();
    assert!(accepted.get_ref().0.nodelay().unwrap());
}

/// A Secret mount as the kubelet writes it: `tls.crt -> ..data/tls.crt` and `..data -> ..<name>`.
#[cfg(unix)]
struct Mount {
    dir: TempDir,
}

#[cfg(unix)]
impl Mount {
    fn new(p: &Pair) -> Self {
        let mount = Self { dir: tempfile::tempdir().unwrap() };
        mount.swap("..2026_a", &p.cert, &p.key);
        for file in ["tls.crt", "tls.key"] {
            std::os::unix::fs::symlink(Path::new("..data").join(file), mount.dir.path().join(file)).unwrap();
        }
        mount
    }

    /// Writes a new directory and points `..data` to it with one rename.
    fn swap(&self, name: &str, cert: &str, key: &str) {
        let dir = self.dir.path();
        std::fs::create_dir(dir.join(name)).unwrap();
        std::fs::write(dir.join(name).join("tls.crt"), cert).unwrap();
        std::fs::write(dir.join(name).join("tls.key"), key).unwrap();
        std::os::unix::fs::symlink(name, dir.join("..data_tmp")).unwrap();
        std::fs::rename(dir.join("..data_tmp"), dir.join("..data")).unwrap();
    }
}

/// The renewal of the acceptance criteria.
#[cfg(unix)]
#[tokio::test]
async fn renewal_over_a_symlink_swap() {
    let recorder = DebuggingRecorder::new();
    let _metrics = metrics::set_default_local_recorder(&recorder);
    let mut counters = Counters::new(&recorder);
    let (first, second, third) = (pair(), pair(), pair());
    let all = [&first, &second, &third];
    let mount = Mount::new(&first);
    let cert = ReloadingCertificate::boot(config_in(mount.dir.path())).unwrap();
    let mut server = serve(server_config(cert.clone()).unwrap(), AcceptLimits::default()).await;
    server.tasks.spawn(cert.run(Duration::from_millis(20), server.shutdown.subscribe()));
    let addr = server.addr;
    let wait_for_leaf = async |want: &Pair| {
        tokio::time::timeout(PATIENCE, async {
            while served_leaf(addr, &all).await != want.der {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("a new connection must get the new leaf");
    };

    assert_eq!(served_leaf(addr, &all).await, first.der);
    // This channel trusts only the first leaf. So it cannot connect again after the swap, and an
    // answer proves that the old connection still works.
    let old_channel = tls_channel(addr, &first).await.unwrap();
    check(old_channel.clone()).await.unwrap();

    mount.swap("..2026_b", &second.cert, &second.key);
    wait_for_leaf(&second).await;
    check(old_channel.clone()).await.unwrap();
    assert!(tls_channel(addr, &first).await.is_err(), "a new connection must not get the first leaf");

    // A key that does not match keeps the leaf. A read in the middle of the swap before can count
    // too, so count from here.
    let before = counters.get("reload");
    mount.swap("..2026_c", &third.cert, &first.key);
    counters.wait_for("reload", before + 2).await;
    assert_eq!(served_leaf(addr, &all).await, second.der);

    mount.swap("..2026_d", &third.cert, &third.key);
    wait_for_leaf(&third).await;
    check(old_channel).await.unwrap();
    assert!(server.tasks.try_join_next().is_none(), "no task ended");
}

/// The binary reads the certificate before it connects to the database.
#[test]
fn boot_fails_on_a_missing_certificate() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("tls.crt");
    // A file and not a pipe: nothing reads the output before the process ends.
    let stderr_path = dir.path().join("stderr");
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_paigasus-iam"))
        .env("IAM_DATABASE_URL", "postgres://u:p@127.0.0.1:1/none")
        .env("IAM_HTTP_ADDR", "127.0.0.1:0")
        .env("IAM_GRPC_ADDR", "127.0.0.1:0")
        .env("IAM_AUTHN__ISSUERS", r#"[{issuer="https://idp.example.com",audiences=["paigasus"]}]"#)
        .env("IAM_API_KEYS__PEPPER", "cGFpZ2FzdXMtc21va2UtcGVwcGVyLW5vdC1hLXJlYWwtc2VjcmV0LTAwMA==")
        .env("IAM_GRPC_TLS__CERT_PATH", &missing)
        .env("IAM_GRPC_TLS__KEY_PATH", dir.path().join("tls.key"))
        .stdout(std::process::Stdio::null())
        .stderr(std::fs::File::create(&stderr_path).unwrap())
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if start.elapsed() > Duration::from_secs(20) {
            child.kill().unwrap();
            child.wait().unwrap();
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let stderr = std::fs::read_to_string(&stderr_path).unwrap();
    let status = status.unwrap_or_else(|| panic!("IAM did not stop in 20 s on a missing certificate; does it wait for the database first? stderr: {stderr}"));
    assert!(!status.success());
    assert!(stderr.contains(missing.to_str().unwrap()), "{stderr}");
    for text in ["database", "Connection", "connect", "pool"] {
        assert!(!stderr.contains(text), "the boot must stop before the database: {stderr}");
    }
}
