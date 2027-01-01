// SPDX-License-Identifier: Apache-2.0

//! The report of a scope, from the hourly sums (SMA-1156).
//!
//! One statement reads the totals, the series and each breakdown with `GROUPING SETS`, so it reads
//! the rows of the range one time. `row_number()` cuts each breakdown, and the rows after the limit
//! become one `other` row, summed in SQL. So an answer has at most the totals, one row for each
//! bucket, and one row more than the limit for each breakdown.

use chrono::{DateTime, Utc};
use sea_orm::sqlx::postgres::{PgConnection, PgRow};
use sea_orm::sqlx::{Error, Postgres, QueryBuilder, Row as _};

use super::scope::{push_filter, push_kinds, push_range, push_view};
use super::shared::{Deadline, NameIds, losses, names, optional_exists};
use crate::domain::usage::UsageKind;
use crate::domain::usage_read::{Breakdown, BreakdownOrder, BreakdownRow, Bucket, CallsFilter, Dimension, MAX_BREAKDOWN_LIMIT, Point, ReportQuery, Totals, UsageReport, UsageView, Visibility, kinds};

/// The sums of the answer. A sum above `i64::MAX` is `i64::MAX`, and money is exact decimal text.
/// No cost when no request is priced (ruling R27).
const TOTALS: &str = "least(sum(requests), 9223372036854775807)::bigint AS requests, \
    least(sum(succeeded), 9223372036854775807)::bigint AS succeeded, \
    least(sum(upstream_error), 9223372036854775807)::bigint AS upstream_error, \
    least(sum(gateway_error), 9223372036854775807)::bigint AS gateway_error, \
    least(sum(cancelled), 9223372036854775807)::bigint AS cancelled, \
    least(sum(refused), 9223372036854775807)::bigint AS refused, \
    least(sum(input_tokens), 9223372036854775807)::bigint AS input_tokens, \
    least(sum(output_tokens), 9223372036854775807)::bigint AS output_tokens, \
    least(sum(cache_read_tokens), 9223372036854775807)::bigint AS cache_read_tokens, \
    least(sum(cache_write_tokens), 9223372036854775807)::bigint AS cache_write_tokens, \
    CASE WHEN sum(priced_requests) > 0 THEN trim_scale(sum(cost_usd))::text END AS cost_usd, \
    CASE WHEN sum(priced_requests) > 0 THEN trim_scale(sum(estimated_cost_usd))::text END AS estimated_cost_usd, \
    least(sum(priced_requests), 9223372036854775807)::bigint AS priced_requests, \
    least(sum(no_price_requests), 9223372036854775807)::bigint AS no_price_requests, \
    least(sum(estimated_requests), 9223372036854775807)::bigint AS estimated_requests";

/// The sums of one grouping set, not yet clamped. The set of no columns gives a row also for no
/// data, so each sum has a zero.
const SUMS: &str = "coalesce(sum(requests), 0) AS requests, coalesce(sum(succeeded), 0) AS succeeded, \
    coalesce(sum(upstream_error), 0) AS upstream_error, coalesce(sum(gateway_error), 0) AS gateway_error, \
    coalesce(sum(cancelled), 0) AS cancelled, coalesce(sum(refused), 0) AS refused, \
    coalesce(sum(input_tokens), 0) AS input_tokens, coalesce(sum(output_tokens), 0) AS output_tokens, \
    coalesce(sum(cache_read_tokens), 0) AS cache_read_tokens, coalesce(sum(cache_write_tokens), 0) AS cache_write_tokens, \
    coalesce(sum(cost_usd), 0) AS cost_usd, coalesce(sum(estimated_cost_usd), 0) AS estimated_cost_usd, \
    coalesce(sum(priced_requests), 0) AS priced_requests, coalesce(sum(no_price_requests), 0) AS no_price_requests, \
    coalesce(sum(estimated_requests), 0) AS estimated_requests";

