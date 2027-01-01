// SPDX-License-Identifier: Apache-2.0

//! The domain answers of the reader as the messages of `usage.proto` (SMA-1158).

use chrono::{DateTime, Utc};
use paigasus_proto::paigasus::gateway::v1 as pb;
use uuid::Uuid;

use crate::adapters::grpc::usage::token::encode_token;
use crate::domain::usage::{UsageKind, UsageOutcome, UsageSource};
use crate::domain::usage_cost::CostStatus;
use crate::domain::usage_read::{Breakdown, Bucket, CallsFilter, Dimension, Facet, Facets, Losses, RecordPage, RecordsQuery, StoredRecord, Totals, UsageReport, UsageView, Visibility, kinds};

fn visibility(view: &UsageView) -> i32 {
    match view.visibility() {
        Visibility::Scope => pb::UsageVisibility::Scope as i32,
        Visibility::Own => pb::UsageVisibility::Own as i32,
    }
}

fn kind(kind: UsageKind) -> i32 {
    match kind {
        UsageKind::Model => pb::UsageKind::Model as i32,
        UsageKind::Judge => pb::UsageKind::Judge as i32,
    }
}

fn timestamp(time: DateTime<Utc>) -> prost_types::Timestamp {
    prost_types::Timestamp {
        seconds: time.timestamp(),
        nanos: i32::try_from(time.timestamp_subsec_nanos()).unwrap_or(0),
    }
}

fn totals(totals: Totals) -> pb::UsageTotals {
    pb::UsageTotals {
        requests: totals.requests,
        succeeded: totals.succeeded,
        upstream_errors: totals.upstream_errors,
        gateway_errors: totals.gateway_errors,
        cancelled: totals.cancelled,
        refused: totals.refused,
        input_tokens: totals.input_tokens,
        output_tokens: totals.output_tokens,
        cache_read_tokens: totals.cache_read_tokens,
        cache_write_tokens: totals.cache_write_tokens,
        cost_usd: totals.cost_usd,
        estimated_cost_usd: totals.estimated_cost_usd,
        priced_requests: totals.priced_requests,
        no_price_requests: totals.no_price_requests,
        estimated_requests: totals.estimated_requests,
    }
}

/// The number of the lost records counts the calls of all people, so the own view never has it.
/// The reader leaves it out; this is the second check.
fn losses(view: &UsageView, losses: Losses) -> pb::UsageLosses {
    pb::UsageLosses {
        some_missing: losses.some_missing,
        records: losses.records.filter(|_| view.visibility() == Visibility::Scope),
    }
}

fn breakdown(breakdown: Breakdown) -> pb::UsageBreakdown {
    let dimension = match breakdown.dimension {
        Dimension::Model => pb::UsageDimension::Model,
        Dimension::ApiKey => pb::UsageDimension::ApiKey,
        Dimension::Team => pb::UsageDimension::Team,
        Dimension::Project => pb::UsageDimension::Project,
        Dimension::Principal => pb::UsageDimension::Principal,
    };
    pb::UsageBreakdown {
        dimension: dimension as i32,
        rows: breakdown
            .rows
            .into_iter()
            .map(|row| pb::UsageBreakdownRow {
                id: row.id,
                name: row.name,
                key_prefix: row.key_prefix,
                totals: Some(totals(row.totals)),
            })
            .collect(),
        other: breakdown.other.map(totals),
    }
}

pub(super) fn report(view: &UsageView, report: UsageReport) -> pb::GetUsageReportResponse {
    pb::GetUsageReportResponse {
        visibility: visibility(view),
        included_kinds: report.included_kinds.iter().copied().map(kind).collect(),
        bucket: match report.bucket {
            Bucket::Hour => pb::UsageBucket::Hour as i32,
            Bucket::Day => pb::UsageBucket::Day as i32,
        },
        totals: Some(totals(report.totals)),
        series: report
            .series
            .into_iter()
            .map(|point| pb::UsagePoint {
                start: Some(timestamp(point.start)),
                totals: Some(totals(point.totals)),
            })
            .collect(),
        breakdowns: report.breakdowns.into_iter().map(breakdown).collect(),
        losses: Some(losses(view, report.losses)),
        // As the lost records: it counts calls that are not of the caller.
        excluded_system_requests: report.excluded_system_requests.filter(|_| view.visibility() == Visibility::Scope),
    }
}

