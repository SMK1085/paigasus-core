// SPDX-License-Identifier: Apache-2.0

//! The checks of a usage request (SMA-1158). Each function gives domain values or the name of the
//! first field that is not valid. No error holds a value of the request.

use chrono::{DateTime, TimeDelta, Utc};
use paigasus_kernel::Prn;
use paigasus_proto::paigasus::gateway::v1 as pb;
use uuid::Uuid;

use crate::domain::usage::{MAX_MODEL_NAME, UsageOutcome};
use crate::domain::usage_read::{
    BreakdownOrder, CallsFilter, DEFAULT_BREAKDOWN_LIMIT, DEFAULT_PAGE_SIZE, Dimension, FacetsQuery, MAX_BREAKDOWN_LIMIT, MAX_PAGE_SIZE, ReadFilter, ReadRange, RecordsQuery, ReportQuery, UsageScope,
};

/// The longest range of a read.
const MAX_RANGE: TimeDelta = TimeDelta::days(366);
/// The longest `page_token`, in bytes.
const MAX_PAGE_TOKEN: usize = 256;
/// The seconds of a `google.protobuf.Timestamp`: the years 0001 to 9999.
const TIMESTAMP_SECONDS: std::ops::RangeInclusive<i64> = -62_135_596_800..=253_402_300_799;

/// A field name from a fixed list. It never holds the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidField(pub &'static str);

/// # Errors
///
/// [`InvalidField`], the first field that is not valid.
pub fn report_query(request: &pb::GetUsageReportRequest) -> Result<(UsageScope, ReportQuery), InvalidField> {
    let scope = scope(&request.scope_prn)?;
    let range = range(request.since.as_ref(), request.until.as_ref())?;
    let filter = filter(request.filter.as_ref())?;
    let mut breakdowns = Vec::new();
    for number in &request.breakdowns {
        let dimension = match pb::UsageDimension::try_from(*number) {
            Ok(pb::UsageDimension::Model) => Dimension::Model,
            Ok(pb::UsageDimension::ApiKey) => Dimension::ApiKey,
            Ok(pb::UsageDimension::Team) => Dimension::Team,
            Ok(pb::UsageDimension::Project) => Dimension::Project,
            Ok(pb::UsageDimension::Principal) => Dimension::Principal,
            Ok(pb::UsageDimension::Unspecified) | Err(_) => return Err(InvalidField("breakdowns")),
        };
        // Each dimension one time, so the number of queries has a limit.
        if breakdowns.contains(&dimension) {
            return Err(InvalidField("breakdowns"));
        }
        breakdowns.push(dimension);
    }
    let breakdown_limit = limit(request.breakdown_limit, DEFAULT_BREAKDOWN_LIMIT, MAX_BREAKDOWN_LIMIT, "breakdown_limit")?;
    let breakdown_order = match pb::UsageBreakdownOrder::try_from(request.breakdown_order) {
        Ok(pb::UsageBreakdownOrder::Unspecified | pb::UsageBreakdownOrder::Requests) => BreakdownOrder::Requests,
        Ok(pb::UsageBreakdownOrder::Cost) => BreakdownOrder::Cost,
        Err(_) => return Err(InvalidField("breakdown_order")),
    };
    Ok((
        scope,
        ReportQuery {
            range,
            filter,
            breakdowns,
            breakdown_limit,
            breakdown_order,
        },
    ))
}

/// # Errors
///
/// [`InvalidField`], the first field that is not valid.
pub fn facets_query(request: &pb::ListUsageFacetsRequest) -> Result<(UsageScope, FacetsQuery), InvalidField> {
    let scope = scope(&request.scope_prn)?;
    let range = range(request.since.as_ref(), request.until.as_ref())?;
    let calls = calls(request.calls, "calls")?;
    Ok((scope, FacetsQuery { range, calls }))
}

