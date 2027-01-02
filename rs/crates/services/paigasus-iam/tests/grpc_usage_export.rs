// SPDX-License-Identifier: Apache-2.0

//! `UsageExportService` over gRPC (SMA-1178): real Postgres, the real gRPC server, the real seal
//! and the real policy set. Each refusal has a partner call that succeeds.

mod support;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use paigasus_iam::adapters::grpc;
use paigasus_iam::adapters::http::AppState;
use paigasus_iam_core::PrincipalId;
use paigasus_iam_core::authz::model::root_prn;
use paigasus_kernel::Prn;
use paigasus_model_seal::{UsageExportAad, open_usage_export};
use paigasus_proto::paigasus::common::v1::ErrorReason;
use paigasus_proto::paigasus::iam::v1 as pb;
use paigasus_proto::paigasus::iam::v1::usage_export_service_client::UsageExportServiceClient;
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use support::MockIdp;
use support::model_reseal::{NEW_PK, OLD_PK, OLD_SK, new_key_id, old_key_id, ring};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tonic::transport::Channel;
use tonic::{Code, Request, Status};
use uuid::Uuid;

const SECRET: &str = "sk-lf-TOPSECRET-0123456789-WXYZ";
const ENDPOINT: &str = "https://LF.example.com";
const STORED_ENDPOINT: &str = "https://lf.example.com/";

struct Env {
    _node: support::TestPostgres,
    _dir: TempDir,
    key_path: PathBuf,
    state: AppState,
    idp: MockIdp,
    ch: Channel,
    server: JoinHandle<()>,
    admin: String,
    admin_prn: Prn,
    org: Uuid,
    org_prn: String,
}

