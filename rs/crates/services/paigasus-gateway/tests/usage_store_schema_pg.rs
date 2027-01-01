// SPDX-License-Identifier: Apache-2.0

//! The tables of the usage store (SMA-1148): the migration with two replicas, the CHECK lists, the
//! rollup key and the indexes.

mod support;

use std::time::Duration;

use paigasus_gateway::adapters::usage_store::{Migrator, UsageRetention, migrate_under_lock, tick_at};
use paigasus_gateway::domain::usage::{UsageKind, UsageOutcome, UsageSource};
use paigasus_gateway::domain::usage_cost::CostStatus;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, DbErr, RuntimeErr, SqlxError, Statement};
use sea_orm_migration::MigratorTrait;
use support::tcp_freeze::freeze_at;
use support::usage_pg::{self, connect, execute, scalar_i64, scalar_text};

#[tokio::test]
async fn two_replicas_migrate_once() {
    let Some((_pg, url)) = usage_pg::empty_postgres().await else { return };
    let (a, b) = (connect(&url).await, connect(&url).await);
    let wait = Duration::from_secs(120);
    let (ra, rb) = tokio::time::timeout(Duration::from_secs(300), async { tokio::join!(migrate_under_lock(&a, wait), migrate_under_lock(&b, wait)) })
        .await
        .expect("a deadlock");
    let (oa, ob) = (ra.unwrap(), rb.unwrap());
    let total = Migrator::migrations().len() as u64;
    assert_eq!(oa.migrations_applied + ob.migrations_applied, total);
    assert!(oa.migrations_applied == 0 || ob.migrations_applied == 0);
    assert_eq!(scalar_i64(&a, "SELECT count(*)::bigint AS n FROM gateway_usage_migrations").await, total as i64);
}

/// The SQLSTATE of the failed statement, or `None` for a good one.
async fn sqlstate(db: &DatabaseConnection, sql: &str) -> Option<String> {
    match db.execute_unprepared(sql).await {
        Ok(_) => None,
        Err(DbErr::Exec(RuntimeErr::SqlxError(e)) | DbErr::Query(RuntimeErr::SqlxError(e))) => match &*e {
            SqlxError::Database(d) => d.code().map(|c| c.into_owned()),
            other => panic!("{other}"),
        },
        Err(e) => panic!("{e}"),
    }
}

/// One record row with `column` set to `value`, and good values in each other column.
fn record_row(n: u32, column: &str, value: &str) -> String {
    let mut row = vec![
        ("id", format!("'00000000-0000-7000-8000-{n:012}'")),
        ("occurred_at", "'2026-12-05 10:00:00+00'".to_owned()),
        ("kind", "'model'".to_owned()),
        ("org_id", "'00000000-0000-0000-0000-000000000001'".to_owned()),
        ("endpoint", "'chat_completions'".to_owned()),
        ("stream", "false".to_owned()),
        ("model_name", "'fast'".to_owned()),
        ("outcome", "'succeeded'".to_owned()),
        ("usage_source", "'none'".to_owned()),
        ("usage_asked", "false".to_owned()),
        ("cost_status", "'no_tokens'".to_owned()),
        ("duration_ms", "1".to_owned()),
    ];
    for entry in &mut row {
        if entry.0 == column {
            entry.1 = format!("'{value}'");
        }
    }
    let (columns, values): (Vec<_>, Vec<_>) = row.into_iter().unzip();
    format!("INSERT INTO usage_record ({}) VALUES ({})", columns.join(", "), values.join(", "))
}

