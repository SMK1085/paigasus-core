// SPDX-License-Identifier: Apache-2.0

//! The data of the usage read tests (SMA-1156): two organizations with two teams, two projects,
//! two people and two service accounts with keys each. The real writer stores the records, so the
//! hourly sums, the names and the losses are the real ones.
//!
//! The expected numbers of a test come from the same list of records, not from the database.

// Not each test binary that includes this module uses each helper.
#![allow(dead_code)]

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Utc};
use paigasus_gateway::adapters::usage_store::{PgUsageWriter, StoreHealth};
use paigasus_gateway::domain::usage::{TokenCounts, UsageBackend, UsageKind, UsageLoss, UsageOutcome, UsageRecord, UsageSource};
use paigasus_gateway::domain::usage_cost::{CostStatus, cost_of};
use paigasus_gateway::domain::usage_read::{ReadRange, Totals};
use paigasus_iam_core::model_registry::{Prices, parse_price};
use sea_orm::sqlx::postgres::PgConnectOptions;
use uuid::Uuid;

/// 2026-12-05 10:00:00 UTC.
pub const TEN: u64 = 1_796_464_800;

/// The two organizations.
pub const A: u128 = 0xA;
pub const B: u128 = 0xB;

pub fn org(o: u128) -> Uuid {
    Uuid::from_u128(o << 64)
}

/// Team `n` (1 or 2) of organization `o`.
pub fn team(o: u128, n: u128) -> Uuid {
    Uuid::from_u128((o << 64) | (0x10 + n))
}

pub fn project(o: u128, n: u128) -> Uuid {
    Uuid::from_u128((o << 64) | (0x20 + n))
}

pub fn api_key(o: u128, n: u128) -> Uuid {
    Uuid::from_u128((o << 64) | (0x30 + n))
}

pub fn person(o: u128, n: u128) -> String {
    format!("prn:pgs:iam:::principal/{}", Uuid::from_u128((o << 64) | (0x40 + n)))
}

pub fn service_account(o: u128, n: u128) -> String {
    format!("prn:pgs:iam:::principal/{}", Uuid::from_u128((o << 64) | (0x50 + n)))
}

pub fn model(n: u128) -> Uuid {
    Uuid::from_u128(0x6000 + n)
}

pub fn at(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text).expect("a time").with_timezone(&Utc)
}

pub fn range(since: &str, until: &str) -> ReadRange {
    ReadRange { since: at(since), until: at(until) }
}

/// The month of the seed.
pub fn december() -> ReadRange {
    range("2026-12-01T00:00:00Z", "2027-01-01T00:00:00Z")
}

pub fn time(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(seconds)
}

/// A UUIDv7 of this millisecond, with `n` in the low bits.
pub fn v7(at: SystemTime, n: u128) -> Uuid {
    let millis = at.duration_since(UNIX_EPOCH).expect("after 1970").as_millis();
    Uuid::from_u128((millis << 80) | (0x7 << 76) | (0x2 << 62) | (n & 0xffff_ffff_ffff))
}

/// A model call of organization `o` at `seconds`, with no team, no principal, no tokens and no
/// price.
pub fn record(o: u128, n: u128, seconds: u64) -> UsageRecord {
    let occurred_at = time(seconds);
    UsageRecord {
        id: v7(occurred_at, (o << 32) | n),
        occurred_at,
        kind: UsageKind::Model,
        parent_id: None,
        org_id: org(o),
        team_id: None,
        project_id: None,
        principal_prn: None,
        api_key_id: None,
        endpoint: "chat_completions",
        stream: false,
        model_name: "fast".to_owned(),
        model_id: Some(model(1)),
        model_credential_id: None,
        credential_generation: None,
        provider: Some("openai"),
        vendor_model: None,
        outcome: UsageOutcome::Succeeded,
        http_status: Some(200),
        error_code: None,
        usage_source: UsageSource::Reported,
        usage_asked: false,
        tokens: TokenCounts::default(),
        prices: Prices::default(),
        cost_usd: None,
        cost_status: CostStatus::NoTokens,
        duration_ms: 1,
        first_byte_ms: None,
        request_id: None,
        correlation_id: None,
        team_name: None,
        project_name: None,
        principal_name: None,
        key_prefix: None,
    }
}