/// The page token stays text until the view is known, so `before` is `None`.
///
/// # Errors
///
/// [`InvalidField`], the first field that is not valid.
pub fn records_query(request: &pb::ListUsageRecordsRequest) -> Result<(UsageScope, RecordsQuery), InvalidField> {
    let scope = scope(&request.scope_prn)?;
    let range = range(request.since.as_ref(), request.until.as_ref())?;
    let filter = filter(request.filter.as_ref())?;
    let outcome = match pb::UsageOutcome::try_from(request.outcome) {
        Ok(pb::UsageOutcome::Unspecified) => None,
        Ok(pb::UsageOutcome::Succeeded) => Some(UsageOutcome::Succeeded),
        Ok(pb::UsageOutcome::UpstreamError) => Some(UsageOutcome::UpstreamError),
        Ok(pb::UsageOutcome::GatewayError) => Some(UsageOutcome::GatewayError),
        Ok(pb::UsageOutcome::Cancelled) => Some(UsageOutcome::Cancelled),
        Ok(pb::UsageOutcome::Refused) => Some(UsageOutcome::Refused),
        Err(_) => return Err(InvalidField("outcome")),
    };
    let request_id = optional_id(&request.request_id, "request_id")?;
    let page_size = limit(request.page_size, DEFAULT_PAGE_SIZE, MAX_PAGE_SIZE, "page_size")?;
    // A token of this gateway is far shorter. The limit stops a large text before it is decoded.
    if request.page_token.len() > MAX_PAGE_TOKEN {
        return Err(InvalidField("page_token"));
    }
    let query = RecordsQuery {
        range,
        filter,
        outcome,
        only_no_price: request.only_no_price,
        only_estimated: request.only_estimated,
        request_id,
        page_size,
        before: None,
    };
    Ok((scope, query))
}

/// The scope of `GetUsageRecord`, and the id. `None` for an id that is no UUID: no such record can
/// exist, so the answer is `usage-record-not-found`, not an invalid field.
///
/// # Errors
///
/// [`InvalidField`] for the scope.
pub fn record_id(request: &pb::GetUsageRecordRequest) -> Result<(UsageScope, Option<Uuid>), InvalidField> {
    Ok((scope(&request.scope_prn)?, Uuid::parse_str(&request.id).ok()))
}

fn scope(prn: &str) -> Result<UsageScope, InvalidField> {
    UsageScope::parse(prn).ok_or(InvalidField("scope_prn"))
}

fn time(value: Option<&prost_types::Timestamp>, field: &'static str) -> Result<DateTime<Utc>, InvalidField> {
    value
        .filter(|t| TIMESTAMP_SECONDS.contains(&t.seconds))
        .and_then(|t| DateTime::from_timestamp(t.seconds, u32::try_from(t.nanos).ok().filter(|n| *n < 1_000_000_000)?))
        .ok_or(InvalidField(field))
}

/// `until` is the field of a range that is empty or too long.
fn range(since: Option<&prost_types::Timestamp>, until: Option<&prost_types::Timestamp>) -> Result<ReadRange, InvalidField> {
    let since = time(since, "since")?;
    let until = time(until, "until")?;
    if since >= until || until - since > MAX_RANGE {
        return Err(InvalidField("until"));
    }
    Ok(ReadRange { since, until })
}

fn calls(number: i32, field: &'static str) -> Result<CallsFilter, InvalidField> {
    match pb::UsageCalls::try_from(number) {
        Ok(pb::UsageCalls::Unspecified | pb::UsageCalls::User) => Ok(CallsFilter::User),
        Ok(pb::UsageCalls::System) => Ok(CallsFilter::System),
        Ok(pb::UsageCalls::All) => Ok(CallsFilter::All),
        Err(_) => Err(InvalidField(field)),
    }
}

/// Empty text is "no filter".
fn optional_id(text: &str, field: &'static str) -> Result<Option<Uuid>, InvalidField> {
    if text.is_empty() {
        return Ok(None);
    }
    Uuid::parse_str(text).map(Some).map_err(|_| InvalidField(field))
}

/// A canonical principal PRN of IAM.
fn is_principal(prn: &str) -> bool {
    Prn::parse(prn).is_ok_and(|p| p.canonical() == prn && p.service() == "iam" && p.region().is_empty() && p.org().is_none() && p.resource_type() == "principal")
}

