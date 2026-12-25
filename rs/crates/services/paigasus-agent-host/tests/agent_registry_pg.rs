// SPDX-License-Identifier: Apache-2.0

//! The Postgres agent registry against a real database (SMA-852, spec §6.3 and §6.4): create,
//! list, update with a version, archive, the inbox binding and the races between them.

mod support;

use std::sync::Arc;
use std::time::Duration;

use paigasus_agent_host::adapters::persistence::agent_registry::{GATEWAY_ORG_LOCK_KEY, PgAgentRegistry};
use paigasus_agent_host::adapters::persistence::timer_store::PgTimerStore;
use paigasus_agent_host_core::context::{Compaction, ContextPolicy, ContextPolicyPatch, PromptCache};
use paigasus_agent_host_core::ids::TimerId;
use paigasus_agent_host_core::ids::{AgentId, InboxId, PrincipalId};
use paigasus_agent_host_core::ports::AgentRegistry;
use paigasus_agent_host_core::registry::{AgentFields, AgentWrite, FieldsCheck, GatewayModels, PageRequest, RegistryError};
use paigasus_agent_host_core::timer::{BundledTzResolver, TimerCaps, TimerChanges, TimerOrigin};
use sea_orm::{ConnectionTrait, DatabaseConnection, TransactionTrait};
use support::inbox::migrated_postgres;
use support::timer::{insert_follow_up_row, timer_state};
use uuid::Uuid;

fn u(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

fn agent_id(n: u128) -> AgentId {
    AgentId::new(u(1), u(n))
}

fn fields(name: &str) -> AgentFields {
    AgentFields {
        name: name.to_string(),
        model_id: "scripted".to_string(),
        instructions: "be brief".to_string(),
        tool_names: vec!["a".to_string(), "b".to_string()],
        context: ContextPolicy::default(),
        egress_domains: Vec::new(),
    }
}

/// An update with no policy rule of its own. The rules of the admin are in its unit tests.
const NO_CHECK: FieldsCheck<'static> = &|_| Ok(());

/// The fields of `fields(name)` as a write that sets no policy field.
fn write(name: &str) -> AgentWrite {
    let f = fields(name);
    AgentWrite {
        name: f.name,
        model_id: f.model_id,
        instructions: f.instructions,
        tool_names: f.tool_names,
        context: ContextPolicyPatch::default(),
        egress_domains: None,
    }
}

fn page(size: u32, after: Option<Uuid>) -> PageRequest {
    PageRequest { size, after }
}

async fn scalar_text(db: &DatabaseConnection, sql: &str) -> String {
    db.query_one_raw(sea_orm::Statement::from_string(sea_orm::DatabaseBackend::Postgres, sql.to_string()))
        .await
        .expect("query")
        .expect("row")
        .try_get::<String>("", "v")
        .expect("text column v")
}

#[tokio::test]
async fn create_then_get_returns_version_1_and_no_archived_at() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let reg = PgAgentRegistry::new(db);
    let created = reg.create(&agent_id(10), &fields("one"), None).await.expect("create");
    assert_eq!(created.version, 1);
    assert_eq!(created.archived_at, None);
    assert_eq!(created.definition.id, agent_id(10));
    assert_eq!(created.definition.name, "one");
    assert_eq!(created.definition.model_id, "scripted");
    assert_eq!(created.definition.instructions, "be brief");
    assert_eq!(created.definition.tool_names, vec!["a", "b"]);
    let got = reg.get(u(10)).await.expect("get").expect("some");
    assert_eq!(got, created);
    assert!(reg.get(u(99)).await.expect("get").is_none());
}

/// SMA-919: a new agent has no egress domains. An update with `None` keeps the stored list, a
/// list replaces it, and an empty list clears it. The column round-trips through `get` and `list`.
#[tokio::test]
async fn egress_domains_default_to_empty_and_an_absent_update_keeps_them() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    // A row written without the column (as before m0012) reads the default.
    support::inbox::insert_agent(&db, u(1), u(20), "scripted", "be brief", &[]).await;
    let reg = PgAgentRegistry::new(db);
    assert_eq!(reg.get(u(20)).await.expect("get").expect("some").egress_domains, Vec::<String>::new());

    let created = reg.create(&agent_id(10), &fields("one"), None).await.expect("create");
    assert_eq!(created.egress_domains, Vec::<String>::new());

    let domains = vec!["api.example.com".to_owned(), "*.example.org".to_owned()];
    let set = AgentWrite {
        egress_domains: Some(domains.clone()),
        ..write("one")
    };
    let v2 = reg.update(&agent_id(10), 1, &set, None, NO_CHECK).await.expect("set the domains");
    assert_eq!(v2.egress_domains, domains);

    let keep = reg.update(&agent_id(10), 2, &write("renamed"), None, NO_CHECK).await.expect("an update with no domains");
    assert_eq!(keep.definition.name, "renamed");
    assert_eq!(keep.egress_domains, domains, "an absent list keeps the stored list");
    assert_eq!(reg.get(u(10)).await.expect("get").expect("some").egress_domains, domains);
    assert_eq!(
        reg.list(u(1), false, page(10, None))
            .await
            .expect("list")
            .items
            .iter()
            .find(|a| a.definition.id == agent_id(10))
            .expect("listed")
            .egress_domains,
        domains
    );

    let clear = AgentWrite {
        egress_domains: Some(Vec::new()),
        ..write("renamed")
    };
    let v4 = reg.update(&agent_id(10), 3, &clear, None, NO_CHECK).await.expect("clear the domains");
    assert_eq!(v4.egress_domains, Vec::<String>::new());

    let with = AgentFields {
        egress_domains: domains.clone(),
        ..fields("two")
    };
    assert_eq!(reg.create(&agent_id(11), &with, None).await.expect("create with domains").egress_domains, domains);
}

