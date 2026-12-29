// SPDX-License-Identifier: Apache-2.0

//! SMA-1064: TLS on the gRPC listener of the agent host. The tests serve the real `AgentService`
//! over `AgentGrpcTls`, with an in-memory registry and a stub IAM, so no test needs Docker. The rules
//! of the listener itself (TLS 1.3, the handshake limits, each refused renewal) have their tests in
//! `paigasus-tls` and in `paigasus-iam/tests/grpc_tls.rs`. `tests/boot_pg.rs` starts the binary with
//! `[grpc_tls]`.

mod support;

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use metrics_util::debugging::{DebugValue, DebuggingRecorder};
use paigasus_agent_host::adapters::grpc::AgentGrpcSlot;
use paigasus_agent_host::adapters::grpc::tls::AgentGrpcTls;
use paigasus_agent_host::application::agents::AgentAdmin;
use paigasus_agent_host_core::registry::GatewayModels;
use paigasus_observability::names;
use paigasus_proto::paigasus::agents::v1::agent_service_client::AgentServiceClient;
use paigasus_proto::paigasus::agents::v1::agent_service_server::AgentServiceServer;
use paigasus_proto::paigasus::agents::v1::{CreateAgentRequest, ListAgentsRequest, ListAgentsResponse};
use paigasus_tls::listener::GrpcTlsConfig;
use support::memory_registry::{CountingIds, FixedCapabilities, MemoryRegistry};
use support::stub_iam::{StubIam, TOKEN, org_prn};
use support::tls_files::{Pair, write};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinSet;
use tonic::metadata::MetadataValue;
use tonic::transport::{Certificate, Channel, ClientTlsConfig, Endpoint};
use tonic::{Code, Request, Response, Status};
use uuid::Uuid;

/// The limit of a wait for something that must happen.
const PATIENCE: Duration = Duration::from_secs(20);

fn org() -> Uuid {
    Uuid::from_u128(0x500)
}

struct Server {
    addr: SocketAddr,
    shutdown: watch::Sender<()>,
    /// The accept driver, the reload and the gRPC server, as in `main.rs`.
    tasks: JoinSet<anyhow::Result<()>>,
}

/// The `AgentService` with one agent in [`org`], over the certificate in `dir`.
async fn serve(dir: &Path) -> Server {
    let registry = Arc::new(MemoryRegistry::default());
    registry.seed_agent(org(), Uuid::from_u128(0x700), "seeded");
    let iam = Arc::new(StubIam::api_key(Uuid::from_u128(0x10)));
    let slot = AgentGrpcSlot::default();
    let admin = AgentAdmin::new(registry, Arc::new(FixedCapabilities), iam, Arc::new(CountingIds::default()), GatewayModels::default());
    slot.install(Arc::new(admin)).unwrap();

    let cfg = GrpcTlsConfig {
        cert_path: dir.join("tls.crt"),
        key_path: dir.join("tls.key"),
    };
    let tls = AgentGrpcTls::boot(cfg).unwrap().with_reload_interval(Duration::from_millis(20));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (shutdown, mut rx) = watch::channel(());
    let mut tasks = JoinSet::new();
    let connections = tls.incoming(listener, &rx, &mut tasks);
    tasks.spawn(async move {
        tonic::transport::Server::builder()
            .add_service(AgentServiceServer::new(slot))
            .serve_with_incoming_shutdown(connections, async move {
                let _ = rx.changed().await;
            })
            .await
            .map_err(anyhow::Error::from)
    });
    Server { addr, shutdown, tasks }
}

/// A channel that trusts only `trusted`. It connects now.
async fn connect(addr: SocketAddr, trusted: &Pair) -> Result<Channel, tonic::transport::Error> {
    Endpoint::from_shared(format!("https://localhost:{}", addr.port()))
        .unwrap()
        .tls_config(ClientTlsConfig::new().ca_certificate(Certificate::from_pem(&trusted.cert)))
        .unwrap()
        .connect()
        .await
}

fn with_token<T>(message: T) -> Request<T> {
    let mut request = Request::new(message);
    request.metadata_mut().insert("authorization", MetadataValue::try_from(format!("Bearer {TOKEN}")).unwrap());
    request
}

fn list_request() -> Request<ListAgentsRequest> {
    with_token(ListAgentsRequest {
        org_prn: org_prn(org()),
        ..Default::default()
    })
}

async fn list(channel: Channel) -> Result<Response<ListAgentsResponse>, Status> {
    AgentServiceClient::new(channel).list_agents(list_request()).await
}

