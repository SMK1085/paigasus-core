// SPDX-License-Identifier: Apache-2.0

//! The probe work of the external agents on a real Postgres: health (SMA-1047) and detection (SMA-1052).
//!
//! The race tests use a table lock to stop a transaction at a known statement. They then wait until
//! Postgres shows the lock wait, so no test relies on a fixed sleep.

mod support;

use std::time::Duration;

use paigasus_agent_host::adapters::persistence::external_agents::{HEALTH_CLAIM, PgExternalAgentRegistry};
use paigasus_agent_host_core::external_agent::{
    ClaimedProbe, CredentialChange, CredentialReport, CredentialResult, ExternalAgentPatch, ExternalAgentProtocol, HealthReport, HealthResult, NewCredential, Observation, ProbeClaim, ProbeFailure,
    ProbeKind, ProbeTiming, Reachability, StoredCredentialReport,
};
use paigasus_agent_host_core::framework::{DetectedFramework, FrameworkConfidence, FrameworkEvidence, FrameworkReport, FrameworkSignal};
use paigasus_agent_host_core::ids::AgentId;
use paigasus_agent_host_core::ports::ExternalAgentRegistry;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement, TransactionTrait};
use support::external::{URL, blob, external_fields, key_author, observation_state, register, wait_for_lock_waits};
use support::inbox::{migrated_postgres, own_migrated_postgres};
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

/// A claim of 30 s with a period of 60 s.
async fn claim(db: &DatabaseConnection, max: u32) -> ProbeClaim {
    PgExternalAgentRegistry::new(db.clone()).claim_probes(ProbeKind::Health, max, timing(60, 30)).await.expect("claim")
}

/// The claimed agents, in order of the id.
fn ids(claim: &ProbeClaim) -> Vec<AgentId> {
    let mut ids: Vec<_> = claim.probes.iter().map(|p| p.agent.clone()).collect();
    ids.sort_by_key(AgentId::uuid);
    ids
}

/// A report of a health probe.
fn health(agent: &AgentId, route_generation: i64, claim_seq: i64, result: HealthResult) -> HealthReport {
    HealthReport {
        agent: agent.clone(),
        route_generation,
        claim_seq,
        result,
    }
}

/// Send a report. `false` means that the fence refused it.
async fn report(db: &DatabaseConnection, report: HealthReport) -> bool {
    PgExternalAgentRegistry::new(db.clone()).report_health(&report).await.expect("report")
}

/// Send the credential result of a real call. `false` means that the fence refused it.
async fn report_credential(db: &DatabaseConnection, agent: &AgentId, route_generation: i64, accepted: bool) -> bool {
    let report = CredentialReport {
        agent: agent.clone(),
        route_generation,
        accepted,
    };
    PgExternalAgentRegistry::new(db.clone()).report_credential(&report).await.expect("report").applied
}

/// The stored observation.
async fn observation(db: &DatabaseConnection, agent: &AgentId) -> Observation {
    PgExternalAgentRegistry::new(db.clone()).get(agent.uuid()).await.expect("get").expect("the agent").observation
}

/// Set columns of the observation of an agent.
async fn set(db: &DatabaseConnection, agent: &AgentId, columns: &str) {
    db.execute_unprepared(&format!("UPDATE agent_observation SET {columns} WHERE agent_id = '{}'", agent.uuid()))
        .await
        .expect("set the observation");
}

/// A time column of the observation in epoch microseconds.
async fn time_us(db: &DatabaseConnection, agent: &AgentId, column: &str) -> i64 {
    let sql = format!(
        "SELECT (EXTRACT(EPOCH FROM {column}) * 1000000)::bigint AS n FROM agent_observation WHERE agent_id = '{}'",
        agent.uuid()
    );
    scalar_i64(db, &sql).await
}

/// `health_due_at` in epoch microseconds.
async fn due_us(db: &DatabaseConnection, agent: &AgentId) -> i64 {
    time_us(db, agent, "health_due_at").await
}

/// The clock of the database in epoch microseconds.
async fn clock_us(db: &DatabaseConnection) -> i64 {
    scalar_i64(db, "SELECT (EXTRACT(EPOCH FROM clock_timestamp()) * 1000000)::bigint AS n").await
}

