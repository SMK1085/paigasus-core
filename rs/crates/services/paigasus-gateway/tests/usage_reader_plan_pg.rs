// SPDX-License-Identifier: Apache-2.0

//! SMA-1156: the query plans of the usage reads. The statements are the real ones of the reader.
//! The assertions name indexes and partitions, never a time.
//!
//! The data: 200 000 records over three months and 20 organizations. One team, project, key and
//! person each has one record of each 1 000 of its organization.

mod support;

use std::collections::BTreeSet;
use std::time::Duration;

use chrono::{TimeZone as _, Utc};
use paigasus_gateway::adapters::usage_store::{PgUsageReader, StoreHealth, UsageRetention, tick_at};
use paigasus_gateway::domain::usage_read::{BreakdownOrder, CallsFilter, Dimension, ReadFilter, ReadRange, RecordsQuery, ReportQuery, UsageScope, UsageView};
use serde_json::Value;
use support::usage_pg::{self, execute, scalar_text};
use support::usage_seed::{range, v7};
use uuid::Uuid;

const RECORDS: u64 = 200_000;

/// The ids of the data: `00000000-0000-0000-000<kind>-<n>`.
fn id(kind: u128, n: u128) -> Uuid {
    Uuid::from_u128((kind << 48) | n)
}

fn person(n: u128) -> String {
    format!("prn:pgs:iam:::principal/{}", id(5, n))
}

/// Writes the records with SQL, and their hourly sums. `n / 20 % 1000 = 0` is the rare value.
/// One record of each 20 is a judge record, so that the planner knows of system calls.
const SEED: &str = r"
INSERT INTO usage_record (id, occurred_at, kind, org_id, team_id, project_id, principal_prn, api_key_id, endpoint, stream,
  model_name, model_id, outcome, usage_source, usage_asked, input_tokens, output_tokens, cost_usd, cost_status, duration_ms, request_id)
SELECT
  (lpad(to_hex((extract(epoch FROM at) * 1000)::bigint), 12, '0') || '7000' || '8' || lpad(to_hex(n), 15, '0'))::uuid,
  at, CASE WHEN k % 20 = 3 THEN 'judge' ELSE 'model' END,
  ('00000000-0000-0000-0001-' || lpad(to_hex(org), 12, '0'))::uuid,
  ('00000000-0000-0000-0002-' || lpad(to_hex(CASE WHEN rare THEN 999 ELSE k % 10 END), 12, '0'))::uuid,
  ('00000000-0000-0000-0003-' || lpad(to_hex(CASE WHEN rare THEN 999 ELSE k % 10 END), 12, '0'))::uuid,
  'prn:pgs:iam:::principal/00000000-0000-0000-0005-' || lpad(to_hex(CASE WHEN rare THEN 999 ELSE k % 100 END), 12, '0'),
  ('00000000-0000-0000-0004-' || lpad(to_hex(CASE WHEN rare THEN 999 ELSE k % 40 END), 12, '0'))::uuid,
  'chat_completions', false,
  'model-' || (k % 50), ('00000000-0000-0000-0006-' || lpad(to_hex(k % 50), 12, '0'))::uuid,
  'succeeded', 'reported', false, 1000, 200, 0.000123, 'priced', 500,
  ('00000000-0000-0000-0007-' || lpad(to_hex(n), 12, '0'))::uuid
FROM (
  SELECT n, (n % 20)::int AS org, (n / 20) % 1000 = 0 AS rare, (n / 20)::int AS k,
    TIMESTAMPTZ '2026-10-01 00:00:00+00' + (n - 1) * (INTERVAL '92 days' / $RECORDS) AS at
  FROM generate_series(1, $RECORDS) AS n
) AS source";

const SEED_HOURLY: &str = r"
INSERT INTO usage_hourly (hour, kind, org_id, team_id, project_id, principal_prn, api_key_id, model_name, model_id, provider,
  requests, succeeded, upstream_error, gateway_error, cancelled, refused, estimated_requests, priced_requests, no_price_requests,
  input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, cost_usd, estimated_cost_usd)
SELECT date_trunc('hour', occurred_at, 'UTC'), kind, org_id, team_id, project_id, principal_prn, api_key_id, model_name, model_id, provider,
  count(*), count(*), 0, 0, 0, 0, 0, count(*), 0, sum(input_tokens), sum(output_tokens), 0, 0, sum(cost_usd), 0
FROM usage_record GROUP BY 1, 2, 3, 4, 5, 6, 7, 8, 9, 10";