/// The columns of `usage_hourly` that the sums read.
const COLUMNS: &str = "model_id, model_name, api_key_id, team_id, project_id, principal_prn, requests, succeeded, upstream_error, gateway_error, \
    cancelled, refused, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, cost_usd, estimated_cost_usd, \
    priced_requests, no_price_requests, estimated_requests";

/// The values of the column `part`: the totals, the series, then one for each dimension.
const PART_TOTALS: i32 = 0;
const PART_SERIES: i32 = 1;

fn part(dimension: Dimension) -> i32 {
    match dimension {
        Dimension::Model => 2,
        Dimension::ApiKey => 3,
        Dimension::Team => 4,
        Dimension::Project => 5,
        Dimension::Principal => 6,
    }
}

/// The columns of one dimension in `GROUPING SETS`, and the column that tells its set.
fn grouping(dimension: Dimension) -> (&'static str, &'static str) {
    match dimension {
        Dimension::Model => ("(model_id, model_name)", "model_id"),
        Dimension::ApiKey => ("(api_key_id)", "api_key_id"),
        Dimension::Team => ("(team_id)", "team_id"),
        Dimension::Project => ("(project_id)", "project_id"),
        Dimension::Principal => ("(principal_prn)", "principal_prn"),
    }
}

/// The order of the rows of a breakdown (rulings R21 and R30). The text comes from the enum only.
fn order(order: BreakdownOrder) -> &'static str {
    match order {
        BreakdownOrder::Requests => "requests DESC, id COLLATE \"C\", name COLLATE \"C\"",
        BreakdownOrder::Cost => "CASE WHEN priced_requests > 0 THEN cost_usd END DESC NULLS LAST, requests DESC, id COLLATE \"C\", name COLLATE \"C\"",
    }
}

/// The dimensions of the query, each one time, in its order.
fn dimensions(query: &ReportQuery) -> Vec<Dimension> {
    let mut out = Vec::new();
    for dimension in &query.breakdowns {
        if !out.contains(dimension) {
            out.push(*dimension);
        }
    }
    out
}

/// The statement of the totals, the series and the breakdowns. `prefix` is empty, or the `EXPLAIN`
/// of the plan tests.
pub(super) fn statement(prefix: &'static str, view: &UsageView, query: &ReportQuery) -> QueryBuilder<Postgres> {
    let dimensions = dimensions(query);
    let has = |dimension: Dimension| dimensions.contains(&dimension);
    let column = |dimension: Dimension, text: &'static str| if has(dimension) { text } else { "NULL::text" };
    let range = query.range.rounded();

    let mut sql = QueryBuilder::new(prefix);
    sql.push("WITH grouped AS (SELECT CASE WHEN GROUPING(bucket) = 0 THEN 1");
    for dimension in &dimensions {
        sql.push(" WHEN GROUPING(").push(grouping(*dimension).1).push(") = 0 THEN ").push(part(*dimension));
    }
    sql.push(" ELSE 0 END AS part, bucket, coalesce(");
    sql.push(column(Dimension::Model, "model_id::text")).push(", ");
    sql.push(column(Dimension::ApiKey, "api_key_id::text")).push(", ");
    sql.push(column(Dimension::Team, "team_id::text")).push(", ");
    sql.push(column(Dimension::Project, "project_id::text")).push(", ");
    sql.push(column(Dimension::Principal, "principal_prn")).push(", '') AS id, coalesce(");
    sql.push(column(Dimension::Model, "model_name")).push(", '') AS name, ");
    sql.push(column(Dimension::ApiKey, "max(principal_prn)")).push(" AS key_principal, ");
    sql.push(SUMS).push(" FROM (SELECT ");
    sql.push(match query.range.bucket() {
        Bucket::Hour => "hour",
        Bucket::Day => "date_trunc('day', hour, 'UTC')",
    });
    sql.push(" AS bucket, ").push(COLUMNS).push(" FROM usage_hourly");
    push_view(&mut sql, view);
    push_range(&mut sql, "hour", range);
    push_kinds(&mut sql, kinds(view, query.filter.calls));
    push_filter(&mut sql, &query.filter);
    sql.push(") AS rows GROUP BY GROUPING SETS ((), (bucket)");
    for dimension in &dimensions {
        sql.push(", ").push(grouping(*dimension).0);
    }
    sql.push(")), ranked AS (SELECT *, row_number() OVER (PARTITION BY part ORDER BY ");
    sql.push(order(query.breakdown_order));
    sql.push(") AS rank FROM grouped) SELECT part, bucket, place, max(id) AS id, max(name) AS name, max(key_principal) AS key_principal, ");
    // The place 0 is the `other` row of a breakdown.
    let limit = i64::from(query.breakdown_limit.clamp(1, MAX_BREAKDOWN_LIMIT));
    sql.push(TOTALS).push(" FROM (SELECT *, CASE WHEN part > 1 AND rank > ").push_bind(limit);
    sql.push(" THEN 0 ELSE rank END AS place FROM ranked) AS cut GROUP BY part, bucket, place ORDER BY part, bucket, place");
    sql
}