#[tokio::test]
async fn list_pages_by_id_and_stops_with_no_next_after() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let reg = PgAgentRegistry::new(db);
    for n in 10..15 {
        reg.create(&agent_id(n), &fields(&format!("a{n}")), None).await.expect("create");
    }
    let p1 = reg.list(u(1), false, page(2, None)).await.expect("p1");
    assert_eq!(p1.items.iter().map(|a| a.definition.id.uuid()).collect::<Vec<_>>(), vec![u(10), u(11)]);
    assert_eq!(p1.next_after, Some(u(11)));
    let p2 = reg.list(u(1), false, page(2, p1.next_after)).await.expect("p2");
    assert_eq!(p2.items.iter().map(|a| a.definition.id.uuid()).collect::<Vec<_>>(), vec![u(12), u(13)]);
    assert_eq!(p2.next_after, Some(u(13)));
    let p3 = reg.list(u(1), false, page(2, p2.next_after)).await.expect("p3");
    assert_eq!(p3.items.iter().map(|a| a.definition.id.uuid()).collect::<Vec<_>>(), vec![u(14)]);
    assert_eq!(p3.next_after, None);
    // A page of exactly the remaining size has no next page.
    let exact = reg.list(u(1), false, page(5, None)).await.expect("exact");
    assert_eq!(exact.items.len(), 5);
    assert_eq!(exact.next_after, None);
    // Another org sees nothing.
    assert!(reg.list(u(2), false, page(5, None)).await.expect("other org").items.is_empty());
}

#[tokio::test]
async fn list_leaves_out_archived_agents_unless_asked() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let reg = PgAgentRegistry::new(db);
    reg.create(&agent_id(10), &fields("a"), None).await.expect("create");
    reg.create(&agent_id(11), &fields("b"), None).await.expect("create");
    reg.archive(&agent_id(10)).await.expect("archive");
    let active = reg.list(u(1), false, page(10, None)).await.expect("list");
    assert_eq!(active.items.len(), 1);
    assert_eq!(active.items[0].definition.id, agent_id(11));
    let all = reg.list(u(1), true, page(10, None)).await.expect("list all");
    assert_eq!(all.items.len(), 2);
    assert!(all.items[0].archived_at.is_some());
}

#[tokio::test]
async fn update_with_the_right_version_bumps_the_version_and_updated_at() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let reg = PgAgentRegistry::new(db);
    let created = reg.create(&agent_id(10), &fields("old"), None).await.expect("create");
    let mut new_fields = write("new");
    new_fields.instructions = "other".to_string();
    new_fields.tool_names = vec![];
    let updated = reg.update(&agent_id(10), 1, &new_fields, None, NO_CHECK).await.expect("update");
    assert_eq!(updated.version, 2);
    assert_eq!(updated.definition.name, "new");
    assert_eq!(updated.definition.instructions, "other");
    assert!(updated.definition.tool_names.is_empty());
    assert_eq!(updated.created_at, created.created_at);
    assert!(updated.updated_at > created.updated_at);
    assert_eq!(reg.get(u(10)).await.expect("get").expect("some"), updated);
}

#[tokio::test]
async fn update_with_a_wrong_version_is_version_mismatch_with_the_current_version() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let reg = PgAgentRegistry::new(db);
    reg.create(&agent_id(10), &fields("a"), None).await.expect("create");
    reg.update(&agent_id(10), 1, &write("b"), None, NO_CHECK).await.expect("update");
    let err = reg.update(&agent_id(10), 1, &write("c"), None, NO_CHECK).await.expect_err("stale");
    assert_eq!(err, RegistryError::VersionMismatch { current: 2 });
    assert_eq!(reg.get(u(10)).await.expect("get").expect("some").definition.name, "b");
}

#[tokio::test]
async fn update_of_an_archived_agent_is_archived() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let reg = PgAgentRegistry::new(db);
    reg.create(&agent_id(10), &fields("a"), None).await.expect("create");
    reg.archive(&agent_id(10)).await.expect("archive");
    let err = reg.update(&agent_id(10), 1, &write("b"), None, NO_CHECK).await.expect_err("archived");
    assert_eq!(err, RegistryError::Archived);
}