/// The CHECK lists and the enums of the domain are the same sets.
#[tokio::test]
async fn each_domain_value_passes_its_check_and_another_one_fails() {
    let Some((_pg, _url, db)) = usage_pg::migrated_postgres().await else { return };
    // A new value of an enum breaks the build here, and then the migration needs it too.
    let outcomes = [
        UsageOutcome::Succeeded,
        UsageOutcome::UpstreamError,
        UsageOutcome::GatewayError,
        UsageOutcome::Cancelled,
        UsageOutcome::Refused,
    ];
    let sources = [UsageSource::Reported, UsageSource::Estimated, UsageSource::None];
    let statuses = [CostStatus::Priced, CostStatus::NoPrice, CostStatus::NoTokens];
    for outcome in outcomes {
        match outcome {
            UsageOutcome::Succeeded | UsageOutcome::UpstreamError | UsageOutcome::GatewayError | UsageOutcome::Cancelled | UsageOutcome::Refused => {}
        }
    }
    for source in sources {
        match source {
            UsageSource::Reported | UsageSource::Estimated | UsageSource::None => {}
        }
    }
    for status in statuses {
        match status {
            CostStatus::Priced | CostStatus::NoPrice | CostStatus::NoTokens => {}
        }
    }
    let mut good: Vec<(&str, &str)> = UsageKind::ALL.iter().map(|k| ("kind", k.as_str())).collect();
    // The reserved kinds (ruling R16).
    good.extend([("kind", "mcp"), ("kind", "agent")]);
    good.extend(outcomes.iter().map(|o| ("outcome", o.as_str())));
    good.extend(sources.iter().map(|s| ("usage_source", s.as_str())));
    good.extend(statuses.iter().map(|s| ("cost_status", s.as_str())));
    good.extend(["chat_completions", "responses", "messages"].map(|e| ("endpoint", e)));
    for (n, (column, value)) in (1u32..).zip(good) {
        assert_eq!(sqlstate(&db, &record_row(n, column, value)).await, None, "{column} = {value}");
    }
    for (n, column) in (100u32..).zip(["kind", "outcome", "usage_source", "cost_status", "endpoint"]) {
        assert_eq!(sqlstate(&db, &record_row(n, column, "other")).await.as_deref(), Some("23514"), "{column}");
    }
    for bad in [
        "INSERT INTO usage_label VALUES ('00000000-0000-0000-0000-000000000001', 'other', 'x', 'n', now())",
        "INSERT INTO usage_loss VALUES ('00000000-0000-0000-0000-000000000001', now(), 'other', 'r', 1)",
    ] {
        assert_eq!(sqlstate(&db, bad).await.as_deref(), Some("23514"), "{bad}");
    }
}

#[tokio::test]
async fn two_null_keys_are_the_same_rollup_row() {
    let Some((_pg, _url, db)) = usage_pg::migrated_postgres().await else { return };
    let insert = "INSERT INTO usage_hourly (hour, kind, org_id, model_name, requests, succeeded, upstream_error, gateway_error, cancelled, \
         refused, estimated_requests, priced_requests, no_price_requests, input_tokens, output_tokens, cache_read_tokens, \
         cache_write_tokens, cost_usd, estimated_cost_usd) VALUES ('2026-12-05 10:00:00+00', 'model', \
         '00000000-0000-0000-0000-000000000001', '', 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0)";
    assert_eq!(sqlstate(&db, insert).await, None);
    assert_eq!(sqlstate(&db, insert).await.as_deref(), Some("23505"));
}

/// Makes December 2026 and January 2027.
async fn make_months(db: &DatabaseConnection) {
    let keep = UsageRetention { record_months: 0, rollup_months: 0 };
    let report = tick_at(db, "2026-12-15T00:00:00Z".parse().expect("a time"), keep).await;
    assert_eq!((report.created, report.failed), (4, false));
}

/// The columns of each index of `table`, sorted.
async fn indexes(db: &DatabaseConnection, table: &str) -> String {
    let sql = format!(
        "SELECT string_agg(split_part(indexdef, ' USING btree ', 2), '; ' ORDER BY split_part(indexdef, ' USING btree ', 2)) AS v \
         FROM pg_indexes WHERE tablename = '{table}'"
    );
    scalar_text(db, &sql).await.unwrap_or_default()
}

