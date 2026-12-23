// SPDX-License-Identifier: Apache-2.0

//! The load time of `GetScopeModelRoutes` (SMA-1014, spec section 6). A measurement, not a check of
//! a limit: it prints the numbers. It is `#[ignore]`, so the normal suite does not run it.
//!
//! ```text
//! cargo nextest run --release -p paigasus-iam --test scope_routes_load_time --run-ignored all --no-capture
//! ```
//!
//! It uses real PostgreSQL, the IAM gRPC layers with TLS on loopback, the API key of a gateway and
//! the 64 MiB decode limit of the gateway. Each caller is a project, so each load reads three owner
//! scopes. All rows have the longest accepted field sizes.

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use paigasus_iam::adapters::grpc::{self, authn::AuthLayer};
use paigasus_iam::adapters::http::AppState;
use paigasus_iam::adapters::persistence::{Migrator, PgModelRegistryRepository};
use paigasus_iam::application::models::SecretInput;
use paigasus_iam_core::model_registry::{CallerScope, ModelProvider, ModelRegistryRepository, RecordState, SealedBlobs, resolve};
use paigasus_iam_core::{PrincipalId, ProjectId};
use paigasus_kernel::Prn;
use paigasus_observability::CorrelationLayer;
use paigasus_proto::paigasus::iam::v1 as pb;
use paigasus_proto::paigasus::iam::v1::model_service_client::ModelServiceClient;
use prost::Message;
use sea_orm::{ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DbBackend, Statement};
use sea_orm_migration::MigratorTrait;
use tokio::net::TcpListener;
use tonic::Request;
use tonic::transport::{Certificate, Channel, ClientTlsConfig, Endpoint, Identity, Server, ServerTlsConfig};
use uuid::Uuid;
use zeroize::Zeroizing;

/// The decode limit of the gateway client (`MODEL_ROUTES_DECODE_LIMIT`).
const DECODE_LIMIT: usize = 64 * 1024 * 1024;
/// The size of the worst case of one owner scope times three, from the size test of spec section 6.
const WORST_CASE_BYTES: usize = 41_142_000;
const MAX_SECRET_BYTES: usize = 8192;
const RUNS: usize = 10;
const PARALLEL: usize = 8;
/// The number of scopes at the default limits. Each one is a project in its own organization.
const DEFAULT_SCOPES: usize = 500;
/// Models and credentials of each owner scope at the defaults and at the ceilings.
const DEFAULTS: (usize, usize) = (200, 50);
const CEILINGS: (usize, usize) = (5000, 1000);
/// The projects at the ceilings, in one team of one organization. 8 x 10000 grants are below the
/// ceiling of 100000 grants of one organization.
const CEILING_PROJECTS: usize = 8;

const ORG: u128 = 1;
const TEAM: u128 = 2;
const PROJECT: u128 = 3;
const CREDENTIAL: u128 = 4;
const MODEL: u128 = 5;
const GRANT: u128 = 6;
const TEAM_GRANT: u128 = 7;
/// The first organization number of the ceiling data. 1..=DEFAULT_SCOPES are the default ones.
const CEILING_ORG: usize = 100_000;

/// The id of a row: its kind, its organization, its owner scope in the organization and its number.
/// `uuid_sql` makes the same value in SQL.
fn id(kind: u128, org: usize, scope: usize, k: usize) -> Uuid {
    Uuid::from_u128(0x7000_8000_0000_0000_0000 | (kind << 40) | ((org as u128) << 20) | ((scope as u128) << 14) | k as u128)
}

fn uuid_sql(kind: u128, org: usize, scope: usize, k: &str) -> String {
    let base = (kind << 40) | ((org as u128) << 20) | ((scope as u128) << 14);
    format!("('00000000-0000-7000-8000-' || lpad(to_hex({base}::bigint + {k}), 12, '0'))::uuid")
}

#[derive(Clone, Copy)]
struct Scope {
    org: Uuid,
    project: Uuid,
    models: usize,
    credentials: usize,
}

