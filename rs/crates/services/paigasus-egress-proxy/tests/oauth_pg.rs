// SPDX-License-Identifier: Apache-2.0

//! OAuth refresh (SMA-921, spec §8.7) end to end: a real Postgres, the HTTPS test server as the
//! upstream host `api.test` and as the token endpoint `idp.test`, an injected resolver (every name
//! goes to the test server) and an address policy that lets 127.0.0.1 pass. A "sidecar" is one
//! `RunRegistry` with its own `RefreshService`; two sidecars share the database.

mod support;

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use chrono::Utc;
use http::{Request, StatusCode};
use http_body_util::Full;
use ipnet::IpNet;
use paigasus_egress_core::address::AddressDenial;
use paigasus_egress_core::seal::{self, SealedCredential};
use paigasus_egress_core::{ClientAuth, CredentialAad, CredentialKind, CredentialSecret, HeaderPolicy};
use paigasus_egress_proxy::bindings::{BoundCredential, RunBindings};
use paigasus_egress_proxy::config::EgressLimits;
use paigasus_egress_proxy::forward::UPSTREAM_ALPN;
use paigasus_egress_proxy::net::{AddressPolicy, IanaAddressPolicy, Resolver};
use paigasus_egress_proxy::oauth::refresh::{RefreshError, RefreshService};
use paigasus_egress_proxy::oauth::token_client::{TokenClient, TokenError};
use paigasus_egress_proxy::proxy::ProxyDeps;
use paigasus_egress_proxy::registry::{RegisterRunArgs, RunRegistry};
use paigasus_egress_proxy::store::PgEgressStore;
use paigasus_egress_proxy::upstream::client_tls;
use paigasus_logging::test_support::{LogBuffer, capture_logs_at};
use sea_orm::{ConnectionTrait as _, DatabaseBackend, DatabaseConnection, Statement, TransactionTrait as _};
use testcontainers::ContainerAsync;
use testcontainers_modules::postgres::Postgres;
use uuid::Uuid;

use support::credentials::{Plain, sealed_for};
use support::https_server::{HttpsServer, TOKEN_ERROR_DETAIL, TokenMode};
use support::sandbox_client::{self as sandbox, H1};
use support::schema::{Seed, credential_state, reseal_credential, seed_run, seed_sealed_credential, sql};
use zeroize::Zeroizing;

const NAMES: &[&str] = &["api.test", "idp.test"];
const TOKEN_URL: &str = "https://idp.test/token";
/// The refresh token of a new credential.
const REFRESH: &str = "refresh-token-original";
const CLIENT_SECRET: &str = "client-secret-value";
const ID: u128 = 100;

/// Every name goes to `default`, except the names in `names`.
struct TestResolver {
    default: SocketAddr,
    names: Mutex<HashMap<String, Vec<SocketAddr>>>,
}

#[async_trait::async_trait]
impl Resolver for TestResolver {
    async fn resolve(&self, host: &str, _port: u16) -> io::Result<Vec<SocketAddr>> {
        Ok(self.names.lock().unwrap().get(host).cloned().unwrap_or_else(|| vec![self.default]))
    }

    /// The answers carry the port of the test server.
    fn honours_answer_port(&self) -> bool {
        true
    }
}

/// The real policy, except that 127.0.0.1 passes.
struct LoopbackPolicy(IanaAddressPolicy);

impl AddressPolicy for LoopbackPolicy {
    fn check(&self, ip: IpAddr, private_allow: &[IpNet]) -> Result<(), AddressDenial> {
        if ip == IpAddr::V4(Ipv4Addr::LOCALHOST) {
            return Ok(());
        }
        self.0.check(ip, private_allow)
    }
}

struct Harness {
    _node: ContainerAsync<Postgres>,
    db: DatabaseConnection,
    seed: Seed,
    server: HttpsServer,
    resolver: Arc<TestResolver>,
    logs: LogBuffer,
    _guard: tracing::subscriber::DefaultGuard,
}

/// One sidecar: a registry with its own refresh service, and the run registered in it.
struct Sidecar {
    registry: Arc<RunRegistry>,
    refresh: Arc<RefreshService>,
    run: Uuid,
    socket: PathBuf,
    ca_pem: String,
    /// The suspension flag of the sidecar.
    suspended: Arc<AtomicBool>,
    _dir: tempfile::TempDir,
}

async fn harness() -> Option<Harness> {
    let (logs, guard) = capture_logs_at(tracing::Level::DEBUG);
    let (node, db) = support::migrated_postgres().await?;
    let seed = seed_run(&db, &[], "podA/1/0", 7, 60, "running", 7).await;
    let server = HttpsServer::start(NAMES).await;
    let resolver = Arc::new(TestResolver {
        default: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), server.port()),
        names: Mutex::new(HashMap::new()),
    });
    Some(Harness {
        _node: node,
        db,
        seed,
        server,
        resolver,
        logs,
        _guard: guard,
    })
}

fn limits() -> Arc<EgressLimits> {
    Arc::new(EgressLimits {
        allow_domains: Vec::new(),
        allowed_ports: vec![443],
        allow_private_cidrs: vec!["10.0.0.0/8".parse().unwrap()],
        deny_cidrs: Vec::new(),
        strip_headers: Vec::new(),
        max_runs: 8,
        max_connections_per_run: 64,
    })
}

/// An `OAuthRefresh` kind for `idp.test`.
fn refresh_kind(client_auth: ClientAuth) -> CredentialKind {
    CredentialKind::OAuthRefresh {
        token_url: TOKEN_URL.into(),
        client_id: "client-1".into(),
        scopes: vec!["read".into(), "write".into()],
        client_auth,
    }
}

/// An `OAuthClientCredentials` kind for `idp.test`.
fn client_credentials_kind() -> CredentialKind {
    CredentialKind::OAuthClientCredentials {
        token_url: TOKEN_URL.into(),
        client_id: "client-2".into(),
        scopes: vec!["read".into()],
        audience: Some("api://upstream".into()),
        client_auth: ClientAuth::ClientSecretPost,
    }
}

fn get(path: &str) -> Request<Full<Bytes>> {
    Request::get(path).header("host", "api.test").body(Full::new(Bytes::new())).unwrap()
}

/// `Bearer access-token-<n>`, as the test server numbers its token calls.
fn bearer_of_call(n: usize) -> String {
    format!("Bearer access-token-{n:08}")
}

impl Harness {
    /// The plaintext of an OAuth credential on `api.test:443`, with the test server's CA.
    fn plain(&self, kind: CredentialKind, secret: &str) -> Plain {
        let plain = Plain::bearer(&["api.test:443"]).kind(kind.clone()).secret(secret).ca(&self.server.ca_pem);
        match kind {
            CredentialKind::OAuthRefresh { .. } => plain.client_secret(CLIENT_SECRET),
            _ => plain,
        }
    }

    /// Seed the credential `ID` of generation 1.
    async fn oauth(&self, kind: CredentialKind, secret: &str) {
        let id = Uuid::from_u128(ID);
        let (key_id, blob) = sealed_for(&support::ring_of(9), &self.seed, id, 1, &self.plain(kind, secret).plaintext());
        seed_sealed_credential(&self.db, id, (self.seed.org, self.seed.principal), "oauth", 1, "active", &["api.test:443"], (&key_id, &blob)).await;
    }

    /// Replace the seal of `ID` as the management API does: `generation`, the new blob, and no
    /// token row.
    async fn replace(&self, generation: i64, kind: CredentialKind, secret: &str) {
        let id = Uuid::from_u128(ID);
        let (key_id, blob) = sealed_for(&support::ring_of(9), &self.seed, id, generation, &self.plain(kind, secret).plaintext());
        reseal_credential(&self.db, id, generation, &["api.test:443"], (&key_id, &blob)).await;
        sql(&self.db, "DELETE FROM credential_token").await;
    }

    /// A refresh service with a short wait for the row lock.
    fn refresh_service_with_lock_timeout(&self, lock_timeout: Duration) -> Arc<RefreshService> {
        RefreshService::with_lock_timeout(
            self.db.clone(),
            support::ring_of(9),
            limits(),
            self.resolver.clone(),
            Arc::new(LoopbackPolicy(IanaAddressPolicy::default())),
            lock_timeout,
        )
    }