impl Drop for Env {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn setup(with_key: bool) -> Option<Env> {
    let (node, db) = support::start_migrated_postgres().await?;
    let dir = TempDir::new().expect("tempdir");
    let key_path = dir.path().join("model.pub");
    std::fs::write(&key_path, OLD_PK).unwrap();
    let idp = support::start_mock_idp().await;
    let mut cfg = support::test_config(&idp);
    if with_key {
        cfg.model_credentials.recipient_public_key_file = Some(key_path.clone());
    }
    let state = AppState::new(db, &cfg).await.expect("AppState::new").with_models(&cfg.model_credentials, &cfg.models);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    let incoming = tokio_stream::wrappers::TcpListenerStream::new(listener);
    let router = grpc::router(state.clone(), Duration::from_secs(30)).await;
    let server = tokio::spawn(async move {
        router.serve_with_incoming(incoming).await.unwrap();
    });
    let ch = tonic::transport::Endpoint::new(format!("http://{addr}")).unwrap().connect().await.unwrap();
    let admin = idp.bearer("export-admin", Some("export-admin@example.com"), "paigasus", 3600);
    let admin_prn = Prn::parse(&support::provision_platform_admin(&state, &admin).await).unwrap();
    let org = state
        .orgs
        .create(&PrincipalId::from_prn(admin_prn.clone()), "acme", "Acme")
        .await
        .expect("the organization")
        .organization
        .id;
    Some(Env {
        _node: node,
        _dir: dir,
        key_path,
        state,
        idp,
        ch,
        server,
        admin,
        admin_prn,
        org: org.uuid(),
        org_prn: org.canonical(),
    })
}

fn authed<T>(msg: T, token: &str) -> Request<T> {
    let mut req = Request::new(msg);
    support::grpc_bearer(&mut req, token);
    req
}

/// Adds the agent marker to a request (SMA-954).
fn marked<T>(mut req: Request<T>) -> Request<T> {
    req.metadata_mut().insert("paigasus-agent-egress", tonic::metadata::MetadataValue::from_static("1"));
    req
}

fn settings(endpoint: &str) -> Option<pb::UsageExportSettings> {
    Some(pb::UsageExportSettings {
        endpoint: endpoint.to_owned(),
        backend: Some(pb::usage_export_settings::Backend::Langfuse(pb::LangfuseExportSettings { public_key: "pk-lf-1".to_owned() })),
    })
}

fn put(org_prn: &str, secret: Option<&str>) -> pb::PutUsageExportTargetRequest {
    pb::PutUsageExportTargetRequest {
        org_prn: org_prn.to_owned(),
        settings: settings(ENDPOINT),
        state: pb::UsageExportState::Active as i32,
        secret: secret.map(|value| pb::UsageExportSecret { value: value.to_owned() }),
    }
}

fn get(org_prn: &str) -> pb::GetUsageExportTargetRequest {
    pb::GetUsageExportTargetRequest { org_prn: org_prn.to_owned() }
}

fn delete(org_prn: &str) -> pb::DeleteUsageExportTargetRequest {
    pb::DeleteUsageExportTargetRequest { org_prn: org_prn.to_owned() }
}

fn route(org_prn: &str) -> pb::GetUsageExportRouteRequest {
    pb::GetUsageExportRouteRequest { org_prn: org_prn.to_owned() }
}

/// The new blob of a candidate, as the operator command makes it: open with the old key and seal
/// to the new key with the next generation.
fn reseal_request(c: &pb::UsageExportRoute) -> pb::ResealUsageExportTargetRequest {
    let secret = open(c, org_of(&c.org_prn), &c.sealed.as_ref().unwrap().blob, c.generation, OLD_SK).expect("the old key opens the blob");
    let new_pk = paigasus_model_seal::RecipientPublicKey::from_bytes(NEW_PK);
    let sealed = paigasus_model_seal::seal_usage_export(&new_pk, &aad(c, org_of(&c.org_prn), c.generation + 1), &secret).unwrap();
    pb::ResealUsageExportTargetRequest {
        org_prn: c.org_prn.clone(),
        target_id: c.target_id.clone(),
        expected_generation: c.generation,
        expected_key_id: old_key_id().to_vec().into(),
        sealed_blob: sealed.into(),
    }
}

fn org_of(org_prn: &str) -> Uuid {
    Prn::parse(org_prn).unwrap().resource_id()
}

/// The AAD of a route, built from the text that the route returns.
fn aad(r: &pb::UsageExportRoute, org: Uuid, generation: i64) -> UsageExportAad<'_> {
    let settings = r.settings.as_ref().unwrap();
    let Some(pb::usage_export_settings::Backend::Langfuse(langfuse)) = &settings.backend else {
        panic!("a route of this test has the Langfuse backend");
    };
    UsageExportAad {
        org,
        target_id: Uuid::parse_str(&r.target_id).unwrap(),
        generation,
        kind: "langfuse",
        endpoint: &settings.endpoint,
        public_ref: Some(&langfuse.public_key),
    }
}

fn open(r: &pb::UsageExportRoute, org: Uuid, blob: &[u8], generation: i64, sk: [u8; 32]) -> Result<String, ()> {
    open_usage_export(&ring(&[sk]), &aad(r, org, generation), blob).map(|s| s.to_string()).map_err(|_| ())
}

#[track_caller]
fn assert_status(status: &Status, code: Code, reason: &str) {
    assert_eq!((status.code(), support::reason_of(status).as_str()), (code, reason), "{status:?}");
}

fn field_of(status: &Status) -> Option<String> {
    tonic_types::StatusExt::get_error_details(status).error_info().and_then(|i| i.metadata.get("field")).cloned()
}

impl Env {
    fn client(&self) -> UsageExportServiceClient<Channel> {
        UsageExportServiceClient::new(self.ch.clone())
    }

    async fn principal(&self, sub: &str) -> (String, String) {
        let token = self.idp.bearer(sub, Some(&format!("{sub}@example.com")), "paigasus", 3600);
        let prn = support::provision(&self.state, &token).await;
        (token, prn)
    }

    async fn principal_with(&self, sub: &str, role: &str, scope_prn: &str) -> String {
        let (token, prn) = self.principal(sub).await;
        self.state.roles.grant(&self.admin_prn, &prn, role, scope_prn).await.unwrap_or_else(|e| panic!("grant {role}: {e:?}"));
        token
    }