fn filter(filter: Option<&pb::UsageFilter>) -> Result<ReadFilter, InvalidField> {
    let Some(filter) = filter else {
        return Ok(ReadFilter::default());
    };
    let principal_prn = (!filter.principal_prn.is_empty()).then(|| filter.principal_prn.clone());
    if principal_prn.as_deref().is_some_and(|prn| !is_principal(prn)) {
        return Err(InvalidField("filter.principal_prn"));
    }
    // A database text cannot hold a NUL character.
    if filter.model_name.len() > MAX_MODEL_NAME || filter.model_name.contains('\0') {
        return Err(InvalidField("filter.model_name"));
    }
    Ok(ReadFilter {
        calls: calls(filter.calls, "filter.calls")?,
        team_id: optional_id(&filter.team_id, "filter.team_id")?,
        project_id: optional_id(&filter.project_id, "filter.project_id")?,
        api_key_id: optional_id(&filter.api_key_id, "filter.api_key_id")?,
        principal_prn,
        // An empty name is "no filter": this service does not offer the "unknown model" filter.
        model_name: (!filter.model_name.is_empty()).then(|| filter.model_name.clone()),
    })
}

/// 0 is `default`.
fn limit(value: i32, default: u32, max: u32, field: &'static str) -> Result<u32, InvalidField> {
    match u32::try_from(value) {
        Ok(0) => Ok(default),
        Ok(value) if value <= max => Ok(value),
        _ => Err(InvalidField(field)),
    }
}

#[cfg(test)]
mod tests {
    use prost_types::Timestamp;

    use super::*;
    use crate::domain::usage::clean_judge_name;

    const ORG_PRN: &str = "prn:pgs:iam:::organization/0190a100-0000-7000-8000-0000000000a1";
    const PERSON: &str = "prn:pgs:iam:::principal/0190a100-0000-7000-8000-0000000000e5";
    /// 2026-12-01T00:00:00Z.
    const SINCE: i64 = 1_795_996_800;
    const DAY: i64 = 86_400;

    fn at(seconds: i64) -> Option<Timestamp> {
        Some(Timestamp { seconds, nanos: 0 })
    }

    fn report() -> pb::GetUsageReportRequest {
        pb::GetUsageReportRequest {
            scope_prn: ORG_PRN.to_owned(),
            since: at(SINCE),
            until: at(SINCE + DAY),
            ..Default::default()
        }
    }

    fn records() -> pb::ListUsageRecordsRequest {
        pb::ListUsageRecordsRequest {
            scope_prn: ORG_PRN.to_owned(),
            since: at(SINCE),
            until: at(SINCE + DAY),
            ..Default::default()
        }
    }

    fn with_filter(change: impl FnOnce(&mut pb::UsageFilter)) -> pb::GetUsageReportRequest {
        let mut filter = pb::UsageFilter::default();
        change(&mut filter);
        pb::GetUsageReportRequest { filter: Some(filter), ..report() }
    }

    /// SMA-1173: the model facet can list the name of a judge record. The filter must accept it.
    #[test]
    fn a_recorded_judge_name_passes_the_model_filter() {
        // One, two, three and four bytes for each character, and a cut inside a character.
        let names = [
            "m".repeat(300),
            "é".repeat(300),
            format!("a{}", "é".repeat(100)),
            "€".repeat(100),
            "🦀".repeat(100),
            "gpt\n-4\0o".to_owned(),
        ];
        for name in names {
            let recorded = clean_judge_name(&name);
            let request = with_filter(|f| f.model_name = recorded.clone());
            let read = filter(request.filter.as_ref()).unwrap_or_else(|_| panic!("{recorded:?} is refused"));
            assert_eq!(read.model_name.as_deref(), Some(recorded.as_str()));
        }
    }