struct Data {
    _pg: support::usage_pg::Guard,
    reader: PgUsageReader,
    /// The id of one record of organization 1 in November.
    record: Uuid,
}

async fn data() -> Option<Data> {
    let (pg, url, db) = usage_pg::migrated_postgres().await?;
    let keep = UsageRetention { record_months: 0, rollup_months: 0 };
    for month in [10, 11] {
        tick_at(&db, Utc.with_ymd_and_hms(2026, month, 2, 0, 0, 0).unwrap(), keep).await;
    }
    execute(&db, &SEED.replace("$RECORDS", &RECORDS.to_string())).await;
    execute(&db, SEED_HOURLY).await;
    execute(&db, "ANALYZE").await;
    let record = scalar_text(
        &db,
        &format!(
            "SELECT id::text AS v FROM usage_record WHERE org_id = '{}' AND occurred_at >= '2026-11-10 00:00:00+00' ORDER BY occurred_at LIMIT 1",
            id(1, 1)
        ),
    )
    .await
    .expect("a record");
    let health = StoreHealth::new();
    health.set_migrated();
    let reader = PgUsageReader::with_limits(url.parse().expect("a URL"), health, Duration::from_secs(30), Duration::from_secs(60));
    Some(Data {
        _pg: pg,
        reader,
        record: record.parse().expect("a UUID"),
    })
}

fn november() -> ReadRange {
    range("2026-11-01T00:00:00Z", "2026-12-01T00:00:00Z")
}

fn org_view() -> UsageView {
    UsageView::after_read_usage(UsageScope::Organization { org: id(1, 1) }, id(1, 1)).expect("a view")
}

fn report_query() -> ReportQuery {
    ReportQuery {
        range: november(),
        filter: ReadFilter::default(),
        breakdowns: vec![Dimension::Model, Dimension::ApiKey, Dimension::Team, Dimension::Project, Dimension::Principal],
        breakdown_limit: 10,
        breakdown_order: BreakdownOrder::Cost,
    }
}

fn records_query(filter: ReadFilter) -> RecordsQuery {
    RecordsQuery {
        range: november(),
        filter,
        outcome: None,
        only_no_price: false,
        only_estimated: false,
        request_id: None,
        page_size: 50,
        before: None,
    }
}

/// Each value of `key` in the plan.
fn values(plan: &Value, key: &str, out: &mut BTreeSet<String>) {
    match plan {
        Value::Array(items) => items.iter().for_each(|item| values(item, key, out)),
        Value::Object(map) => {
            for (name, value) in map {
                match value.as_str() {
                    Some(text) if name == key => {
                        out.insert(text.to_owned());
                    }
                    _ => values(value, key, out),
                }
            }
        }
        _ => {}
    }
}

/// The tables and the indexes of a plan.
fn used(plan: &str) -> (BTreeSet<String>, BTreeSet<String>) {
    let json: Value = serde_json::from_str(plan).expect("JSON");
    let (mut tables, mut indexes) = (BTreeSet::new(), BTreeSet::new());
    values(&json, "Relation Name", &mut tables);
    values(&json, "Index Name", &mut indexes);
    (tables, indexes)
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|n| (*n).to_owned()).collect()
}

#[tokio::test]
async fn the_report_reads_only_the_months_of_the_range() {
    let Some(data) = data().await else { return };
    let plan = data.reader.explain_report(&org_view(), &report_query()).await.expect("explain");
    assert_eq!(used(&plan).0, set(&["usage_hourly_2026_11"]), "{plan}");
}

#[tokio::test]
async fn the_report_uses_the_organization_index() {
    let Some(data) = data().await else { return };
    let plan = data.reader.explain_report(&org_view(), &report_query()).await.expect("explain");
    assert_eq!(used(&plan).1, set(&["usage_hourly_2026_11_org_id_hour_idx"]), "{plan}");
}

/// No index of `usage_hourly` starts with the organization and a node. So a report of a node that
/// the organization does not have still does work that depends on stored data: PostgreSQL 16 reads
/// the hourly rows of the organization, and PostgreSQL 18 can skip through the unique key, hour by
/// hour. This is why the service must refuse a foreign organization slot before a read.
#[tokio::test]
async fn a_report_of_a_foreign_node_has_no_index_of_its_own() {
    let Some(data) = data().await else { return };
    let org = id(1, 1);
    let view = UsageView::after_read_usage(UsageScope::Team { org, team: id(2, 12345) }, org).expect("a view");
    let plan = data.reader.explain_report(&view, &report_query()).await.expect("explain");
    let either = set(&["usage_hourly_2026_11_org_id_hour_idx", "usage_hourly_2026_11_hour_kind_org_id_team_id_project_id_pr_key"]);
    let indexes = used(&plan).1;
    assert!(indexes.len() == 1 && indexes.is_subset(&either), "{plan}");
}