    async fn second_org(&self) -> String {
        let admin = PrincipalId::from_prn(self.admin_prn.clone());
        self.state.orgs.create(&admin, "globex", "Globex").await.expect("the second organization").organization.id.canonical()
    }

    async fn put_target(&self, org_prn: &str) -> pb::UsageExportTarget {
        self.client()
            .put_usage_export_target(authed(put(org_prn, Some(SECRET)), &self.admin))
            .await
            .expect("the put")
            .into_inner()
            .target
            .unwrap()
    }

    async fn route_of(&self, org_prn: &str) -> Option<pb::UsageExportRoute> {
        self.client().get_usage_export_route(authed(route(org_prn), &self.admin)).await.expect("the route").into_inner().route
    }

    async fn candidates(&self) -> pb::ListUsageExportResealCandidatesResponse {
        let request = pb::ListUsageExportResealCandidatesRequest { cursor: String::new(), limit: 0 };
        self.client().list_usage_export_reseal_candidates(authed(request, &self.admin)).await.expect("the list").into_inner()
    }

    /// The status of each of the six RPCs for `token`, in the order Get, Put, Delete, Route, List,
    /// Reseal. `None` is a permitted call. The reseal request names no stored target, so a
    /// permitted reseal is `not found` or `field invalid`, and not `forbidden`.
    async fn refusals(&self, token: &str, mark: bool) -> [bool; 6] {
        let m = |on: bool| on;
        let mut c = self.client();
        macro_rules! call {
            ($method:ident, $msg:expr) => {{
                let request = authed($msg, token);
                let request = if m(mark) { marked(request) } else { request };
                match c.$method(request).await {
                    Ok(_) => false,
                    Err(status) if status.code() == Code::PermissionDenied => {
                        assert_eq!(support::reason_of(&status), "forbidden", "{status:?}");
                        true
                    }
                    Err(status) => {
                        assert!(matches!(status.code(), Code::NotFound | Code::InvalidArgument), "{status:?}");
                        false
                    }
                }
            }};
        }
        let org = self.org_prn.clone();
        let reseal = pb::ResealUsageExportTargetRequest {
            org_prn: org.clone(),
            target_id: Uuid::from_u128(1).to_string(),
            expected_generation: 1,
            expected_key_id: old_key_id().to_vec().into(),
            sealed_blob: vec![0u8; 80].into(),
        };
        [
            call!(get_usage_export_target, get(&org)),
            call!(put_usage_export_target, put(&org, Some(SECRET))),
            call!(delete_usage_export_target, delete(&org)),
            call!(get_usage_export_route, route(&org)),
            call!(list_usage_export_reseal_candidates, pb::ListUsageExportResealCandidatesRequest::default()),
            call!(reseal_usage_export_target, reseal.clone()),
        ]
    }

    /// Each row of `table` as text, with every column.
    async fn rows_as_text(&self, table: &str) -> Vec<String> {
        let sql = format!("SELECT row_to_json(a)::text AS line FROM {table} a");
        let rows = self.state.db.query_all_raw(Statement::from_string(DbBackend::Postgres, sql)).await.expect("the rows");
        rows.iter().map(|r| r.try_get::<String>("", "line").unwrap()).collect()
    }
}

