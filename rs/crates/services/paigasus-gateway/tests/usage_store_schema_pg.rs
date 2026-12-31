// SPDX-License-Identifier: Apache-2.0

//! The tables of the usage store (SMA-1148): the migration with two replicas, the CHECK lists and
//! the rollup key.

mod support;

use std::time::Duration;

use paigasus_gateway::adapters::usage_store::{Migrator, migrate_under_lock};
use paigasus_gateway::domain::usage::{UsageKind, UsageOutcome, UsageSource};
use paigasus_gateway::domain::usage_cost::CostStatus;
use sea_orm::{ConnectionTrait, DatabaseConnection, DbErr, RuntimeErr, SqlxError};
use sea_orm_migration::MigratorTrait;
use support::usage_pg::{self, connect, scalar_i64};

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
