// SPDX-License-Identifier: Apache-2.0

//! The Postgres credential store against a real database (SMA-919): the round trip, the name,
//! host, placeholder and count rules across every state, the races, the generation and state
//! guards of `replace` and `update`, and the token row.

mod support;

use paigasus_agent_host::adapters::persistence::credential_store::PgCredentialStore;
use paigasus_agent_host::adapters::sandbox::description::{DescriptionSource, PgDescriptionSource};
use paigasus_agent_host_core::ids::AgentId;
use paigasus_egress_core::{CredentialRecord, CredentialState, CredentialVault, DisplayColumns, HostPattern, NewCredentialRow, ReplaceCredentialRow, SealedBlob, StateChange, VaultError};
use sea_orm::{ConnectionTrait, DatabaseConnection};
use support::inbox::{insert_inbox, migrated_postgres};
use testcontainers::ContainerAsync;
use testcontainers_modules::postgres::Postgres;
use uuid::Uuid;

const LIMIT: u32 = 32;

fn u(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

const ORG: u128 = 1;
const PRINCIPAL: u128 = 2;

fn host(s: &str) -> HostPattern {
    s.parse().expect("host pattern")
}

fn display(hosts: &[&str]) -> DisplayColumns {
    DisplayColumns {
        hosts: hosts.iter().map(|h| host(h)).collect(),
        allow_wildcard: hosts.iter().any(|h| h.starts_with("*.")),
        token_url: None,
        scopes: Vec::new(),
        placeholder_env: None,
        allow_private_cidrs: Vec::new(),
    }
}

fn sealed(tag: u8) -> SealedBlob {
    SealedBlob {
        key_id: "00112233aabbccdd".to_owned(),
        bytes: vec![tag; 40],
    }
}

fn new_row(id: u128, name: &str, hosts: &[&str]) -> NewCredentialRow {
    NewCredentialRow {
        id: u(id),
        org: u(ORG),
        principal: u(PRINCIPAL),
        name: name.to_owned(),
        kind: "static_header",
        display: display(hosts),
        sealed: sealed(1),
        actor: "prn:principal:admin".to_owned(),
    }
}

fn replace_row(id: u128, hosts: &[&str]) -> ReplaceCredentialRow {
    ReplaceCredentialRow {
        id: u(id),
        kind: "static_header",
        display: display(hosts),
        sealed: sealed(2),
        actor: "prn:principal:replacer".to_owned(),
    }
}

async fn set_state(db: &DatabaseConnection, id: Uuid, state: &str) {
    db.execute_unprepared(&format!("UPDATE credential SET state = '{state}' WHERE id = '{id}'"))
        .await
        .expect("set the state");
}

async fn seed_token(db: &DatabaseConnection, id: Uuid) {
    db.execute_unprepared(&format!(
        "INSERT INTO credential_token (credential_id, generation, sealed, key_id, expires_at, refreshed_at) VALUES ('{id}', 1, '\\x0102', 'k', now(), now())"
    ))
    .await
    .expect("seed a token row");
}

async fn token_rows(db: &DatabaseConnection, id: Uuid) -> i64 {
    support::scalar_i64(db, &format!("SELECT count(*) AS n FROM credential_token WHERE credential_id = '{id}'")).await
}

async fn store() -> Option<(ContainerAsync<Postgres>, DatabaseConnection, PgCredentialStore)> {
    let (node, _url, db) = migrated_postgres().await?;
    let vault = PgCredentialStore::new(db.clone());
    Some((node, db, vault))
}

#[tokio::test]
async fn create_get_list_round_trip() {
    let Some((_node, _db, vault)) = store().await else { return };
    let mut row = new_row(10, "github", &["api.github.com:443", "*.githubusercontent.com:443"]);
    row.kind = "oauth_refresh";
    row.display.token_url = Some("https://github.com/login/oauth/access_token".to_owned());
    row.display.scopes = vec!["repo".to_owned(), "read:org".to_owned()];
    row.display.placeholder_env = Some("GITHUB_TOKEN".to_owned());
    row.display.allow_private_cidrs = vec!["10.1.0.0/16".parse().unwrap(), "fd00::/8".parse().unwrap()];
    let want = row.display.clone();
    let created = vault.create(row, LIMIT).await.expect("create");
    assert_eq!(created.id, u(10));
    assert_eq!(created.org, u(ORG));
    assert_eq!(created.principal, u(PRINCIPAL));
    assert_eq!(created.name, "github");
    assert_eq!(created.kind, "oauth_refresh");
    assert_eq!(created.generation, 1);
    assert_eq!(created.state, CredentialState::Active);
    assert_eq!(created.display, want);
    assert_eq!(created.created_by, "prn:principal:admin");
    assert_eq!(created.updated_by, "prn:principal:admin");
    assert_eq!(created.created_at, created.updated_at);

    assert_eq!(vault.get(u(10)).await.expect("get"), Some(created.clone()));
    assert_eq!(vault.get(u(99)).await.expect("get"), None);

    // Another principal of the org, and another org.
    vault
        .create(
            NewCredentialRow {
                principal: u(3),
                ..new_row(12, "other", &["api.example.com:443"])
            },
            LIMIT,
        )
        .await
        .expect("another principal");
    vault
        .create(
            NewCredentialRow {
                org: u(9),
                ..new_row(11, "far", &["api.example.com:443"])
            },
            LIMIT,
        )
        .await
        .expect("another org");

    let ids = |v: Vec<CredentialRecord>| v.into_iter().map(|r| r.id).collect::<Vec<_>>();
    assert_eq!(ids(vault.list(u(ORG), None, None, 10).await.expect("list org")), vec![u(10), u(12)]);
    assert_eq!(ids(vault.list(u(ORG), Some(u(PRINCIPAL)), None, 10).await.expect("list principal")), vec![u(10)]);
    assert_eq!(ids(vault.list(u(ORG), None, Some(u(10)), 10).await.expect("list after")), vec![u(12)]);
    assert_eq!(ids(vault.list(u(ORG), None, None, 1).await.expect("list limit")), vec![u(10)]);
    assert_eq!(vault.list(u(ORG), None, None, 10).await.expect("list")[0], created);
}

#[tokio::test]
async fn the_record_has_no_blob_and_the_display_columns() {
    let Some((_node, db, vault)) = store().await else { return };
    let created = vault.create(new_row(10, "a", &["api.example.com:443"]), LIMIT).await.expect("create");
    // The blob and the key id are stored as given.
    let blob = support::scalar_bool(
        &db,
        &format!(
            "SELECT sealed = decode(repeat('01', 40), 'hex') AND key_id = '00112233aabbccdd' AS v FROM credential WHERE id = '{}'",
            u(10)
        ),
    )
    .await;
    assert!(blob, "the sealed blob and the key id are stored");
    // The hosts are stored as `host:port` text.
    let hosts = support::scalar_bool(&db, &format!("SELECT hosts = ARRAY['api.example.com:443'] AS v FROM credential WHERE id = '{}'", u(10))).await;
    assert!(hosts);
    // The record has no field that holds the blob: its Debug output has no byte of it.
    let debug = format!("{created:?}");
    assert!(!debug.contains("sealed") && !debug.contains("00112233aabbccdd"), "{debug}");
    assert_eq!(created.display, display(&["api.example.com:443"]));
}

#[tokio::test]
async fn a_duplicate_name_is_name_taken() {
    let Some((_node, _db, vault)) = store().await else { return };
    vault.create(new_row(10, "same", &["a.example.com:443"]), LIMIT).await.expect("create");
    let err = vault.create(new_row(11, "same", &["b.example.com:443"]), LIMIT).await.expect_err("the same name");
    assert_eq!(err, VaultError::NameTaken);
    assert_eq!(vault.get(u(11)).await.expect("get"), None);
    // Another principal may use the name.
    vault
        .create(
            NewCredentialRow {
                principal: u(3),
                ..new_row(12, "same", &["a.example.com:443"])
            },
            LIMIT,
        )
        .await
        .expect("another principal");
    // A rename to a taken name is refused too.
    vault.create(new_row(13, "other", &["c.example.com:443"]), LIMIT).await.expect("create");
    assert_eq!(vault.update(u(13), Some("same"), None, "x").await, Err(VaultError::NameTaken));
}

#[tokio::test]
async fn overlapping_hosts_in_any_state_are_refused() {
    let Some((_node, db, vault)) = store().await else { return };
    vault.create(new_row(10, "a", &["*.example.com:443"]), LIMIT).await.expect("create");
    set_state(&db, u(10), "disabled").await;
    let err = vault.create(new_row(11, "b", &["api.example.com:443"]), LIMIT).await.expect_err("overlaps a disabled credential");
    assert_eq!(err, VaultError::HostsOverlap);
    for state in ["needs_reauthorization", "unreadable"] {
        set_state(&db, u(10), state).await;
        assert_eq!(vault.create(new_row(11, "b", &["api.example.com:443"]), LIMIT).await, Err(VaultError::HostsOverlap), "{state}");
    }
    // Another port, another principal: no overlap.
    vault.create(new_row(11, "b", &["api.example.com:8443"]), LIMIT).await.expect("another port");
    vault
        .create(
            NewCredentialRow {
                principal: u(3),
                ..new_row(12, "c", &["api.example.com:443"])
            },
            LIMIT,
        )
        .await
        .expect("another principal");
    // A replace that moves onto the hosts of a sibling is refused; its own hosts do not count.
    assert_eq!(vault.replace(replace_row(11, &["x.example.com:443"]), 1).await, Err(VaultError::HostsOverlap));
    vault.replace(replace_row(11, &["api.example.com:8443", "other.test:8443"]), 1).await.expect("its own hosts");
}

#[tokio::test]
async fn concurrent_overlapping_creates_store_one() {
    let Some((_node, db, vault)) = store().await else { return };
    for round in 0..5u128 {
        let a = vault.clone();
        let b = vault.clone();
        let base = 100 + round * 10;
        let host_a = format!("api{round}.example.com:443");
        let host_b = "*.example.com:443".to_owned();
        let one = tokio::spawn(async move { a.create(new_row(base, &format!("a{round}"), &[&host_a]), LIMIT).await });
        let two = tokio::spawn(async move { b.create(new_row(base + 1, &format!("b{round}"), &[&host_b]), LIMIT).await });
        let results = [one.await.expect("join"), two.await.expect("join")];
        let ok = results.iter().filter(|r| r.is_ok()).count();
        assert_eq!(ok, 1, "round {round}: {results:?}");
        assert!(results.iter().any(|r| r == &Err(VaultError::HostsOverlap)), "round {round}: {results:?}");
        db.execute_unprepared("DELETE FROM credential").await.expect("clean up");
    }
}

#[tokio::test]
async fn the_33rd_credential_is_refused() {
    let Some((_node, db, vault)) = store().await else { return };
    for n in 0..32u128 {
        vault.create(new_row(100 + n, &format!("c{n}"), &[&format!("h{n}.example.com:443")]), LIMIT).await.expect("create");
    }
    // A disabled credential still counts.
    set_state(&db, u(100), "disabled").await;
    let err = vault.create(new_row(200, "c32", &["h32.example.com:443"]), LIMIT).await.expect_err("the 33rd");
    assert_eq!(err, VaultError::LimitReached);
    assert!(vault.delete(u(101)).await.expect("delete"));
    vault.create(new_row(200, "c32", &["h32.example.com:443"]), LIMIT).await.expect("room again");
}

#[tokio::test]
async fn a_duplicate_placeholder_is_refused() {
    let Some((_node, db, vault)) = store().await else { return };
    let mut first = new_row(10, "a", &["a.example.com:443"]);
    first.display.placeholder_env = Some("API_TOKEN".to_owned());
    vault.create(first, LIMIT).await.expect("create");
    set_state(&db, u(10), "disabled").await;
    let mut second = new_row(11, "b", &["b.example.com:443"]);
    second.display.placeholder_env = Some("API_TOKEN".to_owned());
    assert_eq!(vault.create(second, LIMIT).await, Err(VaultError::PlaceholderTaken));
    let mut other = new_row(11, "b", &["b.example.com:443"]);
    other.display.placeholder_env = Some("OTHER_TOKEN".to_owned());
    vault.create(other, LIMIT).await.expect("another placeholder");
    // No placeholder never collides.
    vault.create(new_row(12, "c", &["c.example.com:443"]), LIMIT).await.expect("none");
    vault.create(new_row(13, "d", &["d.example.com:443"]), LIMIT).await.expect("none again");
    // A replace keeps its own placeholder.
    let mut again = replace_row(11, &["b.example.com:443"]);
    again.display.placeholder_env = Some("OTHER_TOKEN".to_owned());
    vault.replace(again, 1).await.expect("its own placeholder");
    let mut taken = replace_row(11, &["b.example.com:443"]);
    taken.display.placeholder_env = Some("API_TOKEN".to_owned());
    assert_eq!(vault.replace(taken, 2).await, Err(VaultError::PlaceholderTaken));
}

#[tokio::test]
async fn replace_increments_generation_and_deletes_the_token_row() {
    let Some((_node, db, vault)) = store().await else { return };
    let created = vault.create(new_row(10, "a", &["a.example.com:443"]), LIMIT).await.expect("create");
    seed_token(&db, u(10)).await;
    assert_eq!(token_rows(&db, u(10)).await, 1);
    let mut row = replace_row(10, &["a.example.com:443", "b.example.com:443"]);
    row.kind = "basic";
    let replaced = vault.replace(row, 1).await.expect("replace");
    assert_eq!(replaced.generation, 2);
    assert_eq!(replaced.kind, "basic");
    assert_eq!(replaced.state, CredentialState::Active);
    assert_eq!(replaced.display, display(&["a.example.com:443", "b.example.com:443"]));
    assert_eq!(replaced.updated_by, "prn:principal:replacer");
    assert_eq!(replaced.created_by, "prn:principal:admin");
    assert_eq!(replaced.created_at, created.created_at);
    assert_eq!(token_rows(&db, u(10)).await, 0, "the token row is deleted");
    let blob = support::scalar_bool(&db, &format!("SELECT sealed = decode(repeat('02', 40), 'hex') AS v FROM credential WHERE id = '{}'", u(10))).await;
    assert!(blob, "the new blob is stored");
    assert_eq!(vault.replace(replace_row(99, &["z.example.com:443"]), 1).await, Err(VaultError::NotFound));
}

#[tokio::test]
async fn a_replace_with_a_stale_generation_is_refused() {
    let Some((_node, db, vault)) = store().await else { return };
    vault.create(new_row(10, "a", &["a.example.com:443"]), LIMIT).await.expect("create");
    vault.replace(replace_row(10, &["a.example.com:443"]), 1).await.expect("the first replace");
    seed_token(&db, u(10)).await;
    assert_eq!(vault.replace(replace_row(10, &["a.example.com:443"]), 1).await, Err(VaultError::Changed));
    let got = vault.get(u(10)).await.expect("get").expect("some");
    assert_eq!(got.generation, 2, "the refused replace wrote nothing");
    assert_eq!(token_rows(&db, u(10)).await, 1, "the refused replace kept the token row");
}

#[tokio::test]
async fn replace_keeps_a_disabled_state() {
    let Some((_node, _db, vault)) = store().await else { return };
    vault.create(new_row(10, "a", &["a.example.com:443"]), LIMIT).await.expect("create");
    let change = StateChange {
        from: CredentialState::Active,
        to: CredentialState::Disabled,
    };
    vault.update(u(10), None, Some(change), "x").await.expect("disable");
    let replaced = vault.replace(replace_row(10, &["a.example.com:443"]), 1).await.expect("replace");
    assert_eq!(replaced.state, CredentialState::Disabled);
    assert_eq!(replaced.generation, 2);
}

/// Spec §6.1, preflight F7: a disable does not change `generation`. A caller that read the row
/// `active` and replaces it after a disable committed must not write `active` back.
#[tokio::test]
async fn a_disable_between_read_and_replace_stays_disabled() {
    let Some((_node, _db, vault)) = store().await else { return };
    vault.create(new_row(10, "a", &["a.example.com:443"]), LIMIT).await.expect("create");
    let read = vault.get(u(10)).await.expect("get").expect("some");
    assert_eq!(read.state, CredentialState::Active);
    let change = StateChange {
        from: CredentialState::Active,
        to: CredentialState::Disabled,
    };
    let disabled = vault.update(u(10), None, Some(change), "admin").await.expect("disable");
    assert_eq!(disabled.generation, read.generation, "a disable does not bump the generation");
    let replaced = vault.replace(replace_row(10, &["a.example.com:443"]), read.generation).await.expect("the generation is still current");
    assert_eq!(replaced.state, CredentialState::Disabled);
    assert_eq!(vault.get(u(10)).await.expect("get").expect("some").state, CredentialState::Disabled);
}

#[tokio::test]
async fn an_update_from_a_stale_state_is_changed() {
    let Some((_node, db, vault)) = store().await else { return };
    vault.create(new_row(10, "a", &["a.example.com:443"]), LIMIT).await.expect("create");
    set_state(&db, u(10), "disabled").await;
    let change = StateChange {
        from: CredentialState::Active,
        to: CredentialState::Disabled,
    };
    assert_eq!(vault.update(u(10), Some("renamed"), Some(change), "x").await, Err(VaultError::Changed));
    let got = vault.get(u(10)).await.expect("get").expect("some");
    assert_eq!(got.name, "a", "a refused update writes nothing");
    assert_eq!(vault.update(u(99), None, Some(change), "x").await, Err(VaultError::NotFound));
    // The right source state applies; a rename alone needs no state.
    let enable = StateChange {
        from: CredentialState::Disabled,
        to: CredentialState::Active,
    };
    let enabled = vault.update(u(10), None, Some(enable), "enabler").await.expect("enable");
    assert_eq!(enabled.state, CredentialState::Active);
    assert_eq!(enabled.updated_by, "enabler");
    let renamed = vault.update(u(10), Some("renamed"), None, "renamer").await.expect("rename");
    assert_eq!(renamed.name, "renamed");
    assert_eq!(renamed.state, CredentialState::Active);
    assert_eq!(renamed.generation, 1);
}

#[tokio::test]
async fn replace_resets_needs_reauthorization_to_active() {
    let Some((_node, db, vault)) = store().await else { return };
    vault.create(new_row(10, "a", &["a.example.com:443"]), LIMIT).await.expect("create");
    set_state(&db, u(10), "needs_reauthorization").await;
    let replaced = vault.replace(replace_row(10, &["a.example.com:443"]), 1).await.expect("replace");
    assert_eq!(replaced.state, CredentialState::Active);
    set_state(&db, u(10), "unreadable").await;
    let replaced = vault.replace(replace_row(10, &["a.example.com:443"]), 2).await.expect("replace");
    assert_eq!(replaced.state, CredentialState::Active);
}

#[tokio::test]
async fn delete_cascades_the_token_row() {
    let Some((_node, db, vault)) = store().await else { return };
    vault.create(new_row(10, "a", &["a.example.com:443"]), LIMIT).await.expect("create");
    seed_token(&db, u(10)).await;
    assert!(vault.delete(u(10)).await.expect("delete"));
    assert_eq!(token_rows(&db, u(10)).await, 0);
    assert_eq!(vault.get(u(10)).await.expect("get"), None);
    assert!(!vault.delete(u(10)).await.expect("a second delete"));
}

#[tokio::test]
async fn has_inbox_cases() {
    let Some((_node, db, vault)) = store().await else { return };
    assert!(!vault.has_inbox(u(ORG), u(PRINCIPAL)).await.expect("no inbox"));
    insert_inbox(&db, u(ORG), u(50), u(60), u(PRINCIPAL)).await;
    assert!(vault.has_inbox(u(ORG), u(PRINCIPAL)).await.expect("an inbox"));
    assert!(!vault.has_inbox(u(9), u(PRINCIPAL)).await.expect("another org"));
    assert!(!vault.has_inbox(u(ORG), u(3)).await.expect("another principal"));
}

#[tokio::test]
async fn the_pg_source_reads_active_credentials_and_covered_domains() {
    let Some((_node, db, vault)) = store().await else { return };
    let mut github = new_row(10, "github", &["api.github.com:443"]);
    github.display.placeholder_env = Some("GITHUB_TOKEN".to_owned());
    vault.create(github, LIMIT).await.expect("active");
    vault.create(new_row(11, "stale", &["api.example.com:443"]), LIMIT).await.expect("stale");
    set_state(&db, u(11), "needs_reauthorization").await;
    vault
        .create(
            NewCredentialRow {
                principal: u(3),
                ..new_row(12, "other", &["api.other.org:443"])
            },
            LIMIT,
        )
        .await
        .expect("another principal");
    let agent = u(50);
    support::inbox::insert_agent(&db, u(ORG), agent, "scripted", "test", &[]).await;
    db.execute_unprepared(&format!("UPDATE agent SET egress_domains = ARRAY['api.example.com', 'other.org'] WHERE id = '{agent}'"))
        .await
        .expect("set the domains");
    let source = PgDescriptionSource::new(db.clone(), vec![host("api.example.com:443")], LIMIT);
    let data = source.read(u(ORG), u(PRINCIPAL), &AgentId::new(u(ORG), agent)).await.expect("read");
    assert_eq!(data.credentials.len(), 1, "{data:?}");
    assert_eq!(data.credentials[0].name, "github");
    assert_eq!(data.credentials[0].hosts, vec!["api.github.com:443".to_owned()]);
    assert_eq!(data.credentials[0].placeholder_env.as_deref(), Some("GITHUB_TOKEN"));
    assert_eq!(data.egress_domains, vec!["api.example.com".to_owned()]);
    // The row of the agent belongs to `ORG`. A read for another org gives none of its domains.
    let foreign = source.read(u(9), u(PRINCIPAL), &AgentId::new(u(9), agent)).await.expect("read");
    assert!(foreign.egress_domains.is_empty(), "{foreign:?}");
    // An agent with no row gives no domain and no error.
    let missing = source.read(u(ORG), u(PRINCIPAL), &AgentId::new(u(ORG), u(51))).await.expect("read");
    assert!(missing.egress_domains.is_empty(), "{missing:?}");
    assert_eq!(missing.credentials.len(), 1, "the credentials do not depend on the agent row");
}