#[tokio::test]
async fn a_claim_returns_the_values_of_the_agent() {
    // The test measures time, so it has its own server.
    let Some((_node, _url, db)) = own_migrated_postgres().await else { return };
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
        kind: ProbeKind::Health,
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

    // The read of the claimed rows runs alone, because the filter of the lock hides its filter.
    let keys = [vec![agent(1).org(), agent(2).org()].into(), vec![agent(1).uuid(), agent(2).uuid()].into()];
    let rows = db
        .query_all_raw(Statement::from_sql_and_values(DatabaseBackend::Postgres, HEALTH_CLAIM.read_claimed, keys))
        .await
        .expect("the statement runs");
    assert_eq!(rows.iter().map(|row| row.try_get::<Uuid>("", "id").expect("an agent id")).collect::<Vec<_>>(), [agent(1).uuid()]);
}

/// Criteria 1 and 2: the next probe is due 60 s after the claim, with a jitter of 10 %. The claim
/// ends after 30 s.
#[tokio::test]
async fn the_next_due_time_counts_from_the_claim() {
    // The test measures time, so it has its own server.
    let Some((_node, _url, db)) = own_migrated_postgres().await else { return };
    for n in 1..=20 {
        register(&db, &agent(n), &format!("a{n}")).await;
    }
    let t0 = clock_us(&db).await;
    assert_eq!(claim(&db, 20).await.probes.len(), 20);
    let t1 = clock_us(&db).await;

    let mut due = Vec::new();
    for n in 1..=20 {
        let ends = time_us(&db, &agent(n), "health_claim_expires_at").await;
        assert!(ends >= t0 + 30_000_000 && ends <= t1 + 30_000_000, "{ends} is not the end of a claim of 30 s after {t0} to {t1}");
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
    // An open claim does not stop a write of an admin, which locks the `agent` row first.
    db.execute_unprepared("SELECT 1 FROM agent FOR UPDATE NOWAIT").await.expect("the claim holds no lock on an agent row");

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

#[tokio::test]
async fn a_health_result_is_stored() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = agent(1);
    register(&db, &id, "a").await;
    set(&db, &id, "credential_result = 'refused'").await;

    claim(&db, 10).await;
    let due = due_us(&db, &id).await;
    assert!(report(&db, health(&id, 1, 1, HealthResult::Reachable)).await);
    assert_eq!(due_us(&db, &id).await, due, "the report does not set the due time");
    // No claim is open, and the credential result stays (criterion 3).
    assert_eq!(observation_state(&db, &id).await, "reachable refused false false false false 1");
    let first = observation(&db, &id).await;
    assert_eq!((first.reachability, first.reason.as_str()), (Reachability::Reachable, ""));
    assert!(first.last_check_at.is_some(), "the time of the check");
    assert_eq!(first.last_success_at, first.last_check_at);

    set(&db, &id, "health_due_at = now() - interval '1 second'").await;
    claim(&db, 10).await;
    let due = due_us(&db, &id).await;
    assert!(report(&db, health(&id, 1, 2, HealthResult::NotReachable(ProbeFailure::Timeout))).await);
    assert_eq!(due_us(&db, &id).await, due, "the report does not set the due time");
    assert_eq!(observation_state(&db, &id).await, "not_reachable refused false false false false 2");
    let second = observation(&db, &id).await;
    assert_eq!((second.reachability, second.reason.as_str()), (Reachability::NotReachable, "timeout"));
    assert!(second.last_check_at > first.last_check_at, "{second:?}");
    assert_eq!(second.last_success_at, first.last_success_at);
}

#[tokio::test]
async fn a_report_with_an_old_claim_or_generation_changes_nothing() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = agent(1);
    register(&db, &id, "a").await;
    claim(&db, 10).await;
    let before = observation_state(&db, &id).await;
    assert_eq!(before, "not_checked not_known false false false true 1");

    let other_org = AgentId::new(Uuid::from_u128(0x600), id.uuid());
    // The two rows with the generation 0: only the right claim can make the agent due again.
    for (agent, generation, seq) in [(&id, 1, 0), (&id, 1, 2), (&other_org, 1, 1), (&id, 0, 0), (&id, 0, 2)] {
        assert!(!report(&db, health(agent, generation, seq, HealthResult::Reachable)).await, "{agent:?} {generation} {seq}");
        assert_eq!(observation_state(&db, &id).await, before, "{agent:?} {generation} {seq}");
    }

    // A generation above the stored one is also not the right one. With the right claim, the agent
    // is due again.
    assert!(!report(&db, health(&id, 2, 1, HealthResult::Reachable)).await);
    assert_eq!(observation_state(&db, &id).await, "not_checked not_known false true false false 1");
}