#[tokio::test]
async fn update_to_a_name_of_another_active_agent_is_name_taken() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let reg = PgAgentRegistry::new(db);
    reg.create(&agent_id(10), &fields("a"), None).await.expect("create");
    reg.create(&agent_id(11), &fields("b"), None).await.expect("create");
    let err = reg.update(&agent_id(11), 1, &write("a"), None, NO_CHECK).await.expect_err("taken");
    assert_eq!(err, RegistryError::NameTaken);
    let unchanged = reg.get(u(11)).await.expect("get").expect("some");
    assert_eq!(unchanged.version, 1);
    assert_eq!(unchanged.definition.name, "b");
}

#[tokio::test]
async fn archive_twice_returns_the_same_archived_at() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let reg = PgAgentRegistry::new(db);
    reg.create(&agent_id(10), &fields("a"), None).await.expect("create");
    let first = reg.archive(&agent_id(10)).await.expect("archive");
    assert!(first.archived_at.is_some());
    tokio::time::sleep(Duration::from_millis(20)).await;
    let second = reg.archive(&agent_id(10)).await.expect("archive again");
    assert_eq!(second.archived_at, first.archived_at);
    assert_eq!(reg.archive(&agent_id(99)).await.expect_err("unknown"), RegistryError::NotFound);
}

#[tokio::test]
async fn archive_cancels_the_active_timers_of_the_agents_inboxes_only() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let reg = PgAgentRegistry::new(db.clone());
    reg.create(&agent_id(10), &fields("a"), None).await.expect("create");
    reg.create(&agent_id(11), &fields("b"), None).await.expect("create");
    reg.create_inbox(&InboxId::new(u(1), u(20)), &agent_id(10), &PrincipalId::from_uuid(u(30))).await.expect("bind");
    reg.create_inbox(&InboxId::new(u(1), u(21)), &agent_id(11), &PrincipalId::from_uuid(u(30))).await.expect("bind");
    insert_follow_up_row(&db, u(20), u(40), "agent", "now() + interval '1 hour'", "n").await;
    insert_follow_up_row(&db, u(21), u(41), "agent", "now() + interval '1 hour'", "n").await;
    reg.archive(&agent_id(10)).await.expect("archive");
    assert_eq!(timer_state(&db, u(40)).await.status, "cancelled");
    assert_eq!(timer_state(&db, u(41)).await.status, "active");
}

#[tokio::test]
async fn the_archive_cancels_a_paused_timer() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let reg = PgAgentRegistry::new(db.clone());
    reg.create(&agent_id(10), &fields("a"), None).await.expect("create");
    reg.create_inbox(&InboxId::new(u(1), u(20)), &agent_id(10), &PrincipalId::from_uuid(u(30))).await.expect("bind");
    insert_follow_up_row(&db, u(20), u(40), "agent", "now() + interval '1 hour'", "n").await;
    db.execute_unprepared(&format!("UPDATE timer SET status = 'paused' WHERE id = '{}'", u(40))).await.expect("pause");
    reg.archive(&agent_id(10)).await.expect("archive");
    assert_eq!(timer_state(&db, u(40)).await.status, "cancelled");
}

#[tokio::test]
async fn two_cancels_in_a_commit_and_an_archive_do_not_deadlock() {
    let Some((_node, url, db)) = migrated_postgres().await else { return };
    let reg = PgAgentRegistry::new(support::connect_pinned(&url).await);
    let store = PgTimerStore::new(support::connect_pinned(&url).await, Arc::new(BundledTzResolver::new()));
    reg.create(&agent_id(10), &fields("a"), None).await.expect("create");
    let inbox = InboxId::new(u(1), u(20));
    reg.create_inbox(&inbox, &agent_id(10), &PrincipalId::from_uuid(u(30))).await.expect("bind");
    support::timer::ensure_lease_row(&db, u(20)).await;
    for round in 0..20u128 {
        let (lo, hi) = (u(100 + round * 2), u(101 + round * 2));
        insert_follow_up_row(&db, u(20), lo, "agent", "now() + interval '1 hour'", "a").await;
        insert_follow_up_row(&db, u(20), hi, "agent", "now() + interval '1 hour'", "b").await;
        db.execute_unprepared("UPDATE agent SET archived_at = NULL").await.expect("reset");

        let commit = {
            let (db, store, inbox) = (support::connect_pinned(&url).await, store.clone(), inbox.clone());
            async move {
                let txn = db.begin().await.expect("begin");
                support::timer::lock_lease_row(&txn, u(20)).await;
                let changes = TimerChanges {
                    inserts: vec![],
                    cancels: vec![(TimerId::from_uuid(hi), TimerOrigin::Agent), (TimerId::from_uuid(lo), TimerOrigin::Agent)],
                };
                let r = store.apply_in(&txn, &inbox, &TimerCaps::default(), changes).await;
                txn.commit().await.map(|()| r.map(|_| ()))
            }
        };
        let archive = async { reg.archive(&agent_id(10)).await };
        let (c, a) = tokio::time::timeout(Duration::from_secs(10), async { tokio::join!(commit, archive) })
            .await
            .expect("the round finishes within 10 s");
        let c = c.expect("commit");
        c.expect("apply");
        a.expect("archive");
        assert_eq!(timer_state(&db, lo).await.status, "cancelled");
        assert_eq!(timer_state(&db, hi).await.status, "cancelled");
    }
}

