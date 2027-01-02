// SPDX-License-Identifier: Apache-2.0

//! The route change feed with the real parts of both sides (SMA-1175 spec 12): Postgres, the gRPC
//! services and the NATS publisher of the agent host, against the route source, the route cache and
//! the NATS subscriber of the gateway. Only IAM is a stub.
//!
//! The tests use the real clock, with short times in place of the ones of spec section 4.

// The IAM stub of the agent host tests. The other modules of that directory need its `mod.rs`, which
// names the binary of the agent host, so the few small helpers that this file needs are below.
#[allow(dead_code, reason = "this test uses a part of the stub")]
#[path = "../../paigasus-agent-host/tests/support/stub_iam.rs"]
mod stub_iam;

use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures::StreamExt;
use paigasus_agent_host::adapters::agent_credential::FileSealer;
use paigasus_agent_host::adapters::grpc::{AgentRouteGrpcSlot, ExternalAgentGrpcSlot};
use paigasus_agent_host::adapters::nats::route_events::{NatsRouteEvents, NoRouteEvents, ROUTE_CHANGED_SUBJECT};
use paigasus_agent_host::adapters::persistence::Migrator;
use paigasus_agent_host::adapters::persistence::external_agents::PgExternalAgentRegistry;
use paigasus_agent_host::application::external_agents::{AgentRoutes, ExternalAgentAdmin};
use paigasus_agent_host_core::external_agent::{ChangeAuthor, ChangeCredential, ExternalAgentFields, ExternalAgentProtocol, ProbeTiming, SealedBlob};
use paigasus_agent_host_core::ids::{AgentId, PrincipalId};
use paigasus_agent_host_core::ports::{ExternalAgentRegistry, IdSource, RouteEventSink};
use paigasus_gateway::adapters::agent_host::{AgentHostAddress, GrpcAgentObservations, GrpcAgentRouteSource, LinkCredential, LookupRules};
use paigasus_gateway::adapters::nats::connect_iam_events;
use paigasus_gateway::application::agent_routes::{AgentRouteCache, AgentRouteSettings, RouteEnd, RouteEventTarget};
use paigasus_gateway::application::tool_policy::Invalidate;
use paigasus_gateway::domain::agent_probe::{AgentObservations, Observation, ObservationReport};
use paigasus_gateway::domain::agent_routes::{AgentRoute, AgentRouteSource, AgentSourceError, CredentialResult, OrgRouteLoad, RouteChanges, RouteCursor, SealedAgentCredential};
use paigasus_gateway::domain::model_routes::SealedSecret;
use paigasus_model_seal::{AgentCredentialAad, RecipientPublicKey, seal_agent_credential};
use paigasus_net_guard::SystemLookup;
use paigasus_proto::paigasus::agents::v1 as pb;
use paigasus_proto::paigasus::agents::v1::agent_route_service_server::AgentRouteServiceServer;
use paigasus_proto::paigasus::agents::v1::external_agent_service_client::ExternalAgentServiceClient;
use paigasus_proto::paigasus::agents::v1::external_agent_service_server::ExternalAgentServiceServer;
use paigasus_test_docker::postgres::{Suite, TestPostgres, postgres_image, start_container};
use sea_orm::{ConnectOptions, DatabaseConnection};
use sea_orm_migration::MigratorTrait;
use stub_iam::{StubIam, TOKEN, org_prn};
use tempfile::TempDir;
use testcontainers_modules::nats::Nats;
use tokio::net::TcpListener;
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;
use tonic::Request;
use tonic::metadata::MetadataValue;
use tonic::transport::Channel;
use uuid::Uuid;

const ORG: Uuid = Uuid::from_u128(0x500);
const LABEL: &str = "support";
/// The address of the test agent. No test calls it.
const URL: &str = "https://agent.example.com/run";
const HOUR: Duration = Duration::from_secs(3600);
const SECOND: Duration = Duration::from_secs(1);
/// How long a test waits for a step that has no limit of its own.
const BUDGET: Duration = Duration::from_secs(10);

/// Two X25519 public keys: the current key of the host, and the key from before a rotation. No private
/// key is necessary, because nobody opens a blob here.
const CURRENT_KEY: [u8; 32] = [
    19, 190, 79, 234, 234, 242, 4, 199, 253, 51, 88, 252, 156, 0, 114, 24, 129, 209, 116, 39, 129, 40, 34, 126, 198, 116, 243, 127, 127, 233, 123, 109,
];
const OLD_KEY: [u8; 32] = [
    49, 212, 171, 106, 206, 236, 150, 17, 55, 145, 112, 55, 147, 110, 96, 113, 111, 172, 87, 58, 254, 148, 217, 218, 132, 168, 2, 4, 72, 223, 193, 18,
];