/// The default partitions and a new month have the same indexes, and no other one.
#[tokio::test]
async fn each_partition_has_the_indexes_of_the_reads() {
    let Some((_pg, _url, db)) = usage_pg::migrated_postgres().await else { return };
    make_months(&db).await;
    let record = "(id, occurred_at); (org_id, api_key_id, occurred_at DESC, id DESC); (org_id, occurred_at DESC, id DESC); \
                  (org_id, principal_prn, occurred_at DESC, id DESC); (org_id, project_id, occurred_at DESC, id DESC); (org_id, request_id); \
                  (org_id, team_id, occurred_at DESC, id DESC)";
    for table in ["usage_record_default", "usage_record_2026_12", "usage_record_2027_01"] {
        assert_eq!(indexes(&db, table).await, record, "{table}");
    }
    let hourly = "(hour, kind, org_id, team_id, project_id, principal_prn, api_key_id, model_name, model_id, provider) NULLS NOT DISTINCT; (org_id, hour)";
    for table in ["usage_hourly_default", "usage_hourly_2026_12", "usage_hourly_2027_01"] {
        assert_eq!(indexes(&db, table).await, hourly, "{table}");
    }
}

/// The record list of a small team reads the team index of one month, not all rows of the organization.
#[tokio::test]
async fn a_team_list_uses_the_team_index() {
    let Some((_pg, _url, db)) = usage_pg::migrated_postgres().await else { return };
    make_months(&db).await;
    execute(
        &db,
        "INSERT INTO usage_record (id, occurred_at, kind, org_id, team_id, endpoint, stream, model_name, outcome, usage_source, usage_asked, \
         cost_status, duration_ms) SELECT gen_random_uuid(), TIMESTAMPTZ '2026-12-01 00:00:00+00' + n * INTERVAL '20 seconds', 'model', \
         '00000000-0000-0000-0000-000000000001', \
         CASE WHEN n % 1000 = 0 THEN '00000000-0000-0000-0000-000000000002'::uuid ELSE '00000000-0000-0000-0000-000000000003'::uuid END, \
         'chat_completions', false, 'm', 'succeeded', 'none', false, 'no_tokens', 1 FROM generate_series(1, 100000) n",
    )
    .await;
    execute(&db, "ANALYZE usage_record").await;
    let rows = db
        .query_all_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "EXPLAIN SELECT * FROM usage_record WHERE org_id = '00000000-0000-0000-0000-000000000001' \
             AND team_id = '00000000-0000-0000-0000-000000000002' AND occurred_at >= '2026-12-01 00:00:00+00' \
             AND occurred_at < '2027-01-01 00:00:00+00' ORDER BY occurred_at DESC, id DESC LIMIT 51",
        ))
        .await
        .expect("explain");
    let plan: Vec<String> = rows.iter().map(|r| r.try_get("", "QUERY PLAN").expect("a line")).collect();
    let plan = plan.join("\n");
    assert!(plan.contains("usage_record_2026_12_org_id_team_id_occurred_at_id_idx"), "{plan}");
    assert!(!plan.contains("usage_record_default") && !plan.contains("usage_record_2027_01"), "{plan}");
}

/// SMA-1156: the network path of the replica that holds the migration lock drops with no reset. The
/// server ends that session, and the next replica gets the lock and migrates.
#[tokio::test]
async fn the_migration_lock_of_a_lost_session_goes_free() {
    let Some((_pg, url)) = usage_pg::empty_postgres().await else { return };
    let (gate, frozen) = freeze_at(&url, "to_regclass").await;
    let lost = connect(&gate).await;
    let first = tokio::spawn(async move { migrate_under_lock(&lost, Duration::from_secs(5)).await.is_ok() });
    while frozen.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let db = connect(&url).await;
    let outcome = tokio::time::timeout(Duration::from_secs(90), migrate_under_lock(&db, Duration::from_secs(60)))
        .await
        .expect("no hang")
        .expect("the lock goes free");
    assert_eq!(outcome.migrations_applied, Migrator::migrations().len() as u64);
    assert!(outcome.polls > 0, "the lost session held the lock");
    first.abort();
}
