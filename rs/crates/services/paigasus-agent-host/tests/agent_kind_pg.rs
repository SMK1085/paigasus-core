// SPDX-License-Identifier: Apache-2.0

//! The kind filters of SMA-1039 spec 5.5: one test for each statement that reads `agent` and does
//! not go through an inbox. Each test fails when the filter of its statement is removed.
//!
//! A new statement that reads `agent` and does not go through an inbox must name the kind. Add its
//! test here.
//!
//! The database refuses an inbox of an external agent and a side row of a hosted agent. A test of a
//! filter behind such a key first drops the key in its own database, so that only the filter is left.

mod support;

use std::sync::Arc;
use std::time::Duration;

use paigasus_agent_host::adapters::persistence::agent_registry::{self, PgAgentRegistry, warn_unknown_models};
use paigasus_agent_host::adapters::persistence::external_agents::{self, PgExternalAgentRegistry};
use paigasus_agent_host::adapters::persistence::lease_store::{PgInboxSampler, PgLeaseStore};
use paigasus_agent_host::application::inbox_sampler::InboxSampler;
use paigasus_agent_host_core::context::ContextPolicy;
use paigasus_agent_host_core::external_agent::{CredentialChange, ExternalAgentPatch, NewCredential, ResealWrite};
use paigasus_agent_host_core::ids::{AgentId, InboxId, PrincipalId};
use paigasus_agent_host_core::ports::{AgentRegistry, ExternalAgentRegistry, LeaseRepository};
use paigasus_agent_host_core::registry::{AgentFields, GatewayModels, PageRequest, RegistryError};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement, Value};
use support::external::{blob, external_fields, key_author, register};
use support::inbox::{insert_agent, migrated_postgres};
use support::lease::insert_pending_event;
use support::memory_registry::FixedCapabilities;
use uuid::Uuid;

const PAGE: PageRequest = PageRequest { size: 100, after: None };