#[tokio::test]
async fn an_archived_name_is_free_again() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let reg = PgAgentRegistry::new(db);
    reg.create(&agent_id(10), &fields("a"), None).await.expect("create");
    assert_eq!(reg.create(&agent_id(11), &fields("a"), None).await.expect_err("taken"), RegistryError::NameTaken);
    reg.archive(&agent_id(10)).await.expect("archive");
    reg.create(&agent_id(11), &fields("a"), None).await.expect("name is free");
}

#[tokio::test]
async fn names_that_differ_only_by_case_are_two_names() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let reg = PgAgentRegistry::new(db);
    reg.create(&agent_id(10), &fields("Alpha"), None).await.expect("create");
    reg.create(&agent_id(11), &fields("alpha"), None).await.expect("a second name");
}

#[tokio::test]
async fn create_inbox_then_get_inbox() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let reg = PgAgentRegistry::new(db);
    reg.create(&agent_id(10), &fields("a"), None).await.expect("create");
    let inbox_id = InboxId::new(u(1), u(20));
    let principal = PrincipalId::from_uuid(u(30));
    let made = reg.create_inbox(&inbox_id, &agent_id(10), &principal).await.expect("bind");
    assert_eq!(made.inbox.id(), &inbox_id);
    assert_eq!(made.inbox.agent(), &agent_id(10));
    assert_eq!(made.inbox.principal(), &principal);
    assert_eq!(made.agent_archived_at, None);
    let got = reg.get_inbox(u(20)).await.expect("get").expect("some");
    assert_eq!(got, made);
    assert!(reg.get_inbox(u(99)).await.expect("get").is_none());
    let listed = reg.list_inboxes(&agent_id(10), page(10, None)).await.expect("list");
    assert_eq!(listed.items, vec![made]);
    assert_eq!(listed.next_after, None);
}

#[tokio::test]
async fn a_second_bind_is_inbox_exists_with_the_existing_id() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let reg = PgAgentRegistry::new(db.clone());
    reg.create(&agent_id(10), &fields("a"), None).await.expect("create");
    let principal = PrincipalId::from_uuid(u(30));
    reg.create_inbox(&InboxId::new(u(1), u(20)), &agent_id(10), &principal).await.expect("bind");
    let err = reg.create_inbox(&InboxId::new(u(1), u(21)), &agent_id(10), &principal).await.expect_err("second");
    assert_eq!(err, RegistryError::InboxExists(InboxId::new(u(1), u(20))));
    assert!(reg.get_inbox(u(21)).await.expect("get").is_none());
    // The connection is not left in an aborted transaction.
    reg.create_inbox(&InboxId::new(u(1), u(22)), &agent_id(10), &PrincipalId::from_uuid(u(31)))
        .await
        .expect("another principal");
}

#[tokio::test]
async fn a_bind_to_an_archived_agent_is_archived() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let reg = PgAgentRegistry::new(db);
    reg.create(&agent_id(10), &fields("a"), None).await.expect("create");
    reg.archive(&agent_id(10)).await.expect("archive");
    let err = reg.create_inbox(&InboxId::new(u(1), u(20)), &agent_id(10), &PrincipalId::from_uuid(u(30))).await.expect_err("archived");
    assert_eq!(err, RegistryError::Archived);
    let err = reg
        .create_inbox(&InboxId::new(u(1), u(20)), &agent_id(99), &PrincipalId::from_uuid(u(30)))
        .await
        .expect_err("unknown agent");
    assert_eq!(err, RegistryError::NotFound);
}

#[tokio::test]
async fn a_bind_with_an_inbox_id_of_another_org_is_invalid_org() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let reg = PgAgentRegistry::new(db.clone());
    reg.create(&agent_id(10), &fields("a"), None).await.expect("create");
    let err = reg.create_inbox(&InboxId::new(u(2), u(20)), &agent_id(10), &PrincipalId::from_uuid(u(30))).await.expect_err("org");
    assert_eq!(err, RegistryError::Invalid("org"));
    assert_eq!(support::scalar_i64(&db, "SELECT count(*) AS n FROM inbox").await, 0);
}

#[tokio::test]
async fn an_agent_id_of_another_org_is_not_found() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let reg = PgAgentRegistry::new(db);
    reg.create(&agent_id(10), &fields("a"), None).await.expect("create");
    let other = AgentId::new(u(2), u(10));
    assert_eq!(reg.update(&other, 1, &write("b"), None, NO_CHECK).await.expect_err("update"), RegistryError::NotFound);
    assert_eq!(reg.archive(&other).await.expect_err("archive"), RegistryError::NotFound);
    assert_eq!(
        reg.create_inbox(&InboxId::new(u(2), u(20)), &other, &PrincipalId::from_uuid(u(30))).await.expect_err("bind"),
        RegistryError::NotFound
    );
    // An inbox of the agent of org 1 exists, so an empty page for the other org proves the filter.
    reg.create_inbox(&InboxId::new(u(1), u(21)), &agent_id(10), &PrincipalId::from_uuid(u(31)))
        .await
        .expect("bind of the real agent");
    assert_eq!(reg.list_inboxes(&agent_id(10), page(10, None)).await.expect("list own").items.len(), 1);
    assert!(reg.list_inboxes(&other, page(10, None)).await.expect("list").items.is_empty());
    // The agent of org 1 is untouched.
    let kept = reg.get(u(10)).await.expect("get").expect("some");
    assert_eq!(kept.version, 1);
    assert_eq!(kept.archived_at, None);
}