#[tokio::test]
async fn a_client_with_the_ca_gets_an_answer_and_other_clients_are_refused() {
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _metrics = metrics::set_default_local_recorder(&recorder);
    let (pair, other) = (Pair::new(), Pair::new());
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), &pair);
    let server = serve(dir.path()).await;

    let plain = Endpoint::from_shared(format!("http://{}", server.addr)).unwrap().connect_lazy();
    let refused = tokio::time::timeout(PATIENCE, list(plain)).await.expect("a plain-text call must end");
    // The code depends on what the client reads first: the TLS alert as broken HTTP/2, or the closed
    // connection. A status that the client makes for a transport failure has a source. A status that
    // the service sent has none.
    let refused = refused.expect_err("a plain-text client must be refused");
    assert!(std::error::Error::source(&refused).is_some(), "the service answered: {refused:?}");
    assert!(connect(server.addr, &other).await.is_err(), "a client with another CA must refuse the certificate");

    // After the refused clients, so they do not stop the listener.
    let answer = list(connect(server.addr, &pair).await.unwrap()).await.unwrap().into_inner();
    assert_eq!(answer.agents.len(), 1);

    let series = snapshotter.snapshot().into_vec();
    let value = |name: &str, reason: Option<&str>| {
        let found = series
            .iter()
            .find(|(k, ..)| k.key().name() == name && k.key().labels().find(|l| l.key() == "reason").map(|l| l.value()) == reason);
        found.map(|(_, _, _, v)| v)
    };
    assert_eq!(value(names::AGENT_HOST_GRPC_TLS_RELOAD_FAILURES_TOTAL, None), Some(&DebugValue::Counter(0)));
    assert!(matches!(value(names::AGENT_HOST_GRPC_TLS_HANDSHAKE_FAILURES_TOTAL, Some("failed")), Some(DebugValue::Counter(n)) if *n >= 1));
    assert!(matches!(value(names::AGENT_HOST_GRPC_TLS_CERTIFICATE_EXPIRY_TIMESTAMP_SECONDS, None), Some(DebugValue::Gauge(v)) if v.into_inner() > 0.0));
}

/// The egress sidecar sends `paigasus-agent-egress` to this listener, and it accepts only `https`
/// upstreams. So the marker rule of `GrpcSlot` must hold over TLS: a marked read passes, a marked
/// write does not.
#[tokio::test]
async fn the_agent_marker_is_checked_over_tls() {
    let pair = Pair::new();
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), &pair);
    let server = serve(dir.path()).await;
    let mut client = AgentServiceClient::new(connect(server.addr, &pair).await.unwrap());

    let mut read = list_request();
    read.metadata_mut().insert(paigasus_egress_core::AGENT_EGRESS_HEADER, MetadataValue::from_static("1"));
    assert_eq!(client.list_agents(read).await.unwrap().into_inner().agents.len(), 1);

    let mut marked = with_token(CreateAgentRequest::default());
    marked.metadata_mut().insert(paigasus_egress_core::AGENT_EGRESS_HEADER, MetadataValue::from_static("1"));
    assert_eq!(client.create_agent(marked).await.unwrap_err().code(), Code::PermissionDenied);
    // The control: the same write without the marker gets another verdict, on its content.
    let unmarked = client.create_agent(with_token(CreateAgentRequest::default())).await.unwrap_err();
    assert_eq!(unmarked.code(), Code::InvalidArgument, "{unmarked}");
}

#[tokio::test]
async fn a_replaced_certificate_is_served_with_no_restart() {
    let (first, second) = (Pair::new(), Pair::new());
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), &first);
    let mut server = serve(dir.path()).await;
    let old = connect(server.addr, &first).await.unwrap();
    list(old.clone()).await.unwrap();

    write(dir.path(), &second);
    let renewed = tokio::time::timeout(PATIENCE, async {
        loop {
            if let Ok(channel) = connect(server.addr, &second).await {
                return channel;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("a new connection must get the new certificate");
    list(renewed).await.unwrap();
    assert!(connect(server.addr, &first).await.is_err(), "a new connection must not get the old certificate");
    // An open connection keeps the certificate of its handshake.
    list(old).await.unwrap();
    assert!(server.tasks.try_join_next().is_none(), "no task ended");
}

/// `main.rs` stops the host when a server task ends, so each task must end only on the shutdown.
#[tokio::test]
async fn a_shutdown_ends_every_task_with_no_error() {
    let pair = Pair::new();
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), &pair);
    let mut server = serve(dir.path()).await;
    list(connect(server.addr, &pair).await.unwrap()).await.unwrap();
    assert!(server.tasks.try_join_next().is_none(), "no task ends before the shutdown");

    server.shutdown.send(()).unwrap();
    tokio::time::timeout(PATIENCE, async {
        while let Some(ended) = server.tasks.join_next().await {
            ended.expect("no task panics").expect("no task fails");
        }
    })
    .await
    .expect("every task must end");
}

#[test]
fn a_certificate_that_cannot_be_used_is_an_error_that_names_the_file() {
    let (pair, other) = (Pair::new(), Pair::new());
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), &pair);
    std::fs::write(dir.path().join("tls.key"), &other.key).unwrap();
    let cfg = GrpcTlsConfig {
        cert_path: dir.path().join("tls.crt"),
        key_path: dir.path().join("tls.key"),
    };
    let Err(error) = AgentGrpcTls::boot(cfg) else { panic!("the boot must fail") };
    let text = format!("{error:?}");
    assert!(text.contains("grpc_tls") && text.contains("tls.key") && text.contains("does not match"), "{text}");
}