/// The system calls that `calls = USER` leaves out, with the same view and the same filters.
fn excluded(view: &UsageView, query: &ReportQuery) -> QueryBuilder<Postgres> {
    let mut sql = QueryBuilder::new("SELECT least(coalesce(sum(requests), 0), 9223372036854775807)::bigint AS requests FROM usage_hourly");
    push_view(&mut sql, view);
    push_range(&mut sql, "hour", query.range.rounded());
    push_kinds(&mut sql, &[UsageKind::Judge]);
    push_filter(&mut sql, &query.filter);
    sql
}

fn totals(row: &PgRow) -> Result<Totals, Error> {
    let number = |column: &'static str| row.try_get::<Option<i64>, _>(column).map(Option::unwrap_or_default);
    Ok(Totals {
        requests: number("requests")?,
        succeeded: number("succeeded")?,
        upstream_errors: number("upstream_error")?,
        gateway_errors: number("gateway_error")?,
        cancelled: number("cancelled")?,
        refused: number("refused")?,
        input_tokens: number("input_tokens")?,
        output_tokens: number("output_tokens")?,
        cache_read_tokens: number("cache_read_tokens")?,
        cache_write_tokens: number("cache_write_tokens")?,
        cost_usd: row.try_get("cost_usd")?,
        estimated_cost_usd: row.try_get("estimated_cost_usd")?,
        priced_requests: number("priced_requests")?,
        no_price_requests: number("no_price_requests")?,
        estimated_requests: number("estimated_requests")?,
    })
}