#[tokio::test]
async fn get_inbox_of_an_archived_agent_sets_agent_archived_at() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let reg = PgAgentRegistry::new(db);
    reg.create(&agent_id(10), &fields("a"), None).await.expect("create");
    reg.create_inbox(&InboxId::new(u(1), u(20)), &agent_id(10), &PrincipalId::from_uuid(u(30))).await.expect("bind");
    let archived = reg.archive(&agent_id(10)).await.expect("archive");
    let got = reg.get_inbox(u(20)).await.expect("get").expect("some");
    assert_eq!(got.agent_archived_at, archived.archived_at);
    assert!(got.agent_archived_at.is_some());
}

#[tokio::test]
async fn list_inboxes_of_an_archived_agent_returns_its_inboxes() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let reg = PgAgentRegistry::new(db);
    reg.create(&agent_id(10), &fields("a"), None).await.expect("create");
    for (inbox, principal) in [(20, 30), (21, 31), (22, 32)] {
        reg.create_inbox(&InboxId::new(u(1), u(inbox)), &agent_id(10), &PrincipalId::from_uuid(u(principal)))
            .await
            .expect("bind");
    }
    let archived = reg.archive(&agent_id(10)).await.expect("archive");
    let p1 = reg.list_inboxes(&agent_id(10), page(2, None)).await.expect("list");
    assert_eq!(p1.items.iter().map(|r| r.inbox.id().uuid()).collect::<Vec<_>>(), vec![u(20), u(21)]);
    assert_eq!(p1.next_after, Some(u(21)));
    assert!(p1.items.iter().all(|r| r.agent_archived_at == archived.archived_at));
    let p2 = reg.list_inboxes(&agent_id(10), page(2, p1.next_after)).await.expect("list");
    assert_eq!(p2.items.len(), 1);
    assert_eq!(p2.next_after, None);
}

#[tokio::test]
async fn get_of_an_archived_agent_returns_it_with_archived_at_set() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let reg = PgAgentRegistry::new(db);
    reg.create(&agent_id(10), &fields("a"), None).await.expect("create");
    let archived = reg.archive(&agent_id(10)).await.expect("archive");
    let got = reg.get(u(10)).await.expect("get").expect("some");
    assert!(got.archived_at.is_some());
    assert_eq!(got, archived);
}

#[tokio::test]
async fn active_models_lists_only_the_active_agents() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let reg = PgAgentRegistry::new(db);
    reg.create(&agent_id(10), &fields("a"), None).await.expect("create");
    reg.create(&agent_id(11), &fields("b"), None).await.expect("create");
    reg.archive(&agent_id(10)).await.expect("archive");
    assert_eq!(reg.active_models().await.expect("models"), vec![(agent_id(11), "scripted".to_string())]);
}

#[tokio::test]
async fn two_creates_with_one_name_on_two_connections_exactly_one_succeeds() {
    let Some((_node, url, db)) = migrated_postgres().await else { return };
    let a = PgAgentRegistry::new(support::connect_pinned(&url).await);
    let b = PgAgentRegistry::new(support::connect_pinned(&url).await);
    let (id_a, id_b, fa, fb) = (agent_id(10), agent_id(11), fields("same"), fields("same"));
    let (ra, rb) = tokio::join!(a.create(&id_a, &fa, None), b.create(&id_b, &fb, None));
    let oks = [&ra, &rb].iter().filter(|r| r.is_ok()).count();
    assert_eq!(oks, 1, "{ra:?} / {rb:?}");
    let err = ra.err().or(rb.err()).expect("one error");
    assert_eq!(err, RegistryError::NameTaken);
    assert_eq!(support::scalar_i64(&db, "SELECT count(*) AS n FROM agent").await, 1);
}

#[tokio::test]
async fn two_updates_with_one_version_on_two_connections_exactly_one_succeeds() {
    let Some((_node, url, db)) = migrated_postgres().await else { return };
    let reg = PgAgentRegistry::new(db);
    reg.create(&agent_id(10), &fields("a"), None).await.expect("create");
    let a = PgAgentRegistry::new(support::connect_pinned(&url).await);
    let b = PgAgentRegistry::new(support::connect_pinned(&url).await);
    let (id, fa, fb) = (agent_id(10), write("from-a"), write("from-b"));
    let (ra, rb) = tokio::join!(a.update(&id, 1, &fa, None, NO_CHECK), b.update(&id, 1, &fb, None, NO_CHECK));
    let oks = [&ra, &rb].iter().filter(|r| r.is_ok()).count();
    assert_eq!(oks, 1, "{ra:?} / {rb:?}");
    let err = ra.as_ref().err().or(rb.as_ref().err()).expect("one error");
    assert_eq!(err, &RegistryError::VersionMismatch { current: 2 });
    assert_eq!(reg.get(u(10)).await.expect("get").expect("some").version, 2);
}

