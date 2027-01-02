// SPDX-License-Identifier: Apache-2.0

//! The single records (SMA-1156): the record list in pages, newest first, and one record by id.
//!
//! `usage_record` holds no name of a team, a project or an account, and no key prefix. They come
//! from `usage_label`, so they are the newest names, not the names at the time of the call.

use chrono::{DateTime, TimeDelta, Utc};
use sea_orm::sqlx::postgres::{PgConnection, PgRow};
use sea_orm::sqlx::{Error, Postgres, QueryBuilder, Row as _};
use uuid::Uuid;

use super::scope::{push_filter, push_kinds, push_range, push_view};
use super::shared::{Deadline, NameIds, Names, losses, names};
use crate::domain::usage::{UsageKind, UsageOutcome, UsageSource};
use crate::domain::usage_cost::CostStatus;
use crate::domain::usage_read::{CallsFilter, MAX_PAGE_SIZE, RecordKey, RecordPage, RecordsQuery, StoredRecord, UsageView, kinds};

/// Money and prices are exact decimal text.
const COLUMNS: &str = "id, occurred_at, kind, parent_id, org_id, team_id, project_id, principal_prn, api_key_id, endpoint, stream, \
    model_name, model_id, model_credential_id, credential_generation, provider, vendor_model, outcome, http_status, error_code, \
    usage_source, usage_asked, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, \
    trim_scale(price_input)::text AS price_input, trim_scale(price_output)::text AS price_output, \
    trim_scale(price_cache_read)::text AS price_cache_read, trim_scale(price_cache_write)::text AS price_cache_write, \
    trim_scale(cost_usd)::text AS cost_usd, cost_status, duration_ms, first_byte_ms, request_id, correlation_id";

fn select(prefix: &'static str, view: &UsageView, calls: CallsFilter) -> QueryBuilder<Postgres> {
    let mut sql = QueryBuilder::new(prefix);
    sql.push("SELECT ").push(COLUMNS).push(" FROM usage_record");
    push_view(&mut sql, view);
    push_kinds(&mut sql, kinds(view, calls));
    sql
}

fn page_size(query: &RecordsQuery) -> u32 {
    query.page_size.clamp(1, MAX_PAGE_SIZE)
}

/// The statement of one page. It reads one row more than the page, which tells whether there is a
/// next page. `prefix` is empty, or the `EXPLAIN` of the plan tests.
pub(super) fn page_statement(prefix: &'static str, view: &UsageView, query: &RecordsQuery) -> QueryBuilder<Postgres> {
    let mut sql = select(prefix, view, query.filter.calls);
    push_range(&mut sql, "occurred_at", query.range);
    push_filter(&mut sql, &query.filter);
    if let Some(outcome) = query.outcome {
        sql.push(" AND outcome = ").push_bind(outcome.as_str());
    }
    if query.only_no_price {
        sql.push(" AND cost_status = 'no_price'");
    }
    if query.only_estimated {
        sql.push(" AND usage_source = 'estimated'");
    }
    if let Some(request_id) = query.request_id {
        sql.push(" AND request_id = ").push_bind(request_id);
    }
    if let Some(before) = query.before {
        sql.push(" AND (occurred_at, id) < (").push_bind(before.occurred_at).push(", ").push_bind(before.id).push(")");
    }
    sql.push(" ORDER BY occurred_at DESC, id DESC LIMIT ").push_bind(i64::from(page_size(query)) + 1);
    sql
}

/// The millisecond of a UUIDv7, or `None` for another id. A record has the time of its id.
fn time_of(id: Uuid) -> Option<DateTime<Utc>> {
    if id.get_version_num() != 7 {
        return None;
    }
    DateTime::from_timestamp_millis(i64::try_from(id.as_u128() >> 80).ok()?)
}

/// The statement of one record, or `None` when the id cannot name one. The range of one
/// millisecond lets Postgres read one partition.
pub(super) fn record_statement(prefix: &'static str, view: &UsageView, id: Uuid) -> Option<QueryBuilder<Postgres>> {
    let time = time_of(id)?;
    let mut sql = select(prefix, view, CallsFilter::All);
    sql.push(" AND id = ").push_bind(id);
    push_range(
        &mut sql,
        "occurred_at",
        crate::domain::usage_read::ReadRange {
            since: time,
            until: time + TimeDelta::milliseconds(1),
        },
    );
    Some(sql)
}

/// A value of a column with a fixed set. A value that the gateway does not know is an error.
fn known<T: Copy>(row: &PgRow, column: &'static str, values: &[T], text: fn(T) -> &'static str) -> Result<T, Error> {
    let value: &str = row.try_get(column)?;
    values
        .iter()
        .copied()
        .find(|v| text(*v) == value)
        .ok_or_else(|| Error::Decode(format!("an unknown value in the column {column}").into()))
}

const OUTCOMES: [UsageOutcome; 5] = [
    UsageOutcome::Succeeded,
    UsageOutcome::UpstreamError,
    UsageOutcome::GatewayError,
    UsageOutcome::Cancelled,
    UsageOutcome::Refused,
];
const SOURCES: [UsageSource; 3] = [UsageSource::Reported, UsageSource::Estimated, UsageSource::None];
const COST_STATUSES: [CostStatus; 3] = [CostStatus::Priced, CostStatus::NoPrice, CostStatus::NoTokens];