/// Each report locks the observation row, and it holds the lock while it checks the fence.
#[tokio::test]
async fn a_report_holds_the_lock_of_the_observation_while_it_checks() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = agent(1);
    register(&db, &id, "a").await;
    claim(&db, 10).await;
    for credential in [false, true] {
        let holder = db.begin().await.expect("begin");
        holder.execute_unprepared("LOCK TABLE agent_external IN ACCESS EXCLUSIVE MODE").await.expect("lock the table");
        // The report locks its row. Then it waits at the check, which reads `agent_external`.
        let task = tokio::spawn({
            let (db, id) = (db.clone(), id.clone());
            async move {
                if credential {
                    report_credential(&db, &id, 1, true).await
                } else {
                    report(&db, health(&id, 1, 1, HealthResult::Reachable)).await
                }
            }
        });
        wait_for_lock_waits(&db, 1).await;

        let sql = format!("SELECT 1 FROM agent_observation WHERE agent_id = '{}' FOR UPDATE NOWAIT", id.uuid());
        let refused = db.execute_unprepared(&sql).await.map(drop).map_err(|e| e.to_string());
        assert!(
            refused.as_ref().is_err_and(|e| e.contains("could not obtain lock")),
            "credential {credential}: the report does not hold the lock: {refused:?}"
        );

        holder.commit().await.expect("release");
        assert!(task.await.expect("the task"), "credential {credential}: the report applies");
    }
}

/// The end of a claim only permits a second claim. The sequence is the fence.
#[tokio::test]
async fn an_ended_claim_applies_until_a_second_claim() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = agent(1);
    register(&db, &id, "a").await;
    claim(&db, 10).await;
    set(&db, &id, "health_claim_expires_at = now() - interval '1 second', health_due_at = now() - interval '1 second'").await;
    assert!(report(&db, health(&id, 1, 1, HealthResult::Reachable)).await);

    assert_eq!(claim(&db, 10).await.probes.len(), 1);
    assert!(!report(&db, health(&id, 1, 1, HealthResult::NotReachable(ProbeFailure::Connect))).await);
    assert_eq!(observation(&db, &id).await.reachability, Reachability::Reachable);
}

#[tokio::test]
async fn a_report_after_a_route_change_makes_the_agent_due() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = agent(1);
    register(&db, &id, "a").await;
    claim(&db, 10).await;
    let patch = ExternalAgentPatch {
        enabled: Some(false),
        ..Default::default()
    };
    PgExternalAgentRegistry::new(db.clone())
        .update(&id, None, &patch, &CredentialChange::Keep, &key_author())
        .await
        .expect("disable");

    assert!(!report(&db, health(&id, 1, 1, HealthResult::Reachable)).await);
    assert_eq!(observation(&db, &id).await.reachability, Reachability::NotChecked);
    let next = claim(&db, 10).await;
    assert_eq!(next.probes.iter().map(|p| (p.claim_seq, p.route_generation)).collect::<Vec<_>>(), [(2, 2)]);
}

#[tokio::test]
async fn a_report_for_an_archived_agent_changes_nothing() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = agent(1);
    register(&db, &id, "a").await;
    claim(&db, 10).await;
    PgExternalAgentRegistry::new(db.clone()).archive(&id, &key_author()).await.expect("archive");
    for generation in [1, 99] {
        assert!(!report(&db, health(&id, generation, 1, HealthResult::Reachable)).await, "{generation}");
        // The fifth value: the due time is `infinity`.
        assert_eq!(observation_state(&db, &id).await, "not_checked not_known false false true false 1", "{generation}");
    }
}