#[tokio::test]
async fn a_bind_and_an_archive_that_race_never_leave_an_inbox_after_the_archive() {
    let Some((_node, url, db)) = migrated_postgres().await else { return };
    let reg = PgAgentRegistry::new(db.clone());
    reg.create(&agent_id(10), &fields("a"), None).await.expect("create");

    // Order 1: the archive holds its row lock. The bind must wait for it (FOR SHARE), then see
    // the archive and return `Archived`.
    let conn_a = support::connect_pinned(&url).await;
    let conn_b = PgAgentRegistry::new(support::connect_pinned(&url).await);
    let tx = conn_a.begin().await.expect("begin");
    tx.execute_unprepared(&format!("UPDATE agent SET archived_at = now() WHERE id = '{}'", u(10)))
        .await
        .expect("archive update");
    let bind = tokio::spawn(async move { conn_b.create_inbox(&InboxId::new(u(1), u(20)), &agent_id(10), &PrincipalId::from_uuid(u(30))).await });
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!bind.is_finished(), "the bind must wait on the row lock of the archive");
    tx.commit().await.expect("commit archive");
    let result = tokio::time::timeout(Duration::from_secs(10), bind).await.expect("the bind finishes").expect("join");
    assert_eq!(result.expect_err("archived"), RegistryError::Archived);
    assert_eq!(support::scalar_i64(&db, "SELECT count(*) AS n FROM inbox").await, 0);

    // Order 2: the bind commits first. A later archive succeeds and the inbox exists.
    reg.create(&agent_id(11), &fields("b"), None).await.expect("create");
    let conn_a = support::connect_pinned(&url).await;
    let conn_b = PgAgentRegistry::new(support::connect_pinned(&url).await);
    conn_b
        .create_inbox(&InboxId::new(u(1), u(21)), &agent_id(11), &PrincipalId::from_uuid(u(31)))
        .await
        .expect("bind first");
    let tx = conn_a.begin().await.expect("begin");
    tx.execute_unprepared(&format!("UPDATE agent SET archived_at = now() WHERE id = '{}'", u(11)))
        .await
        .expect("archive update");
    tx.commit().await.expect("commit archive");
    let inbox = reg.get_inbox(u(21)).await.expect("get").expect("the inbox exists");
    assert!(inbox.agent_archived_at.is_some());
    assert_eq!(scalar_text(&db, &format!("SELECT agent_id::text AS v FROM inbox WHERE id = '{}'", u(21))).await, u(11).to_string());
}

// ---- the one-organization rule of the gateway (SMA-851 D3) ------------------------------------

fn gateway() -> GatewayModels {
    GatewayModels::new(["claude"])
}

fn on_gateway(name: &str) -> AgentFields {
    AgentFields {
        model_id: "claude".to_string(),
        ..fields(name)
    }
}

fn on_gateway_write(name: &str) -> AgentWrite {
    AgentWrite {
        model_id: "claude".to_string(),
        ..write(name)
    }
}

fn in_org(org: u128, n: u128) -> AgentId {
    AgentId::new(u(org), u(n))
}

/// The serialization proof: a gateway write waits on the advisory lock of a concurrent writer,
/// and after that writer commits, the check sees its row. Without the lock, the second create
/// would not wait, it would not see the uncommitted row, and it would succeed.
#[tokio::test]
async fn a_gateway_write_waits_for_the_lock_and_then_sees_the_agent_of_the_first_writer() {
    let Some((_node, url, db)) = migrated_postgres().await else { return };
    let first = support::connect_pinned(&url).await;
    let second = PgAgentRegistry::new(support::connect_pinned(&url).await);

    // The first writer takes the lock and inserts a gateway agent of org 1, as the registry does.
    let tx = first.begin().await.expect("begin");
    tx.execute_unprepared(&format!("SELECT pg_advisory_xact_lock({GATEWAY_ORG_LOCK_KEY})")).await.expect("lock");
    tx.execute_unprepared(&format!(
        "INSERT INTO agent (id, org_id, name, model, instructions, tools) VALUES ('{}', '{}', 'first', 'claude', 'be brief', '{{}}')",
        u(10),
        u(1)
    ))
    .await
    .expect("insert");

    let create = tokio::spawn(async move { second.create(&in_org(2, 11), &on_gateway("second"), Some(&gateway())).await });
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!create.is_finished(), "the second gateway write must wait on the advisory lock");
    tx.commit().await.expect("commit the first writer");
    let result = tokio::time::timeout(Duration::from_secs(10), create).await.expect("the create finishes").expect("join");
    assert_eq!(result.expect_err("refused"), RegistryError::GatewayOrgTaken);
    assert_eq!(support::scalar_i64(&db, &format!("SELECT count(*) AS n FROM agent WHERE org_id = '{}'", u(2))).await, 0);
}