#[tokio::test]
async fn an_administrator_sets_reads_and_removes_the_target() {
    let Some(env) = setup(true).await else { return };
    let org = env.org_prn.clone();
    let admin = env.principal_with("export-org-admin", "org_admin", &org).await;
    let mut c = env.client();
    let none = c.get_usage_export_target(authed(get(&org), &admin)).await.expect("get").into_inner();
    assert_eq!(none.target, None);

    let stored = c.put_usage_export_target(authed(put(&org, Some(SECRET)), &admin)).await.expect("put").into_inner().target.unwrap();
    assert_eq!(stored.org_prn, org);
    assert_eq!(stored.settings, settings(STORED_ENDPOINT));
    assert_eq!(stored.state, pb::UsageExportState::Active as i32);
    assert_eq!(stored.secret_hint.as_deref(), Some("WXYZ"));
    assert_eq!(stored.generation, 1);
    assert!(stored.created_at.is_some() && stored.updated_at.is_some());
    assert!(stored.created_by.contains(":::principal/"), "{}", stored.created_by);
    assert_eq!(stored.created_by, stored.updated_by);
    let read = c.get_usage_export_target(authed(get(&org), &admin)).await.expect("get").into_inner();
    assert_eq!(read.target, Some(stored));

    assert!(c.delete_usage_export_target(authed(delete(&org), &admin)).await.expect("delete").into_inner().deleted);
    assert!(!c.delete_usage_export_target(authed(delete(&org), &admin)).await.expect("delete again").into_inner().deleted);
    let gone = c.get_usage_export_target(authed(get(&org), &admin)).await.expect("get").into_inner();
    assert_eq!(gone.target, None);
}

#[tokio::test]
async fn the_gateway_opens_the_blob_with_the_returned_text() {
    let Some(env) = setup(true).await else { return };
    let stored = env.put_target(&env.org_prn).await;
    let gateway = env.principal_with("export-gateway", "tool_policy_reader", &root_prn().canonical()).await;
    let answer = env
        .client()
        .get_usage_export_route(authed(route(&env.org_prn), &gateway))
        .await
        .expect("the route")
        .into_inner()
        .route
        .unwrap();
    assert_eq!(answer.org_prn, env.org_prn);
    assert_eq!(answer.target_id, stored.target_id);
    assert_eq!(answer.settings, settings(STORED_ENDPOINT));
    assert_eq!(answer.generation, 1);
    let blob = answer.sealed.as_ref().unwrap().blob.clone();
    assert_eq!(open(&answer, env.org, &blob, 1, OLD_SK).as_deref(), Ok(SECRET));
}

#[tokio::test]
async fn organizations_are_separate() {
    let Some(env) = setup(true).await else { return };
    let (a, b) = (env.org_prn.clone(), env.second_org().await);
    let admin_a = env.principal_with("export-admin-a", "org_admin", &a).await;
    env.put_target(&b).await;
    let mut c = env.client();
    for status in [
        c.get_usage_export_target(authed(get(&b), &admin_a)).await.unwrap_err(),
        c.put_usage_export_target(authed(put(&b, Some("sk-lf-evil-000000")), &admin_a)).await.unwrap_err(),
        c.delete_usage_export_target(authed(delete(&b), &admin_a)).await.unwrap_err(),
    ] {
        assert_status(&status, Code::PermissionDenied, "forbidden");
    }
    assert_eq!(env.route_of(&a).await, None, "A has no target, and gets no data of B");
    c.put_usage_export_target(authed(put(&a, Some(SECRET)), &admin_a)).await.expect("the put of A");
    let (route_a, route_b) = (env.route_of(&a).await.unwrap(), env.route_of(&b).await.unwrap());
    assert_eq!((route_a.org_prn.as_str(), route_b.org_prn.as_str()), (a.as_str(), b.as_str()));
    assert_ne!(route_a.target_id, route_b.target_id);
    assert_eq!(route_b.generation, 1, "the refused put of A changed nothing");

    let blob_a = route_a.sealed.as_ref().unwrap().blob.clone();
    assert!(open(&route_a, org_of(&a), &blob_a, 1, OLD_SK).is_ok(), "the control");
    // The same fields, with only the organization of B.
    assert!(open(&route_a, org_of(&b), &blob_a, 1, OLD_SK).is_err());
}