#[tokio::test]
async fn each_record_list_uses_its_index() {
    let Some(data) = data().await else { return };
    let org = id(1, 1);
    let team_view = UsageView::after_read_usage(UsageScope::Team { org, team: id(2, 999) }, org).expect("a view");
    let project_view = UsageView::after_read_usage(UsageScope::Project { org, project: id(3, 999) }, org).expect("a view");
    let own_view = UsageView::after_read_own_usage(org, person(999));
    let none = ReadFilter::default;
    let cases = [
        ("organization", org_view(), records_query(none()), "org_id_occurred_at_id_idx"),
        // SMA-1173: no index holds the kind, so the system list reads along the organization.
        (
            "system calls",
            org_view(),
            records_query(ReadFilter { calls: CallsFilter::System, ..none() }),
            "org_id_occurred_at_id_idx",
        ),
        ("team scope", team_view, records_query(none()), "org_id_team_id_occurred_at_id_idx"),
        (
            "team filter",
            org_view(),
            records_query(ReadFilter { team_id: Some(id(2, 999)), ..none() }),
            "org_id_team_id_occurred_at_id_idx",
        ),
        ("project scope", project_view, records_query(none()), "org_id_project_id_occurred_at_id_idx"),
        (
            "project filter",
            org_view(),
            records_query(ReadFilter {
                project_id: Some(id(3, 999)),
                ..none()
            }),
            "org_id_project_id_occurred_at_id_idx",
        ),
        (
            "key",
            org_view(),
            records_query(ReadFilter {
                api_key_id: Some(id(4, 999)),
                ..none()
            }),
            "org_id_api_key_id_occurred_at_id_idx",
        ),
        ("own view", own_view, records_query(none()), "org_id_principal_prn_occurred_at_id_idx"),
        (
            "principal filter",
            org_view(),
            records_query(ReadFilter {
                principal_prn: Some(person(999)),
                ..none()
            }),
            "org_id_principal_prn_occurred_at_id_idx",
        ),
        (
            "request id",
            org_view(),
            RecordsQuery {
                request_id: Some(id(7, 21)),
                ..records_query(none())
            },
            "org_id_request_id_idx",
        ),
    ];
    for (label, view, query, suffix) in cases {
        let plan = data.reader.explain_records(&view, &query).await.expect("explain");
        let (tables, indexes) = used(&plan);
        assert_eq!(tables, set(&["usage_record_2026_11"]), "{label}: {plan}");
        assert_eq!(indexes, set(&[&format!("usage_record_2026_11_{suffix}")]), "{label}: {plan}");
    }
}

#[tokio::test]
async fn one_record_reads_one_partition() {
    let Some(data) = data().await else { return };
    let plan = data.reader.explain_record(&org_view(), data.record).await.expect("explain");
    let (tables, indexes) = used(&plan);
    assert_eq!(tables, set(&["usage_record_2026_11"]), "{plan}");
    // The primary key and the index of the organization both find the one millisecond of the id.
    // Postgres can take each one. No other index and no full scan.
    let allowed = set(&["usage_record_2026_11_pkey", "usage_record_2026_11_org_id_occurred_at_id_idx"]);
    assert!(indexes.len() == 1 && indexes.is_subset(&allowed), "{plan}");
    // An id with no record also reads one partition.
    let absent = v7(std::time::UNIX_EPOCH + Duration::from_secs(1_793_000_000), 1);
    let plan = data.reader.explain_record(&org_view(), absent).await.expect("explain");
    assert_eq!(used(&plan).0.len(), 1, "{plan}");
}

#[tokio::test]
async fn the_statements_of_the_seed_find_the_records() {
    let Some(data) = data().await else { return };
    use paigasus_gateway::domain::usage_read::UsageReader as _;
    let report = data.reader.report(&org_view(), &report_query()).await.expect("report");
    assert!(report.totals.requests > 3_000 && report.included_kinds.len() == 1);
    let query = records_query(ReadFilter {
        calls: CallsFilter::User,
        team_id: Some(id(2, 999)),
        ..ReadFilter::default()
    });
    assert!(!data.reader.records(&org_view(), &query).await.expect("records").records.is_empty());
}