    fn refresh_service(&self) -> Arc<RefreshService> {
        RefreshService::new(
            self.db.clone(),
            support::ring_of(9),
            limits(),
            self.resolver.clone(),
            Arc::new(LoopbackPolicy(IanaAddressPolicy::default())),
        )
    }

    /// A sidecar with the run registered. `hook`: the re-check calls `RefreshService::forget`, as
    /// in `main.rs`.
    async fn sidecar(&self, hook: bool) -> Sidecar {
        let refresh = self.refresh_service();
        let limits = limits();
        let suspended = Arc::new(AtomicBool::new(false));
        let dir = support::short_tempdir();
        let runs_dir = dir.path().join("runs");
        paigasus_egress_proxy::control::clear_runs_dir(&runs_dir).unwrap();
        let proxy = Arc::new(ProxyDeps {
            resolver: self.resolver.clone(),
            addresses: Arc::new(LoopbackPolicy(IanaAddressPolicy::default())),
            limits: Arc::clone(&limits),
            worker_uid: nix::unistd::getuid().as_raw(),
            policy: Arc::new(HeaderPolicy::default()),
            suspended: Arc::clone(&suspended),
            egress_tls: client_tls(Some(&self.server.ca_pem), &UPSTREAM_ALPN).unwrap(),
            refresh: Arc::clone(&refresh),
        });
        let mut deps = support::test_deps(Arc::new(PgEgressStore::new(self.db.clone())), runs_dir);
        deps.limits = limits;
        deps.suspended = Arc::clone(&suspended);
        deps.proxy = proxy;
        if hook {
            let r = Arc::clone(&refresh);
            deps.on_generation_change.push(Box::new(move |id| r.forget(id)));
        }
        let registry = RunRegistry::new(deps);
        let reply = registry
            .register(RegisterRunArgs {
                run_id: self.seed.run,
                inbox_id: self.seed.inbox,
                lease_token: 7,
                deadline: Utc::now() + chrono::Duration::minutes(10),
            })
            .await
            .expect("registered");
        Sidecar {
            registry,
            refresh,
            run: self.seed.run,
            socket: PathBuf::from(reply.socket_path),
            ca_pem: reply.ca_pem,
            suspended,
            _dir: dir,
        }
    }

    async fn one(&self, sql_text: &str) -> Option<sea_orm::QueryResult> {
        self.db
            .query_one_raw(Statement::from_sql_and_values(DatabaseBackend::Postgres, sql_text, [Uuid::from_u128(ID).into()]))
            .await
            .expect("query")
    }

    /// The credential seal of `ID`, opened under `generation`.
    async fn opened(&self, generation: i64) -> SealedCredential {
        let row = self.one("SELECT sealed FROM credential WHERE id = $1").await.expect("row");
        let blob: Vec<u8> = row.try_get("", "sealed").unwrap();
        let aad = CredentialAad {
            id: Uuid::from_u128(ID),
            org: self.seed.org,
            principal: self.seed.principal,
            generation,
        };
        SealedCredential::from_plaintext(&seal::open(&support::ring_of(9), &aad.encode(), &blob).expect("opens")).expect("parses")
    }

    async fn generation(&self) -> i64 {
        self.one("SELECT generation FROM credential WHERE id = $1").await.expect("row").try_get("", "generation").unwrap()
    }

    /// The generation and the `last_error` of the token row.
    async fn token_row(&self) -> Option<(i64, Option<String>)> {
        let row = self.one("SELECT generation, last_error FROM credential_token WHERE credential_id = $1").await?;
        Some((row.try_get("", "generation").unwrap(), row.try_get("", "last_error").unwrap()))
    }

    /// The requests to `path` that the test server got.
    fn requests_to(&self, path: &str) -> Vec<support::https_server::Recorded> {
        self.server.requests().into_iter().filter(|r| r.path == path).collect()
    }

    /// Wait up to 5 s for `token_calls() == n`.
    async fn wait_for_token_calls(&self, n: usize) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.server.token_calls() != n && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(self.server.token_calls(), n, "token calls");
    }
}

impl Sidecar {
    /// The bound credential of the run at this moment.
    fn credential(&self) -> Arc<BoundCredential> {
        let entry = self.registry.get(self.run).expect("the run");
        Arc::clone(entry.current_bindings().usable.first().expect("a usable credential"))
    }

    /// `GET path` on `api.test` in a new tunnel; the status.
    async fn get(&self, path: &str) -> StatusCode {
        let tls = sandbox::tunnel(&self.socket, &self.ca_pem, "api.test:443", "api.test", H1).await;
        let (response, _) = sandbox::send_h1(&mut sandbox::h1(tls).await, get(path)).await;
        response.status()
    }
}

#[tokio::test]
async fn refresh_with_rotation_makes_one_call_for_ten_requests_on_two_sidecars() {
    let Some(h) = harness().await else { return };
    h.oauth(refresh_kind(ClientAuth::ClientSecretBasic), REFRESH).await;
    // The call is slow, so every request waits for it.
    h.server.set_token_mode(TokenMode::Slow(Duration::from_millis(500)));
    h.server.require_header("authorization", &bearer_of_call(1));
    let a = Arc::new(h.sidecar(true).await);
    let b = Arc::new(h.sidecar(true).await);
    let mut tasks = Vec::new();
    for sidecar in [&a, &b] {
        for _ in 0..5 {
            let s = Arc::clone(sidecar);
            tasks.push(tokio::spawn(async move { s.get("/whoami").await }));
        }
    }
    for task in tasks {
        assert_eq!(task.await.unwrap(), StatusCode::OK, "every request injects the one new token");
    }
    assert_eq!(h.server.token_calls(), 1);
    assert_eq!(h.generation().await, 2, "the rotation moves the generation to G + 1");
    assert_eq!(h.token_row().await, Some((2, None)));

    // The new seal opens under generation 2 and holds the new refresh token and the old client secret.
    let row = h.one("SELECT sealed FROM credential WHERE id = $1").await.unwrap();
    let blob: Vec<u8> = row.try_get("", "sealed").unwrap();
    let aad = CredentialAad {
        id: Uuid::from_u128(ID),
        org: h.seed.org,
        principal: h.seed.principal,
        generation: 2,
    };
    let opened = SealedCredential::from_plaintext(&seal::open(&support::ring_of(9), &aad.encode(), &blob).expect("opens")).expect("parses");
    assert_eq!(opened.secret.value.as_slice(), b"refresh-token-00000001");
    assert_eq!(opened.secret.client_secret.as_deref().map(Vec::as_slice), Some(CLIENT_SECRET.as_bytes()));
    assert_eq!(opened.kind, refresh_kind(ClientAuth::ClientSecretBasic));

    // The call used the sealed refresh token.
    let call = &h.requests_to("/token")[0];
    let body = String::from_utf8(call.body.to_vec()).unwrap();
    assert!(body.contains("grant_type=refresh_token") && body.contains(&format!("refresh_token={REFRESH}")), "{body}");
    assert!(call.headers.get("authorization").unwrap().to_str().unwrap().starts_with("Basic "));
}

#[tokio::test]
async fn after_a_rotation_a_second_sidecar_uses_the_stored_token() {
    let Some(h) = harness().await else { return };
    h.oauth(refresh_kind(ClientAuth::ClientSecretBasic), REFRESH).await;
    h.server.require_header("authorization", &bearer_of_call(1));
    let a = h.sidecar(true).await;
    assert_eq!(a.get("/whoami").await, StatusCode::OK);
    assert_eq!(h.server.token_calls(), 1);
    let b = h.sidecar(true).await;
    assert_eq!(b.get("/whoami").await, StatusCode::OK, "sidecar B injects the stored token");
    assert_eq!(h.server.token_calls(), 1, "sidecar B made no token call");
}