#[tokio::test]
async fn each_role_gets_only_its_calls() {
    let Some(env) = setup(true).await else { return };
    let admin = PrincipalId::from_prn(env.admin_prn.clone());
    let org = env.org_prn.clone();
    let team = env.state.teams.create(env.org, "core", "Core", &admin).await.expect("team").node.id;
    let project = env.state.projects.create(team.uuid(), "app", "App", &admin).await.expect("project").node.id;
    let root = root_prn().canonical();
    let team = team.canonical();
    let project = project.canonical();
    // Get, Put, Delete, Route, List, Reseal. `true` is a refusal.
    let manages = [false, false, false, true, true, true];
    let nothing = [true; 6];
    for (role, scope, want) in [
        ("org_admin", &org, manages),
        ("team_admin", &team, nothing),
        ("project_admin", &project, nothing),
        ("org_member", &org, nothing),
        ("tool_policy_reader", &root, [true, true, true, false, true, true]),
        ("model_credential_resealer", &root, nothing),
        ("agent_credential_resealer", &root, nothing),
        ("usage_export_resealer", &root, [true, true, true, true, false, false]),
    ] {
        let token = env.principal_with(&format!("export-{role}"), role, scope).await;
        assert_eq!(env.refusals(&token, false).await, want, "{role}");
    }
    assert_eq!(env.refusals(&env.admin, false).await, [false; 6], "platform_admin");
}

#[tokio::test]
async fn an_archived_organization_keeps_its_target() {
    let Some(env) = setup(true).await else { return };
    let admin = PrincipalId::from_prn(env.admin_prn.clone());
    let org = env.org_prn.clone();
    env.put_target(&org).await;
    let before = env.route_of(&org).await.expect("a route");

    env.state.orgs.archive(env.org, &admin).await.expect("archive");
    let mut c = env.client();
    for status in [
        c.get_usage_export_target(authed(get(&org), &env.admin)).await.unwrap_err(),
        c.put_usage_export_target(authed(put(&org, Some(SECRET)), &env.admin)).await.unwrap_err(),
        c.delete_usage_export_target(authed(delete(&org), &env.admin)).await.unwrap_err(),
    ] {
        assert_status(&status, Code::PermissionDenied, "forbidden");
    }
    assert_eq!(env.route_of(&org).await, None);

    env.state.orgs.restore(env.org, &admin).await.expect("restore");
    assert_eq!(env.route_of(&org).await, Some(before), "the same blob");
}