/// `record` with `input` input tokens, at `price` USD for one million when there is one.
pub fn tokens(record: UsageRecord, input: u64, price: Option<&str>) -> UsageRecord {
    let tokens = TokenCounts {
        input: Some(input),
        ..TokenCounts::default()
    };
    let prices = Prices {
        input: price.map(|p| parse_price(p).expect("a price")),
        ..Prices::default()
    };
    let (cost_usd, cost_status) = cost_of(&tokens, &prices);
    UsageRecord {
        tokens,
        prices,
        cost_usd,
        cost_status,
        ..record
    }
}

pub fn with_model(record: UsageRecord, n: u128, name: &str) -> UsageRecord {
    UsageRecord {
        model_id: Some(model(n)),
        model_name: name.to_owned(),
        ..record
    }
}

/// The call of the key `n` of its organization: team `n`, project `n`, the account and the names.
pub fn of_key(o: u128, n: u128, record: UsageRecord) -> UsageRecord {
    let prefix = if o == A { "a" } else { "b" };
    UsageRecord {
        team_id: Some(team(o, n)),
        project_id: Some(project(o, n)),
        principal_prn: Some(service_account(o, n)),
        api_key_id: Some(api_key(o, n)),
        team_name: Some(format!("{prefix}-team-{n}")),
        project_name: Some(format!("{prefix}-project-{n}")),
        principal_name: Some(format!("{prefix}-account-{n}")),
        key_prefix: Some(format!("{prefix}-key-{n}")),
        ..record
    }
}

/// A call of the signed-in person `n`.
pub fn of_person(o: u128, n: u128, record: UsageRecord) -> UsageRecord {
    UsageRecord {
        principal_prn: Some(person(o, n)),
        ..record
    }
}

/// A call of the judge for the team and project `n`, with the shape of the gateway (SMA-1173):
/// no person, no model of IAM and no price.
pub fn of_judge(o: u128, n: u128, record: UsageRecord) -> UsageRecord {
    let name = format!("judge-{o:x}");
    let prices = Prices::default();
    let (cost_usd, cost_status) = cost_of(&record.tokens, &prices);
    UsageRecord {
        kind: UsageKind::Judge,
        team_id: Some(team(o, n)),
        project_id: Some(project(o, n)),
        principal_prn: None,
        model_id: None,
        model_credential_id: None,
        vendor_model: Some(name.clone()),
        model_name: name,
        provider: Some("openai_compatible"),
        http_status: None,
        prices,
        cost_usd,
        cost_status,
        ..record
    }
}

/// The records of one organization. Each number of organization B is different from A.
pub fn tenant(o: u128) -> Vec<UsageRecord> {
    let unit = if o == A { 1_000_000 } else { 7_000_000 };
    let at = |n: u64| TEN + n;
    vec![
        of_key(o, 1, tokens(with_model(record(o, 1, at(1)), 1, "fast"), unit, Some("2"))),
        of_key(
            o,
            1,
            UsageRecord {
                outcome: UsageOutcome::UpstreamError,
                ..tokens(with_model(record(o, 2, at(2)), 2, "slow"), 2 * unit, None)
            },
        ),
        of_key(
            o,
            2,
            UsageRecord {
                outcome: UsageOutcome::Cancelled,
                usage_source: UsageSource::Estimated,
                ..tokens(with_model(record(o, 3, at(3)), 1, "fast"), 3 * unit, Some("0.5"))
            },
        ),
        of_person(
            o,
            1,
            UsageRecord {
                outcome: UsageOutcome::GatewayError,
                ..tokens(with_model(record(o, 4, at(4)), 1, "fast"), 4 * unit, Some("3"))
            },
        ),
        of_person(
            o,
            2,
            UsageRecord {
                outcome: UsageOutcome::Refused,
                ..tokens(with_model(record(o, 5, at(5)), 2, "slow"), 5 * unit, Some("0.25"))
            },
        ),
        of_judge(o, 1, tokens(record(o, 6, at(6)), 6 * unit, None)),
        of_judge(o, 2, tokens(record(o, 7, at(7)), 7 * unit, None)),
    ]
}

