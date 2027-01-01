// SPDX-License-Identifier: Apache-2.0

//! The health probe work of the external agents on a real Postgres (SMA-1047).
//!
//! The race tests use a table lock to stop a transaction at a known statement. They then wait until
//! Postgres shows the lock wait, so no test relies on a fixed sleep.

mod support;

use std::time::Duration;

use paigasus_agent_host::adapters::persistence::external_agents::PgExternalAgentRegistry;
use paigasus_agent_host_core::external_agent::{ClaimedProbe, CredentialChange, ExternalAgentPatch, ExternalAgentProtocol, ProbeClaim, ProbeTiming};
use paigasus_agent_host_core::ids::AgentId;
use paigasus_agent_host_core::ports::ExternalAgentRegistry;
use sea_orm::{ConnectionTrait, DatabaseConnection, TransactionTrait};
use support::external::{URL, external_fields, key_author, register};
use support::inbox::migrated_postgres;
use support::scalar_i64;
use uuid::Uuid;

/// The time limit of a claim that must not wait for a lock.
const NO_WAIT: Duration = Duration::from_secs(5);

fn agent(n: u128) -> AgentId {
    AgentId::new(Uuid::from_u128(0x500), Uuid::from_u128(n))
}

/// The two times in seconds.
fn timing(period: u64, claim: u64) -> ProbeTiming {
    ProbeTiming {
        period: Duration::from_secs(period),
        claim: Duration::from_secs(claim),
    }
}

/// A claim with the default times.
async fn claim(db: &DatabaseConnection, max: u32) -> ProbeClaim {
    PgExternalAgentRegistry::new(db.clone()).claim_health_probes(max, timing(60, 30)).await.expect("claim")
}

/// The claimed agents, in order of the id.
fn ids(claim: &ProbeClaim) -> Vec<AgentId> {
    let mut ids: Vec<_> = claim.probes.iter().map(|p| p.agent.clone()).collect();
    ids.sort_by_key(AgentId::uuid);
    ids
}

/// Set columns of the observation of an agent.
async fn set(db: &DatabaseConnection, agent: &AgentId, columns: &str) {
    db.execute_unprepared(&format!("UPDATE agent_observation SET {columns} WHERE agent_id = '{}'", agent.uuid()))
        .await
        .expect("set the observation");
}

/// `health_due_at` in epoch microseconds.
async fn due_us(db: &DatabaseConnection, agent: &AgentId) -> i64 {
    let sql = format!(
        "SELECT (EXTRACT(EPOCH FROM health_due_at) * 1000000)::bigint AS n FROM agent_observation WHERE agent_id = '{}'",
        agent.uuid()
    );
    scalar_i64(db, &sql).await
}

/// The clock of the database in epoch microseconds.
async fn clock_us(db: &DatabaseConnection) -> i64 {
    scalar_i64(db, "SELECT (EXTRACT(EPOCH FROM clock_timestamp()) * 1000000)::bigint AS n").await
}

/// Wait until `n` sessions of this database wait for a lock. It panics after 5 s.
async fn wait_for_lock_waits(db: &DatabaseConnection, n: i64) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let waiting = scalar_i64(db, "SELECT count(*)::bigint AS n FROM pg_stat_activity WHERE wait_event_type = 'Lock' AND datname = current_database()").await;
        if waiting == n {
            return;
        }
        assert!(tokio::time::Instant::now() < deadline, "{waiting} sessions wait for a lock, not {n}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_claim_returns_the_values_of_the_agent() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let first = agent(1);
    let second = AgentId::new(Uuid::from_u128(0x600), Uuid::from_u128(2));
    let mut fields = external_fields();
    fields.health_path = Some("/healthz".to_owned());
    fields.protocol_version = "1.0".to_owned();
    PgExternalAgentRegistry::new(db.clone())
        .register(&first, "first", &fields, None, 50, &key_author())
        .await
        .expect("register");
    register(&db, &second, "second").await;
    // The second agent has the older due time, and its id is the higher one.
    set(&db, &first, "health_due_at = now() - interval '10 seconds'").await;
    set(&db, &second, "health_due_at = now() - interval '100 seconds'").await;

    let older = claim(&db, 1).await;
    let expected = ClaimedProbe {
        agent: second,
        url: URL.to_owned(),
        health_path: None,
        protocol: ExternalAgentProtocol::AgUi,
        protocol_version: String::new(),
        route_generation: 1,
        claim_seq: 1,
    };
    assert_eq!(older.probes, std::slice::from_ref(&expected));
    let age = older.oldest_due_age.expect("a row was due").as_secs();
    assert!((100..130).contains(&age), "{age}");

    let newer = claim(&db, 10).await;
    let expected = ClaimedProbe {
        agent: first,
        health_path: Some("/healthz".to_owned()),
        protocol_version: "1.0".to_owned(),
        ..expected
    };
    assert_eq!(newer.probes, [expected]);

    let none = claim(&db, 10).await;
    assert_eq!((none.probes.len(), none.oldest_due_age), (0, None));
}