impl Scope {
    fn prn(&self) -> String {
        ProjectId::from_parts(self.org, self.project).canonical()
    }
}

async fn exec(db: &DatabaseConnection, sql: &str) {
    db.execute_unprepared(sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
}

async fn text(db: &DatabaseConnection, sql: &str) -> String {
    db.query_one_raw(Statement::from_string(DbBackend::Postgres, sql.to_owned()))
        .await
        .unwrap()
        .unwrap()
        .try_get::<String>("", "v")
        .unwrap()
}

/// One organization with one team and `projects` projects. The organization, the team and each
/// project own `models` models and `credentials` credentials. Each project has a grant for each
/// organization model and each team model. `blob` is the sealed blob of each credential.
async fn seed_org(db: &DatabaseConnection, o: usize, projects: usize, (models, credentials): (usize, usize), blob: &str) {
    let org = id(ORG, o, 0, 0);
    let team = id(TEAM, o, 0, 0);
    exec(
        db,
        &format!(
            r#"INSERT INTO "organization" (id, prn, slug, name, status, created_at, updated_at)
               VALUES ('{org}', 'prn:pgs:iam:::organization/{org}', 'o{o}', 'Org', 'active', now(), now())"#
        ),
    )
    .await;
    exec(
        db,
        &format!(
            r#"INSERT INTO "team" (id, org_id, prn, slug, name, status, created_at, updated_at)
               VALUES ('{team}', '{org}', 'prn:pgs:iam::{org}:team/{team}', 'team', 'Team', 'active', now(), now())"#
        ),
    )
    .await;
    // The owner scopes: 0 is the organization, 1 is the team, 2 and up are the projects.
    let mut owners = vec![("NULL".to_owned(), "NULL".to_owned()), (format!("'{team}'::uuid"), "NULL".to_owned())];
    for p in 0..projects {
        let project = id(PROJECT, o, 0, p);
        exec(
            db,
            &format!(
                r#"INSERT INTO "project" (id, team_id, org_id, prn, slug, name, status, created_at, updated_at)
                   VALUES ('{project}', '{team}', '{org}', 'prn:pgs:iam::{org}:project/{project}', 'p{p}', 'Project', 'active', now(), now())"#
            ),
        )
        .await;
        owners.push(("NULL".to_owned(), format!("'{project}'::uuid")));
    }
    for (s, (team_col, project_col)) in owners.iter().enumerate() {
        let cred_id = uuid_sql(CREDENTIAL, o, s, "k");
        exec(
            db,
            &format!(
                "INSERT INTO model_credential (id, org_id, team_id, project_id, name, name_key, provider, base_url, state, source_kind, sealed_secret, \
                 generation, created_at, updated_at, created_by, updated_by) \
                 SELECT {cred_id}, '{org}', {team_col}, {project_col}, rpad('c' || k || '-', 64, 'x'), rpad('c' || k || '-', 64, 'x'), \
                 'openai_compatible', 'https://h.example/' || repeat('p', 2048 - 18), 'active', 'sealed', decode('{blob}', 'hex'), \
                 9223372036854775807, '9999-12-31', '9999-12-31', 'u', 'u' FROM generate_series(0, {}) k",
                credentials - 1
            ),
        )
        .await;
        let model_id = uuid_sql(MODEL, o, s, "k");
        let model_cred = uuid_sql(CREDENTIAL, o, s, &format!("k % {credentials}"));
        exec(
            db,
            &format!(
                "INSERT INTO model (id, org_id, team_id, project_id, name, credential_id, vendor_model, state, max_output_tokens, context_window_tokens, \
                 price_input, price_output, price_cache_read, price_cache_write, created_at, updated_at, created_by, updated_by) \
                 SELECT {model_id}, '{org}', {team_col}, {project_col}, rpad('s{s}-' || k || '-', 128, 'n'), {model_cred}, repeat('v', 256), 'active', \
                 128000, 2000000, 999999999.999999, 999999999.999999, 999999999.999999, 999999999.999999, '9999-12-31', '9999-12-31', 'u', 'u' \
                 FROM generate_series(0, {}) k",
                models - 1
            ),
        )
        .await;
    }
    for p in 0..projects {
        let project = id(PROJECT, o, 0, p);
        for owner in 0..2 {
            let grant_id = uuid_sql(GRANT, o, 0, &format!("{} + k", (p * 2 + owner) * models));
            let model_id = uuid_sql(MODEL, o, owner, "k");
            exec(
                db,
                &format!(
                    "INSERT INTO model_grant (id, org_id, model_id, team_id, project_id, created_at, created_by) \
                     SELECT {grant_id}, '{org}', {model_id}, NULL, '{project}', now(), 'u' FROM generate_series(0, {}) k",
                    models - 1
                ),
            )
            .await;
        }
    }
}

type Client = ModelServiceClient<Channel>;

/// One load, from the send of the request to the decoded response.
async fn load(client: &Client, key: &str, scope: Scope) -> (Duration, pb::GetScopeModelRoutesResponse) {
    let mut client = client.clone();
    let mut req = Request::new(pb::GetScopeModelRoutesRequest { scope_prn: scope.prn() });
    support::grpc_bearer(&mut req, key);
    let start = Instant::now();
    let response = client.get_scope_model_routes(req).await.expect("the load").into_inner();
    (start.elapsed(), response)
}

/// An empty or a short answer must not give a fast time.
fn check(response: &pb::GetScopeModelRoutesResponse, scope: Scope) {
    assert_eq!(response.models.len(), 3 * scope.models, "models");
    assert_eq!(response.credentials.len(), 3 * scope.credentials, "credentials");
    assert!(response.credentials.iter().all(|c| c.source.is_some()), "each credential carries a blob");
}

async fn checked_load(client: &Client, key: &str, scope: Scope) -> Duration {
    let (time, response) = load(client, key, scope).await;
    check(&response, scope);
    time
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// The median, the maximum and all values, in milliseconds.
fn stats(label: &str, times: &[Duration]) {
    let mut sorted: Vec<f64> = times.iter().copied().map(ms).collect();
    sorted.sort_by(f64::total_cmp);
    let n = sorted.len();
    let median = f64::midpoint(sorted[(n - 1) / 2], sorted[n / 2]);
    let all: Vec<String> = times.iter().map(|t| format!("{:.1}", ms(*t))).collect();
    println!("RESULT {label}: n={n} median={median:.1} ms min={:.1} ms max={:.1} ms", sorted[0], sorted[n - 1]);
    if n <= 80 {
        println!("  all (ms, in order): {}", all.join(" "));
    }
}

fn uptime(label: &str) {
    let out = std::process::Command::new("uptime").output().expect("uptime");
    println!("UPTIME {label}: {}", String::from_utf8_lossy(&out.stdout).trim());
}

/// Runs `op` once for each scope, with `PARALLEL` calls at a time. Returns the total time and the
/// time of each call.
async fn fan_out<F, Fut>(scopes: &[Scope], op: F) -> (Duration, Vec<Duration>)
where
    F: Fn(Scope) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Duration> + Send,
{
    let scopes: Arc<Vec<Scope>> = Arc::new(scopes.to_vec());
    let op = Arc::new(op);
    let next = Arc::new(AtomicUsize::new(0));
    let start = Instant::now();
    let mut workers = tokio::task::JoinSet::new();
    for _ in 0..PARALLEL {
        let (scopes, op, next) = (scopes.clone(), op.clone(), next.clone());
        workers.spawn(async move {
            let mut times = Vec::new();
            while let Some(scope) = scopes.get(next.fetch_add(1, Ordering::SeqCst)) {
                times.push(op(*scope).await);
            }
            times
        });
    }
    let mut times = Vec::new();
    while let Some(worker) = workers.join_next().await {
        times.extend(worker.expect("a worker"));
    }
    let total = start.elapsed();
    assert_eq!(times.len(), scopes.len());
    (total, times)
}

/// The plans of the queries of one scoped read, from `auto_explain` on one connection. The read runs
/// 7 times, because PostgreSQL can change to a generic plan after 5 runs of a prepared statement. The
/// output shows the first and the last run.
async fn explain(node: &testcontainers_modules::testcontainers::ContainerAsync<testcontainers_modules::postgres::Postgres>, label: &str, scope: Scope, caller: CallerScope) {
    // A team reads two owner scopes, a project reads three.
    let owners = if matches!(caller, CallerScope::Team(_)) { 2 } else { 3 };
    let mut options = ConnectOptions::new(support::connection_url(node).await);
    options.max_connections(1).min_connections(1);
    let db = Database::connect(options).await.expect("the explain connection");
    let repo = PgModelRegistryRepository::new(db.clone());
    for run in 1..=7 {
        if run == 1 || run == 7 {
            for sql in [
                "LOAD 'auto_explain'",
                "SET auto_explain.log_min_duration = 0",
                "SET auto_explain.log_analyze = on",
                "SET auto_explain.log_buffers = on",
            ] {
                exec(&db, sql).await;
            }
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        let before = node.stderr_to_vec().await.expect("the log").len();
        let (set, _) = repo.scope_route_set(scope.org, caller, SealedBlobs::Include).await.expect("the read");
        assert_eq!(set.models.len(), owners * scope.models);
        tokio::time::sleep(Duration::from_secs(1)).await;
        if run == 1 || run == 7 {
            let log = node.stderr_to_vec().await.expect("the log");
            println!("===== EXPLAIN {label}, run {run} =====");
            for line in String::from_utf8_lossy(&log[before..]).lines() {
                let short: String = line.chars().take(220).collect();
                let cut = if short.len() < line.len() { " [cut]" } else { "" };
                println!("{short}{cut}");
            }
            exec(&db, "SET auto_explain.log_min_duration = -1").await;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "a load time measurement, not a check; see the module comment"]
async fn measure_scope_route_loads() {
    if cfg!(debug_assertions) {
        panic!("run this measurement with --release");
    }
    uptime("before setup");
    let setup_start = Instant::now();
    // A server of its own, not the shared one: the test measures time and reads the server log.
    let Some((node, db)) = support::start_postgres("scope_routes_load_time", ConnectOptions::new).await else {
        println!("NOT MEASURED: no Docker");
        return;
    };
    Migrator::up(&db, None).await.expect("migrate");
    let dir = tempfile::tempdir().expect("tempdir");
    let idp = support::start_mock_idp().await;
    let mut cfg = support::test_config(&idp);
    let key_path = dir.path().join("model.pub");
    std::fs::write(&key_path, [7_u8; 32]).unwrap();
    cfg.model_credentials.recipient_public_key_file = Some(key_path);
    let state = AppState::new(db.clone(), &cfg).await.expect("AppState::new").with_models(&cfg.model_credentials, &cfg.models);

    let admin = idp.bearer("model-admin", Some("model-admin@example.com"), "paigasus", 3600);
    let admin_prn = Prn::parse(&support::provision_platform_admin(&state, &admin).await).unwrap();
    let (_, key, gateway_prn) = support::gateway_key_without_grant(&state, &admin_prn).await;
    state
        .roles
        .grant(&admin_prn, &gateway_prn, "tool_policy_reader", &paigasus_iam_core::authz::model::root_prn().canonical())
        .await
        .expect("grant tool_policy_reader at Root");

    // Seal one longest secret through the service, and use its blob for all rows. No test opens it.
    let seal_org = state
        .orgs
        .create(&PrincipalId::from_prn(admin_prn.clone()), "seal", "Seal")
        .await
        .expect("create the organization of the sealed blob");
    state
        .models
        .as_ref()
        .expect("the model service")
        .put_credential(
            &admin_prn,
            &Prn::parse(&seal_org.organization.id.canonical()).unwrap(),
            None,
            "seal",
            ModelProvider::Anthropic,
            None,
            RecordState::Active,
            Some(SecretInput::Value(Zeroizing::new("s".repeat(MAX_SECRET_BYTES)))),
        )
        .await
        .expect("seal the longest secret");
    let blob = text(&db, "SELECT encode(sealed_secret, 'hex') AS v FROM model_credential LIMIT 1").await;
    println!("sealed blob: {} bytes", blob.len() / 2);

    let mut default_scopes = Vec::with_capacity(DEFAULT_SCOPES);
    for o in 1..=DEFAULT_SCOPES {
        seed_org(&db, o, 1, DEFAULTS, &blob).await;
        default_scopes.push(Scope {
            org: id(ORG, o, 0, 0),
            project: id(PROJECT, o, 0, 0),
            models: DEFAULTS.0,
            credentials: DEFAULTS.1,
        });
    }
    seed_org(&db, CEILING_ORG, CEILING_PROJECTS, CEILINGS, &blob).await;
    let ceiling_scopes: Vec<Scope> = (0..CEILING_PROJECTS)
        .map(|p| Scope {
            org: id(ORG, CEILING_ORG, 0, 0),
            project: id(PROJECT, CEILING_ORG, 0, p),
            models: CEILINGS.0,
            credentials: CEILINGS.1,
        })
        .collect();
    exec(&db, "VACUUM ANALYZE").await;
    exec(&db, "CHECKPOINT").await;
    for table in ["organization", "team", "project", "model", "model_credential", "model_grant"] {
        let rows = text(&db, &format!(r#"SELECT count(*)::text AS v FROM "{table}""#)).await;
        let size = text(&db, &format!(r#"SELECT pg_size_pretty(pg_total_relation_size('"{table}"')) AS v"#)).await;
        println!("table {table}: {rows} rows, {size}");
    }
    for setting in ["server_version", "shared_buffers", "max_connections", "random_page_cost"] {
        println!("postgres {setting} = {}", text(&db, &format!("SELECT current_setting('{setting}') AS v")).await);
    }
    println!("setup: {:.1} s", setup_start.elapsed().as_secs_f64());

    // The IAM gRPC layers of `grpc::router`, with TLS.
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).expect("self-signed cert");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let router = Server::builder()
        .tls_config(ServerTlsConfig::new().identity(Identity::from_pem(cert.cert.pem(), cert.signing_key.serialize_pem())))
        .expect("server TLS")
        .timeout(Duration::from_secs(60))
        .http2_max_header_list_size(grpc::grpc_max_header_list_size(cfg.authn.max_token_bytes))
        .layer(CorrelationLayer)
        .layer(AuthLayer::new(state.clone()))
        .add_routes(grpc::routes(state.clone()).await);
    let server = tokio::spawn(async move {
        router.serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener)).await.unwrap();
    });
    let channel = Endpoint::from_shared(format!("https://localhost:{port}"))
        .unwrap()
        .tls_config(ClientTlsConfig::new().ca_certificate(Certificate::from_pem(cert.cert.pem())))
        .expect("client TLS")
        .connect()
        .await
        .expect("connect with TLS");
    let client = ModelServiceClient::new(channel).max_decoding_message_size(DECODE_LIMIT);
    let (client, key) = (Arc::new(client), Arc::new(key));

    // Warm-up: one call of each size. The results below do not contain these calls.
    uptime("before warm-up");
    let warm_default = checked_load(&client, &key, default_scopes[DEFAULT_SCOPES - 1]).await;
    let warm_ceiling = checked_load(&client, &key, ceiling_scopes[CEILING_PROJECTS - 1]).await;
    println!("warm-up (discarded): default {:.1} ms, ceiling {:.1} ms", ms(warm_default), ms(warm_ceiling));
    for (label, scope) in [("defaults", default_scopes[0]), ("ceilings", ceiling_scopes[0])] {
        let (_, response) = load(&client, &key, scope).await;
        check(&response, scope);
        let size = response.encoded_len();
        println!(
            "SIZE {label}: {size} bytes = {:.1}% of {WORST_CASE_BYTES}; models {}, credentials {}",
            size as f64 * 100.0 / WORST_CASE_BYTES as f64,
            response.models.len(),
            response.credentials.len()
        );
    }

    for round in 1..=3 {
        println!("##### round {round}");
        uptime("before single loads");
        // Each run uses another scope.
        let mut times = Vec::new();
        for i in 0..RUNS {
            times.push(checked_load(&client, &key, default_scopes[(round - 1) * RUNS + i]).await);
        }
        stats("one load, defaults", &times);
        let mut times = Vec::new();
        for i in 0..RUNS {
            times.push(checked_load(&client, &key, ceiling_scopes[i % CEILING_PROJECTS]).await);
        }
        stats("one load, ceilings", &times);
        uptime("after single loads, before 8 parallel");

        for (label, scopes) in [("defaults", &default_scopes), ("ceilings", &ceiling_scopes)] {
            let mut calls = Vec::new();
            let mut batches = Vec::new();
            for run in 0..RUNS {
                // 8 different scopes.
                let first = if label == "defaults" { 100 + (round - 1) * RUNS * PARALLEL + run * PARALLEL } else { 0 };
                let (c, k) = (client.clone(), key.clone());
                let (total, times) = fan_out(&scopes[first..first + PARALLEL], move |s| {
                    let (c, k) = (c.clone(), k.clone());
                    async move { checked_load(&c, &k, s).await }
                })
                .await;
                batches.push(total);
                calls.extend(times);
            }
            stats(&format!("8 parallel, {label}, each call"), &calls);
            stats(&format!("8 parallel, {label}, batch of 8"), &batches);
        }
        uptime("after 8 parallel, before 500 loads");

        let (c, k) = (client.clone(), key.clone());
        let (total, times) = fan_out(&default_scopes, move |s| {
            let (c, k) = (c.clone(), k.clone());
            async move { checked_load(&c, &k, s).await }
        })
        .await;
        println!("RESULT 500 loads, defaults, 8 in parallel: total={:.0} ms", ms(total));
        stats("500 loads, each call", &times);
        uptime("after 500 loads");
    }

    // Where the time goes. No production code changes: each layer is called alone.
    println!("##### breakdown");
    uptime("before breakdown");
    let repo = Arc::new(PgModelRegistryRepository::new(db.clone()));
    let actor = Arc::new(Prn::parse(&gateway_prn).unwrap());
    for (label, scope) in [("defaults", default_scopes[0]), ("ceilings", ceiling_scopes[0])] {
        let mut no_blobs = Vec::new();
        let (mut sql, mut res, mut use_case, mut encode, mut decode, mut rpc) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for _ in 0..RUNS {
            let start = Instant::now();
            let (set, _) = repo.scope_route_set(scope.org, CallerScope::Project(scope.project), SealedBlobs::Include).await.expect("the read");
            sql.push(start.elapsed());
            let start = Instant::now();
            repo.scope_route_set(scope.org, CallerScope::Project(scope.project), SealedBlobs::Omit).await.expect("the read");
            no_blobs.push(start.elapsed());
            let start = Instant::now();
            let resolved = resolve(&set, CallerScope::Project(scope.project));
            res.push(start.elapsed());
            assert_eq!(resolved.len(), 3 * scope.models);
            let prn = Prn::parse(&scope.prn()).unwrap();
            let start = Instant::now();
            let routes = state.models.as_ref().unwrap().scope_model_routes(&actor, &prn).await.expect("the use case");
            use_case.push(start.elapsed());
            assert_eq!(routes.models.len(), 3 * scope.models);
            let (time, response) = load(&client, &key, scope).await;
            rpc.push(time);
            check(&response, scope);
            let start = Instant::now();
            let bytes = response.encode_to_vec();
            encode.push(start.elapsed());
            let start = Instant::now();
            let back = pb::GetScopeModelRoutesResponse::decode(bytes.as_slice()).expect("decode");
            decode.push(start.elapsed());
            check(&back, scope);
        }
        stats(&format!("breakdown {label}: repository read (SQL and row mapping)"), &sql);
        stats(&format!("breakdown {label}: repository read with no blobs"), &no_blobs);
        stats(&format!("breakdown {label}: resolve"), &res);
        stats(&format!("breakdown {label}: use case (authorize, read, resolve)"), &use_case);
        stats(&format!("breakdown {label}: protobuf encode"), &encode);
        stats(&format!("breakdown {label}: protobuf decode"), &decode);
        stats(&format!("breakdown {label}: full RPC"), &rpc);
    }
    for run in 1..=2 {
        let r = repo.clone();
        let (total, times) = fan_out(&default_scopes, move |s| {
            let r = r.clone();
            async move {
                let start = Instant::now();
                let (set, _) = r.scope_route_set(s.org, CallerScope::Project(s.project), SealedBlobs::Include).await.expect("the read");
                let time = start.elapsed();
                assert_eq!(set.models.len(), 3 * s.models);
                time
            }
        })
        .await;
        println!("RESULT breakdown 500 repository reads only, 8 in parallel, run {run}: total={:.0} ms", ms(total));
        stats("breakdown 500 repository reads, each", &times);
        let (st, a) = (state.clone(), actor.clone());
        let (total, times) = fan_out(&default_scopes, move |s| {
            let (st, a) = (st.clone(), a.clone());
            async move {
                let prn = Prn::parse(&s.prn()).unwrap();
                let start = Instant::now();
                let routes = st.models.as_ref().unwrap().scope_model_routes(&a, &prn).await.expect("the use case");
                let time = start.elapsed();
                assert_eq!(routes.models.len(), 3 * s.models);
                time
            }
        })
        .await;
        println!("RESULT breakdown 500 use case calls only, 8 in parallel, run {run}: total={:.0} ms", ms(total));
        stats("breakdown 500 use case calls, each", &times);
    }
    uptime("after breakdown");

    for (label, scope) in [("project caller, defaults", default_scopes[0]), ("project caller, ceilings", ceiling_scopes[0])] {
        explain(&node, label, scope, CallerScope::Project(scope.project)).await;
    }
    // A team caller, for the team index. The team grants come after all time measurements, so they
    // do not change the data of the times. Each team gets a grant for each organization model.
    for (o, (models, _)) in (1..=DEFAULT_SCOPES).map(|o| (o, DEFAULTS)).chain([(CEILING_ORG, CEILINGS)]) {
        let org = id(ORG, o, 0, 0);
        let team = id(TEAM, o, 0, 0);
        let grant_id = uuid_sql(TEAM_GRANT, o, 0, "k");
        let model_id = uuid_sql(MODEL, o, 0, "k");
        exec(
            &db,
            &format!(
                "INSERT INTO model_grant (id, org_id, model_id, team_id, project_id, created_at, created_by) \
                 SELECT {grant_id}, '{org}', {model_id}, '{team}', NULL, now(), 'u' FROM generate_series(0, {}) k",
                models - 1
            ),
        )
        .await;
    }
    exec(&db, "VACUUM ANALYZE model_grant").await;
    for (label, scope, o) in [("team caller, defaults", default_scopes[0], 1), ("team caller, ceilings", ceiling_scopes[0], CEILING_ORG)] {
        explain(&node, label, scope, CallerScope::Team(id(TEAM, o, 0, 0))).await;
    }
    for index in ["model_grant_project_idx", "model_grant_team_idx", "model_grant_project", "model_grant_org_idx"] {
        let scans = text(
            &db,
            &format!("SELECT coalesce((SELECT idx_scan FROM pg_stat_user_indexes WHERE indexrelname = '{index}'), -1)::text AS v"),
        )
        .await;
        println!("index {index}: idx_scan = {scans}");
    }
    uptime("end");
    server.abort();
}
