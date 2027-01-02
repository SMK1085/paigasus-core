// SPDX-License-Identifier: Apache-2.0

//! The rotation of the gateway key, end to end (SMA-994): real Postgres, the real gRPC server and
//! the real seal library. The test does the work of the operator command. The gateway tests use a
//! fake IAM, so only these tests prove the SQL filter, the lock and the AAD together.

mod support;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use paigasus_iam::adapters::grpc;
use paigasus_iam::adapters::http::AppState;
use paigasus_iam::adapters::persistence::{PgModelRegistryRepository, SeaOrmUnitOfWork};
use paigasus_iam_core::authz::model::root_prn;
use paigasus_iam_core::model_registry::{CredentialRow, ModelRegistryRepository, OwnerScope};
use paigasus_iam_core::{PrincipalId, UnitOfWork};
use paigasus_kernel::Prn;
use paigasus_proto::paigasus::iam::v1 as pb;
use paigasus_proto::paigasus::iam::v1::model_service_client::ModelServiceClient;
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use support::model_reseal::{NEW_PK, NEW_SK, OLD_PK, OLD_SK, Sealed, new_key_id, old_key_id, ring};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tonic::transport::Channel;
use tonic::{Code, Request, Status};
use uuid::Uuid;

struct Env {
    _node: support::TestPostgres,
    _dir: TempDir,
    key_path: PathBuf,
    state: AppState,
    client: ModelServiceClient<Channel>,
    server: JoinHandle<()>,
    admin: String,
    admin_id: PrincipalId,
    /// The API key of a service account with `model_credential_resealer` at Root, and no more.
    resealer: String,
    org: Uuid,
    org_prn: String,
}

impl Drop for Env {
    fn drop(&mut self) {
        self.server.abort();
    }
}

/// IAM seals to the old key at the start.
async fn setup() -> Option<Env> {
    let (node, db) = support::start_migrated_postgres().await?;
    let dir = TempDir::new().expect("tempdir");
    let key_path = dir.path().join("model.pub");
    std::fs::write(&key_path, OLD_PK).unwrap();
    let idp = support::start_mock_idp().await;
    let mut cfg = support::test_config(&idp);
    cfg.model_credentials.recipient_public_key_file = Some(key_path.clone());
    let state = AppState::new(db, &cfg).await.expect("AppState::new").with_models(&cfg.model_credentials, &cfg.models);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    let incoming = tokio_stream::wrappers::TcpListenerStream::new(listener);
    let router = grpc::router(state.clone(), Duration::from_secs(30)).await;
    let server = tokio::spawn(async move {
        router.serve_with_incoming(incoming).await.unwrap();
    });
    let channel = tonic::transport::Endpoint::new(format!("http://{addr}")).unwrap().connect().await.unwrap();
    let admin = idp.bearer("model-admin", Some("model-admin@example.com"), "paigasus", 3600);
    let admin_prn = Prn::parse(&support::provision_platform_admin(&state, &admin).await).unwrap();
    let admin_id = PrincipalId::from_prn(admin_prn.clone());
    let (_, resealer, account) = support::gateway_key_without_grant(&state, &admin_prn).await;
    state
        .roles
        .grant(&admin_prn, &account, "model_credential_resealer", &root_prn().canonical())
        .await
        .expect("grant model_credential_resealer at Root");
    let org = state.orgs.create(&admin_id, "acme", "Acme").await.expect("the organization").organization.id;
    Some(Env {
        _node: node,
        _dir: dir,
        key_path,
        state,
        client: ModelServiceClient::new(channel),
        server,
        admin,
        admin_id,
        resealer,
        org: org.uuid(),
        org_prn: org.canonical(),
    })
}

/// The provider and the base URL of a credential.
const ANTHROPIC: (pb::ModelProvider, Option<&str>) = (pb::ModelProvider::Anthropic, None);

fn authed<T>(msg: T, token: &str) -> Request<T> {
    let mut req = Request::new(msg);
    support::grpc_bearer(&mut req, token);
    req
}

fn secret(v: &str) -> Option<pb::ModelCredentialSecret> {
    Some(pb::ModelCredentialSecret {
        source: Some(pb::model_credential_secret::Source::Value(v.to_owned())),
    })
}