/// The lost records of one organization.
pub fn lost(o: u128) -> u64 {
    if o == A { 3 } else { 5 }
}

/// A writer on `url` whose store is migrated.
pub fn writer(url: &str) -> PgUsageWriter {
    let options: PgConnectOptions = url.parse().expect("a URL");
    let health = StoreHealth::new();
    health.set_migrated();
    health.set_ping(true);
    PgUsageWriter::new(options, health)
}

pub async fn write(url: &str, records: &[UsageRecord]) {
    let batch: Vec<Arc<UsageRecord>> = records.iter().cloned().map(Arc::new).collect();
    writer(url).write(&batch).await.expect("write");
}

/// Writes both organizations and a loss of each one. It gives the records back.
pub async fn seed_two_tenants(url: &str) -> Vec<UsageRecord> {
    let records: Vec<UsageRecord> = [A, B].into_iter().flat_map(tenant).collect();
    write(url, &records).await;
    let losses: Vec<UsageLoss> = [A, B]
        .into_iter()
        .map(|o| UsageLoss {
            org_id: org(o),
            hour: time(TEN),
            reason: "queue_full",
            count: lost(o),
        })
        .collect();
    writer(url).write_losses(Uuid::from_u128(0x1055), &losses).await.expect("write the losses");
    records
}

/// A decimal text as a number of 10^-12 units.
fn units(text: &str) -> i128 {
    let (whole, part) = text.split_once('.').unwrap_or((text, ""));
    format!("{whole}{part:0<12}").parse().expect("a decimal")
}

fn decimal(units: i128) -> String {
    let text = format!("{}.{:012}", units / 1_000_000_000_000, units % 1_000_000_000_000);
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// The sums of the records that `select` keeps.
pub fn expected(records: &[UsageRecord], select: impl Fn(&UsageRecord) -> bool) -> Totals {
    let mut totals = Totals::default();
    let (mut cost, mut estimated) = (0_i128, 0_i128);
    for record in records.iter().filter(|r| select(r)) {
        totals.requests += 1;
        match record.outcome {
            UsageOutcome::Succeeded => totals.succeeded += 1,
            UsageOutcome::UpstreamError => totals.upstream_errors += 1,
            UsageOutcome::GatewayError => totals.gateway_errors += 1,
            UsageOutcome::Cancelled => totals.cancelled += 1,
            UsageOutcome::Refused => totals.refused += 1,
        }
        let number = |value: Option<u64>| i64::try_from(value.unwrap_or(0)).expect("a small number");
        totals.input_tokens += number(record.tokens.input);
        totals.output_tokens += number(record.tokens.output);
        totals.cache_read_tokens += number(record.tokens.cache_read);
        totals.cache_write_tokens += number(record.tokens.cache_write);
        if record.usage_source == UsageSource::Estimated {
            totals.estimated_requests += 1;
        }
        match record.cost_usd {
            Some(value) => {
                totals.priced_requests += 1;
                cost += units(&value.to_string());
                if record.usage_source == UsageSource::Estimated {
                    estimated += units(&value.to_string());
                }
            }
            None => totals.no_price_requests += i64::from(record.cost_status == CostStatus::NoPrice),
        }
    }
    if totals.priced_requests > 0 {
        totals.cost_usd = Some(decimal(cost));
        totals.estimated_cost_usd = Some(decimal(estimated));
    }
    totals
}