    #[test]
    fn each_invalid_field_is_named() {
        let long = "m".repeat(MAX_MODEL_NAME + 1);
        let reports: Vec<(pb::GetUsageReportRequest, &str)> = vec![
            (pb::GetUsageReportRequest { scope_prn: String::new(), ..report() }, "scope_prn"),
            (
                pb::GetUsageReportRequest {
                    scope_prn: PERSON.to_owned(),
                    ..report()
                },
                "scope_prn",
            ),
            (
                pb::GetUsageReportRequest {
                    scope_prn: format!("{ORG_PRN}\0"),
                    ..report()
                },
                "scope_prn",
            ),
            (pb::GetUsageReportRequest { since: None, ..report() }, "since"),
            (
                pb::GetUsageReportRequest {
                    since: Some(Timestamp { seconds: SINCE, nanos: -1 }),
                    ..report()
                },
                "since",
            ),
            (
                pb::GetUsageReportRequest {
                    since: Some(Timestamp { seconds: SINCE, nanos: 1_000_000_000 }),
                    ..report()
                },
                "since",
            ),
            (pb::GetUsageReportRequest { since: at(i64::MIN), ..report() }, "since"),
            (pb::GetUsageReportRequest { until: None, ..report() }, "until"),
            (pb::GetUsageReportRequest { until: at(i64::MAX), ..report() }, "until"),
            (
                pb::GetUsageReportRequest {
                    until: at(253_402_300_800),
                    ..report()
                },
                "until",
            ),
            (pb::GetUsageReportRequest { until: at(SINCE), ..report() }, "until"),
            (pb::GetUsageReportRequest { until: at(SINCE - DAY), ..report() }, "until"),
            (with_filter(|f| f.calls = 99), "filter.calls"),
            (with_filter(|f| f.calls = -1), "filter.calls"),
            (with_filter(|f| f.team_id = "x".to_owned()), "filter.team_id"),
            (with_filter(|f| f.project_id = "x".to_owned()), "filter.project_id"),
            (with_filter(|f| f.api_key_id = "x".to_owned()), "filter.api_key_id"),
            (with_filter(|f| f.principal_prn = ORG_PRN.to_owned()), "filter.principal_prn"),
            (with_filter(|f| f.principal_prn = "someone".to_owned()), "filter.principal_prn"),
            (with_filter(|f| f.principal_prn = format!("{PERSON}\0")), "filter.principal_prn"),
            (with_filter(|f| f.model_name = long.clone()), "filter.model_name"),
            (with_filter(|f| f.model_name = "a\0b".to_owned()), "filter.model_name"),
            (pb::GetUsageReportRequest { breakdowns: vec![0], ..report() }, "breakdowns"),
            (pb::GetUsageReportRequest { breakdowns: vec![99], ..report() }, "breakdowns"),
            (pb::GetUsageReportRequest { breakdowns: vec![1, 1], ..report() }, "breakdowns"),
            (pb::GetUsageReportRequest { breakdown_limit: -1, ..report() }, "breakdown_limit"),
            (pb::GetUsageReportRequest { breakdown_limit: 51, ..report() }, "breakdown_limit"),
            (pb::GetUsageReportRequest { breakdown_order: 99, ..report() }, "breakdown_order"),
        ];
        for (request, field) in reports {
            assert_eq!(report_query(&request).unwrap_err(), InvalidField(field), "{field}");
        }
        let lists: Vec<(pb::ListUsageRecordsRequest, &str)> = vec![
            (pb::ListUsageRecordsRequest { outcome: 99, ..records() }, "outcome"),
            (
                pb::ListUsageRecordsRequest {
                    request_id: "x".to_owned(),
                    ..records()
                },
                "request_id",
            ),
            (pb::ListUsageRecordsRequest { page_size: -1, ..records() }, "page_size"),
            (pb::ListUsageRecordsRequest { page_size: 201, ..records() }, "page_size"),
            (
                pb::ListUsageRecordsRequest {
                    page_token: "t".repeat(257),
                    ..records()
                },
                "page_token",
            ),
            (pb::ListUsageRecordsRequest { until: at(SINCE), ..records() }, "until"),
        ];
        for (request, field) in lists {
            assert_eq!(records_query(&request).unwrap_err(), InvalidField(field), "{field}");
        }
        let facets = pb::ListUsageFacetsRequest {
            scope_prn: ORG_PRN.to_owned(),
            since: at(SINCE),
            until: at(SINCE + DAY),
            calls: 99,
        };
        assert_eq!(facets_query(&facets).unwrap_err(), InvalidField("calls"));
        let record = pb::GetUsageRecordRequest {
            scope_prn: "x".to_owned(),
            id: String::new(),
        };
        assert_eq!(record_id(&record).unwrap_err(), InvalidField("scope_prn"));
    }