/// The AAD fields and the blob of a candidate, as the operator command reads them.
fn sealed_of_candidate(c: &pb::ResealCandidate) -> Sealed {
    Sealed {
        scope_prn: c.scope_prn.clone(),
        credential_id: c.credential_id.clone(),
        provider: match pb::ModelProvider::try_from(c.provider) {
            Ok(pb::ModelProvider::Anthropic) => "anthropic",
            Ok(pb::ModelProvider::Openai) => "openai",
            Ok(pb::ModelProvider::OpenaiCompatible) => "openai_compatible",
            other => panic!("not a provider of this test: {other:?}"),
        },
        base_url: c.base_url.clone(),
        generation: c.generation,
        blob: c.sealed.as_ref().expect("a candidate carries its blob").blob.to_vec(),
    }
}

/// The same, from the stored row.
fn sealed_of_row(row: &CredentialRow, scope_prn: &str) -> Sealed {
    Sealed {
        scope_prn: scope_prn.to_owned(),
        credential_id: row.id.to_string(),
        provider: row.provider.as_str(),
        base_url: row.base_url.clone(),
        generation: row.generation,
        blob: row.sealed.clone().expect("a stored blob"),
    }
}

/// The request that the operator command sends for `old`, a blob of the old key.
fn reseal_request(old: &Sealed) -> pb::ResealModelCredentialRequest {
    pb::ResealModelCredentialRequest {
        scope_prn: old.scope_prn.clone(),
        credential_id: old.credential_id.clone(),
        expected_generation: old.generation,
        expected_key_id: old_key_id().to_vec().into(),
        sealed_blob: old.reseal().into(),
    }
}

impl Env {
    async fn put(&self, scope_prn: &str, name: &str, key: &str, state: pb::ModelState, (provider, base_url): (pb::ModelProvider, Option<&str>)) {
        let request = pb::PutModelCredentialRequest {
            scope_prn: scope_prn.to_owned(),
            name: name.to_owned(),
            provider: provider as i32,
            base_url: base_url.map(str::to_owned),
            state: state as i32,
            secret: secret(key),
            id: None,
        };
        self.client.clone().put_model_credential(authed(request, &self.admin)).await.expect("the put");
    }

    async fn replace(&self, name: &str, key: &str) -> Result<(), Status> {
        let request = pb::ReplaceModelCredentialSecretRequest {
            scope_prn: self.org_prn.clone(),
            name: name.to_owned(),
            secret: secret(key),
            provider: None,
            base_url: None,
            clear_base_url: false,
        };
        self.client.clone().replace_model_credential_secret(authed(request, &self.admin)).await.map(|_| ())
    }

    async fn list(&self, cursor: &str, limit: u32) -> pb::ListResealCandidatesResponse {
        let request = pb::ListResealCandidatesRequest {
            cursor: cursor.to_owned(),
            limit,
            reseals_usage_export: false,
        };
        self.client.clone().list_reseal_candidates(authed(request, &self.resealer)).await.expect("the list").into_inner()
    }

    async fn reseal(&self, request: pb::ResealModelCredentialRequest) -> Result<i64, Status> {
        Ok(self.client.clone().reseal_model_credential(authed(request, &self.resealer)).await?.into_inner().generation)
    }

    /// The stored rows of one owner scope, with no use case between.
    async fn rows(&self, org: Uuid, owner: OwnerScope) -> Vec<CredentialRow> {
        PgModelRegistryRepository::new(self.state.db.clone()).credentials(org, owner).await.expect("the stored rows")
    }

    /// Each audit row as text, with every column.
    async fn audit_rows(&self) -> Vec<String> {
        let sql = "SELECT row_to_json(a)::text AS line FROM audit_log a";
        let rows = self.state.db.query_all_raw(Statement::from_string(DbBackend::Postgres, sql)).await.expect("the audit rows");
        rows.iter().map(|r| r.try_get::<String>("", "line").unwrap()).collect()
    }
}