#[tokio::test]
async fn client_credentials_never_change_the_generation() {
    let Some(h) = harness().await else { return };
    // For client credentials the sealed `value` is the client secret.
    h.oauth(client_credentials_kind(), CLIENT_SECRET).await;
    h.server.require_header("authorization", &bearer_of_call(1));
    let a = h.sidecar(true).await;
    // The test server sends a refresh token on every answer; it is ignored here.
    assert_eq!(a.get("/whoami").await, StatusCode::OK);
    assert_eq!(h.generation().await, 1);
    assert_eq!(h.token_row().await, Some((1, None)));
    let call = &h.requests_to("/token")[0];
    let body = String::from_utf8(call.body.to_vec()).unwrap();
    for part in [
        "grant_type=client_credentials",
        "client_id=client-2",
        &format!("client_secret={CLIENT_SECRET}"),
        "scope=read",
        "audience=api%3A%2F%2Fupstream",
    ] {
        assert!(body.contains(part), "{part} in {body}");
    }
    assert!(call.headers.get("authorization").is_none(), "client_secret_post sends no Authorization");
}

#[tokio::test]
async fn invalid_grant_sets_needs_reauthorization() {
    let Some(h) = harness().await else { return };
    h.oauth(refresh_kind(ClientAuth::ClientSecretBasic), REFRESH).await;
    h.server.set_token_mode(TokenMode::InvalidGrant);
    let a = h.sidecar(true).await;
    assert_eq!(a.get("/whoami").await, StatusCode::FORBIDDEN);
    assert_eq!(credential_state(&h.db, ID).await, ("needs_reauthorization".to_owned(), "paigasus-egress-proxy".to_owned()));
    // The row is no longer active: the next request makes no call.
    assert_eq!(a.get("/whoami").await, StatusCode::FORBIDDEN);
    assert_eq!(h.server.token_calls(), 1);
    assert!(h.requests_to("/whoami").is_empty());
}

#[tokio::test]
async fn an_error_sets_last_error_and_a_30_second_back_off() {
    let Some(h) = harness().await else { return };
    h.oauth(refresh_kind(ClientAuth::ClientSecretBasic), REFRESH).await;
    // A first good refresh makes the token row (spec delta 5). Its 30 s life is under the 60 s
    // margin, so the next request refreshes.
    h.server.set_token_expires_in(Some(30));
    let a = h.sidecar(true).await;
    assert_eq!(a.get("/whoami").await, StatusCode::OK);
    h.server.set_token_mode(TokenMode::ServerError);
    assert_eq!(a.get("/whoami").await, StatusCode::BAD_GATEWAY);
    assert_eq!(h.server.token_calls(), 2);
    let (_, last_error) = h.token_row().await.expect("the token row");
    assert_eq!(last_error.as_deref(), Some("token_endpoint_status"), "a fixed code, never the body");
    // Inside the back-off: no call, 502.
    assert_eq!(a.get("/whoami").await, StatusCode::BAD_GATEWAY);
    assert_eq!(h.server.token_calls(), 2);
    assert!(h.logs.text().contains("refresh_failed"));
    assert!(!h.logs.text().contains(TOKEN_ERROR_DETAIL), "no log line holds the answer body");
}

#[tokio::test]
async fn replace_credential_secret_removes_the_cached_token() {
    // With and without the hook: the cache keys on (id, generation), not on the hook alone.
    for hook in [true, false] {
        let Some(h) = harness().await else { return };
        h.oauth(refresh_kind(ClientAuth::ClientSecretBasic), REFRESH).await;
        let a = h.sidecar(hook).await;
        assert_eq!(a.get("/whoami").await, StatusCode::OK);
        assert_eq!(h.server.token_calls(), 1);
        // The rotation made generation 2; the API replaces the secret with generation 3.
        h.replace(3, refresh_kind(ClientAuth::ClientSecretBasic), "refresh-token-replaced").await;
        a.registry.recheck_all().await;
        assert_eq!(a.credential().generation, 3);
        assert_eq!(a.get("/whoami").await, StatusCode::OK);
        assert_eq!(h.server.token_calls(), 2, "hook {hook}: the next request calls the token endpoint");
        let body = String::from_utf8(h.requests_to("/token")[1].body.to_vec()).unwrap();
        assert!(body.contains("refresh_token=refresh-token-replaced"), "hook {hook}: {body}");
    }
}

#[tokio::test]
async fn a_stored_access_token_opens_after_the_database_round_trip() {
    let Some(h) = harness().await else { return };
    h.oauth(refresh_kind(ClientAuth::ClientSecretBasic), REFRESH).await;
    let a = h.sidecar(true).await;
    let cred = a.credential();
    let (_, first) = a.refresh.access_token(&cred).await.expect("a token");
    // A new service has no memory: it must open the stored seal, whose AAD holds `expires_at`.
    let fresh = h.refresh_service();
    let (_, second) = fresh.access_token(&cred).await.expect("the stored token");
    assert_eq!(h.server.token_calls(), 1, "the stored token opened");
    assert_eq!(first, second);
}

#[tokio::test]
async fn a_token_with_a_short_lifetime_serves_the_waiting_requests() {
    let Some(h) = harness().await else { return };
    h.oauth(refresh_kind(ClientAuth::ClientSecretBasic), REFRESH).await;
    h.server.set_token_expires_in(Some(30));
    // The token answer waits for the gate, so no waiter can come after the refresh has ended.
    let gate = h.server.gate_token();
    let a = h.sidecar(true).await;
    let cred = a.credential();
    let mut tasks = Vec::new();
    for _ in 0..5 {
        let (r, c) = (Arc::clone(&a.refresh), Arc::clone(&cred));
        tasks.push(tokio::spawn(async move { r.access_token(&c).await }));
    }
    // The runtime of this test has one thread. The call to the token endpoint needs it, so each
    // caller has run up to its wait for the credential lock when the call starts. The yields
    // give the callers behind the first one their turn before the answer is released.
    wait_for_token_call_start(&h, 1).await;
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    gate.notify_one();
    let mut stamps = Vec::new();
    for task in tasks {
        let (_, stamp) = task.await.unwrap().expect("every waiter gets a token");
        stamps.push(stamp);
    }
    assert_eq!(h.server.token_calls(), 1, "one call for the burst");
    assert!(stamps.windows(2).all(|w| w[0] == w[1]), "the waiters use the token of the refresh they waited for");
    // The next request refreshes again: 30 s is under the 60 s margin. The gate lets it through.
    gate.notify_one();
    a.refresh.access_token(&cred).await.expect("a token");
    assert_eq!(h.server.token_calls(), 2);
}

#[tokio::test]
async fn a_token_that_is_expired_when_it_arrives_is_not_returned() {
    let Some(h) = harness().await else { return };
    h.oauth(refresh_kind(ClientAuth::ClientSecretBasic), REFRESH).await;
    h.server.set_token_expires_in(Some(30));
    let a = h.sidecar(true).await;
    let cred = a.credential();
    // The control: a token with a life of 30 s is returned.
    a.refresh.access_token(&cred).await.expect("a live token");
    // A new service has no memory, and the stored token is under the margin.
    h.server.set_token_expires_in(Some(0));
    let b = h.refresh_service();
    let cred = a.credential();
    let got = b.access_token(&cred).await;
    assert_eq!(got.err(), Some(RefreshError::Failed), "a dead token is not injected");
    assert_eq!(h.server.token_calls(), 2);
    // The back-off holds: no second call at once.
    assert_eq!(b.access_token(&cred).await.err(), Some(RefreshError::Failed));
    assert_eq!(h.server.token_calls(), 2);
}