/// The health path is no route value, so only the step of the sequence refuses the late result.
#[tokio::test]
async fn a_late_result_for_the_old_health_path_changes_nothing() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = agent(1);
    let registry = PgExternalAgentRegistry::new(db.clone());
    let mut fields = external_fields();
    fields.health_path = Some("/old".to_owned());
    registry.register(&id, "a", &fields, None, 50, &key_author()).await.expect("register");
    assert_eq!(claim(&db, 10).await.probes.iter().map(|p| p.claim_seq).collect::<Vec<_>>(), [1]);

    let holder = db.begin().await.expect("begin");
    holder.execute_unprepared("LOCK TABLE agent_change IN SHARE MODE").await.expect("lock the table");
    // The update makes its writes. Then it waits at the insert into `agent_change`.
    let update = tokio::spawn({
        let id = id.clone();
        async move {
            let patch = ExternalAgentPatch {
                health_path: Some(Some("/new".to_owned())),
                ..Default::default()
            };
            registry.update(&id, None, &patch, &CredentialChange::Keep, &key_author()).await
        }
    });
    wait_for_lock_waits(&db, 1).await;
    // The report waits for the observation row of the update.
    let late = tokio::spawn({
        let (db, late) = (db.clone(), health(&id, 1, 1, HealthResult::Reachable));
        async move { PgExternalAgentRegistry::new(db).report_health(&late).await }
    });
    wait_for_lock_waits(&db, 2).await;

    holder.commit().await.expect("release");
    update.await.expect("the task").expect("the update");
    assert_eq!(late.await.expect("the task"), Ok(false));
    assert_eq!(observation(&db, &id).await.reachability, Reachability::NotChecked);
    let after = claim(&db, 10).await;
    assert_eq!(after.probes.iter().map(|p| (p.health_path.as_deref(), p.claim_seq)).collect::<Vec<_>>(), [(Some("/new"), 3)]);
}

/// The new credential changes the generation and not the sequence. So the report must read the
/// generation after its wait.
#[tokio::test]
async fn a_health_report_that_waits_for_a_new_credential_is_not_stored() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = agent(1);
    register(&db, &id, "a").await;
    assert_eq!(claim(&db, 10).await.probes.iter().map(|p| (p.claim_seq, p.route_generation)).collect::<Vec<_>>(), [(1, 1)]);

    let holder = db.begin().await.expect("begin");
    holder.execute_unprepared("LOCK TABLE agent_change IN SHARE MODE").await.expect("lock the table");
    let write = tokio::spawn({
        let (registry, id) = (PgExternalAgentRegistry::new(db.clone()), id.clone());
        async move {
            let credential = NewCredential {
                blob: blob(1),
                expected_generation: 0,
            };
            registry.set_credential(&id, 1, &credential, &key_author()).await
        }
    });
    wait_for_lock_waits(&db, 1).await;
    let late = tokio::spawn({
        let (db, late) = (db.clone(), health(&id, 1, 1, HealthResult::Reachable));
        async move { PgExternalAgentRegistry::new(db).report_health(&late).await }
    });
    wait_for_lock_waits(&db, 2).await;

    holder.commit().await.expect("release");
    assert_eq!(write.await.expect("the task").expect("the write").record.route_generation, 2);
    assert_eq!(late.await.expect("the task"), Ok(false));
    // Not checked, due now, and no open claim.
    assert_eq!(observation_state(&db, &id).await, "not_checked not_known false true false false 1");
}

/// Criterion 3: the two results are independent.
#[tokio::test]
async fn a_credential_result_is_stored_and_changes_only_itself() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = agent(1);
    register(&db, &id, "a").await;
    claim(&db, 10).await;
    set(
        &db,
        &id,
        "reachability = 'reachable', last_check_at = now() - interval '1 minute', last_success_at = now() - interval '2 minutes'",
    )
    .await;
    // Each column of the row, without the two columns of the credential result.
    let others = async || {
        let sql = format!(
            "SELECT (to_jsonb(o) - 'credential_result' - 'credential_checked_at')::text AS v FROM agent_observation o WHERE agent_id = '{}'",
            id.uuid()
        );
        let row = db.query_one_raw(Statement::from_string(DatabaseBackend::Postgres, sql)).await.expect("query").expect("the observation");
        row.try_get::<String>("", "v").expect("a text")
    };
    let before = others().await;
    assert_eq!(observation_state(&db, &id).await, "reachable not_known false false false true 1");

    assert!(report_credential(&db, &id, 1, false).await);
    let refused = observation(&db, &id).await;
    assert_eq!(refused.credential_result, CredentialResult::Refused);
    assert!(refused.credential_checked_at.is_some(), "the time of the call");
    assert_eq!(others().await, before);

    assert!(report_credential(&db, &id, 1, true).await);
    let accepted = observation(&db, &id).await;
    assert_eq!(accepted.credential_result, CredentialResult::Accepted);
    assert!(accepted.credential_checked_at > refused.credential_checked_at, "{accepted:?}");
    assert_eq!(others().await, before);
}