#[tokio::test]
async fn two_gateway_creates_in_two_orgs_on_two_connections_exactly_one_succeeds() {
    let Some((_node, url, db)) = migrated_postgres().await else { return };
    let a = PgAgentRegistry::new(support::connect_pinned(&url).await);
    let b = PgAgentRegistry::new(support::connect_pinned(&url).await);
    for round in 0..10u128 {
        let (id_a, id_b) = (in_org(100 + round, 1000 + round), in_org(200 + round, 2000 + round));
        let (fa, fb) = (on_gateway("a"), on_gateway("b"));
        let rule = gateway();
        let (ra, rb) = tokio::join!(a.create(&id_a, &fa, Some(&rule)), b.create(&id_b, &fb, Some(&rule)));
        let oks = [&ra, &rb].iter().filter(|r| r.is_ok()).count();
        assert_eq!(oks, 1, "round {round}: {ra:?} / {rb:?}");
        assert_eq!(ra.err().or(rb.err()).expect("one error"), RegistryError::GatewayOrgTaken);
        // Archive the winner, so the next round starts with no active gateway agent.
        db.execute_unprepared("UPDATE agent SET archived_at = now() WHERE archived_at IS NULL").await.expect("archive");
    }
    assert_eq!(support::scalar_i64(&db, "SELECT count(*) AS n FROM agent").await, 10);
}

#[tokio::test]
async fn a_refused_gateway_update_changes_nothing_and_a_rule_free_write_is_not_checked() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let reg = PgAgentRegistry::new(db);
    reg.create(&in_org(1, 10), &on_gateway("a"), Some(&gateway())).await.expect("the first org");
    reg.create(&in_org(2, 11), &fields("b"), None).await.expect("a non-gateway model");
    assert_eq!(
        reg.update(&in_org(2, 11), 1, &on_gateway_write("b"), Some(&gateway()), NO_CHECK).await.expect_err("refused"),
        RegistryError::GatewayOrgTaken
    );
    let row = reg.get(u(11)).await.expect("get").expect("some");
    assert_eq!((row.version, row.definition.model_id.as_str()), (1, "scripted"));
    // A version mismatch comes before the rule: the update matched no row.
    assert_eq!(
        reg.update(&in_org(2, 11), 9, &on_gateway_write("b"), Some(&gateway()), NO_CHECK).await.expect_err("stale"),
        RegistryError::VersionMismatch { current: 1 }
    );
    // The same org passes.
    reg.update(&in_org(1, 10), 1, &on_gateway_write("a2"), Some(&gateway()), NO_CHECK).await.expect("the same org");
}

#[tokio::test]
async fn a_created_agent_stores_and_returns_its_policy() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let reg = PgAgentRegistry::new(db);
    let policy = ContextPolicy {
        prompt_cache: PromptCache::OneHour,
        overhead_budget_tokens: 900,
        ..ContextPolicy::default()
    };
    let created = reg.create(&agent_id(10), &AgentFields { context: policy, ..fields("one") }, None).await.expect("create");
    assert_eq!(created.definition.context, policy);
    let got = reg.get(u(10)).await.expect("get").expect("row");
    assert_eq!(got.definition.context, policy);
}

#[tokio::test]
async fn an_update_changes_only_the_policy_fields_that_it_sets() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let reg = PgAgentRegistry::new(db);
    let policy = ContextPolicy {
        prompt_cache: PromptCache::Off,
        overhead_budget_tokens: 900,
        ..ContextPolicy::default()
    };
    reg.create(&agent_id(10), &AgentFields { context: policy, ..fields("one") }, None).await.expect("create");
    let patch = |prompt_cache, overhead_budget_tokens| AgentWrite {
        context: ContextPolicyPatch {
            prompt_cache,
            overhead_budget_tokens,
            ..ContextPolicyPatch::default()
        },
        ..write("one")
    };
    // The cache field only: the budget stays.
    let updated = reg.update(&agent_id(10), 1, &patch(Some(PromptCache::OneHour), None), None, NO_CHECK).await.expect("update");
    assert_eq!(
        updated.definition.context,
        ContextPolicy {
            prompt_cache: PromptCache::OneHour,
            overhead_budget_tokens: 900,
            ..ContextPolicy::default()
        }
    );
    // The budget only: the field that the first update set survives the second update.
    let updated = reg.update(&agent_id(10), 2, &patch(None, Some(5)), None, NO_CHECK).await.expect("update");
    assert_eq!(
        updated.definition.context,
        ContextPolicy {
            prompt_cache: PromptCache::OneHour,
            overhead_budget_tokens: 5,
            ..ContextPolicy::default()
        }
    );
    // No policy field: both stay.
    let updated = reg.update(&agent_id(10), 3, &write("one"), None, NO_CHECK).await.expect("update");
    assert_eq!(
        updated.definition.context,
        ContextPolicy {
            prompt_cache: PromptCache::OneHour,
            overhead_budget_tokens: 5,
            ..ContextPolicy::default()
        }
    );
    let got = reg.get(u(10)).await.expect("get").expect("row");
    assert_eq!((got.definition.context, got.version), (updated.definition.context, 4));
}

