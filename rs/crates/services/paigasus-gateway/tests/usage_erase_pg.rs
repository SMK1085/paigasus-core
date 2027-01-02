// SPDX-License-Identifier: Apache-2.0

//! SMA-1173: the SQL of the runbook that erases one principal, run against the real schema.
//!
//! A judge record holds no principal. The procedure finds the judge records of a principal by the
//! model call that caused them and by the API keys of the principal. The test takes the SQL from
//! the runbook, so that the two cannot differ.

mod support;

use std::collections::BTreeSet;

use paigasus_gateway::domain::usage::UsageRecord;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};
use support::usage_pg::{self, execute};
use support::usage_seed::{A, TEN, api_key, of_judge, of_key, of_person, org, person, record, service_account, write};
use uuid::Uuid;

const RUNBOOK: &str = include_str!("../../../../../docs/ops/RUNBOOK-gateway-usage.md");

/// The SQL of the procedure, with the values for its three `\set` variables.
fn erase_sql(principal: &str, keys: &[Uuid]) -> String {
    let section = RUNBOOK.split_once("### Erase one principal").expect("the section").1;
    let block = section.split_once("```sql\n").expect("the SQL block").1.split_once("```").expect("its end").0;
    let variables: Vec<&str> = block.lines().filter_map(|line| line.strip_prefix("\\set ")?.split_whitespace().next()).collect();
    assert_eq!(variables, ["org", "principal", "keys"], "the test gives a value to each variable");
    let keys = keys.iter().map(Uuid::to_string).collect::<Vec<_>>().join(",");
    let sql = block
        .lines()
        .filter(|line| !line.starts_with("\\set "))
        .collect::<Vec<_>>()
        .join("\n")
        .replace(":'org'", &format!("'{}'", org(A)))
        .replace(":'principal'", &format!("'{principal}'"))
        .replace(":'keys'", &format!("'{{{keys}}}'"));
    assert!(!sql.contains(":'") && !sql.contains('\\'), "{sql}");
    sql
}

/// The key that the agent host uses for the screen route only. No model call has it, so only the
/// list of keys of the operator finds its rows.
fn screen_key() -> Uuid {
    api_key(A, 7)
}

/// A model record of the fixtures, or a judge record with its parent and its key.
fn judge_of(parent: Option<&UsageRecord>, key: Option<Uuid>, n: u128) -> UsageRecord {
    let mut judge = of_judge(A, 1, record(A, n, TEN));
    judge.parent_id = parent.map(|p| p.id);
    judge.api_key_id = key;
    judge.key_prefix = key.map(|k| format!("prefix-{k}"));
    judge.team_id = parent.and_then(|p| p.team_id);
    judge.project_id = parent.and_then(|p| p.project_id);
    judge
}

struct Seeded {
    /// A model call of service account 1, with its key.
    service_call: UsageRecord,
    /// Its judge record.
    service_judge: UsageRecord,
    /// A screen judge record with a key that only the screen route uses.
    screen_judge: UsageRecord,
    /// A judge record of key 1 whose model record is not there.
    orphan_judge: UsageRecord,
    /// A model call of a person, and its judge record with no key.
    person_call: UsageRecord,
    person_judge: UsageRecord,
    /// The records of service account 2.
    other_call: UsageRecord,
    other_judge: UsageRecord,
    other_screen_judge: UsageRecord,
}

impl Seeded {
    fn new() -> Seeded {
        let service_call = of_key(A, 1, record(A, 1, TEN));
        let person_call = of_person(A, 1, record(A, 2, TEN));
        let other_call = of_key(A, 2, record(A, 3, TEN));
        Seeded {
            service_judge: judge_of(Some(&service_call), service_call.api_key_id, 11),
            screen_judge: judge_of(None, Some(screen_key()), 12),
            orphan_judge: judge_of(None, Some(api_key(A, 1)), 13),
            person_judge: judge_of(Some(&person_call), None, 14),
            other_judge: judge_of(Some(&other_call), other_call.api_key_id, 15),
            other_screen_judge: judge_of(None, Some(api_key(A, 2)), 16),
            service_call,
            person_call,
            other_call,
        }
    }

    fn all(&self) -> Vec<UsageRecord> {
        [
            &self.service_call,
            &self.service_judge,
            &self.screen_judge,
            &self.orphan_judge,
            &self.person_call,
            &self.person_judge,
            &self.other_call,
            &self.other_judge,
            &self.other_screen_judge,
        ]
        .into_iter()
        .cloned()
        .collect()
    }
}

async fn texts(db: &DatabaseConnection, sql: &str) -> BTreeSet<String> {
    db.query_all_raw(Statement::from_string(DatabaseBackend::Postgres, sql.to_owned()))
        .await
        .expect("query")
        .into_iter()
        .map(|row| row.try_get::<String>("", "v").expect("a text column with the name v"))
        .collect()
}

async fn records(db: &DatabaseConnection) -> BTreeSet<String> {
    texts(db, "SELECT id::text AS v FROM usage_record").await
}

fn ids(records: &[&UsageRecord]) -> BTreeSet<String> {
    records.iter().map(|r| r.id.to_string()).collect()
}

/// The keys of the hourly sums.
async fn hourly_keys(db: &DatabaseConnection) -> BTreeSet<String> {
    texts(db, "SELECT DISTINCT coalesce(api_key_id::text, 'none') AS v FROM usage_hourly").await
}

async fn labels(db: &DatabaseConnection) -> BTreeSet<String> {
    texts(db, "SELECT id AS v FROM usage_label WHERE kind IN ('api_key', 'service_account')").await
}

fn set(values: &[String]) -> BTreeSet<String> {
    values.iter().cloned().collect()
}

#[tokio::test]
async fn the_erase_of_a_principal_removes_their_judge_records() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    let seeded = Seeded::new();
    write(&url, &seeded.all()).await;
    assert_eq!(records(&db).await.len(), 9, "the control: each record is there");
    let [key_1, key_2, key_7] = [api_key(A, 1), api_key(A, 2), screen_key()].map(|k| k.to_string());
    assert_eq!(hourly_keys(&db).await, set(&[key_1.clone(), key_2.clone(), key_7.clone(), "none".to_owned()]));

    // Service account 1, with the keys that IAM lists for it.
    execute(&db, &erase_sql(&service_account(A, 1), &[api_key(A, 1), screen_key()])).await;
    let kept = [&seeded.person_call, &seeded.person_judge, &seeded.other_call, &seeded.other_judge, &seeded.other_screen_judge];
    assert_eq!(records(&db).await, ids(&kept));
    assert_eq!(hourly_keys(&db).await, set(&[key_2.clone(), "none".to_owned()]));
    assert_eq!(labels(&db).await, set(&[key_2.clone(), service_account(A, 2)]));

    // A person has no key. Their judge sums by hour name nobody, so they stay.
    execute(&db, &erase_sql(&person(A, 1), &[])).await;
    assert_eq!(records(&db).await, ids(&[&seeded.other_call, &seeded.other_judge, &seeded.other_screen_judge]));
    let left = texts(&db, "SELECT kind || ' ' || coalesce(principal_prn, 'none') AS v FROM usage_hourly WHERE api_key_id IS NULL").await;
    assert_eq!(left, set(&["judge none".to_owned()]));
    assert_eq!(labels(&db).await, set(&[key_2, service_account(A, 2)]));
}