#[tokio::test]
async fn an_agent_cannot_use_the_service() {
    let Some(env) = setup(true).await else { return };
    env.put_target(&env.org_prn).await;
    let egress = "SELECT count(*) AS n FROM audit_log a WHERE a::text LIKE '%agent_egress%'";
    let count = || async {
        let row = env.state.db.query_one_raw(Statement::from_string(DbBackend::Postgres, egress)).await.unwrap().unwrap();
        row.try_get::<i64>("", "n").unwrap()
    };
    assert_eq!(count().await, 0);
    assert_eq!(env.refusals(&env.admin, true).await, [true; 6]);
    // The drain of the buffered refusals, as `main.rs` runs it.
    let drain = env.state.take_denial_drain().expect("the drain is available once");
    let sink = env.state.audit_sink();
    tokio::spawn(async move { drain.run(sink, std::future::pending::<()>()).await });
    for _ in 0..200 {
        if count().await >= 6 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(count().await, 6, "{:?}", env.rows_as_text("audit_log").await);
    assert!(env.route_of(&env.org_prn).await.is_some(), "nothing was removed");
}

#[tokio::test]
async fn the_secret_stays_inside() {
    let Some(env) = setup(true).await else { return };
    let org = env.org_prn.clone();
    // The test runtime has one thread, so the spawned server logs to this subscriber.
    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    let mut c = env.client();
    let (first, second, refused) = ("sk-lf-canary-first-0001", "sk-lf-canary-second-0002", "sk-lf-canary-refused-0003");
    let mut answers = Vec::new();
    let mut errors = Vec::new();
    answers.push(format!("{:?}", c.put_usage_export_target(authed(put(&org, Some(first)), &env.admin)).await.expect("put")));
    answers.push(format!("{:?}", c.put_usage_export_target(authed(put(&org, Some(second)), &env.admin)).await.expect("replace")));
    let bad = pb::PutUsageExportTargetRequest {
        settings: settings("ftp://lf.example.com"),
        ..put(&org, Some(refused))
    };
    errors.push(format!("{:?}", c.put_usage_export_target(authed(bad, &env.admin)).await.expect_err("a refused put")));
    let spaced = format!("{refused} x");
    errors.push(format!(
        "{:?}",
        c.put_usage_export_target(authed(put(&org, Some(&spaced)), &env.admin)).await.expect_err("a bad secret")
    ));
    answers.push(format!("{:?}", c.get_usage_export_target(authed(get(&org), &env.admin)).await.expect("get")));

    // The two answers that carry a blob.
    let blob_1 = env.route_of(&org).await.unwrap().sealed.unwrap().blob;
    std::fs::write(&env.key_path, NEW_PK).unwrap();
    let candidate = env.candidates().await.candidates.remove(0);
    assert_eq!(candidate.sealed.as_ref().unwrap().blob, blob_1);
    let request = reseal_request_with(&candidate, second);
    let blob_2 = request.sealed_blob.clone();
    answers.push(format!("{:?}", c.reseal_usage_export_target(authed(request, &env.admin)).await.expect("reseal")));
    answers.push(format!("{:?}", c.delete_usage_export_target(authed(delete(&org), &env.admin)).await.expect("delete")));

    let audit = env.rows_as_text("audit_log").await;
    let outbox = env.rows_as_text("event_outbox").await;
    assert!(audit.iter().any(|l| l.contains("ResealUsageExportTarget")), "{audit:?}");
    assert!(outbox.iter().any(|l| l.contains("iam.policy.usage_export.changed")), "{outbox:?}");
    let mut all = answers;
    all.extend(errors);
    all.extend(audit);
    all.extend(outbox);
    all.push(logs.text());
    for text in &all {
        for secret in [first, second, refused] {
            assert!(!text.contains(secret), "a secret in: {text}");
        }
        for blob in [&blob_1, &blob_2] {
            let hex: String = blob.iter().map(|b| format!("{b:02x}")).collect();
            // The `Debug` form of a byte slice is a list of numbers.
            let list = blob.iter().take(16).map(ToString::to_string).collect::<Vec<_>>().join(", ");
            for form in [hex, STANDARD.encode(blob), list, String::from_utf8_lossy(blob).into_owned()] {
                assert!(!text.contains(&form), "a blob in: {text}");
            }
        }
    }
    // The search works: a planted line is found.
    tracing::trace!("planted {first}");
    assert!(logs.text().contains(first), "the capture sees a line of this thread");
}

/// A reseal request whose new blob holds `secret`.
fn reseal_request_with(c: &pb::UsageExportRoute, secret: &str) -> pb::ResealUsageExportTargetRequest {
    let new_pk = paigasus_model_seal::RecipientPublicKey::from_bytes(NEW_PK);
    let sealed = paigasus_model_seal::seal_usage_export(&new_pk, &aad(c, org_of(&c.org_prn), c.generation + 1), secret).unwrap();
    pb::ResealUsageExportTargetRequest {
        org_prn: c.org_prn.clone(),
        target_id: c.target_id.clone(),
        expected_generation: c.generation,
        expected_key_id: old_key_id().to_vec().into(),
        sealed_blob: sealed.into(),
    }
}

#[tokio::test]
async fn the_reseal_calls_answer_their_reasons() {
    let Some(env) = setup(true).await else { return };
    let org = env.org_prn.clone();
    env.put_target(&org).await;
    assert_eq!(env.candidates().await.recipient_key_id.as_ref(), old_key_id());
    std::fs::write(&env.key_path, NEW_PK).unwrap();
    let page = env.candidates().await;
    assert_eq!(page.recipient_key_id.as_ref(), new_key_id());
    assert_eq!((page.candidates.len(), page.next_cursor.as_str()), (1, ""));
    let good = reseal_request(&page.candidates[0]);
    let mut c = env.client();

    let short_id = pb::ResealUsageExportTargetRequest {
        expected_key_id: vec![1, 2, 3].into(),
        ..good.clone()
    };
    let status = c.reseal_usage_export_target(authed(short_id, &env.admin)).await.unwrap_err();
    assert_status(&status, Code::InvalidArgument, &support::wire(ErrorReason::UsageExportFieldInvalid));
    assert_eq!(field_of(&status).as_deref(), Some("expected_key_id"));
    let other = pb::ResealUsageExportTargetRequest {
        expected_generation: 7,
        ..good.clone()
    };
    let status = c.reseal_usage_export_target(authed(other, &env.admin)).await.unwrap_err();
    assert_status(&status, Code::Aborted, &support::wire(ErrorReason::UsageExportTargetChanged));

    assert_eq!(c.reseal_usage_export_target(authed(good.clone(), &env.admin)).await.expect("the reseal").into_inner().generation, 2);
    c.delete_usage_export_target(authed(delete(&org), &env.admin)).await.expect("delete");
    let status = c.reseal_usage_export_target(authed(good, &env.admin)).await.unwrap_err();
    assert_status(&status, Code::NotFound, &support::wire(ErrorReason::UsageExportTargetNotFound));
}

#[tokio::test]
async fn no_key_file_turns_the_service_off() {
    let Some(env) = setup(false).await else { return };
    let org = env.org_prn.clone();
    let mut c = env.client();
    let reason = support::wire(ErrorReason::CapabilityDisabled);
    for status in [
        c.get_usage_export_target(authed(get(&org), &env.admin)).await.unwrap_err(),
        c.put_usage_export_target(authed(put(&org, Some(SECRET)), &env.admin)).await.unwrap_err(),
        c.delete_usage_export_target(authed(delete(&org), &env.admin)).await.unwrap_err(),
        c.get_usage_export_route(authed(route(&org), &env.admin)).await.unwrap_err(),
        c.list_usage_export_reseal_candidates(authed(pb::ListUsageExportResealCandidatesRequest::default(), &env.admin))
            .await
            .unwrap_err(),
        c.reseal_usage_export_target(authed(pb::ResealUsageExportTargetRequest::default(), &env.admin)).await.unwrap_err(),
    ] {
        assert_status(&status, Code::Unimplemented, &reason);
        let details = tonic_types::StatusExt::get_error_details(&status);
        assert_eq!(details.error_info().and_then(|i| i.metadata.get("capability")).map(String::as_str), Some("iam.models"));
    }
}

#[tokio::test]
async fn an_unset_backend_is_refused() {
    let Some(env) = setup(true).await else { return };
    let org = env.org_prn.clone();
    let mut c = env.client();
    let no_backend = pb::PutUsageExportTargetRequest {
        settings: Some(pb::UsageExportSettings {
            endpoint: ENDPOINT.to_owned(),
            backend: None,
        }),
        ..put(&org, Some(SECRET))
    };
    let no_settings = pb::PutUsageExportTargetRequest {
        settings: None,
        ..put(&org, Some(SECRET))
    };
    let no_state = pb::PutUsageExportTargetRequest {
        state: pb::UsageExportState::Unspecified as i32,
        ..put(&org, Some(SECRET))
    };
    for (request, field) in [(no_backend, "backend"), (no_settings, "backend"), (no_state, "state")] {
        let status = c.put_usage_export_target(authed(request, &env.admin)).await.unwrap_err();
        assert_status(&status, Code::InvalidArgument, &support::wire(ErrorReason::UsageExportFieldInvalid));
        assert_eq!(field_of(&status).as_deref(), Some(field));
    }
    let status = c.put_usage_export_target(authed(put(&org, None), &env.admin)).await.unwrap_err();
    assert_status(&status, Code::FailedPrecondition, &support::wire(ErrorReason::UsageExportSecretRequired));
    let team = format!("prn:pgs:iam::{}:team/{}", env.org, Uuid::from_u128(5));
    let status = c.get_usage_export_target(authed(get(&team), &env.admin)).await.unwrap_err();
    assert_status(&status, Code::InvalidArgument, &support::wire(ErrorReason::InvalidPrn));
    assert_eq!(env.route_of(&org).await, None, "nothing was stored");
    env.put_target(&org).await;
}