fn settings() -> AgentRouteSettings {
    AgentRouteSettings {
        refresh: SECOND,
        max_stale: Duration::from_secs(6),
        load_timeout: SECOND,
        failure_pause: SECOND,
        // No repair read can find a change in place of the feed.
        repair_period: HOUR,
        ..AgentRouteSettings::default()
    }
}

// ---- The agent host ----

/// A server with the migrations of the agent host. It is not the server of `support/usage_pg.rs`, which has
/// the migrations of the gateway.
const AGENT_HOST_POSTGRES: Suite = Suite {
    name: "route_feed",
    migrate: |db| {
        Box::pin(async move {
            Migrator::up(db, None).await.expect("migrate the template database");
        })
    },
};

/// A migrated database for this test and a pool on it. In a nextest run it is on the server that the tests
/// share. `None` when Docker is missing and the policy allows a skip.
async fn migrated_postgres() -> Option<(TestPostgres, DatabaseConnection)> {
    match AGENT_HOST_POSTGRES.connected().await {
        Some(shared) => shared,
        None => own_migrated_postgres().await,
    }
}

/// A container for this test only, with the migrations. Use it for a test that measures time. `None` as in
/// [`migrated_postgres`].
async fn own_migrated_postgres() -> Option<(TestPostgres, DatabaseConnection)> {
    let (node, url, db) = start_container("gateway_route_feed_pg", postgres_image, ConnectOptions::new).await?;
    Migrator::up(&db, None).await.expect("Migrator::up");
    Some((TestPostgres::own(node, url), db))
}

/// Increasing ids.
#[derive(Default)]
struct CountingIds(AtomicU64);

impl IdSource for CountingIds {
    fn new_uuid(&self) -> Uuid {
        Uuid::from_u128(0x1000 + u128::from(self.0.fetch_add(1, Ordering::SeqCst)))
    }
}

/// Bind `addr`. A restart uses the port of the first host again, and another process can hold it for a moment.
async fn bind(addr: SocketAddr) -> TcpListener {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match TcpListener::bind(addr).await {
            Ok(listener) => return listener,
            Err(e) => assert!(e.kind() == std::io::ErrorKind::AddrInUse && Instant::now() < deadline, "bind {addr}: {e}"),
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The two gRPC services of the agent host on a loopback port.
struct Host {
    addr: SocketAddr,
    stop: oneshot::Sender<()>,
    server: JoinHandle<()>,
}

impl Host {
    /// Serve `db` on `addr`. `keys` holds the public key file of the host.
    async fn start(db: &DatabaseConnection, keys: &Path, events: Arc<dyn RouteEventSink>, addr: SocketAddr) -> Self {
        let registry = Arc::new(PgExternalAgentRegistry::new(db.clone()));
        // The stub allows each action on each node. The tests of the rights are in `external_agents_grpc.rs`.
        let iam = Arc::new(StubIam::api_key(Uuid::from_u128(0x10)));
        let key_file = keys.join("recipient.pub");
        std::fs::write(&key_file, CURRENT_KEY).expect("write the public key");
        let (admin, routes) = (ExternalAgentGrpcSlot::default(), AgentRouteGrpcSlot::default());
        let service = ExternalAgentAdmin::new(
            registry.clone(),
            iam.clone(),
            Arc::new(CountingIds::default()),
            Arc::new(FileSealer::new(key_file)),
            50,
            Arc::clone(&events),
        );
        admin.install(Arc::new(service)).expect("an empty slot");
        let timing = ProbeTiming { period: HOUR, claim: HOUR };
        routes.install(Arc::new(AgentRoutes::new(registry, iam, timing, HOUR, events))).expect("an empty slot");

        let listener = bind(addr).await;
        let addr = listener.local_addr().expect("the address");
        let (stop, stopped) = oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            tonic::transport::Server::builder()
                .add_service(ExternalAgentServiceServer::new(admin))
                .add_service(AgentRouteServiceServer::new(routes))
                .serve_with_incoming_shutdown(tokio_stream::wrappers::TcpListenerStream::new(listener), async {
                    let _ = stopped.await;
                })
                .await
                .expect("serve");
        });
        Self { addr, stop, server }
    }

    /// Close the listener and each connection, as a stop of the service does.
    async fn stop(self) {
        self.stop.send(()).expect("the server runs");
        tokio::time::timeout(BUDGET, self.server).await.expect("the server ends").expect("no panic");
    }

    async fn admin(&self) -> ExternalAgentServiceClient<Channel> {
        ExternalAgentServiceClient::connect(format!("http://{}", self.addr)).await.expect("connect")
    }

    /// Register the agent with [`LABEL`] and return its PRN.
    async fn register(&self) -> String {
        let request = pb::RegisterExternalAgentRequest {
            org_prn: org_prn(ORG),
            label: LABEL.to_owned(),
            url: URL.to_owned(),
            protocol: pb::ExternalAgentProtocol::AgUi.into(),
            entry_paths: vec![pb::AgentEntryPath::Interactive.into()],
            ..Default::default()
        };
        let answer = self.admin().await.register_external_agent(authorized(request)).await.expect("register");
        answer.into_inner().agent.expect("the agent").agent_prn
    }

    async fn disable(&self, agent_prn: &str) {
        let request = pb::SetExternalAgentEnabledRequest {
            agent_prn: agent_prn.to_owned(),
            enabled: false,
            version: None,
        };
        self.admin().await.set_external_agent_enabled(authorized(request)).await.expect("disable");
    }
}

