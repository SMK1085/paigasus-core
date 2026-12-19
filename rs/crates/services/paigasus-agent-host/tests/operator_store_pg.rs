// SPDX-License-Identifier: Apache-2.0

//! `PgOperatorStore` against a real database (SMA-799): the facts of an inbox.

mod support;

use paigasus_agent_host::adapters::persistence::operator_store::PgOperatorStore;
use paigasus_agent_host::application::operator::OperatorStore;
use paigasus_agent_host_core::ids::{AgentId, InboxId, PrincipalId};
use sea_orm::ConnectionTrait;
use support::inbox::{insert_inbox, migrated_postgres};
use uuid::Uuid;

fn u(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

#[tokio::test]
async fn inbox_facts_reads_every_field() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_inbox(&db, u(1), u(2), u(3), u(4)).await;
    let store = PgOperatorStore::new(db);
    let facts = store.inbox_facts(&InboxId::new(u(1), u(2))).await.expect("facts").expect("a row");
    assert_eq!(facts.inbox, InboxId::new(u(1), u(2)));
    assert_eq!(facts.agent, AgentId::new(u(1), u(3)));
    assert_eq!(facts.principal, PrincipalId::from_uuid(u(4)));
    // `insert_agent` names the agent with its own uuid.
    assert_eq!(facts.agent_name, u(3).to_string());
    assert!(!facts.agent_archived);
}

#[tokio::test]
async fn inbox_facts_of_an_unknown_id_is_none() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_inbox(&db, u(1), u(2), u(3), u(4)).await;
    let store = PgOperatorStore::new(db);
    assert_eq!(store.inbox_facts(&InboxId::new(u(1), u(99))).await.expect("facts"), None);
}

#[tokio::test]
async fn inbox_facts_marks_an_archived_agent() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_inbox(&db, u(1), u(2), u(3), u(4)).await;
    db.execute_unprepared(&format!("UPDATE agent SET archived_at = now() WHERE id = '{}'", u(3)))
        .await
        .expect("archive the agent");
    let store = PgOperatorStore::new(db);
    let facts = store.inbox_facts(&InboxId::new(u(1), u(2))).await.expect("facts").expect("a row");
    assert!(facts.agent_archived);
}

#[tokio::test]
async fn inbox_facts_of_the_right_id_in_another_org_is_none() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_inbox(&db, u(1), u(2), u(3), u(4)).await;
    let store = PgOperatorStore::new(db);
    assert_eq!(store.inbox_facts(&InboxId::new(u(9), u(2))).await.expect("facts"), None);
    assert!(store.inbox_facts(&InboxId::new(u(1), u(2))).await.expect("facts").is_some());
}