#[tokio::test]
async fn a_disabled_agent_is_claimed_and_an_archived_one_is_not() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let registry = PgExternalAgentRegistry::new(db.clone());
    let mut fields = external_fields();
    fields.enabled = false;
    registry.register(&agent(1), "disabled", &fields, None, 50, &key_author()).await.expect("register");
    register(&db, &agent(2), "archived").await;
    registry.archive(&agent(2), &key_author()).await.expect("archive");
    // An older replica that archives an agent leaves such a row.
    set(&db, &agent(2), "health_due_at = now()").await;

    assert_eq!(ids(&claim(&db, 10).await), [agent(1)]);
    let seq = format!("SELECT health_claim_seq AS n FROM agent_observation WHERE agent_id = '{}'", agent(2).uuid());
    assert_eq!(scalar_i64(&db, &seq).await, 0, "the claim does not write the archived row");
}

/// Criteria 1 and 2: the next probe is due 60 s after the claim, with a jitter of 10 %.
#[tokio::test]
async fn the_next_due_time_counts_from_the_claim() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    for n in 1..=20 {
        register(&db, &agent(n), &format!("a{n}")).await;
    }
    let t0 = clock_us(&db).await;
    assert_eq!(claim(&db, 20).await.probes.len(), 20);
    let t1 = clock_us(&db).await;

    let mut due = Vec::new();
    for n in 1..=20 {
        due.push(due_us(&db, &agent(n)).await);
    }
    for value in &due {
        assert!(*value >= t0 + 54_000_000 && *value <= t1 + 66_000_000, "{value} is not in the period after {t0} to {t1}");
    }
    assert!(due.iter().any(|value| *value != due[0]), "each row has its own jitter");
}

#[tokio::test]
async fn an_open_claim_and_a_future_due_time_each_keep_a_row_out() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    register(&db, &agent(1), "a").await;
    let seqs = async || claim(&db, 10).await.probes.iter().map(|p| p.claim_seq).collect::<Vec<_>>();
    let none: [i64; 0] = [];

    assert_eq!(seqs().await, [1]);
    set(&db, &agent(1), "health_due_at = now() - interval '1 second'").await;
    assert_eq!(seqs().await, none, "the row is due, and the claim is open");
    set(&db, &agent(1), "health_claim_expires_at = now() - interval '1 second', health_due_at = now() + interval '1 hour'").await;
    assert_eq!(seqs().await, none, "the claim ended, and the row is not due");
    set(&db, &agent(1), "health_due_at = now() - interval '1 second'").await;
    assert_eq!(seqs().await, [2]);
}

/// A word of a newer release. The claim gives the other agents.
#[tokio::test]
async fn a_claim_leaves_out_an_agent_with_an_unknown_word() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    register(&db, &agent(1), "new").await;
    register(&db, &agent(2), "known").await;
    db.execute_unprepared("ALTER TABLE agent_external DROP CONSTRAINT agent_external_protocol_words")
        .await
        .expect("drop the check");
    db.execute_unprepared(&format!("UPDATE agent_external SET protocol = 'future' WHERE agent_id = '{}'", agent(1).uuid()))
        .await
        .expect("a word of a newer release");
    assert_eq!(ids(&claim(&db, 10).await), [agent(2)]);
}

/// Criterion 8: two replicas never get the same agent, and the second one does not wait.
#[tokio::test]
async fn a_second_claim_does_not_wait_for_an_open_claim() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    for n in 1..=3 {
        register(&db, &agent(n), &format!("a{n}")).await;
    }
    let holder = db.begin().await.expect("begin");
    holder.execute_unprepared("LOCK TABLE agent_external IN ACCESS EXCLUSIVE MODE").await.expect("lock the table");
    // Claim A locks and updates the three rows. Then it waits for the read of `agent_external`.
    let a = tokio::spawn({
        let db = db.clone();
        async move { claim(&db, 10).await }
    });
    wait_for_lock_waits(&db, 1).await;

    let b = tokio::time::timeout(NO_WAIT, claim(&db, 10)).await.expect("claim B does not wait");
    assert_eq!(ids(&b), []);
    assert!(!a.is_finished(), "claim A is still open");

    holder.commit().await.expect("release");
    assert_eq!(ids(&a.await.expect("claim A")), [agent(1), agent(2), agent(3)]);
    assert_eq!(ids(&claim(&db, 10).await), []);
}

/// The reset of an admin write and a claim: no claim gives the old path after the write.
#[tokio::test]
async fn a_claim_during_a_change_of_the_health_path_gets_the_new_path() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let registry = PgExternalAgentRegistry::new(db.clone());
    let mut fields = external_fields();
    fields.health_path = Some("/old".to_owned());
    registry.register(&agent(1), "a", &fields, None, 50, &key_author()).await.expect("register");

    let holder = db.begin().await.expect("begin");
    holder.execute_unprepared("LOCK TABLE agent_change IN SHARE MODE").await.expect("lock the table");
    // The update makes its writes. Then it waits at the insert into `agent_change`.
    let update = tokio::spawn(async move {
        let patch = ExternalAgentPatch {
            health_path: Some(Some("/new".to_owned())),
            ..Default::default()
        };
        registry.update(&agent(1), None, &patch, &CredentialChange::Keep, &key_author()).await
    });
    wait_for_lock_waits(&db, 1).await;

    let during = tokio::time::timeout(NO_WAIT, claim(&db, 10)).await.expect("the claim does not wait");
    assert_eq!(ids(&during), []);

    holder.commit().await.expect("release");
    update.await.expect("the task").expect("the update");
    let after = claim(&db, 10).await;
    // One step for the reset, and one for the claim.
    assert_eq!(after.probes.iter().map(|p| (p.health_path.as_deref(), p.claim_seq)).collect::<Vec<_>>(), [(Some("/new"), 2)]);
}