#[tokio::test]
async fn a_credential_report_with_an_old_generation_changes_nothing() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = agent(1);
    register(&db, &id, "a").await;
    let before = observation(&db, &id).await;
    assert_eq!(before.credential_result, CredentialResult::NotKnown);
    for generation in [0, 2] {
        assert!(!report_credential(&db, &id, generation, false).await, "{generation}");
        assert_eq!(observation(&db, &id).await, before, "{generation}");
    }

    let archived = PgExternalAgentRegistry::new(db.clone()).archive(&id, &key_author()).await.expect("archive").record;
    assert_eq!(archived.route_generation, 1, "only the archive refuses the next report");
    assert!(!report_credential(&db, &id, 1, false).await);
    assert_eq!(observation(&db, &id).await, archived.observation);
}

/// The report has no claim. So it must read the generation after its wait.
#[tokio::test]
async fn a_refused_report_that_waits_for_a_new_credential_is_ignored() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = agent(1);
    let made = PgExternalAgentRegistry::new(db.clone())
        .register(&id, "a", &external_fields(), Some(&blob(1)), 50, &key_author())
        .await
        .expect("register")
        .record;
    assert_eq!((made.version, made.route_generation), (1, 1));

    let holder = db.begin().await.expect("begin");
    holder.execute_unprepared("LOCK TABLE agent_change IN SHARE MODE").await.expect("lock the table");
    // The write of the admin makes its changes. Then it waits at the insert into `agent_change`.
    let write = tokio::spawn({
        let (registry, id) = (PgExternalAgentRegistry::new(db.clone()), id.clone());
        let credential = NewCredential {
            blob: blob(2),
            expected_generation: made.credential_generation,
        };
        async move { registry.set_credential(&id, 1, &credential, &key_author()).await }
    });
    wait_for_lock_waits(&db, 1).await;
    // The old credential was refused. The report waits for the observation row of the write.
    let late = tokio::spawn({
        let registry = PgExternalAgentRegistry::new(db.clone());
        let report = CredentialReport {
            agent: id.clone(),
            route_generation: 1,
            accepted: false,
        };
        async move { registry.report_credential(&report).await }
    });
    wait_for_lock_waits(&db, 2).await;

    holder.commit().await.expect("release");
    assert_eq!(write.await.expect("the task").expect("the write").record.route_generation, 2);
    assert_eq!(late.await.expect("the task"), Ok(StoredCredentialReport { applied: false, stamp: None }));
    let after = observation(&db, &id).await;
    assert_eq!((after.credential_result, after.credential_checked_at), (CredentialResult::NotKnown, None));
}

/// Criteria 4 and 13: the probe work changes no value of an admin, and it adds no change row.
#[tokio::test]
async fn a_report_changes_no_value_of_the_registry() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = agent(1);
    register(&db, &id, "a").await;
    let values = async || {
        let sql = format!(
            "SELECT to_jsonb(a)::text AS agent, to_jsonb(x)::text AS external, (SELECT count(*) FROM agent_change) AS changes \
             FROM agent a JOIN agent_external x ON x.org_id = a.org_id AND x.agent_id = a.id WHERE a.id = '{}'",
            id.uuid()
        );
        let row = db.query_one_raw(Statement::from_string(DatabaseBackend::Postgres, sql)).await.expect("query").expect("the agent");
        let text = |column: &str| row.try_get::<String>("", column).expect("a text");
        (text("agent"), text("external"), row.try_get::<i64>("", "changes").expect("a count"))
    };
    let before = values().await;
    assert_eq!(before.2, 1, "the registration");

    assert_eq!(claim(&db, 10).await.probes.len(), 1);
    assert!(report(&db, health(&id, 1, 1, HealthResult::Reachable)).await);
    assert!(report_credential(&db, &id, 1, false).await);
    assert_eq!(values().await, before);

    // The claim is right and the generation is not: the host refuses the report and makes the agent due.
    assert!(!report(&db, health(&id, 2, 1, HealthResult::Reachable)).await);
    assert_eq!(observation_state(&db, &id).await, "reachable refused true true false false 1");
    assert_eq!(values().await, before);
}