/// The merge reads the stored policy under a row lock (ruling A15). A writer that holds the row
/// changes the budget and the version. The update starts while it holds the row, so it must wait,
/// and it must merge into the budget that the writer committed. A read before the lock gives 16000.
#[tokio::test]
async fn an_update_merges_into_the_policy_that_a_concurrent_writer_committed() {
    let Some((_node, url, db)) = migrated_postgres().await else { return };
    let reg = PgAgentRegistry::new(support::connect_pinned(&url).await);
    reg.create(&agent_id(10), &fields("one"), None).await.expect("create");
    let holder = support::connect_pinned(&url).await;
    let tx = holder.begin().await.expect("begin");
    tx.execute_unprepared(&format!("SELECT id FROM agent WHERE id = '{}' FOR UPDATE", u(10))).await.expect("lock");
    tx.execute_unprepared(&format!("UPDATE agent SET overhead_budget_tokens = 777, version = 2 WHERE id = '{}'", u(10)))
        .await
        .expect("write");

    let patch = AgentWrite {
        context: ContextPolicyPatch {
            prompt_cache: Some(PromptCache::OneHour),
            overhead_budget_tokens: None,
            ..ContextPolicyPatch::default()
        },
        ..write("one")
    };
    let update = tokio::spawn(async move { reg.update(&agent_id(10), 2, &patch, None, NO_CHECK).await });
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!update.is_finished(), "the update must wait for the row lock");
    tx.commit().await.expect("commit the writer");
    let updated = tokio::time::timeout(Duration::from_secs(10), update)
        .await
        .expect("the update finishes")
        .expect("join")
        .expect("update");
    assert_eq!(
        updated.definition.context,
        ContextPolicy {
            prompt_cache: PromptCache::OneHour,
            overhead_budget_tokens: 777,
            ..ContextPolicy::default()
        }
    );
    assert_eq!(updated.version, 3);
    drop(db);
}

#[tokio::test]
async fn a_refusal_of_the_check_rolls_the_update_back() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let reg = PgAgentRegistry::new(db);
    reg.create(&agent_id(10), &fields("one"), None).await.expect("create");
    let patch = AgentWrite {
        context: ContextPolicyPatch {
            prompt_cache: None,
            overhead_budget_tokens: Some(42),
            ..ContextPolicyPatch::default()
        },
        ..write("two")
    };
    // The check sees the merged fields: the new budget and the stored cache setting.
    let check = |f: &AgentFields| {
        assert_eq!(
            f.context,
            ContextPolicy {
                prompt_cache: PromptCache::default(),
                overhead_budget_tokens: 42,
                ..ContextPolicy::default()
            }
        );
        Err(RegistryError::Invalid("overhead_budget_tokens"))
    };
    let err = reg.update(&agent_id(10), 1, &patch, None, &check).await.expect_err("refused");
    assert_eq!(err, RegistryError::Invalid("overhead_budget_tokens"));
    let got = reg.get(u(10)).await.expect("get").expect("row");
    assert_eq!((got.version, got.definition.name.as_str(), got.definition.context), (1, "one", ContextPolicy::default()));
}

#[tokio::test]
async fn a_created_agent_stores_its_compaction_policy() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let reg = PgAgentRegistry::new(db);
    let policy = ContextPolicy {
        compaction: Compaction::Rotate,
        compact_at_tokens: Some(9000),
        verbatim_runs: 5,
        summary_max_tokens: 512,
        ..ContextPolicy::default()
    };
    let created = reg.create(&agent_id(10), &AgentFields { context: policy, ..fields("one") }, None).await.expect("create");
    assert_eq!(created.definition.context, policy);
    let got = reg.get(u(10)).await.expect("get").expect("row");
    assert_eq!(got.definition.context, policy);
    // An update that sets nothing keeps the stored values.
    let updated = reg.update(&agent_id(10), 1, &write("one"), None, NO_CHECK).await.expect("update");
    assert_eq!(updated.definition.context, policy);
}

#[tokio::test]
async fn an_empty_compact_at_tokens_round_trips_as_none() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let reg = PgAgentRegistry::new(db);
    let created = reg.create(&agent_id(10), &fields("one"), None).await.expect("create");
    assert_eq!(created.definition.context.compact_at_tokens, None);
    assert_eq!(reg.get(u(10)).await.expect("get").expect("row").definition.context.compact_at_tokens, None);
}

#[tokio::test]
async fn the_largest_token_values_round_trip() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let reg = PgAgentRegistry::new(db);
    let policy = ContextPolicy {
        compaction: Compaction::Off,
        compact_at_tokens: Some(u32::MAX),
        summary_max_tokens: u32::MAX,
        ..ContextPolicy::default()
    };
    reg.create(&agent_id(10), &AgentFields { context: policy, ..fields("one") }, None).await.expect("create");
    assert_eq!(reg.get(u(10)).await.expect("get").expect("row").definition.context, policy);
}

#[tokio::test]
async fn a_stored_value_above_u32_is_a_store_error() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let reg = PgAgentRegistry::new(db.clone());
    reg.create(&agent_id(10), &fields("one"), None).await.expect("create");
    db.execute_unprepared(&format!("UPDATE agent SET compact_at_tokens = 4294967296 WHERE id = '{}'", u(10)))
        .await
        .expect("set");
    assert!(matches!(reg.get(u(10)).await, Err(RegistryError::Store(_))));
}