#[tokio::test]
async fn a_rotation_reseals_every_credential() {
    let Some(env) = setup().await else { return };
    let team = env.state.teams.create(env.org, "core", "Core", &env.admin_id).await.expect("team").node.id;
    let project_team = env.state.teams.create(env.org, "ops", "Ops", &env.admin_id).await.expect("team").node.id;
    let project = env.state.projects.create(project_team.uuid(), "app", "App", &env.admin_id).await.expect("project").node.id;
    let old_org = env.state.orgs.create(&env.admin_id, "globex", "Globex").await.expect("organization").organization.id;

    // Each owner scope, with the number of the canary key.
    let (active, disabled) = (pb::ModelState::Active, pb::ModelState::Disabled);
    let openai = (pb::ModelProvider::Openai, None);
    let compatible = (pb::ModelProvider::OpenaiCompatible, Some("https://llm.example.test/prefix"));
    env.put(&env.org_prn, "active", "sk-canary-1", active, ANTHROPIC).await;
    env.put(&env.org_prn, "disabled", "sk-canary-2", disabled, compatible).await;
    env.put(&old_org.canonical(), "in-org", "sk-canary-3", active, openai).await;
    env.put(&team.canonical(), "in-team", "sk-canary-4", active, compatible).await;
    env.put(&project.canonical(), "in-project", "sk-canary-5", active, ANTHROPIC).await;
    env.state.orgs.archive(old_org.uuid(), &env.admin_id).await.expect("archive the organization");
    env.state.teams.archive(team.uuid(), &env.admin_id).await.expect("archive the team");
    env.state.projects.archive(project.uuid(), &env.admin_id).await.expect("archive the project");

    let before = env.list("", 0).await;
    assert_eq!(before.recipient_key_id.as_ref(), old_key_id());
    assert!(before.candidates.is_empty(), "each blob is sealed to the current key");

    std::fs::write(&env.key_path, NEW_PK).unwrap();
    let (mut cursor, mut pages, mut opened) = (String::new(), Vec::new(), Vec::new());
    loop {
        let page = env.list(&cursor, 2).await;
        assert_eq!(page.recipient_key_id.as_ref(), new_key_id());
        pages.push(page.candidates.len());
        for candidate in &page.candidates {
            let old = sealed_of_candidate(candidate);
            opened.push(old.open(&ring(&[OLD_SK, NEW_SK])).expect("the ring of both keys opens the blob"));
            assert_eq!(env.reseal(reseal_request(&old)).await.expect("the reseal"), old.generation + 1);
        }
        if page.next_cursor.is_empty() {
            break;
        }
        assert!(page.next_cursor > cursor, "the cursor increases");
        cursor = page.next_cursor;
    }
    assert_eq!(pages, [2, 2, 1]);
    opened.sort_unstable();
    assert_eq!(opened, ["sk-canary-1", "sk-canary-2", "sk-canary-3", "sk-canary-4", "sk-canary-5"]);
    assert!(env.list("", 0).await.candidates.is_empty(), "no candidate stays");

    let new_only = ring(&[NEW_SK]);
    let mut stored = Vec::new();
    for (org, owner, scope_prn) in [
        (env.org, OwnerScope::Org, env.org_prn.clone()),
        (old_org.uuid(), OwnerScope::Org, old_org.canonical()),
        (env.org, OwnerScope::Team(team.uuid()), team.canonical()),
        (env.org, OwnerScope::Project(project.uuid()), project.canonical()),
    ] {
        for row in env.rows(org, owner).await {
            assert_eq!(row.generation, 2, "{}", row.name);
            stored.push((row.name.clone(), sealed_of_row(&row, &scope_prn).open(&new_only)));
        }
    }
    stored.sort_unstable();
    let want = [("active", 1), ("disabled", 2), ("in-org", 3), ("in-project", 5), ("in-team", 4)];
    assert_eq!(stored, want.map(|(name, n)| (name.to_owned(), Ok(format!("sk-canary-{n}")))));

    let audit = env.audit_rows().await;
    assert_eq!(audit.iter().filter(|line| line.contains("\"ResealModelCredential\"")).count(), 5);
    assert!(!audit.iter().any(|line| line.contains("canary")), "an audit row holds a vendor key");
}