#[tokio::test]
async fn a_401_refresh_reuses_a_live_replacement_under_the_margin() {
    let Some(h) = harness().await else { return };
    h.oauth(refresh_kind(ClientAuth::ClientSecretBasic), REFRESH).await;
    h.server.set_token_expires_in(Some(30));
    let a = h.sidecar(true).await;
    let cred = a.credential();
    // Another sidecar already replaced the refused token with one that has 30 s left.
    let (_, replacement) = a.refresh.access_token(&cred).await.expect("a token");
    assert_eq!(h.server.token_calls(), 1);
    // This sidecar has no memory. Its request used an older token and got a 401. The test
    // runtime has one thread, so the background refresh reports to this recorder.
    let recorder = metrics_util::debugging::DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _local = metrics::set_default_local_recorder(&recorder);
    let b = h.refresh_service();
    let refused = paigasus_egress_core::TokenStamp {
        refreshed_at: replacement.refreshed_at - chrono::Duration::minutes(10),
    };
    b.on_unauthorized(Arc::clone(&cred), refused, true);
    // Wait for the outcome of the background refresh: it ends as `reused`, with no endpoint call.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut seen_outcomes = Vec::new();
    while !seen_outcomes.iter().any(|o: &(String, u64)| o.1 > 0) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
        seen_outcomes = snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .filter_map(|(key, _, _, value)| {
                let key = key.key();
                let outcome = key.labels().find(|l| l.key() == "outcome")?.value().to_owned();
                match value {
                    metrics_util::debugging::DebugValue::Counter(n) if key.name() == paigasus_observability::names::AGENT_HOST_EGRESS_REFRESHES_TOTAL => Some((outcome, n)),
                    _ => None,
                }
            })
            .collect();
    }
    assert_eq!(seen_outcomes, vec![("reused".to_owned(), 1)], "the refresh ended as a reuse");
    assert_eq!(h.server.token_calls(), 1, "the live replacement is reused, not fetched again");
    // The control: when the stored token is the refused one, the endpoint is called.
    b.on_unauthorized(Arc::clone(&cred), replacement, true);
    h.wait_for_token_calls(2).await;
}

#[tokio::test]
async fn a_401_with_a_young_token_does_not_refresh() {
    let Some(h) = harness().await else { return };
    h.oauth(refresh_kind(ClientAuth::ClientSecretBasic), REFRESH).await;
    h.server.require_header("authorization", "Bearer not-the-token");
    let a = h.sidecar(true).await;
    assert_eq!(a.get("/whoami").await, StatusCode::UNAUTHORIZED);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(h.server.token_calls(), 1, "a token younger than 60 s with no invalid_token is kept");
    assert_eq!(h.requests_to("/whoami").len(), 1);
}

#[tokio::test]
async fn a_401_of_the_age_rule_keeps_the_old_token_until_a_new_token_arrives() {
    let Some(h) = harness().await else { return };
    h.oauth(refresh_kind(ClientAuth::ClientSecretBasic), REFRESH).await;
    let a = h.sidecar(true).await;
    let cred = a.credential();
    a.refresh.access_token(&cred).await.expect("a token");
    // The stored token is two minutes old, so a 401 without `invalid_token` refreshes it.
    sql(&h.db, "UPDATE credential_token SET refreshed_at = refreshed_at - interval '2 minutes'").await;
    let b = h.refresh_service();
    let (_, old) = b.access_token(&cred).await.expect("the stored token");
    assert_eq!(h.server.token_calls(), 1, "the fresh row is reused");
    // The refresh after the 401 fails.
    h.server.set_token_mode(TokenMode::ServerError);
    b.on_unauthorized(Arc::clone(&cred), old, false);
    h.wait_for_token_calls(2).await;
    // The background refresh holds the credential lock until it ends, so this call waits for it.
    let (_, kept) = b.access_token(&cred).await.expect("the old token still serves");
    assert_eq!(kept, old, "a failed refresh does not remove the old token");
    assert_eq!(h.server.token_calls(), 2, "the back-off holds");
    let row = h
        .one("SELECT refreshed_at, expires_at > clock_timestamp() AS live FROM credential_token WHERE credential_id = $1")
        .await
        .expect("the token row");
    assert_eq!(row.try_get::<chrono::DateTime<Utc>>("", "refreshed_at").unwrap(), old.refreshed_at);
    assert!(row.try_get::<bool>("", "live").unwrap(), "the row of the old token does not expire");
    // Another sidecar still uses the row.
    let (_, other) = h.refresh_service().access_token(&cred).await.expect("the stored token");
    assert_eq!(other, old);
    // The control: when the refresh succeeds, the new token replaces the old one.
    h.server.set_token_mode(TokenMode::Rotate);
    let c = h.refresh_service();
    c.on_unauthorized(Arc::clone(&cred), old, false);
    h.wait_for_token_calls(3).await;
    let (_, new) = c.access_token(&cred).await.expect("the new token");
    assert_ne!(new, old, "the new token serves once it arrives");
}