// SMA-1052: the detection probe.

/// The period of the detection probe in the tests.
const PERIOD: Duration = Duration::from_secs(1000);

/// A claim of detection probes: 30 s, and 100 s to the next due time when no report comes.
async fn claim_detection(db: &DatabaseConnection) -> Vec<(AgentId, i64)> {
    let claim = PgExternalAgentRegistry::new(db.clone()).claim_probes(ProbeKind::Detection, 10, timing(100, 30)).await.expect("claim");
    assert!(claim.probes.iter().all(|p| p.kind == ProbeKind::Detection), "{claim:?}");
    claim.probes.into_iter().map(|p| (p.agent, p.claim_seq)).collect()
}

fn detection(agent: &AgentId, route_generation: i64, claim_seq: Option<i64>, version: &str) -> FrameworkReport {
    FrameworkReport {
        agent: agent.clone(),
        route_generation,
        claim_seq,
        detected: DetectedFramework {
            framework: "helikon".to_owned(),
            version: Some(version.to_owned()),
            confidence: Some(FrameworkConfidence::High),
        },
        evidence: vec![FrameworkEvidence {
            signal: FrameworkSignal::Probe,
            rule_id: "helikon.marker".to_owned(),
            value: version.to_owned(),
        }],
    }
}

async fn report_detection(db: &DatabaseConnection, report: &FrameworkReport) -> bool {
    PgExternalAgentRegistry::new(db.clone()).report_framework(report, PERIOD).await.expect("report")
}

/// The version of the stored detection.
async fn detected(db: &DatabaseConnection, agent: &AgentId) -> Option<String> {
    observation(db, agent).await.framework.current.and_then(|c| c.detected.version)
}

/// The schedule of the detection probe as one text: due now, due never, a claim is open, the claim
/// sequence.
async fn detection_state(db: &DatabaseConnection, agent: &AgentId) -> String {
    let sql = format!(
        "SELECT (detection_due_at <= now()) || ' ' || (detection_due_at = 'infinity') || ' ' || (detection_claim_expires_at IS NOT NULL) || ' ' || detection_claim_seq AS v \
         FROM agent_observation WHERE agent_id = '{}'",
        agent.uuid()
    );
    let row = db.query_one_raw(Statement::from_string(DatabaseBackend::Postgres, sql)).await.expect("query").expect("the observation");
    row.try_get("", "v").expect("a text")
}

/// The two probe kinds have their own due time and their own claim. Two replicas do not get the same
/// work.
#[tokio::test]
async fn a_new_agent_is_due_once_for_each_probe_kind() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = agent(1);
    register(&db, &id, "a").await;
    assert_eq!(claim_detection(&db).await, [(id.clone(), 1)]);
    assert_eq!(claim_detection(&db).await, [], "the second replica gets no work");
    assert_eq!(observation_state(&db, &id).await, "not_checked not_known false true false false 0", "the health probe is still due");
    assert_eq!(ids(&claim(&db, 10).await), std::slice::from_ref(&id));
    assert_eq!(detection_state(&db, &id).await, "false false true 1", "the claim of the health probe changes nothing here");
}

/// A stored report ends the claim, and the period counts from the report. With no report, the shorter
/// time of the claim counts.
#[tokio::test]
async fn the_next_detection_is_due_after_the_period_only_with_a_stored_report() {
    // The test measures time, so it has its own server.
    let Some((_node, _url, db)) = own_migrated_postgres().await else { return };
    let id = agent(1);
    register(&db, &id, "a").await;
    let in_range = async |t0: i64, secs: i64| {
        let t1 = clock_us(&db).await;
        let due = time_us(&db, &id, "detection_due_at").await;
        assert!(due >= t0 + secs * 900_000 && due <= t1 + secs * 1_100_000, "{due} is not {secs} s after {t0} to {t1}");
    };

    let t0 = clock_us(&db).await;
    assert_eq!(claim_detection(&db).await, [(id.clone(), 1)]);
    in_range(t0, 100).await;
    let t0 = clock_us(&db).await;
    assert!(report_detection(&db, &detection(&id, 1, Some(1), "1.0")).await);
    in_range(t0, 1000).await;
    assert_eq!(detection_state(&db, &id).await, "false false false 1");
    assert_eq!(detected(&db, &id).await.as_deref(), Some("1.0"));
}