fn u(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

fn org() -> Uuid {
    u(0x500)
}

fn hosted() -> AgentId {
    AgentId::new(org(), u(0x700))
}

fn external() -> AgentId {
    AgentId::new(org(), u(0x701))
}

/// One hosted agent and one external agent in one org. The label of the external agent is `ext`.
async fn two_kinds() -> Option<(support::TestPostgres, DatabaseConnection)> {
    let (node, _url, db) = migrated_postgres().await?;
    insert_agent(&db, org(), hosted().uuid(), "scripted", "Be brief.", &[]).await;
    register(&db, &external(), "ext").await;
    Some((node, db))
}

/// As [`two_kinds`], and the hosted agent also has the two side rows of an external agent. The key
/// that refuses this state is dropped.
async fn hosted_with_side_rows() -> Option<(support::TestPostgres, DatabaseConnection)> {
    let (node, db) = two_kinds().await?;
    let (org, agent) = (org(), hosted().uuid());
    for sql in [
        "ALTER TABLE agent_external DROP CONSTRAINT agent_external_agent_fk".to_owned(),
        format!("INSERT INTO agent_external (org_id, agent_id, description, url, protocol) VALUES ('{org}', '{agent}', '', 'https://hosted.example.com/', 'ag_ui')"),
        format!("INSERT INTO agent_observation (org_id, agent_id) VALUES ('{org}', '{agent}')"),
    ] {
        db.execute_unprepared(&sql).await.expect("the side rows");
    }
    Some((node, db))
}

fn stmt(sql: &str, values: Vec<Value>) -> Statement {
    Statement::from_sql_and_values(DatabaseBackend::Postgres, sql, values)
}

/// The key of an agent as the first two parameters of a statement.
fn key(agent: &AgentId) -> Vec<Value> {
    vec![agent.org().into(), agent.uuid().into()]
}

async fn rows(db: &DatabaseConnection, sql: &str, values: Vec<Value>) -> usize {
    db.query_all_raw(stmt(sql, values)).await.expect("the statement runs").len()
}

fn hosted_fields(name: &str, model: &str) -> AgentFields {
    AgentFields {
        name: name.to_owned(),
        model_id: model.to_owned(),
        instructions: "Be brief.".to_owned(),
        tool_names: Vec::new(),
        context: ContextPolicy::default(),
        egress_domains: Vec::new(),
    }
}

// Number 1.

#[tokio::test]
async fn get_agent_does_not_see_an_external_agent() {
    let Some((_node, db)) = two_kinds().await else { return };
    let registry = PgAgentRegistry::new(db);
    assert_eq!(registry.get(external().uuid()).await, Ok(None));
    assert!(registry.get(hosted().uuid()).await.expect("get").is_some());
}

#[tokio::test]
async fn list_agents_does_not_show_an_external_agent() {
    let Some((_node, db)) = two_kinds().await else { return };
    let page = PgAgentRegistry::new(db).list(org(), true, PAGE).await.expect("list");
    assert_eq!(page.items.iter().map(|a| a.definition.id.clone()).collect::<Vec<_>>(), [hosted()]);
}

// Number 2.

#[tokio::test]
async fn the_row_lock_of_an_update_does_not_take_an_external_agent() {
    let Some((_node, db)) = two_kinds().await else { return };
    assert_eq!(rows(&db, agent_registry::LOCK_AGENT_ROW_SQL, key(&external())).await, 0);
    assert_eq!(rows(&db, agent_registry::LOCK_AGENT_ROW_SQL, key(&hosted())).await, 1);
}

/// The values are empty, so that the table check of an external agent accepts them. Only the filter
/// keeps the row.
#[tokio::test]
async fn the_update_of_an_agent_does_not_change_an_external_agent() {
    let Some((_node, db)) = two_kinds().await else { return };
    let values = |agent: &AgentId| {
        let mut values = key(agent);
        let empty: Vec<String> = Vec::new();
        values.extend([
            1_i64.into(),
            "renamed".into(),
            "".into(),
            "".into(),
            empty.clone().into(),
            "5m".into(),
            16_000_i32.into(),
            "summarize".into(),
            None::<i64>.into(),
            2_i32.into(),
            4096_i64.into(),
            empty.into(),
        ]);
        values
    };
    assert_eq!(rows(&db, agent_registry::UPDATE_AGENT_SQL, values(&external())).await, 0);
    assert_eq!(rows(&db, agent_registry::UPDATE_AGENT_SQL, values(&hosted())).await, 1);
}

#[tokio::test]
async fn archive_agent_does_not_archive_an_external_agent() {
    let Some((_node, db)) = two_kinds().await else { return };
    assert_eq!(PgAgentRegistry::new(db.clone()).archive(&external()).await, Err(RegistryError::NotFound));
    let row = PgExternalAgentRegistry::new(db).get(external().uuid()).await.expect("get").expect("the agent");
    assert_eq!(row.archived_at, None);
}

// Number 3.

#[tokio::test]
async fn create_inbox_answers_not_found_for_an_external_agent() {
    let Some((_node, db)) = two_kinds().await else { return };
    let inbox = InboxId::new(org(), u(0x800));
    let answer = PgAgentRegistry::new(db).create_inbox(&inbox, &external(), &PrincipalId::from_uuid(u(0x30))).await;
    assert_eq!(answer.map(drop), Err(RegistryError::NotFound), "not the error of the foreign key");
}

// Number 4.

/// The foreign key refuses this inbox, so the test drops it. The host serves the empty model name,
/// so the model filter does not hide the row.
#[tokio::test]
async fn the_lease_query_and_the_sampler_skip_an_inbox_of_an_external_agent() {
    let Some((_node, db)) = two_kinds().await else { return };
    let inbox = u(0x800);
    db.execute_unprepared("ALTER TABLE inbox DROP CONSTRAINT inbox_hosted_agent_fk").await.expect("drop the key");
    db.execute_unprepared(&format!(
        "INSERT INTO inbox (id, org_id, agent_id, principal_id) VALUES ('{inbox}', '{}', '{}', '{}')",
        org(),
        external().uuid(),
        u(0x30)
    ))
    .await
    .expect("an inbox of the external agent");
    insert_pending_event(&db, inbox, u(0x900), 30).await;

    let models = Arc::new(vec![String::new()]);
    let sample = PgInboxSampler::new(db.clone(), models.clone(), Duration::from_secs(5)).sample().await.expect("sample");
    assert_eq!((sample.lag_secs, sample.pending), (0.0, 0));
    let leases = PgLeaseStore::new(db, Duration::from_millis(500)).serving_models(models);
    assert!(leases.acquire_next("w", Duration::from_secs(30)).await.expect("acquire_next").is_none());
}

// Number 5.

/// The start warning about an unknown model and the start error about an agent of another org both
/// read this list, so an external agent of any org gives no line at the start.
#[tokio::test]
async fn the_active_models_hold_no_external_agent() {
    let Some((_node, db)) = two_kinds().await else { return };
    register(&db, &AgentId::new(u(0x600), u(0x702)), "other-org").await;
    let registry = PgAgentRegistry::new(db);
    assert_eq!(registry.active_models().await, Ok(vec![(hosted(), "scripted".to_owned())]));
    // `FixedCapabilities` does not serve `scripted`, so the one warning is of the hosted agent.
    assert_eq!(warn_unknown_models(&registry, &FixedCapabilities).await, Ok(1));
}

// Number 6. The gateway serves a model with an empty name here, because that is the stored model of
// an external agent.

#[tokio::test]
async fn an_external_agent_does_not_take_the_gateway_for_its_org() {
    let Some((_node, db)) = two_kinds().await else { return };
    let taken = PgAgentRegistry::new(db).gateway_org_taken(u(0x600), &GatewayModels::new([""])).await;
    assert_eq!(taken, Ok(false));
}

#[tokio::test]
async fn the_one_org_rule_of_a_write_does_not_count_an_external_agent() {
    let Some((_node, db)) = two_kinds().await else { return };
    let id = AgentId::new(u(0x600), u(0x703));
    let gateway = GatewayModels::new(["", "claude"]);
    let created = PgAgentRegistry::new(db).create(&id, &hosted_fields("a", "claude"), Some(&gateway)).await;
    assert!(created.is_ok(), "{created:?}");
}

// Number 7.

#[tokio::test]
async fn get_external_agent_does_not_see_a_hosted_agent() {
    let Some((_node, db)) = hosted_with_side_rows().await else { return };
    let registry = PgExternalAgentRegistry::new(db);
    assert_eq!(registry.get(hosted().uuid()).await, Ok(None));
    assert!(registry.get(external().uuid()).await.expect("get").is_some());
}

#[tokio::test]
async fn list_external_agents_does_not_show_a_hosted_agent() {
    let Some((_node, db)) = hosted_with_side_rows().await else { return };
    let page = PgExternalAgentRegistry::new(db).list(org(), true, PAGE).await.expect("list");
    assert_eq!(page.items.iter().map(|a| a.id.clone()).collect::<Vec<_>>(), [external()]);
}

#[tokio::test]
async fn the_routes_do_not_hold_a_hosted_agent() {
    let Some((_node, db)) = hosted_with_side_rows().await else { return };
    let routes = PgExternalAgentRegistry::new(db).routes(org()).await.expect("routes").routes;
    assert_eq!(routes.iter().map(|a| a.id.clone()).collect::<Vec<_>>(), [external()]);
}

/// The two agents have a blob in the side table, so only the filter keeps the hosted agent out.
#[tokio::test]
async fn the_reseal_does_not_read_a_hosted_agent() {
    let Some((_node, db)) = hosted_with_side_rows().await else { return };
    db.execute_unprepared("UPDATE agent_external SET credential_blob = decode(repeat('01', 58), 'hex'), credential_generation = 1")
        .await
        .expect("the blobs");
    let registry = PgExternalAgentRegistry::new(db.clone());
    for header in [None, Some([9; 9])] {
        let found = registry.reseal_candidates(header, None, 100).await.expect("the candidates");
        assert_eq!(found.iter().map(|c| c.agent.clone()).collect::<Vec<_>>(), [external()], "{header:?}");
    }
    assert_eq!(rows(&db, external_agents::RESEAL_READ_SQL, key(&hosted())).await, 0);
    assert_eq!(rows(&db, external_agents::RESEAL_READ_SQL, key(&external())).await, 1);
}

/// Each of the two statements runs alone, because the filter of one hides the filter of the other.
#[tokio::test]
async fn the_claim_of_probes_does_not_take_a_hosted_agent() {
    let Some((_node, db)) = hosted_with_side_rows().await else { return };
    let ids = async |sql: &str, column: &str, values: Vec<Value>| {
        let rows = db.query_all_raw(stmt(sql, values)).await.expect("the statement runs");
        rows.iter().map(|row| row.try_get::<Uuid>("", column).expect("an agent id")).collect::<Vec<_>>()
    };
    for sql in [external_agents::HEALTH_CLAIM, external_agents::DETECTION_CLAIM] {
        assert_eq!(ids(sql.lock_due, "agent_id", vec![100_i64.into()]).await, [external().uuid()]);
        let keys = vec![vec![org(), org()].into(), vec![hosted().uuid(), external().uuid()].into()];
        assert_eq!(ids(sql.read_claimed, "id", keys).await, [external().uuid()]);
    }
}

/// Each statement of the reports runs alone on the two agents.
#[tokio::test]
async fn a_report_does_not_change_a_hosted_agent() {
    let Some((_node, db)) = hosted_with_side_rows().await else { return };
    let changed = async |sql: &str, agent: &AgentId, values: Vec<Value>| {
        let values = key(agent).into_iter().chain(values).collect();
        db.execute_raw(stmt(sql, values)).await.expect("run").rows_affected()
    };
    // The stored generation is 1, and the stored sequence is 0.
    let apply = || vec![1_i64.into(), 0_i64.into(), "reachable".into(), "".into()];
    let requeue = || vec![99_i64.into(), 0_i64.into()];
    assert_eq!(changed(external_agents::APPLY_HEALTH_SQL, &hosted(), apply()).await, 0);
    assert_eq!(changed(external_agents::APPLY_HEALTH_SQL, &external(), apply()).await, 1);
    assert_eq!(changed(external_agents::REQUEUE_SQL, &hosted(), requeue()).await, 0);
    assert_eq!(changed(external_agents::REQUEUE_SQL, &external(), requeue()).await, 1);
    assert_eq!(changed(external_agents::REQUEUE_DETECTION_SQL, &hosted(), requeue()).await, 0);
    assert_eq!(changed(external_agents::REQUEUE_DETECTION_SQL, &external(), requeue()).await, 1);
    let credential = || vec![1_i64.into(), "refused".into()];
    assert_eq!(changed(external_agents::APPLY_CREDENTIAL_SQL, &hosted(), credential()).await, 0);
    assert_eq!(changed(external_agents::APPLY_CREDENTIAL_SQL, &external(), credential()).await, 1);
}

#[tokio::test]
async fn the_row_lock_of_an_external_write_does_not_take_a_hosted_agent() {
    let Some((_node, db)) = two_kinds().await else { return };
    assert_eq!(rows(&db, external_agents::LOCK_SQL, key(&hosted())).await, 0);
    assert_eq!(rows(&db, external_agents::LOCK_SQL, key(&external())).await, 1);
}

#[tokio::test]
async fn the_version_of_a_hosted_agent_does_not_change_with_an_external_write() {
    let Some((_node, db)) = two_kinds().await else { return };
    let changed = async |agent: &AgentId| db.execute_raw(stmt(external_agents::BUMP_VERSION_SQL, key(agent))).await.expect("run").rows_affected();
    assert_eq!(changed(&hosted()).await, 0);
    assert_eq!(changed(&external()).await, 1);
}

#[tokio::test]
async fn the_archive_of_an_external_agent_does_not_archive_a_hosted_agent() {
    let Some((_node, db)) = two_kinds().await else { return };
    let changed = async |agent: &AgentId| db.execute_raw(stmt(external_agents::ARCHIVE_SQL, key(agent))).await.expect("run").rows_affected();
    assert_eq!(changed(&hosted()).await, 0);
    assert_eq!(changed(&external()).await, 1);
}

#[tokio::test]
async fn a_hosted_agent_does_not_count_for_the_limit() {
    let Some((_node, db)) = two_kinds().await else { return };
    let registry = PgExternalAgentRegistry::new(db);
    let id = AgentId::new(org(), u(0x704));
    // One external agent is active, and the limit is two.
    let second = registry.register(&id, "second", &external_fields(), None, 2, &key_author()).await;
    assert!(second.is_ok(), "{second:?}");
}

/// The filter only selects the text of the answer. The conflict itself covers the two kinds.
#[tokio::test]
async fn a_name_conflict_says_if_an_external_agent_holds_the_name() {
    let Some((_node, db)) = two_kinds().await else { return };
    let registry = PgAgentRegistry::new(db);
    registry.create(&AgentId::new(org(), u(0x705)), &hosted_fields("own", "scripted"), None).await.expect("create");
    let create = async |name: &str| registry.create(&AgentId::new(org(), Uuid::new_v4()), &hosted_fields(name, "scripted"), None).await.map(drop);
    assert_eq!(create("own").await, Err(RegistryError::NameTaken));
    assert_eq!(create("ext").await, Err(RegistryError::NameTakenByExternal));
}

/// A write of the external registry on a hosted id is `NotFound`, also through the port.
#[tokio::test]
async fn an_external_write_on_a_hosted_id_is_not_found() {
    let Some((_node, db)) = two_kinds().await else { return };
    let registry = PgExternalAgentRegistry::new(db);
    let patch = ExternalAgentPatch {
        enabled: Some(false),
        ..Default::default()
    };
    assert_eq!(registry.update(&hosted(), None, &patch, &CredentialChange::Keep, &key_author()).await, Err(RegistryError::NotFound));
    let credential = NewCredential {
        blob: blob(1),
        expected_generation: 0,
    };
    assert_eq!(registry.set_credential(&hosted(), 1, &credential, &key_author()).await, Err(RegistryError::NotFound));
    assert_eq!(registry.clear_credential(&hosted(), 1, &key_author()).await, Err(RegistryError::NotFound));
    assert_eq!(registry.archive(&hosted(), &key_author()).await, Err(RegistryError::NotFound));
    // A reseal has one answer for each agent that it cannot write.
    let write = ResealWrite {
        agent: hosted(),
        expected_generation: 0,
        expected_key_id: [1; 8],
        blob: blob(1),
    };
    assert_eq!(registry.reseal_credential(&write, &key_author()).await, Err(RegistryError::AgentCredentialChanged));
}