fn authorized<T>(message: T) -> Request<T> {
    let mut request = Request::new(message);
    request.metadata_mut().insert("authorization", MetadataValue::try_from(format!("Bearer {TOKEN}")).expect("ASCII"));
    request
}

fn any_port() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], 0))
}

// ---- The gateway ----

/// The real source, with a count of its calls. The counts show which way a change took.
struct Counted {
    source: GrpcAgentRouteSource,
    loads: AtomicUsize,
    pulls: AtomicUsize,
    /// The start of the last changes call with a good answer.
    last_pull: Mutex<Option<Instant>>,
}

impl Counted {
    fn loads(&self) -> usize {
        self.loads.load(Ordering::SeqCst)
    }

    /// The changes calls with a good answer.
    fn pulls(&self) -> usize {
        self.pulls.load(Ordering::SeqCst)
    }

    /// Wait for `more` good changes calls after now.
    async fn wait_for_pulls(&self, more: usize) {
        let want = self.pulls() + more;
        let deadline = Instant::now() + BUDGET;
        while self.pulls() < want {
            assert!(Instant::now() < deadline, "{} good changes calls, want {want}", self.pulls());
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

#[async_trait]
impl AgentRouteSource for Counted {
    async fn routes(&self, org: Uuid) -> Result<OrgRouteLoad, AgentSourceError> {
        self.loads.fetch_add(1, Ordering::SeqCst);
        self.source.routes(org).await
    }

    async fn changes(&self, cursor: Option<&RouteCursor>) -> Result<RouteChanges, AgentSourceError> {
        let started = Instant::now();
        let answer = self.source.changes(cursor).await?;
        *self.last_pull.lock().expect("the lock") = Some(started);
        self.pulls.fetch_add(1, Ordering::SeqCst);
        Ok(answer)
    }
}

/// The cache of a gateway that is linked to an agent host.
struct Gateway {
    cache: Arc<AgentRouteCache>,
    source: Arc<Counted>,
    /// The report client of the gateway, on the link of the source.
    observations: GrpcAgentObservations,
    _dir: TempDir,
}

impl Gateway {
    async fn new(host: &Host, settings: AgentRouteSettings) -> Self {
        let dir = tempfile::tempdir().expect("a directory");
        let file = dir.path().join("agent-key");
        std::fs::write(&file, TOKEN).expect("write the credential");
        let channel = Channel::from_shared(format!("http://{}", host.addr)).expect("an address").connect_lazy();
        let address = Arc::new(AgentHostAddress::new(host.addr.ip().to_string(), host.addr.port(), Arc::new(SystemLookup)));
        address.resolve(LookupRules::default()).await;
        let credential = LinkCredential { file, iam_file: None };
        let observations = GrpcAgentObservations::new(channel.clone(), credential.clone(), settings.load_timeout, Arc::clone(&address));
        let source = Arc::new(Counted {
            source: GrpcAgentRouteSource::new(channel, credential, settings.load_timeout, address),
            loads: AtomicUsize::new(0),
            pulls: AtomicUsize::new(0),
            last_pull: Mutex::new(None),
        });
        let cache = AgentRouteCache::new(source.clone(), settings);
        Self {
            cache,
            source,
            observations,
            _dir: dir,
        }
    }

    /// Start the pull task and the reload queue, and wait for the first read of the feed. So the next load
    /// does not run across the reset that this read is.
    async fn follow(&self, shutdown: watch::Receiver<()>) {
        let cache = Arc::clone(&self.cache);
        tokio::spawn(async move { cache.run_refresh(shutdown).await });
        self.source.wait_for_pulls(1).await;
    }

    async fn route(&self) -> Option<Arc<AgentRoute>> {
        self.cache.route(ORG, LABEL).await.expect("the registry is available")
    }

    /// Look the agent up and open a stream to it. The task gives the end of the stream and its time.
    async fn open_stream(&self) -> (Arc<AgentRoute>, JoinHandle<(RouteEnd, Instant)>) {
        let route = self.route().await.expect("the agent has a route");
        let (cache, opened) = (Arc::clone(&self.cache), Arc::clone(&route));
        let stream = tokio::spawn(async move { (cache.ended(ORG, &opened).await, Instant::now()) });
        (route, stream)
    }
}

async fn end_within(limit: Duration, stream: JoinHandle<(RouteEnd, Instant)>) -> (RouteEnd, Instant) {
    tokio::time::timeout(limit, stream).await.expect("the stream ends in time").expect("no panic")
}

// ---- The tests ----

#[tokio::test]
async fn a_disable_reaches_the_cache_by_the_pull_alone() {
    let Some((_pg, db)) = migrated_postgres().await else { return };
    let keys = tempfile::tempdir().expect("a directory");
    let host = Host::start(&db, keys.path(), Arc::new(NoRouteEvents), any_port()).await;
    let agent = host.register().await;
    let gateway = Gateway::new(&host, settings()).await;
    let (_stop, shutdown) = watch::channel(());
    gateway.follow(shutdown).await;

    let (_, stream) = gateway.open_stream().await;
    gateway.source.wait_for_pulls(2).await;
    assert_eq!(gateway.source.loads(), 1, "the feed covers the entry, so nothing polls it");

    host.disable(&agent).await;
    assert_eq!(end_within(Duration::from_secs(4), stream).await.0, RouteEnd::Changed);
    assert!(gateway.route().await.is_none(), "a disabled agent has no route");
    assert_eq!(gateway.source.loads(), 2, "the feed named the organization one time");
}

/// Counts the connects of the NATS client of the gateway. No policy event arrives here.
#[derive(Default)]
struct Connects(AtomicUsize);

impl Invalidate for Connects {
    fn invalidate_all(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn a_disable_reaches_the_cache_by_the_event() {
    let what = "a_disable_reaches_the_cache_by_the_event";
    let Some(nats) = paigasus_test_docker::start_or_skip(Nats::default(), what).await else { return };
    let url = format!("nats://127.0.0.1:{}", paigasus_test_docker::mapped_port(&nats, 4222, what).await);
    let Some((_pg, db)) = migrated_postgres().await else { return };
    let (_stop, shutdown) = watch::channel(());

    let keys = tempfile::tempdir().expect("a directory");
    let publisher = async_nats::connect(&url).await.expect("the publisher connects");
    let host = Host::start(&db, keys.path(), NatsRouteEvents::spawn(publisher, shutdown.clone()), any_port()).await;
    // The event of the registration must be gone before the gateway subscribes.
    let listener = async_nats::connect(&url).await.expect("the listener connects");
    let mut events = listener.subscribe(ROUTE_CHANGED_SUBJECT).await.expect("a subscription");
    listener.flush().await.expect("the server has the subscription");
    let agent = host.register().await;
    tokio::time::timeout(BUDGET, events.next())
        .await
        .expect("the event of the registration")
        .expect("the subscription is open");

    let gateway = Gateway::new(&host, AgentRouteSettings { refresh: HOUR, ..settings() }).await;
    let config = serde_json::from_value(serde_json::json!({ "url": url })).expect("the NATS settings");
    let connects = Arc::new(Connects::default());
    let target = Arc::clone(&gateway.cache) as Arc<dyn RouteEventTarget>;
    let (_policy_events, route_events) = connect_iam_events(&config, connects.clone(), Some(target)).await.expect("the gateway connects");
    let route_events = route_events.expect("the route subscription");
    route_events.client().flush().await.expect("the server has the subscription");
    // The connect asks for a pull. It must come before the first pull, so that no second one follows.
    let deadline = Instant::now() + BUDGET;
    while connects.0.load(Ordering::SeqCst) == 0 {
        assert!(Instant::now() < deadline, "no connect event");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::spawn(route_events.run(shutdown.clone()));
    gateway.follow(shutdown).await;

    let (_, stream) = gateway.open_stream().await;
    let pulls = gateway.source.pulls();
    host.disable(&agent).await;
    assert_eq!(end_within(Duration::from_secs(3), stream).await.0, RouteEnd::Changed);
    assert!(gateway.route().await.is_none(), "a disabled agent has no route");
    assert_eq!(gateway.source.pulls(), pulls, "the event made the change, not a pull");
}

/// A blob of the credential of `agent` for `key`.
fn sealed(key: [u8; 32], agent: &AgentId, generation: i64) -> Vec<u8> {
    let aad = AgentCredentialAad {
        org: agent.org(),
        agent_id: agent.uuid(),
        generation,
        url: URL,
    };
    seal_agent_credential(&RecipientPublicKey::from_bytes(key), &aad, "value").expect("a seal")
}

#[tokio::test]
async fn a_reseal_does_not_end_the_stream_and_the_cache_gets_the_new_blob() {
    let Some((_pg, db)) = migrated_postgres().await else { return };
    let keys = tempfile::tempdir().expect("a directory");
    let host = Host::start(&db, keys.path(), Arc::new(NoRouteEvents), any_port()).await;
    let agent = AgentId::new(ORG, Uuid::from_u128(1));
    let agent_prn = agent.as_prn().canonical();
    let old = sealed(OLD_KEY, &agent, 1);
    let fields = ExternalAgentFields {
        description: String::new(),
        url: URL.to_owned(),
        protocol: ExternalAgentProtocol::AgUi,
        protocol_version: String::new(),
        enabled: true,
        entry_paths: Vec::new(),
        allow_system_messages: false,
        health_path: None,
    };
    let author = ChangeAuthor {
        principal: PrincipalId::from_uuid(Uuid::from_u128(0x10)),
        credential: ChangeCredential::ApiKey { key_id: "key-1".to_owned() },
    };
    // The service seals only for the current key, so the old blob goes in through the registry.
    PgExternalAgentRegistry::new(db.clone())
        .register(&agent, LABEL, &fields, Some(&SealedBlob::new(old.clone())), 50, &author)
        .await
        .expect("register");
    let gateway = Gateway::new(&host, settings()).await;
    let (_stop, shutdown) = watch::channel(());
    gateway.follow(shutdown).await;

    let (route, mut stream) = gateway.open_stream().await;
    let credential = |blob: &[u8], generation| {
        Some(SealedAgentCredential {
            blob: SealedSecret::new(blob.to_vec()),
            generation,
        })
    };
    assert_eq!(route.sealed_credential, credential(&old, 1));

    let new = sealed(CURRENT_KEY, &agent, 2);
    let request = pb::ResealExternalAgentCredentialRequest {
        agent_prn: agent_prn.clone(),
        expected_generation: 1,
        expected_key_id: RecipientPublicKey::from_bytes(OLD_KEY).id().as_bytes().to_vec().into(),
        sealed_blob: new.clone().into(),
    };
    host.admin().await.reseal_external_agent_credential(authorized(request)).await.expect("the reseal");

    let deadline = Instant::now() + Duration::from_secs(4);
    let resealed = loop {
        let now = gateway.route().await.expect("the agent keeps its route");
        if now.sealed_credential != route.sealed_credential {
            break now;
        }
        assert!(Instant::now() < deadline, "the cache has the old blob");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(resealed.sealed_credential, credential(&new, 2));
    assert_eq!(resealed.generation, route.generation, "a reseal is no change of the route");
    assert!(tokio::time::timeout(Duration::from_millis(500), &mut stream).await.is_err(), "the reseal ended the stream");

    // The stream still follows its route.
    host.disable(&agent_prn).await;
    assert_eq!(end_within(Duration::from_secs(4), stream).await.0, RouteEnd::Changed);
}

/// SMA-1047 with the feed: the report of a call gets a change number when it changes the stored value. So the
/// cache of each gateway gets the new value with no repair read, and no stream ends.
#[tokio::test]
async fn a_credential_report_reaches_the_cache_and_does_not_end_the_stream() {
    let Some((_pg, db)) = migrated_postgres().await else { return };
    let keys = tempfile::tempdir().expect("a directory");
    let host = Host::start(&db, keys.path(), Arc::new(NoRouteEvents), any_port()).await;
    let agent = host.register().await;
    let gateway = Gateway::new(&host, settings()).await;
    let (_stop, shutdown) = watch::channel(());
    gateway.follow(shutdown).await;

    let (route, mut stream) = gateway.open_stream().await;
    assert_eq!(route.credential_result, CredentialResult::NotKnown);
    gateway.source.wait_for_pulls(2).await;
    assert_eq!(gateway.source.loads(), 1);

    let report = ObservationReport {
        org: ORG,
        agent_id: route.agent_id,
        generation: route.generation,
        observation: Observation::Credential(CredentialResult::Accepted),
    };
    gateway.observations.report(std::slice::from_ref(&report)).await.expect("the report");
    let deadline = Instant::now() + Duration::from_secs(4);
    let accepted = loop {
        let now = gateway.route().await.expect("the agent keeps its route");
        if now.credential_result != CredentialResult::NotKnown {
            break now;
        }
        assert!(Instant::now() < deadline, "the cache has the old credential result");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!((accepted.credential_result, accepted.generation), (CredentialResult::Accepted, route.generation));
    assert_eq!(gateway.source.loads(), 2, "the feed named the organization one time");
    assert!(tokio::time::timeout(Duration::from_millis(500), &mut stream).await.is_err(), "the report ended the stream");

    // The same value again changes nothing, so the feed does not name the organization.
    gateway.observations.report(std::slice::from_ref(&report)).await.expect("the report");
    gateway.source.wait_for_pulls(2).await;
    assert_eq!(gateway.source.loads(), 2, "a report with the stored value gets no change number");

    // The stream still follows its route.
    host.disable(&agent).await;
    assert_eq!(end_within(Duration::from_secs(4), stream).await.0, RouteEnd::Changed);
}

#[tokio::test]
async fn when_the_agent_host_stops_the_cache_fails_closed_and_recovers() {
    let Some((_pg, db)) = own_migrated_postgres().await else { return };
    let keys = tempfile::tempdir().expect("a directory");
    let host = Host::start(&db, keys.path(), Arc::new(NoRouteEvents), any_port()).await;
    host.register().await;
    let gateway = Gateway::new(&host, settings()).await;
    let (_stop, shutdown) = watch::channel(());
    gateway.follow(shutdown).await;
    let (_, stream) = gateway.open_stream().await;
    // A pull must prove the entry, so that its time does not start at the load.
    gateway.source.wait_for_pulls(2).await;

    let addr = host.addr;
    host.stop().await;
    assert!(gateway.route().await.is_some(), "the cache serves without the agent host");
    let deadline = Instant::now() + Duration::from_secs(20);
    let failed_at = loop {
        match gateway.cache.route(ORG, LABEL).await {
            Ok(route) => assert!(route.is_some(), "the agent did not change"),
            Err(_) => break Instant::now(),
        }
        assert!(Instant::now() < deadline, "the cache never fails closed");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let (end, ended_at) = end_within(BUDGET, stream).await;
    assert_eq!(end, RouteEnd::Unavailable);
    // The time starts at the last good read of the feed, which is up to `refresh` before the stop.
    let current_at = gateway.source.last_pull.lock().expect("the lock").expect("a good pull");
    for (what, at) in [("lookup", failed_at), ("stream", ended_at)] {
        let after = at - current_at;
        // The cache took its start time a moment before the call, hence the 100 ms.
        assert!(after >= Duration::from_millis(5900) && after <= Duration::from_secs(8), "the {what} failed after {after:?}");
    }

    let _host = Host::start(&db, keys.path(), Arc::new(NoRouteEvents), addr).await;
    let deadline = Instant::now() + Duration::from_secs(3);
    while !matches!(gateway.cache.route(ORG, LABEL).await, Ok(Some(_))) {
        assert!(Instant::now() < deadline, "no lookup works 3 s after the start");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(gateway.source.loads(), 1, "one pull is sufficient, with no load of the organization");
}