/// Spec A3: a reseal of the old blob never overwrites a vendor key that an admin sets at the same
/// time.
#[tokio::test(flavor = "multi_thread")]
async fn a_replace_during_a_reseal_always_wins() {
    let Some(env) = setup().await else { return };
    env.put(&env.org_prn, "main", "sk-canary-first", pb::ModelState::Active, ANTHROPIC).await;
    let both = ring(&[OLD_SK, NEW_SK]);
    let (mut resealed, mut refused) = (0, 0);
    for round in 0..20_u64 {
        // Each round starts with a blob of the old key, and IAM has the new key.
        std::fs::write(&env.key_path, OLD_PK).unwrap();
        env.replace("main", &format!("sk-canary-old-{round}")).await.expect("the start of the round");
        std::fs::write(&env.key_path, NEW_PK).unwrap();
        let page = env.list("", 0).await;
        assert_eq!(page.candidates.len(), 1, "round {round}");
        let request = reseal_request(&sealed_of_candidate(&page.candidates[0]));

        // A small delay of the one side or of the other side gives both orders.
        let delay = Duration::from_millis(round / 2);
        let (replace_delay, reseal_delay) = if round % 2 == 0 { (delay, Duration::ZERO) } else { (Duration::ZERO, delay) };
        let new_key = format!("sk-canary-new-{round}");
        let (replaced, reseal) = tokio::join!(
            async {
                tokio::time::sleep(replace_delay).await;
                env.replace("main", &new_key).await
            },
            async {
                tokio::time::sleep(reseal_delay).await;
                env.reseal(request).await
            },
        );
        replaced.unwrap_or_else(|e| panic!("round {round}: the replace failed: {e:?}"));
        match reseal {
            Ok(_) => resealed += 1,
            Err(status) => {
                assert_eq!(
                    (status.code(), support::reason_of(&status).as_str()),
                    (Code::Aborted, "model-credential-changed"),
                    "round {round}: {status:?}"
                );
                refused += 1;
            }
        }
        let rows = env.rows(env.org, OwnerScope::Org).await;
        assert_eq!(sealed_of_row(&rows[0], &env.org_prn).open(&both), Ok(new_key), "round {round}: the new vendor key stays");
    }
    println!("reseal first: {resealed}, replace first: {refused}");
}

/// The fixed order of the same race: a replace wrote its row and did not commit yet. The reseal
/// waits at the registry lock of the organization, then it sees the new row and refuses.
#[tokio::test]
async fn a_reseal_waits_for_an_open_replace_and_then_refuses() {
    let Some(env) = setup().await else { return };
    env.put(&env.org_prn, "main", "sk-canary-old", pb::ModelState::Active, ANTHROPIC).await;
    std::fs::write(&env.key_path, NEW_PK).unwrap();
    let old = sealed_of_candidate(&env.list("", 0).await.candidates[0]);
    let row = env.rows(env.org, OwnerScope::Org).await.remove(0);

    let repo = PgModelRegistryRepository::new(env.state.db.clone());
    let tx = SeaOrmUnitOfWork::new(env.state.db.clone()).begin().await.expect("the transaction of the replace");
    repo.lock_org(&*tx, env.org).await.expect("the registry lock");
    let replaced = CredentialRow {
        sealed: Some(old.seal_next("sk-canary-new")),
        generation: row.generation + 1,
        ..row
    };
    repo.upsert_credential_in(&*tx, &replaced).await.expect("the write of the replace");

    let (mut client, request) = (env.client.clone(), authed(reseal_request(&old), &env.resealer));
    let reseal = tokio::spawn(async move { client.reseal_model_credential(request).await });
    let waiting = "SELECT count(*) AS n FROM pg_locks WHERE locktype = 'advisory' AND NOT granted \
                   AND database = (SELECT oid FROM pg_database WHERE datname = current_database())";
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let found = env.state.db.query_one_raw(Statement::from_string(DbBackend::Postgres, waiting)).await.unwrap().unwrap();
        if found.try_get::<i64>("", "n").unwrap() > 0 {
            break;
        }
        assert!(!reseal.is_finished(), "the reseal did not wait for the open replace: {:?}", reseal.await);
        assert!(std::time::Instant::now() < deadline, "the reseal does not wait at the registry lock");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tx.commit().await.expect("the commit of the replace");

    let status = reseal.await.expect("the reseal task").expect_err("the reseal is refused");
    assert_eq!((status.code(), support::reason_of(&status).as_str()), (Code::Aborted, "model-credential-changed"), "{status:?}");
    assert_eq!(env.rows(env.org, OwnerScope::Org).await, [replaced], "the row of the replace stays");
}