#[tokio::test]
async fn a_401_with_invalid_token_refreshes_once_without_replay() {
    let Some(h) = harness().await else { return };
    h.oauth(refresh_kind(ClientAuth::ClientSecretBasic), REFRESH).await;
    h.server.require_header("authorization", "Bearer not-the-token");
    h.server.set_unauthorized_challenge(Some(r#"Bearer realm="api", error="invalid_token", error_description="expired""#));
    // All three requests reach the upstream with token 1 before any 401 goes out, so the first
    // 401 cannot start a refresh before the third request picks its token.
    h.server.hold_unauthorized_until(3);
    let a = Arc::new(h.sidecar(true).await);
    // Three requests with the first token, each refused.
    let mut tasks = Vec::new();
    for _ in 0..3 {
        let s = Arc::clone(&a);
        tasks.push(tokio::spawn(async move { s.get("/whoami").await }));
    }
    for task in tasks {
        assert_eq!(task.await.unwrap(), StatusCode::UNAUTHORIZED, "the 401 goes back to the agent");
    }
    h.wait_for_token_calls(2).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(h.server.token_calls(), 2, "one refresh for the three 401s of one token");
    assert_eq!(h.requests_to("/whoami").len(), 3, "no request was replayed");
    // The next request uses the new token.
    h.server.require_header("authorization", &bearer_of_call(2));
    assert_eq!(a.get("/whoami").await, StatusCode::OK);
}

#[tokio::test]
async fn a_refused_token_is_not_used_again_when_the_refresh_fails() {
    let Some(h) = harness().await else { return };
    h.oauth(refresh_kind(ClientAuth::ClientSecretBasic), REFRESH).await;
    h.server.require_header("authorization", "Bearer not-the-token");
    h.server.set_unauthorized_challenge(Some(r#"Bearer realm="api", error="invalid_token""#));
    let a = h.sidecar(true).await;
    let cred = a.credential();
    // Token 1 has a long life. Then the token endpoint fails.
    let (_, first) = a.refresh.access_token(&cred).await.expect("a token");
    h.server.set_token_mode(TokenMode::ServerError);
    // The upstream refuses token 1. The refresh after the 401 fails: back-off.
    assert_eq!(a.get("/whoami").await, StatusCode::UNAUTHORIZED);
    h.wait_for_token_calls(2).await;
    // In memory: the refused token is gone, so the request waits for the back-off (502) and does
    // not send token 1 again.
    assert_eq!(a.get("/whoami").await, StatusCode::BAD_GATEWAY);
    assert_eq!(h.requests_to("/whoami").len(), 1, "the refused token is not sent again");
    // In the store: another sidecar does not reuse the refused row. It calls the endpoint.
    let b = h.refresh_service();
    assert_eq!(b.access_token(&cred).await.err(), Some(RefreshError::Failed), "the refused token is not reused");
    h.wait_for_token_calls(3).await;
    let row = h
        .one("SELECT refreshed_at, expires_at <= clock_timestamp() AS expired FROM credential_token WHERE credential_id = $1")
        .await
        .expect("the token row");
    let refreshed_at: chrono::DateTime<Utc> = row.try_get("", "refreshed_at").unwrap();
    assert_eq!(refreshed_at, first.refreshed_at, "the row of the refused token stays, expired");
    assert!(row.try_get::<bool>("", "expired").unwrap());
    // A replacement is used again: the endpoint answers, and the new token serves.
    h.server.set_token_mode(TokenMode::Rotate);
    let c = h.refresh_service();
    let (_, replacement) = c.access_token(&cred).await.expect("a new token");
    assert_ne!(replacement, first);
}

#[tokio::test]
async fn a_refused_token_stays_barred_in_memory_when_the_store_cannot_mark_it() {
    let Some(h) = harness().await else { return };
    h.oauth(refresh_kind(ClientAuth::ClientSecretBasic), REFRESH).await;
    // Every UPDATE of a token row fails, so the mark of the refused token fails.
    for sql in [
        "CREATE FUNCTION refuse_token_update() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'no update'; END $$",
        "CREATE TRIGGER refuse_token_update BEFORE UPDATE ON credential_token FOR EACH ROW EXECUTE FUNCTION refuse_token_update()",
    ] {
        h.db.execute_raw(Statement::from_string(DatabaseBackend::Postgres, sql)).await.expect("trigger");
    }
    h.server.require_header("authorization", "Bearer not-the-token");
    h.server.set_unauthorized_challenge(Some(r#"Bearer realm="api", error="invalid_token""#));
    let a = h.sidecar(true).await;
    let cred = a.credential();
    let (_, first) = a.refresh.access_token(&cred).await.expect("a token");
    h.server.set_token_mode(TokenMode::ServerError);
    assert_eq!(a.get("/whoami").await, StatusCode::UNAUTHORIZED);
    h.wait_for_token_calls(2).await;
    // The mark failed: the row of token 1 is still live.
    let row = h
        .one("SELECT expires_at > clock_timestamp() AS live FROM credential_token WHERE credential_id = $1")
        .await
        .expect("the token row");
    assert!(row.try_get::<bool>("", "live").unwrap(), "the mark did not apply");
    // After the back-off, this process must not read token 1 back as a good token.
    tokio::time::sleep(paigasus_egress_proxy::oauth::refresh::BACKOFF + Duration::from_secs(1)).await;
    let result = a.refresh.access_token(&cred).await;
    assert_eq!(result.err(), Some(RefreshError::Failed), "the refused token is not reused");
    h.wait_for_token_calls(3).await;
    let row = h.one("SELECT refreshed_at FROM credential_token WHERE credential_id = $1").await.expect("the token row");
    assert_eq!(row.try_get::<chrono::DateTime<Utc>>("", "refreshed_at").unwrap(), first.refreshed_at);
}

/// Log each write of a refusal mark (an UPDATE of a token row that changes neither the token, nor
/// `refreshed_at`, nor `last_error`) in `mark_log`, and make it take `sleep_secs`.
async fn log_the_marks(db: &DatabaseConnection, sleep_secs: f64) {
    let function = format!(
        "CREATE FUNCTION log_mark() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
         IF NEW.refreshed_at = OLD.refreshed_at AND NEW.sealed = OLD.sealed AND NEW.last_error IS NOT DISTINCT FROM OLD.last_error THEN \
         INSERT INTO mark_log DEFAULT VALUES; PERFORM pg_sleep({sleep_secs}); END IF; RETURN NEW; END $$"
    );
    for sql in [
        "CREATE TABLE mark_log (at timestamptz NOT NULL DEFAULT clock_timestamp())",
        &function,
        "CREATE TRIGGER log_mark BEFORE UPDATE ON credential_token FOR EACH ROW EXECUTE FUNCTION log_mark()",
    ] {
        db.execute_raw(Statement::from_string(DatabaseBackend::Postgres, sql)).await.expect("trigger");
    }
}

async fn marks(db: &DatabaseConnection) -> i64 {
    count(db, "SELECT count(*) AS n FROM mark_log").await
}

/// The marks that sleep in the trigger now. A mark in flight has not committed its log row yet.
async fn marks_in_flight(db: &DatabaseConnection) -> i64 {
    count(db, "SELECT count(*) AS n FROM pg_stat_activity WHERE wait_event = 'PgSleep'").await
}

async fn count(db: &DatabaseConnection, sql_text: &str) -> i64 {
    let row = db.query_one_raw(Statement::from_string(DatabaseBackend::Postgres, sql_text)).await.expect("query").expect("a row");
    row.try_get("", "n").unwrap()
}

#[tokio::test]
async fn queued_401s_of_one_refused_token_write_the_mark_once() {
    let Some(h) = harness().await else { return };
    h.oauth(refresh_kind(ClientAuth::ClientSecretBasic), REFRESH).await;
    log_the_marks(&h.db, 0.0).await;
    let a = h.sidecar(true).await;
    let cred = a.credential();
    let (_, first) = a.refresh.access_token(&cred).await.expect("a token");
    h.server.set_token_mode(TokenMode::ServerError);
    // Three requests with token 1 got a 401 with `invalid_token`.
    for _ in 0..3 {
        a.refresh.on_unauthorized(Arc::clone(&cred), first, true);
    }
    h.wait_for_token_calls(2).await;
    // The tasks of the three 401s end at once: the back-off stops the second and the third.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(h.server.token_calls(), 2, "one refresh for the three 401s");
    assert_eq!(marks(&h.db).await, 1, "only the first 401 of the token writes the mark");
}

#[tokio::test]
async fn a_slow_refusal_mark_does_not_hold_the_credential_lock() {
    let Some(h) = harness().await else { return };
    h.oauth(refresh_kind(ClientAuth::ClientSecretBasic), REFRESH).await;
    log_the_marks(&h.db, 5.0).await;
    // Token 1 is under the margin, so the next request refreshes, and that refresh fails.
    h.server.set_token_expires_in(Some(30));
    let a = h.sidecar(true).await;
    let cred = a.credential();
    let (_, first) = a.refresh.access_token(&cred).await.expect("a token");
    h.server.set_token_mode(TokenMode::ServerError);
    let b = h.refresh_service();
    assert_eq!(b.access_token(&cred).await.err(), Some(RefreshError::Failed));
    assert_eq!(h.server.token_calls(), 2);
    // In the back-off, the upstream refuses token 1. The mark of the refusal takes 5 s.
    b.on_unauthorized(Arc::clone(&cred), first, true);
    let deadline = Instant::now() + Duration::from_secs(5);
    while marks_in_flight(&h.db).await == 0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(marks_in_flight(&h.db).await, 1, "the mark is in flight");
    // A token request gets the answer of the back-off at once. It does not wait for the mark.
    let started = Instant::now();
    assert_eq!(b.access_token(&cred).await.err(), Some(RefreshError::Failed));
    let took = started.elapsed();
    assert!(took < Duration::from_secs(2), "the token request waited for the mark: {took:?}");
    assert_eq!(h.server.token_calls(), 2, "the back-off holds");
}

#[tokio::test]
async fn a_refused_stamp_of_unknown_expiry_stays_until_its_row_expires() {
    let Some(h) = harness().await else { return };
    h.oauth(refresh_kind(ClientAuth::ClientSecretBasic), REFRESH).await;
    // Every UPDATE of a token row fails, so the mark of the refused token fails.
    for sql in [
        "CREATE FUNCTION refuse_token_update() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'no update'; END $$",
        "CREATE TRIGGER refuse_token_update BEFORE UPDATE ON credential_token FOR EACH ROW EXECUTE FUNCTION refuse_token_update()",
    ] {
        h.db.execute_raw(Statement::from_string(DatabaseBackend::Postgres, sql)).await.expect("trigger");
    }
    // Token 1 lives two hours: longer than the fallback deadline of a stamp (one hour).
    h.server.set_token_expires_in(Some(7200));
    let a = h.sidecar(true).await;
    let cred = a.credential();
    let (_, first) = a.refresh.access_token(&cred).await.expect("a token");
    h.server.set_token_mode(TokenMode::ServerError);
    // A sidecar with no memory of token 1 gets the refusal: it does not know the expiry.
    let b = h.refresh_service();
    b.on_unauthorized(Arc::clone(&cred), first, true);
    h.wait_for_token_calls(2).await;
    // This call waits for the background refresh, then gets the back-off.
    assert_eq!(b.access_token(&cred).await.err(), Some(RefreshError::Failed));
    let deadlines = b.refused_deadlines(cred.id);
    assert_eq!(deadlines.len(), 1);
    let (stamp, until) = deadlines[0];
    assert_eq!(stamp, first);
    let row = h.one("SELECT expires_at FROM credential_token WHERE credential_id = $1").await.expect("the token row");
    let expires_at: chrono::DateTime<Utc> = row.try_get("", "expires_at").unwrap();
    assert!(expires_at > Utc::now() + chrono::Duration::minutes(90), "the mark failed: the row is live");
    assert!(until >= expires_at, "the stamp stays until the row expires: {until} < {expires_at}");
}

/// The setup of a refusal that no refresh reads: token 1 is under the margin, a refresh of a
/// sidecar with no memory fails, and the back-off then stops the refresh after the 401. With
/// `fail_marks`, every UPDATE of a token row fails, so the mark of the refusal fails too.
async fn a_refusal_in_the_back_off(h: &Harness, fail_marks: bool) -> (Arc<RefreshService>, Arc<BoundCredential>, paigasus_egress_core::TokenStamp) {
    h.oauth(refresh_kind(ClientAuth::ClientSecretBasic), REFRESH).await;
    h.server.set_token_expires_in(Some(30));
    let a = h.sidecar(true).await;
    let cred = a.credential();
    let (_, first) = a.refresh.access_token(&cred).await.expect("a token");
    h.server.set_token_mode(TokenMode::ServerError);
    let b = h.refresh_service();
    assert_eq!(b.access_token(&cred).await.err(), Some(RefreshError::Failed));
    if fail_marks {
        for sql in [
            "CREATE FUNCTION refuse_token_update() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'no update'; END $$",
            "CREATE TRIGGER refuse_token_update BEFORE UPDATE ON credential_token FOR EACH ROW EXECUTE FUNCTION refuse_token_update()",
        ] {
            h.db.execute_raw(Statement::from_string(DatabaseBackend::Postgres, sql)).await.expect("trigger");
        }
    }
    // The refusal reaches a sidecar that holds no token 1 in memory: it does not know the expiry.
    b.on_unauthorized(Arc::clone(&cred), first, true);
    let deadline = Instant::now() + Duration::from_secs(5);
    while b.refused_deadlines(cred.id).is_empty() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(b.refused_deadlines(cred.id).len(), 1, "token 1 is barred");
    (b, cred, first)
}

#[tokio::test]
async fn a_refusal_whose_mark_fails_stays_unresolved_in_the_back_off() {
    let Some(h) = harness().await else { return };
    let (b, cred, first) = a_refusal_in_the_back_off(&h, true).await;
    // The back-off holds, so no refresh reads the row.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(h.server.token_calls(), 2, "the back-off stops the refresh after the 401");
    assert_eq!(b.unresolved_refusals(cred.id), vec![first], "no expiry, no mark, no read: unresolved");
}

#[tokio::test]
async fn a_refusal_whose_mark_applies_is_resolved() {
    let Some(h) = harness().await else { return };
    let (b, cred, _) = a_refusal_in_the_back_off(&h, false).await;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !b.unresolved_refusals(cred.id).is_empty() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(b.unresolved_refusals(cred.id).is_empty(), "the applied mark resolves the stamp");
    assert_eq!(h.server.token_calls(), 2, "the back-off stops the refresh after the 401");
}

/// Wait up to 10 s until a backend of the database waits for a row lock.
async fn wait_for_a_lock_waiter(db: &DatabaseConnection) {
    let deadline = Instant::now() + Duration::from_secs(10);
    let waiters = || count(db, "SELECT count(*) AS n FROM pg_stat_activity WHERE wait_event_type = 'Lock'");
    while waiters().await == 0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(waiters().await > 0, "a refresh waits for the row lock");
}

#[tokio::test]
async fn a_refresh_does_not_give_out_a_token_that_was_refused_during_the_refresh() {
    let Some(h) = harness().await else { return };
    h.oauth(refresh_kind(ClientAuth::ClientSecretBasic), REFRESH).await;
    let a = h.sidecar(true).await;
    let cred = a.credential();
    // Token 1 is stored with a long life.
    let (_, first) = a.refresh.access_token(&cred).await.expect("a token");
    // Every UPDATE of a token row fails, so the mark of the refusal fails.
    for sql in [
        "CREATE FUNCTION refuse_token_update() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'no update'; END $$",
        "CREATE TRIGGER refuse_token_update BEFORE UPDATE ON credential_token FOR EACH ROW EXECUTE FUNCTION refuse_token_update()",
    ] {
        h.db.execute_raw(Statement::from_string(DatabaseBackend::Postgres, sql)).await.expect("trigger");
    }
    h.server.set_token_mode(TokenMode::ServerError);
    // Another transaction holds the credential row lock.
    let holder = h.db.begin().await.expect("begin");
    holder
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT id FROM credential WHERE id = $1 FOR UPDATE",
            [cred.id.into()],
        ))
        .await
        .expect("lock");
    // A refresh of a sidecar with no memory takes its snapshot of the refused stamps (none), then
    // waits for the row lock.
    let b = h.refresh_service_with_lock_timeout(Duration::from_secs(30));
    let refresh = tokio::spawn({
        let (b, cred) = (Arc::clone(&b), Arc::clone(&cred));
        async move { b.access_token(&cred).await }
    });
    wait_for_a_lock_waiter(&h.db).await;
    // The re-check drops the state of the credential, and then the upstream refuses token 1. The
    // 401 takes a new state, so it does not wait for the refresh in flight.
    b.forget(cred.id);
    b.on_unauthorized(Arc::clone(&cred), first, true);
    let deadline = Instant::now() + Duration::from_secs(5);
    while b.refused_deadlines(cred.id).is_empty() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(b.refused_deadlines(cred.id).len(), 1, "token 1 is barred");
    // The refresh gets the lock and reads the live row of token 1.
    holder.commit().await.expect("commit");
    let result = tokio::time::timeout(Duration::from_secs(20), refresh).await.expect("the refresh ends").unwrap();
    assert_eq!(result.err(), Some(RefreshError::Failed), "the refused token is not given out");
    assert_eq!(b.refused_deadlines(cred.id).len(), 1, "the stamp stays barred");
}

#[tokio::test]
async fn the_token_call_times_out_after_10_seconds() {
    let Some(h) = harness().await else { return };
    h.oauth(refresh_kind(ClientAuth::ClientSecretBasic), REFRESH).await;
    h.server.set_token_mode(TokenMode::Slow(Duration::from_secs(30)));
    let a = h.sidecar(true).await;
    let started = Instant::now();
    let result = a.refresh.access_token(&a.credential()).await;
    let took = started.elapsed();
    assert!(matches!(result, Err(RefreshError::Failed)), "{result:?}");
    assert!(took >= Duration::from_secs(9) && took < Duration::from_secs(12), "{took:?}");
}

#[tokio::test]
async fn the_token_endpoint_address_is_checked() {
    let Some(h) = harness().await else { return };
    h.resolver.names.lock().unwrap().insert("idp.test".into(), vec![SocketAddr::new("10.0.0.1".parse().unwrap(), 443)]);
    let plain = h.plain(refresh_kind(ClientAuth::ClientSecretBasic), REFRESH);
    // The real policy, and no private range on the credential.
    let client = TokenClient::new(&plain.kind, &plain.binding, h.resolver.clone(), Arc::new(IanaAddressPolicy::default())).expect("a client");
    let secret = paigasus_egress_core::CredentialSecret {
        value: zeroize::Zeroizing::new(REFRESH.as_bytes().to_vec()),
        client_secret: None,
    };
    let result = client.request(&plain.kind, &secret).await.map_err(|f| f.error);
    assert!(matches!(result, Err(TokenError::AddressDenied)), "{result:?}");
    assert_eq!(result.unwrap_err().code(), "address_denied");
    assert_eq!(h.server.accepts(), 0, "no connect");
}

#[tokio::test]
async fn a_long_token_call_holds_the_row_lock_for_less_than_the_idle_timeout() {
    let Some(h) = harness().await else { return };
    h.oauth(refresh_kind(ClientAuth::ClientSecretBasic), REFRESH).await;
    h.server.set_token_mode(TokenMode::Slow(Duration::from_secs(3)));
    let a = h.sidecar(true).await;
    let (refresh, cred) = (Arc::clone(&a.refresh), a.credential());
    let started = Instant::now();
    let call = tokio::spawn(async move { refresh.access_token(&cred).await });
    // The probe runs while the token endpoint holds its answer, not after a fixed sleep.
    wait_for_token_call_start(&h, 1).await;
    let nowait = "SELECT id FROM credential WHERE id = $1 FOR UPDATE NOWAIT";
    // `true`: the probe got the lock. `false`: Postgres refused with its lock-conflict error. Any
    // other error fails the test.
    let try_lock = || async {
        let txn = h.db.begin().await.unwrap();
        let locked = match txn.query_one_raw(Statement::from_sql_and_values(DatabaseBackend::Postgres, nowait, [Uuid::from_u128(ID).into()])).await {
            Ok(_) => true,
            Err(e) => {
                assert!(e.to_string().contains("could not obtain lock"), "not a lock conflict: {e}");
                false
            }
        };
        let _ = txn.rollback().await;
        locked
    };
    assert!(!try_lock().await, "the row is locked during the token call");
    call.await.unwrap().expect("a token");
    assert!(started.elapsed() < Duration::from_secs(15), "the lock is held for less than the idle timeout");
    assert!(try_lock().await, "the lock ends with the refresh");
}

#[tokio::test]
async fn a_refresh_refuses_a_binding_that_differs_from_the_run() {
    let Some(h) = harness().await else { return };
    h.oauth(refresh_kind(ClientAuth::ClientSecretBasic), REFRESH).await;
    let a = h.sidecar(true).await;
    let cred = a.credential();
    // A new seal with another token URL, and no re-check yet: the run still holds the old binding.
    let other = CredentialKind::OAuthRefresh {
        token_url: "https://other.test/token".into(),
        client_id: "client-1".into(),
        scopes: vec!["read".into(), "write".into()],
        client_auth: ClientAuth::ClientSecretBasic,
    };
    h.replace(2, other, REFRESH).await;
    let result = a.refresh.access_token(&cred).await;
    assert!(matches!(result, Err(RefreshError::Unusable)), "{result:?}");
    assert_eq!(h.server.token_calls(), 0, "no call with a binding the run does not hold");

    // The control: the same binding under a new generation refreshes.
    h.replace(3, refresh_kind(ClientAuth::ClientSecretBasic), REFRESH).await;
    a.refresh.access_token(&cred).await.expect("the same binding refreshes");
    assert_eq!(h.server.token_calls(), 1);
}

#[tokio::test]
async fn a_rotation_keeps_an_open_tunnel_and_a_new_binding_stops_it() {
    let Some(h) = harness().await else { return };
    h.oauth(refresh_kind(ClientAuth::ClientSecretBasic), REFRESH).await;
    h.server.require_header("authorization", &bearer_of_call(1));
    let a = h.sidecar(true).await;
    // One keep-alive tunnel for every request of this test.
    let tls = sandbox::tunnel(&a.socket, &a.ca_pem, "api.test:443", "api.test", H1).await;
    let mut tunnel = sandbox::h1(tls).await;
    let (response, _) = sandbox::send_h1(&mut tunnel, get("/whoami")).await;
    assert_eq!(response.status(), StatusCode::OK);
    // The sidecar's own rotation made generation 2; the re-check gives the run generation 2.
    a.registry.recheck_all().await;
    assert_eq!(a.credential().generation, 2);
    let (response, _) = sandbox::send_h1(&mut tunnel, get("/whoami")).await;
    assert_eq!(response.status(), StatusCode::OK, "a rotation does not stop the open tunnel");
    assert_eq!(h.server.token_calls(), 1, "the stored token of generation 2 is reused");

    // The control: a new binding (another token URL) on the same hosts stops the open tunnel.
    let other = CredentialKind::OAuthRefresh {
        token_url: "https://other.test/token".into(),
        client_id: "client-1".into(),
        scopes: vec!["read".into(), "write".into()],
        client_auth: ClientAuth::ClientSecretBasic,
    };
    h.replace(3, other, REFRESH).await;
    a.registry.recheck_all().await;
    assert_eq!(a.credential().generation, 3);
    let (response, _) = sandbox::send_h1(&mut tunnel, get("/whoami")).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(h.server.token_calls(), 1);
}

#[tokio::test]
async fn a_stale_binding_never_reuses_a_token_of_a_newer_binding() {
    let Some(h) = harness().await else { return };
    h.oauth(refresh_kind(ClientAuth::ClientSecretBasic), REFRESH).await;
    let a = h.sidecar(true).await;
    // Run A holds generation 1 for api.test.
    let stale = a.credential();
    // The API replaces the credential with generation 2 for another host. A run that sees the
    // new binding (on any sidecar) refreshes and stores a token of the new generation.
    let id = Uuid::from_u128(ID);
    let plain = Plain::bearer(&["other.test:443"])
        .kind(refresh_kind(ClientAuth::ClientSecretBasic))
        .secret(REFRESH)
        .ca(&h.server.ca_pem)
        .client_secret(CLIENT_SECRET);
    let binding = plain.binding.clone();
    let (key_id, blob) = sealed_for(&support::ring_of(9), &h.seed, id, 2, &plain.plaintext());
    reseal_credential(&h.db, id, 2, &["other.test:443"], (&key_id, &blob)).await;
    sql(&h.db, "DELETE FROM credential_token").await;
    let fresh = BoundCredential {
        id,
        generation: 2,
        kind: refresh_kind(ClientAuth::ClientSecretBasic),
        binding,
        secret: CredentialSecret {
            value: Zeroizing::new(REFRESH.as_bytes().to_vec()),
            client_secret: Some(Zeroizing::new(CLIENT_SECRET.as_bytes().to_vec())),
        },
        injection: None,
    };
    h.refresh_service().access_token(&Arc::new(fresh)).await.expect("the new binding refreshes");
    assert_eq!(h.server.token_calls(), 1);
    assert!(h.token_row().await.is_some(), "a fresh token of the new generation is stored");

    // Run A, before its re-check: the stored token is for another binding (decision D6).
    let result = a.refresh.access_token(&stale).await;
    assert!(matches!(result, Err(RefreshError::Unusable)), "{result:?}");
    assert_eq!(h.server.token_calls(), 1);
}

#[tokio::test]
async fn a_refused_access_token_keeps_the_rotated_refresh_token() {
    let Some(h) = harness().await else { return };
    h.oauth(refresh_kind(ClientAuth::ClientSecretBasic), REFRESH).await;
    // The endpoint rotates the refresh token, but its access token is too short (decision D7).
    h.server.set_token_mode(TokenMode::ShortToken);
    let a = h.sidecar(true).await;
    assert_eq!(a.get("/whoami").await, StatusCode::BAD_GATEWAY);
    assert_eq!(h.generation().await, 2, "the rotation is stored");
    let opened = h.opened(2).await;
    assert_eq!(opened.secret.value.as_slice(), b"refresh-token-00000001");
    assert_eq!(opened.secret.client_secret.as_deref().map(Vec::as_slice), Some(CLIENT_SECRET.as_bytes()));
    assert_eq!(h.token_row().await, None, "no access-token row");
    // The back-off: no call.
    assert_eq!(a.get("/whoami").await, StatusCode::BAD_GATEWAY);
    assert_eq!(h.server.token_calls(), 1);
    assert!(h.requests_to("/whoami").is_empty());
}

#[tokio::test]
async fn a_failed_commit_after_a_rotation_needs_reauthorization() {
    let Some(h) = harness().await else { return };
    h.oauth(refresh_kind(ClientAuth::ClientSecretBasic), REFRESH).await;
    // A deferred trigger makes COMMIT itself fail after the rotation and the token row (spec R5).
    sql(
        &h.db,
        "CREATE FUNCTION fail_token_write() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'injected commit failure'; END $$",
    )
    .await;
    sql(
        &h.db,
        "CREATE CONSTRAINT TRIGGER fail_token_write AFTER INSERT OR UPDATE ON credential_token DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION fail_token_write()",
    )
    .await;
    let a = h.sidecar(true).await;
    let cred = a.credential();
    let recorder = metrics_util::debugging::DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let result = {
        // The test runtime has one thread, and the refresh runs on this task.
        let _local = metrics::set_default_local_recorder(&recorder);
        a.refresh.access_token(&cred).await
    };
    assert!(matches!(result, Err(RefreshError::Failed)), "{result:?}");
    assert_eq!(h.server.token_calls(), 1);
    assert_eq!(h.generation().await, 1, "the rotation was rolled back");
    assert_eq!(h.token_row().await, None);
    assert_eq!(credential_state(&h.db, ID).await, ("needs_reauthorization".to_owned(), "paigasus-egress-proxy".to_owned()));
    let commit_failed = snapshotter.snapshot().into_vec().into_iter().find_map(|(key, _, _, value)| {
        let key = key.key();
        let hit = key.name() == paigasus_observability::names::AGENT_HOST_EGRESS_REFRESHES_TOTAL && key.labels().any(|l| l.key() == "outcome" && l.value() == "commit_failed");
        hit.then_some(value)
    });
    assert_eq!(commit_failed, Some(metrics_util::debugging::DebugValue::Counter(1)));
}

/// Wait up to 5 s until the token endpoint has been called `n` times, with its answer still pending.
async fn wait_for_token_call_start(h: &Harness, n: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while h.server.token_calls() < n && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(h.server.token_calls() >= n, "the token call started");
}

#[tokio::test]
async fn a_credential_dropped_while_the_token_is_refreshing_is_not_injected() {
    let Some(h) = harness().await else { return };
    h.oauth(refresh_kind(ClientAuth::ClientSecretBasic), REFRESH).await;
    let gate = h.server.gate_token();
    let a = Arc::new(h.sidecar(true).await);
    let hosts = a.credential().binding.hosts.clone();
    let s = Arc::clone(&a);
    let request = tokio::spawn(async move { s.get("/whoami").await });
    wait_for_token_call_start(&h, 1).await;
    // A re-check drops the credential, as it does for a disabled one (sticky, host blocked).
    let entry = a.registry.get(a.run).expect("the run");
    *entry.bindings.write().unwrap() = Arc::new(RunBindings {
        usable: Vec::new(),
        blocked: hosts,
        egress: Vec::new(),
    });
    // Only now the token endpoint answers, so the refresh ends after the drop.
    gate.notify_one();
    assert_eq!(request.await.unwrap(), StatusCode::FORBIDDEN, "the token of the refresh is not injected");
    assert!(h.requests_to("/whoami").is_empty(), "the request never reached the upstream");
    // The refresh itself ran to its end: the rotated refresh token is stored.
    assert_eq!(h.generation().await, 2);
}

#[tokio::test]
async fn a_request_that_waited_through_a_suspension_is_not_dispatched() {
    let Some(h) = harness().await else { return };
    h.oauth(refresh_kind(ClientAuth::ClientSecretBasic), REFRESH).await;
    let gate = h.server.gate_token();
    let a = Arc::new(h.sidecar(true).await);
    let s = Arc::clone(&a);
    let request = tokio::spawn(async move { s.get("/whoami").await });
    wait_for_token_call_start(&h, 1).await;
    a.suspended.store(true, std::sync::atomic::Ordering::Release);
    gate.notify_one();
    assert_eq!(request.await.unwrap(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(h.requests_to("/whoami").is_empty(), "the request never reached the upstream");
    assert_eq!(h.generation().await, 2, "the refresh ran to its end and stored the rotation");
}

#[tokio::test]
async fn the_token_age_does_not_count_the_wait_for_the_row_lock() {
    let Some(h) = harness().await else { return };
    h.oauth(refresh_kind(ClientAuth::ClientSecretBasic), REFRESH).await;
    let a = h.sidecar(true).await;
    // Another transaction holds the credential row, so the refresh waits for the lock.
    let holder = h.db.begin().await.unwrap();
    holder
        .execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT id FROM credential WHERE id = $1 FOR UPDATE",
            [Uuid::from_u128(ID).into()],
        ))
        .await
        .unwrap();
    let (refresh, cred) = (Arc::clone(&a.refresh), a.credential());
    let call = tokio::spawn(async move { refresh.access_token(&cred).await });
    // Wait until Postgres reports a session that waits for a lock: the refresh has started its
    // transaction and is blocked by the holder. Bounded: fail, do not guess.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let blocked: i64 =
            h.db.query_one_raw(Statement::from_string(
                DatabaseBackend::Postgres,
                "SELECT count(*) AS n FROM pg_stat_activity WHERE wait_event_type = 'Lock' AND datname = current_database()".to_owned(),
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get("", "n")
            .unwrap();
        if blocked > 0 {
            break;
        }
        assert!(Instant::now() < deadline, "the refresh never waited for the row lock");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // A short extra wait, so the lock wait is longer than the clock resolution.
    tokio::time::sleep(Duration::from_millis(300)).await;
    // The database clock, so a skew between this host and the container does not matter.
    let released: chrono::DateTime<Utc> = holder
        .query_one_raw(Statement::from_string(DatabaseBackend::Postgres, "SELECT clock_timestamp() AS t".to_owned()))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "t")
        .unwrap();
    holder.commit().await.unwrap();
    let (_, stamp) = call.await.unwrap().expect("a token");
    assert!(stamp.refreshed_at >= released, "refreshed_at {} is before the lock was released at {released}", stamp.refreshed_at);
}

#[tokio::test]
async fn a_failure_marks_only_the_token_row_that_it_read() {
    let Some(h) = harness().await else { return };
    h.oauth(refresh_kind(ClientAuth::ClientSecretBasic), REFRESH).await;
    let a = h.sidecar(true).await;
    assert_eq!(a.get("/whoami").await, StatusCode::OK);
    let read: chrono::DateTime<Utc> = h
        .one("SELECT refreshed_at FROM credential_token WHERE credential_id = $1")
        .await
        .expect("the token row")
        .try_get("", "refreshed_at")
        .unwrap();
    let db = h.db.clone();
    let write = |at: chrono::DateTime<Utc>| {
        let db = db.clone();
        async move {
            let stmt = Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                paigasus_egress_proxy::oauth::refresh::LAST_ERROR_SQL,
                [Uuid::from_u128(ID).into(), "token_endpoint_status".into(), at.into()],
            );
            db.execute_raw(stmt).await.unwrap().rows_affected()
        }
    };
    // Another sidecar replaced the token: the row has another `refreshed_at`.
    assert_eq!(write(read - chrono::Duration::seconds(1)).await, 0, "a replaced token row gets no error");
    assert_eq!(h.token_row().await.unwrap().1, None);
    assert_eq!(write(read).await, 1, "the row that the refresh read gets the error");
    assert_eq!(h.token_row().await.unwrap().1.as_deref(), Some("token_endpoint_status"));
}

#[tokio::test]
async fn a_stuck_row_lock_ends_the_refresh_as_an_error_without_a_token() {
    let Some(h) = harness().await else { return };
    h.oauth(refresh_kind(ClientAuth::ClientSecretBasic), REFRESH).await;
    let a = h.sidecar(true).await;
    // The same service, with a 400 ms wait for the row lock (the default is `LOCK_TIMEOUT`).
    let refresh = h.refresh_service_with_lock_timeout(Duration::from_millis(400));
    let cred = a.credential();
    // Another connection holds the credential row for longer than the wait.
    let holder = h.db.begin().await.unwrap();
    holder
        .execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT id FROM credential WHERE id = $1 FOR UPDATE",
            [Uuid::from_u128(ID).into()],
        ))
        .await
        .unwrap();
    let recorder = metrics_util::debugging::DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let started = Instant::now();
    let result = {
        // The test runtime has one thread, and the refresh runs on this task.
        let _local = metrics::set_default_local_recorder(&recorder);
        tokio::time::timeout(Duration::from_secs(10), refresh.access_token(&cred))
            .await
            .expect("the refresh ended within the bound")
    };
    let waited = started.elapsed();
    assert!(matches!(result, Err(RefreshError::Failed)), "{:?}", result.map(|(_, stamp)| stamp));
    assert!(waited >= Duration::from_millis(300), "the refresh waited for the lock: {waited:?}");
    assert!(waited < Duration::from_secs(8), "the lock wait is bounded: {waited:?}");
    assert_eq!(h.server.token_calls(), 0, "no token call without the lock");
    assert_eq!(h.token_row().await, None, "no token stored");
    let outcome = |name: &str| {
        snapshotter.snapshot().into_vec().into_iter().find_map(|(key, _, _, value)| {
            let key = key.key();
            let hit = key.name() == paigasus_observability::names::AGENT_HOST_EGRESS_REFRESHES_TOTAL && key.labels().any(|l| l.key() == "outcome" && l.value() == name);
            hit.then_some(value)
        })
    };
    assert_eq!(outcome("error"), Some(metrics_util::debugging::DebugValue::Counter(1)), "counted as `error`");
    holder.rollback().await.unwrap();
}