/// A claim with no report: the stored result stays, and the agent is due again later.
#[tokio::test]
async fn a_claim_with_no_report_keeps_the_stored_detection() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = agent(1);
    register(&db, &id, "a").await;
    claim_detection(&db).await;
    assert!(report_detection(&db, &detection(&id, 1, Some(1), "1.0")).await);
    for seq in [2, 3] {
        set(&db, &id, "detection_due_at = now() - interval '1 second', detection_claim_expires_at = now() - interval '1 second'").await;
        assert_eq!(claim_detection(&db).await, [(id.clone(), seq)]);
        assert_eq!(detected(&db, &id).await.as_deref(), Some("1.0"), "{seq}");
    }
}

/// A report with no claim is stored, and it does not change the schedule. A later claim refuses the
/// report of an earlier one.
#[tokio::test]
async fn only_the_last_claim_of_a_detection_can_report() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = agent(1);
    register(&db, &id, "a").await;
    assert!(report_detection(&db, &detection(&id, 1, None, "0.1")).await);
    assert_eq!(detection_state(&db, &id).await, "true false false 0");

    claim_detection(&db).await;
    set(&db, &id, "detection_due_at = now() - interval '1 second', detection_claim_expires_at = now() - interval '1 second'").await;
    claim_detection(&db).await;
    for (generation, seq) in [(1, 1), (1, 3), (0, 1)] {
        assert!(!report_detection(&db, &detection(&id, generation, Some(seq), "9.9")).await, "{generation} {seq}");
        assert_eq!(detection_state(&db, &id).await, "false false true 2", "{generation} {seq}");
    }
    assert_eq!(detected(&db, &id).await.as_deref(), Some("0.1"));
    assert!(report_detection(&db, &detection(&id, 1, Some(2), "1.0")).await);
    assert_eq!(detected(&db, &id).await.as_deref(), Some("1.0"));
}

/// A new URL is due at once and ends the claim. Another change of the route makes the agent due when the
/// late report comes. A new health path does not change the detection.
#[tokio::test]
async fn a_change_of_the_route_makes_a_new_detection_necessary() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = agent(1);
    register(&db, &id, "a").await;
    let registry = PgExternalAgentRegistry::new(db.clone());
    let change = async |patch: ExternalAgentPatch| {
        registry
            .update(&id, None, &patch, &CredentialChange::Keep, &key_author())
            .await
            .expect("update")
            .record
            .route_generation
    };
    claim_detection(&db).await;

    change(ExternalAgentPatch {
        health_path: Some(Some("/healthz".to_owned())),
        ..Default::default()
    })
    .await;
    assert_eq!(detection_state(&db, &id).await, "false false true 1", "a new health path");

    let disabled = change(ExternalAgentPatch {
        enabled: Some(false),
        ..Default::default()
    })
    .await;
    assert_eq!(disabled, 2);
    assert!(!report_detection(&db, &detection(&id, 1, Some(1), "1.0")).await);
    assert_eq!(detection_state(&db, &id).await, "true false false 1", "due again after the late report");

    assert_eq!(claim_detection(&db).await, [(id.clone(), 2)], "a disabled agent is claimed");
    let moved = change(ExternalAgentPatch {
        url: Some("https://agent.example.com/other".to_owned()),
        ..Default::default()
    })
    .await;
    assert_eq!(detection_state(&db, &id).await, "true false false 3", "due at once after a new URL");
    assert!(!report_detection(&db, &detection(&id, i64::try_from(moved).unwrap(), Some(2), "1.0")).await, "the old claim");
    assert_eq!(detected(&db, &id).await, None);

    registry.archive(&id, &key_author()).await.expect("archive");
    assert_eq!(detection_state(&db, &id).await, "false true false 3");
    assert_eq!(claim_detection(&db).await, []);
}