fn facet(facet: Facet) -> pb::UsageFacet {
    pb::UsageFacet {
        id: facet.id,
        name: facet.name,
        key_prefix: facet.key_prefix,
    }
}

pub(super) fn facets(view: &UsageView, facets: Facets) -> pb::ListUsageFacetsResponse {
    let list = |values: Vec<Facet>| values.into_iter().map(facet).collect();
    pb::ListUsageFacetsResponse {
        visibility: visibility(view),
        included_kinds: facets.included_kinds.iter().copied().map(kind).collect(),
        models: list(facets.models),
        api_keys: list(facets.api_keys),
        teams: list(facets.teams),
        projects: list(facets.projects),
    }
}

fn id(id: Option<Uuid>) -> String {
    id.map(|id| id.to_string()).unwrap_or_default()
}

fn record(record: StoredRecord) -> pb::UsageRecord {
    pb::UsageRecord {
        id: record.id.to_string(),
        occurred_at: Some(timestamp(record.occurred_at)),
        kind: kind(record.kind),
        parent_id: id(record.parent_id),
        org_id: record.org_id.to_string(),
        team_id: id(record.team_id),
        project_id: id(record.project_id),
        principal_prn: record.principal_prn.unwrap_or_default(),
        api_key_id: id(record.api_key_id),
        endpoint: record.endpoint,
        stream: record.stream,
        model_name: record.model_name,
        model_id: id(record.model_id),
        model_credential_id: id(record.model_credential_id),
        credential_generation: record.credential_generation,
        provider: record.provider.unwrap_or_default(),
        vendor_model: record.vendor_model.unwrap_or_default(),
        outcome: match record.outcome {
            UsageOutcome::Succeeded => pb::UsageOutcome::Succeeded,
            UsageOutcome::UpstreamError => pb::UsageOutcome::UpstreamError,
            UsageOutcome::GatewayError => pb::UsageOutcome::GatewayError,
            UsageOutcome::Cancelled => pb::UsageOutcome::Cancelled,
            UsageOutcome::Refused => pb::UsageOutcome::Refused,
        } as i32,
        http_status: record.http_status.map(i32::from),
        error_code: record.error_code.unwrap_or_default(),
        usage_source: match record.usage_source {
            UsageSource::Reported => pb::UsageSource::Reported,
            UsageSource::Estimated => pb::UsageSource::Estimated,
            UsageSource::None => pb::UsageSource::None,
        } as i32,
        usage_asked: record.usage_asked,
        input_tokens: record.input_tokens,
        output_tokens: record.output_tokens,
        cache_read_tokens: record.cache_read_tokens,
        cache_write_tokens: record.cache_write_tokens,
        price_input: record.price_input,
        price_output: record.price_output,
        price_cache_read: record.price_cache_read,
        price_cache_write: record.price_cache_write,
        cost_usd: record.cost_usd,
        cost_status: match record.cost_status {
            CostStatus::Priced => pb::CostStatus::Priced,
            CostStatus::NoPrice => pb::CostStatus::NoPrice,
            CostStatus::NoTokens => pb::CostStatus::NoTokens,
        } as i32,
        duration_ms: record.duration_ms,
        first_byte_ms: record.first_byte_ms,
        request_id: id(record.request_id),
        correlation_id: id(record.correlation_id),
        team_name: record.team_name.unwrap_or_default(),
        project_name: record.project_name.unwrap_or_default(),
        principal_name: record.principal_name.unwrap_or_default(),
        key_prefix: record.key_prefix.unwrap_or_default(),
    }
}

pub(super) fn records(view: &UsageView, query: &RecordsQuery, page: RecordPage) -> pb::ListUsageRecordsResponse {
    pb::ListUsageRecordsResponse {
        visibility: visibility(view),
        included_kinds: page.included_kinds.iter().copied().map(kind).collect(),
        records: page.records.into_iter().map(record).collect(),
        next_page_token: page.next.map(|key| encode_token(view, query, &key)).unwrap_or_default(),
        losses: Some(losses(view, page.losses)),
    }
}

/// `included_kinds` of one record are the kinds that the view can read.
pub(super) fn one_record(view: &UsageView, stored: StoredRecord) -> pb::GetUsageRecordResponse {
    pb::GetUsageRecordResponse {
        visibility: visibility(view),
        included_kinds: kinds(view, CallsFilter::All).iter().copied().map(kind).collect(),
        record: Some(record(stored)),
    }
}