/// One row, with no names.
fn record(row: &PgRow) -> Result<StoredRecord, Error> {
    Ok(StoredRecord {
        id: row.try_get("id")?,
        occurred_at: row.try_get("occurred_at")?,
        kind: known(row, "kind", &UsageKind::ALL, UsageKind::as_str)?,
        parent_id: row.try_get("parent_id")?,
        org_id: row.try_get("org_id")?,
        team_id: row.try_get("team_id")?,
        project_id: row.try_get("project_id")?,
        principal_prn: row.try_get("principal_prn")?,
        api_key_id: row.try_get("api_key_id")?,
        endpoint: row.try_get("endpoint")?,
        stream: row.try_get("stream")?,
        model_name: row.try_get("model_name")?,
        model_id: row.try_get("model_id")?,
        model_credential_id: row.try_get("model_credential_id")?,
        credential_generation: row.try_get("credential_generation")?,
        provider: row.try_get("provider")?,
        vendor_model: row.try_get("vendor_model")?,
        outcome: known(row, "outcome", &OUTCOMES, UsageOutcome::as_str)?,
        http_status: row.try_get("http_status")?,
        error_code: row.try_get("error_code")?,
        usage_source: known(row, "usage_source", &SOURCES, UsageSource::as_str)?,
        usage_asked: row.try_get("usage_asked")?,
        input_tokens: row.try_get("input_tokens")?,
        output_tokens: row.try_get("output_tokens")?,
        cache_read_tokens: row.try_get("cache_read_tokens")?,
        cache_write_tokens: row.try_get("cache_write_tokens")?,
        price_input: row.try_get("price_input")?,
        price_output: row.try_get("price_output")?,
        price_cache_read: row.try_get("price_cache_read")?,
        price_cache_write: row.try_get("price_cache_write")?,
        cost_usd: row.try_get("cost_usd")?,
        cost_status: known(row, "cost_status", &COST_STATUSES, CostStatus::as_str)?,
        duration_ms: row.try_get("duration_ms")?,
        first_byte_ms: row.try_get("first_byte_ms")?,
        request_id: row.try_get("request_id")?,
        correlation_id: row.try_get("correlation_id")?,
        team_name: None,
        project_name: None,
        principal_name: None,
        key_prefix: None,
    })
}

fn name_ids(records: &[StoredRecord]) -> NameIds {
    let mut ids = NameIds::default();
    for record in records {
        ids.teams.extend(record.team_id.map(|id| id.to_string()));
        ids.projects.extend(record.project_id.map(|id| id.to_string()));
        ids.accounts.extend(record.principal_prn.clone());
        ids.keys.extend(record.api_key_id.map(|id| id.to_string()));
    }
    ids
}

fn name_records(records: &mut [StoredRecord], names: &Names) {
    let some = |name: String| (!name.is_empty()).then_some(name);
    for record in records {
        record.team_name = record.team_id.and_then(|id| some(names.team(&id.to_string())));
        record.project_name = record.project_id.and_then(|id| some(names.project(&id.to_string())));
        record.principal_name = record.principal_prn.as_deref().and_then(|prn| some(names.account(prn)));
        record.key_prefix = record.api_key_id.and_then(|id| some(names.key(&id.to_string())));
    }
}

/// One page of the view. The caller holds one snapshot around it.
pub(super) async fn read_page(connection: &mut PgConnection, deadline: Deadline, view: &UsageView, query: &RecordsQuery) -> Result<RecordPage, Error> {
    deadline.arm(connection).await?;
    let rows = page_statement("", view, query).build().persistent(false).fetch_all(&mut *connection).await?;
    let mut records = rows.iter().map(record).collect::<Result<Vec<_>, _>>()?;
    let size = page_size(query) as usize;
    let more = records.len() > size;
    records.truncate(size);
    let next = records.last().filter(|_| more).map(|last| RecordKey {
        occurred_at: last.occurred_at,
        id: last.id,
    });
    let names = names(connection, deadline, view, name_ids(&records)).await?;
    name_records(&mut records, &names);
    let losses = losses(connection, deadline, view, query.filter.calls, query.range.rounded()).await?;
    Ok(RecordPage {
        included_kinds: kinds(view, query.filter.calls),
        records,
        next,
        losses,
    })
}

/// The record that `statement` selects. The caller holds one snapshot around it.
pub(super) async fn read_one(connection: &mut PgConnection, deadline: Deadline, view: &UsageView, mut statement: QueryBuilder<Postgres>) -> Result<Option<StoredRecord>, Error> {
    deadline.arm(connection).await?;
    let Some(row) = statement.build().persistent(false).fetch_optional(&mut *connection).await? else {
        return Ok(None);
    };
    let mut records = [record(&row)?];
    let names = names(connection, deadline, view, name_ids(&records)).await?;
    name_records(&mut records, &names);
    let [record] = records;
    Ok(Some(record))
}