    #[test]
    fn a_record_id_that_is_no_uuid_is_no_record() {
        let id = Uuid::from_u128(7);
        for (text, want) in [(id.to_string(), Some(id)), ("x".to_owned(), None), (String::new(), None)] {
            let request = pb::GetUsageRecordRequest {
                scope_prn: ORG_PRN.to_owned(),
                id: text,
            };
            assert_eq!(record_id(&request).expect("the scope is valid").1, want);
        }
    }

    #[test]
    fn the_defaults_of_a_request() {
        let (scope, query) = report_query(&report()).unwrap();
        assert_eq!(scope.prn(), ORG_PRN);
        assert_eq!(query.filter, ReadFilter::default());
        assert_eq!((query.breakdown_limit, query.breakdowns.len()), (10, 0));
        let (_, list) = records_query(&records()).unwrap();
        assert_eq!((list.page_size, list.outcome, list.request_id, list.before), (50, None, None, None));
        assert!(!list.only_no_price && !list.only_estimated);
    }

    #[test]
    fn each_field_reaches_the_query() {
        let (team, project, key, request) = (Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3), Uuid::from_u128(4));
        let filter = pb::UsageFilter {
            calls: 2,
            team_id: team.to_string(),
            project_id: project.to_string(),
            api_key_id: key.to_string(),
            principal_prn: PERSON.to_owned(),
            model_name: "m".repeat(MAX_MODEL_NAME),
        };
        let (_, query) = report_query(&pb::GetUsageReportRequest {
            filter: Some(filter.clone()),
            breakdowns: vec![5, 1, 2, 3, 4],
            breakdown_limit: 50,
            breakdown_order: 2,
            ..report()
        })
        .unwrap();
        let want = ReadFilter {
            calls: CallsFilter::System,
            team_id: Some(team),
            project_id: Some(project),
            api_key_id: Some(key),
            principal_prn: Some(PERSON.to_owned()),
            model_name: Some("m".repeat(MAX_MODEL_NAME)),
        };
        assert_eq!(query.filter, want);
        assert_eq!(query.breakdowns, [Dimension::Principal, Dimension::Model, Dimension::ApiKey, Dimension::Team, Dimension::Project]);
        assert_eq!((query.breakdown_limit, query.breakdown_order), (50, BreakdownOrder::Cost));
        let (_, list) = records_query(&pb::ListUsageRecordsRequest {
            filter: Some(filter),
            outcome: 5,
            only_no_price: true,
            only_estimated: true,
            request_id: request.to_string(),
            page_size: 200,
            ..records()
        })
        .unwrap();
        assert_eq!(list.filter, want);
        assert_eq!((list.outcome, list.only_no_price, list.only_estimated), (Some(UsageOutcome::Refused), true, true));
        assert_eq!((list.request_id, list.page_size), (Some(request), 200));
        let (_, facets) = facets_query(&pb::ListUsageFacetsRequest {
            scope_prn: ORG_PRN.to_owned(),
            since: at(SINCE),
            until: at(SINCE + DAY),
            calls: 3,
        })
        .unwrap();
        assert_eq!(facets.calls, CallsFilter::All);
    }

    #[test]
    fn an_absent_order_is_by_requests() {
        for order in [0, 1] {
            let (_, query) = report_query(&pb::GetUsageReportRequest { breakdown_order: order, ..report() }).unwrap();
            assert_eq!(query.breakdown_order, BreakdownOrder::Requests);
        }
    }

    #[test]
    fn a_range_of_366_days_is_valid_and_one_second_more_is_not() {
        let year = pb::GetUsageReportRequest {
            until: at(SINCE + 366 * DAY),
            ..report()
        };
        assert!(report_query(&year).is_ok());
        for until in [
            Timestamp {
                seconds: SINCE + 366 * DAY + 1,
                nanos: 0,
            },
            Timestamp { seconds: SINCE + 366 * DAY, nanos: 1 },
        ] {
            let request = pb::GetUsageReportRequest { until: Some(until), ..report() };
            assert_eq!(report_query(&request).unwrap_err(), InvalidField("until"));
        }
    }

    #[test]
    fn a_future_until_is_valid() {
        let now = Utc::now().timestamp();
        let request = pb::GetUsageReportRequest {
            since: at(now),
            until: at(now + 30 * DAY),
            ..report()
        };
        assert!(report_query(&request).is_ok());
    }
}