/// The report of one view. The caller holds one snapshot around it.
pub(super) async fn read(connection: &mut PgConnection, deadline: Deadline, view: &UsageView, query: &ReportQuery) -> Result<UsageReport, Error> {
    let dimensions = dimensions(query);
    deadline.arm(connection).await?;
    let rows = statement("", view, query).build().persistent(false).fetch_all(&mut *connection).await?;

    let mut sums = Totals::default();
    let mut series: Vec<Point> = query.range.starts().into_iter().map(|start| Point { start, totals: Totals::default() }).collect();
    let mut breakdowns: Vec<Breakdown> = dimensions
        .iter()
        .map(|dimension| Breakdown {
            dimension: *dimension,
            rows: Vec::new(),
            other: None,
        })
        .collect();
    let mut ids = NameIds::default();
    // The principal of the key of each row of the key breakdown, in the order of the rows.
    let mut key_principals = Vec::new();
    for row in &rows {
        let part_of_row: i32 = row.try_get("part")?;
        match part_of_row {
            PART_TOTALS => sums = totals(row)?,
            PART_SERIES => {
                let start: DateTime<Utc> = row.try_get("bucket")?;
                if let Some(point) = series.iter_mut().find(|p| p.start == start) {
                    point.totals = totals(row)?;
                }
            }
            _ => {
                let Some(breakdown) = breakdowns.iter_mut().find(|b| part(b.dimension) == part_of_row) else {
                    continue;
                };
                if row.try_get::<i64, _>("place")? == 0 {
                    breakdown.other = Some(totals(row)?);
                    continue;
                }
                let id: String = row.try_get("id")?;
                let known = !id.is_empty();
                match breakdown.dimension {
                    Dimension::Model => {}
                    Dimension::ApiKey => {
                        let principal = if known { row.try_get::<Option<String>, _>("key_principal")? } else { None };
                        if known {
                            ids.keys.insert(id.clone());
                        }
                        ids.accounts.extend(principal.clone());
                        key_principals.push(principal.unwrap_or_default());
                    }
                    Dimension::Team if known => {
                        ids.teams.insert(id.clone());
                    }
                    Dimension::Project if known => {
                        ids.projects.insert(id.clone());
                    }
                    Dimension::Principal if known => {
                        ids.accounts.insert(id.clone());
                    }
                    Dimension::Team | Dimension::Project | Dimension::Principal => {}
                }
                breakdown.rows.push(BreakdownRow {
                    id,
                    name: row.try_get("name")?,
                    key_prefix: String::new(),
                    totals: totals(row)?,
                });
            }
        }
    }

    let excluded_system_requests = if view.visibility() == Visibility::Scope && query.filter.calls == CallsFilter::User {
        deadline.arm(connection).await?;
        let row = excluded(view, query).build().persistent(false).fetch_one(&mut *connection).await?;
        Some(row.try_get("requests")?)
    } else {
        None
    };

    let names = names(connection, deadline, view, ids).await?;
    for breakdown in &mut breakdowns {
        for (index, row) in breakdown.rows.iter_mut().enumerate() {
            match breakdown.dimension {
                Dimension::Model => {}
                Dimension::ApiKey => {
                    row.name = names.account(key_principals.get(index).map_or("", String::as_str));
                    row.key_prefix = names.key(&row.id);
                }
                Dimension::Team => row.name = names.team(&row.id),
                Dimension::Project => row.name = names.project(&row.id),
                Dimension::Principal => row.name = names.account(&row.id),
            }
        }
    }
    // After the names, so that a test can hold the report between two statements.
    let losses = losses(connection, deadline, view, query.filter.calls, query.range.rounded()).await?;

    Ok(UsageReport {
        included_kinds: kinds(view, query.filter.calls),
        bucket: query.range.bucket(),
        totals: sums,
        series,
        breakdowns,
        losses,
        excluded_system_requests,
    })
}

/// Whether the model filter names a model that only single records hold: a call of the view has this
/// name and no route. The caller asks only when the hourly sums gave no call. The hourly sums stay
/// longer than the records, so for a range before the first record the answer is `false`. Postgres
/// reads only the partitions of the range that exist, and the retention removes the old ones. No
/// index has the model name, so the check has a short limit.
pub(super) async fn only_records_hold_the_model(connection: &mut PgConnection, deadline: Deadline, view: &UsageView, query: &ReportQuery) -> Result<bool, Error> {
    if query.filter.model_name.as_deref().is_none_or(str::is_empty) {
        return Ok(false);
    }
    let mut sql = QueryBuilder::new("SELECT EXISTS(SELECT 1 FROM usage_record");
    push_view(&mut sql, view);
    push_range(&mut sql, "occurred_at", query.range.rounded());
    push_kinds(&mut sql, kinds(view, query.filter.calls));
    push_filter(&mut sql, &query.filter);
    sql.push(" AND model_id IS NULL AND kind <> 'judge') AS found");
    // A check that is too slow gives `false`: the report then gives the zero of its sums.
    Ok(optional_exists(connection, deadline, sql.build()).await?.unwrap_or(false))
}
