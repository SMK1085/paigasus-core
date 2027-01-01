// SPDX-License-Identifier: Apache-2.0

//! SMA-1158: the gateway process and its `UsageService`, with a real Postgres and a fake IAM.

mod support;

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use paigasus_proto::paigasus::gateway::v1 as pb;
use sea_orm::{ConnectionTrait, TransactionTrait};
use support::MockOpenAi;
use support::gateway_process::{ORG, closed_addr, upstream};
use support::judge_mock::{JudgeMock, JudgeReply};
use support::model_iam::{org_prn, project_prn, team_prn};
use support::tcp_gate::{GateMode, TcpGate};
use support::usage_pg::{self, connect, scalar_i64};
use support::usage_seed::{record, tokens, write};
use support::usage_service::*;
use tempfile::TempDir;
use tonic::Code;
use tonic_types::StatusExt;
use uuid::Uuid;

/// 2026-12-05 10:00:00 UTC.
const TEN: u64 = support::usage_seed::TEN;

/// One seeded model call: `who` is the principal and `model` the model name.
fn seeded(org: Uuid, n: u128, who: &str, model: &str, input: u64, price: &str) -> paigasus_gateway::domain::usage::UsageRecord {
    let mut record = tokens(record(0xA, n, TEN + u64::try_from(n).expect("small")), input, Some(price));
    record.org_id = org;
    record.principal_prn = Some(who.to_owned());
    record.principal_name = Some(format!("name-{model}"));
    record.model_name = model.to_owned();
    // One id for each name, so a breakdown has one row for each name.
    record.model_id = Some(Uuid::from_u128(0x6000 + model.len() as u128));
    record.team_id = Some(TEAM);
    record.project_id = Some(PROJECT);
    // The newest name of a team is the name of the team, for each caller.
    record.team_name = Some("the-team".to_owned());
    record.project_name = Some("the-project".to_owned());
    record
}

/// The records of December: two of the member, one of another person in [`ORG`] and one of
/// [`OTHER`].
async fn seed(url: &str) {
    write(
        url,
        &[
            seeded(ORG, 1, &member_principal(), "mine-cheap", 1_000_000, "1"),
            seeded(ORG, 2, &member_principal(), "mine-cheap", 1_000_000, "1"),
            seeded(ORG, 3, &admin_principal(), "theirs-dear", 1_000_000, "100"),
            seeded(OTHER, 4, &admin_principal(), "foreign-secret", 1_000_000, "5"),
        ],
    )
    .await;
}

fn reason(status: &tonic::Status) -> String {
    status.get_details_error_info().map(|i| i.reason).unwrap_or_default()
}

fn models(report: &pb::GetUsageReportResponse) -> Vec<String> {
    report.breakdowns[0].rows.iter().map(|r| r.name.clone()).collect()
}

fn by_model(scope_prn: String) -> pb::GetUsageReportRequest {
    pb::GetUsageReportRequest {
        breakdowns: vec![pb::UsageDimension::Model as i32],
        ..report_of(scope_prn, december())
    }
}

#[tokio::test]
async fn a_chat_call_is_in_the_report() {
    let Some((_pg, url)) = usage_pg::empty_postgres().await else { return };
    let (iam, upstream) = (fake_iam().await, upstream().await);
    let mut service = spawn_serving(&url, &iam, &upstream.base_url).await;
    service.wait_store().await;
    assert!(service.capabilities().await.contains("gateway.usage"));
    assert_eq!(service.gateway.chat().await, StatusCode::OK, "{}", service.gateway.log());
    let mut client = service.client().await;
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let request = report_of(org_prn(ORG), today());
        let report = client.get_usage_report(bearer(ADMIN, request)).await.expect("a report").into_inner();
        if report.totals.as_ref().is_some_and(|t| t.requests == 1) {
            assert_eq!(report.visibility, pb::UsageVisibility::Scope as i32);
            break;
        }
        assert!(Instant::now() < deadline, "{}", service.gateway.log());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // The same key reads its organization.
    let report = client.get_usage_report(bearer(KEY, report_of(org_prn(ORG), today()))).await.expect("the key reads").into_inner();
    assert_eq!(report.totals.expect("totals").requests, 1);
    assert!(service.stop(Duration::from_secs(30)).await.success());
}

#[tokio::test]
async fn an_administrator_and_a_member_see_different_views() {
    let Some((_pg, url)) = usage_pg::empty_postgres().await else { return };
    let (iam, upstream) = (fake_iam().await, upstream().await);
    let mut service = spawn_serving(&url, &iam, &upstream.base_url).await;
    service.wait_store().await;
    seed(&url).await;
    let mut client = service.client().await;

    let all = client.get_usage_report(bearer(ADMIN, by_model(org_prn(ORG)))).await.expect("admin").into_inner();
    assert_eq!(all.visibility, pb::UsageVisibility::Scope as i32);
    assert_eq!(all.totals.as_ref().expect("totals").requests, 3);
    // The control of the two absent numbers in the own view.
    assert!(all.excluded_system_requests.is_some() && all.losses.expect("losses").records.is_some());
    let own = client.get_usage_report(bearer(MEMBER, by_model(org_prn(ORG)))).await.expect("member").into_inner();
    assert_eq!(own.visibility, pb::UsageVisibility::Own as i32);
    assert_eq!((own.totals.as_ref().expect("totals").requests, models(&own)), (2, vec!["mine-cheap".to_owned()]));
    assert_eq!((own.excluded_system_requests, own.losses.expect("losses").records), (None, None));

    for scope in [team_prn(ORG, TEAM), project_prn(ORG, PROJECT)] {
        let report = client.get_usage_report(bearer(ADMIN, by_model(scope.clone()))).await.expect("admin").into_inner();
        assert_eq!(report.totals.expect("totals").requests, 3, "{scope}");
        let status = client.get_usage_report(bearer(MEMBER, by_model(scope))).await.unwrap_err();
        assert_eq!((status.code(), reason(&status).as_str()), (Code::PermissionDenied, "insufficient-permissions"));
    }

    // A record of another person is not in the view of the member, also by its id.
    let page = client.list_usage_records(bearer(ADMIN, records_of(org_prn(ORG), december()))).await.expect("admin").into_inner();
    let theirs = page.records.iter().find(|r| r.model_name == "theirs-dear").expect("a record of another person");
    let request = pb::GetUsageRecordRequest {
        scope_prn: org_prn(ORG),
        id: theirs.id.clone(),
    };
    let found = client.get_usage_record(bearer(ADMIN, request.clone())).await.expect("admin").into_inner();
    assert_eq!(found.record.expect("a record").model_name, "theirs-dear");
    let status = client.get_usage_record(bearer(MEMBER, request)).await.unwrap_err();
    assert_eq!((status.code(), reason(&status).as_str()), (Code::NotFound, "usage-record-not-found"));
}

/// The seeded records are there: three of [`ORG`] and one of [`OTHER`]. A test that expects no
/// data calls this, so that an empty store cannot make it pass.
async fn assert_seeded(url: &str) {
    let db = connect(url).await;
    for (org, records) in [(ORG, 3), (OTHER, 1)] {
        let sql = format!("SELECT count(*)::bigint AS n FROM usage_record WHERE org_id = '{org}'");
        assert_eq!(scalar_i64(&db, &sql).await, records, "{org}");
    }
}

/// IAM allows the administrator of [`ORG`] on each PRN. A slot of another organization must read
/// nothing, with each method.
#[tokio::test]
async fn a_forged_organization_slot_reads_nothing() {
    let Some((_pg, url)) = usage_pg::empty_postgres().await else { return };
    let (iam, upstream) = (fake_iam().await, upstream().await);
    let mut service = spawn_serving(&url, &iam, &upstream.base_url).await;
    service.wait_store().await;
    seed(&url).await;
    assert_seeded(&url).await;
    let mut client = service.client().await;
    let (since, until) = december();
    for (real, forged) in [(team_prn(ORG, TEAM), team_prn(OTHER, TEAM)), (project_prn(ORG, PROJECT), project_prn(OTHER, PROJECT))] {
        for token in [ADMIN, KEY] {
            // The control: the same four calls with the real slot give the data.
            let report = client.get_usage_report(bearer(token, report_of(real.clone(), december()))).await.expect("a report").into_inner();
            assert_eq!(report.totals.expect("totals").requests, 3, "{real}");
            let request = pb::ListUsageFacetsRequest {
                scope_prn: real.clone(),
                since,
                until,
                calls: 0,
            };
            let facets = client.list_usage_facets(bearer(token, request.clone())).await.expect("facets").into_inner();
            assert!(!facets.models.is_empty(), "{real}");
            let page = client.list_usage_records(bearer(token, records_of(real.clone(), december()))).await.expect("a page").into_inner();
            assert_eq!(page.records.len(), 3, "{real}");
            let record = pb::GetUsageRecordRequest {
                scope_prn: real.clone(),
                id: page.records[0].id.clone(),
            };
            client.get_usage_record(bearer(token, record.clone())).await.expect("the record");

            let request = pb::ListUsageFacetsRequest { scope_prn: forged.clone(), ..request };
            let record = pb::GetUsageRecordRequest { scope_prn: forged.clone(), ..record };
            let answers = [
                client.get_usage_report(bearer(token, report_of(forged.clone(), december()))).await.map(drop),
                client.list_usage_facets(bearer(token, request)).await.map(drop),
                client.list_usage_records(bearer(token, records_of(forged.clone(), december()))).await.map(drop),
                client.get_usage_record(bearer(token, record)).await.map(drop),
            ];
            for answer in answers {
                let status = answer.expect_err("a forged slot");
                assert_eq!((status.code(), reason(&status).as_str()), (Code::PermissionDenied, "insufficient-permissions"), "{forged}");
            }
        }
    }
}

/// Every field of each request, set to a value that names the data of another person. The member
/// never gets it. The struct literals name every field, so a new field of the proto does not
/// compile until it has a case here.
#[tokio::test]
async fn no_parameter_shows_another_person() {
    let Some((_pg, url)) = usage_pg::empty_postgres().await else { return };
    let (iam, upstream) = (fake_iam().await, upstream().await);
    let mut service = spawn_serving(&url, &iam, &upstream.base_url).await;
    service.wait_store().await;
    seed(&url).await;
    assert_seeded(&url).await;
    let mut client = service.client().await;
    let (since, until) = december();

    let none = pb::UsageFilter {
        calls: 0,
        team_id: String::new(),
        project_id: String::new(),
        api_key_id: String::new(),
        principal_prn: String::new(),
        model_name: String::new(),
    };
    let calls = [pb::UsageCalls::Unspecified, pb::UsageCalls::User, pb::UsageCalls::System, pb::UsageCalls::All];
    // Each filter, and the calls that it gives to the administrator and to the member.
    let mut filters: Vec<pb::UsageFilter> = calls.iter().map(|c| pb::UsageFilter { calls: *c as i32, ..none.clone() }).collect();
    let counts: [(usize, usize); 10] = [(3, 2), (3, 2), (0, 0), (3, 2), (3, 2), (3, 2), (0, 0), (1, 0), (1, 0), (0, 0)];
    filters.extend([
        pb::UsageFilter {
            team_id: TEAM.to_string(),
            ..none.clone()
        },
        pb::UsageFilter {
            project_id: PROJECT.to_string(),
            ..none.clone()
        },
        pb::UsageFilter {
            api_key_id: Uuid::from_u128(1).to_string(),
            ..none.clone()
        },
        pb::UsageFilter {
            principal_prn: admin_principal(),
            ..none.clone()
        },
        pb::UsageFilter {
            model_name: "theirs-dear".to_owned(),
            ..none.clone()
        },
        pb::UsageFilter {
            model_name: "foreign-secret".to_owned(),
            ..none.clone()
        },
    ]);
    // A text of the answer that only data of another person or organization holds.
    let clean = |answer: &dyn std::fmt::Debug, text: Vec<u8>, what: &str| {
        let admin = admin_principal();
        for other in ["theirs-dear", "foreign-secret", admin.as_str()] {
            assert!(!text.windows(other.len()).any(|w| w == other.as_bytes()), "{what}: {other} in {answer:?}");
        }
    };
    let dimensions = vec![1, 2, 3, 4, 5];
    assert_eq!(filters.len(), counts.len());
    for (filter, (admin_calls, member_calls)) in filters.iter().zip(counts) {
        let request = pb::GetUsageReportRequest {
            scope_prn: org_prn(ORG),
            since,
            until,
            filter: Some(filter.clone()),
            breakdowns: dimensions.clone(),
            breakdown_limit: 50,
            breakdown_order: pb::UsageBreakdownOrder::Cost as i32,
        };
        // The control: the same request gives the administrator the data of the filter.
        let all = client.get_usage_report(bearer(ADMIN, request.clone())).await.expect("a report").into_inner();
        assert_eq!(all.totals.as_ref().expect("totals").requests, admin_calls as i64, "{filter:?}");
        let report = client.get_usage_report(bearer(MEMBER, request)).await.expect("a report").into_inner();
        assert_eq!(report.totals.as_ref().expect("totals").requests, member_calls as i64, "{filter:?}");
        clean(&report.visibility, prost::Message::encode_to_vec(&report), "report");

        let request = pb::ListUsageRecordsRequest {
            scope_prn: org_prn(ORG),
            since,
            until,
            filter: Some(filter.clone()),
            outcome: 0,
            only_no_price: false,
            only_estimated: false,
            request_id: String::new(),
            page_size: 200,
            page_token: String::new(),
        };
        let all = client.list_usage_records(bearer(ADMIN, request.clone())).await.expect("a page").into_inner();
        assert_eq!(all.records.len(), admin_calls, "{filter:?}");
        let page = client.list_usage_records(bearer(MEMBER, request)).await.expect("a page").into_inner();
        assert_eq!(page.records.len(), member_calls, "{filter:?}");
        clean(&page.visibility, prost::Message::encode_to_vec(&page), "records");
    }
    for c in calls {
        let request = pb::ListUsageFacetsRequest {
            scope_prn: org_prn(ORG),
            since,
            until,
            calls: c as i32,
        };
        let facets = client.list_usage_facets(bearer(MEMBER, request)).await.expect("facets").into_inner();
        clean(&facets.visibility, prost::Message::encode_to_vec(&facets), "facets");
    }

    // A token of the administrator's page is not a token of the member.
    let first = pb::ListUsageRecordsRequest {
        page_size: 1,
        ..records_of(org_prn(ORG), december())
    };
    let page = client.list_usage_records(bearer(ADMIN, first.clone())).await.expect("admin").into_inner();
    let next = pb::ListUsageRecordsRequest {
        page_token: page.next_page_token,
        ..first
    };
    // The control: the token is good for its owner.
    client.list_usage_records(bearer(ADMIN, next.clone())).await.expect("the next page");
    let status = client.list_usage_records(bearer(MEMBER, next)).await.unwrap_err();
    assert_eq!((status.code(), reason(&status).as_str()), (Code::InvalidArgument, "usage-request-invalid"));

    // Another organization has no own view here, and no scope view.
    let status = client.get_usage_report(bearer(MEMBER, by_model(org_prn(OTHER)))).await.unwrap_err();
    assert_eq!(status.code(), Code::PermissionDenied);
}

/// One page of the console for a member: the report and the lists, at one time. IAM denies no
/// question, so it writes no audit record.
#[tokio::test]
async fn a_page_load_of_a_member_causes_no_denied_question() {
    let Some((_pg, url)) = usage_pg::empty_postgres().await else { return };
    let (iam, upstream) = (fake_iam().await, upstream().await);
    let mut service = spawn_serving(&url, &iam, &upstream.base_url).await;
    service.wait_store().await;
    seed(&url).await;
    let (mut report, mut facets) = (service.client().await, service.client().await);
    let (since, until) = december();
    let lists = pb::ListUsageFacetsRequest {
        scope_prn: org_prn(ORG),
        since,
        until,
        calls: 0,
    };
    let (report, facets) = tokio::join!(report.get_usage_report(bearer(MEMBER, by_model(org_prn(ORG)))), facets.list_usage_facets(bearer(MEMBER, lists)));
    assert_eq!(report.expect("a report").into_inner().visibility, pb::UsageVisibility::Own as i32);
    facets.expect("the lists");
    assert_eq!(DENIED.load(Ordering::SeqCst), 0);
    // The control: a real refusal is counted.
    let mut client = service.client().await;
    client.get_usage_report(bearer(MEMBER, by_model(team_prn(ORG, TEAM)))).await.unwrap_err();
    assert_eq!(DENIED.load(Ordering::SeqCst), 1);
}

/// A removed team has no node in IAM. Its usage is not readable at the team scope, and it is
/// readable through the organization scope with the team filter.
#[tokio::test]
async fn the_usage_of_a_removed_team_is_readable_through_the_organization_only() {
    let Some((_pg, url)) = usage_pg::empty_postgres().await else { return };
    let (iam, upstream) = (fake_iam().await, upstream().await);
    let mut service = spawn_serving(&url, &iam, &upstream.base_url).await;
    service.wait_store().await;
    seed(&url).await;
    let removed = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000e9);
    let mut record = seeded(ORG, 9, &admin_principal(), "of-the-removed-team", 1_000, "1");
    record.team_id = Some(removed);
    record.project_id = None;
    write(&url, &[record]).await;
    let mut client = service.client().await;
    let status = client.get_usage_report(bearer(ADMIN, by_model(team_prn(ORG, removed)))).await.unwrap_err();
    assert_eq!((status.code(), reason(&status).as_str()), (Code::PermissionDenied, "insufficient-permissions"));
    let request = pb::GetUsageReportRequest {
        filter: Some(pb::UsageFilter {
            team_id: removed.to_string(),
            ..Default::default()
        }),
        ..by_model(org_prn(ORG))
    };
    let report = client.get_usage_report(bearer(ADMIN, request)).await.expect("a report").into_inner();
    assert_eq!((report.totals.as_ref().expect("totals").requests, models(&report)), (1, vec!["of-the-removed-team".to_owned()]));
}

#[tokio::test]
async fn the_order_by_cost_works_over_the_wire() {
    let Some((_pg, url)) = usage_pg::empty_postgres().await else { return };
    let (iam, upstream) = (fake_iam().await, upstream().await);
    let mut service = spawn_serving(&url, &iam, &upstream.base_url).await;
    service.wait_store().await;
    seed(&url).await;
    let mut client = service.client().await;
    for (order, want) in [
        (pb::UsageBreakdownOrder::Unspecified, ["mine-cheap", "theirs-dear"]),
        (pb::UsageBreakdownOrder::Cost, ["theirs-dear", "mine-cheap"]),
    ] {
        let request = pb::GetUsageReportRequest {
            breakdown_order: order as i32,
            ..by_model(org_prn(ORG))
        };
        let report = client.get_usage_report(bearer(ADMIN, request)).await.expect("a report").into_inner();
        assert_eq!(models(&report), want, "{order:?}");
    }
}

/// An access token can be several kibibytes. The listener takes the header and gives the call to
/// the service. IAM sets the limit of a token itself, and the fake IAM has the default of tonic.
#[tokio::test]
async fn the_listener_accepts_a_header_of_20_kib() {
    let (iam, upstream) = (fake_iam().await, upstream().await);
    let url = format!("postgres://usage:u@{}/usage", closed_addr().await);
    let mut service = spawn_serving(&url, &iam, &upstream.base_url).await;
    service.gateway.wait_ready().await;
    let mut client = service.client().await;
    let token = format!("{ADMIN}{}", "a".repeat(20 * 1024));
    let status = client.get_usage_report(bearer(&token, report_of(org_prn(ORG), today()))).await.unwrap_err();
    // A reason of the gateway proves that the service answered, not the transport.
    assert!(!reason(&status).is_empty(), "{status:?}\n{}", service.gateway.log());
}

#[tokio::test]
async fn reads_are_unavailable_until_the_database_is_there_and_then_work() {
    let Some((_pg, url)) = usage_pg::empty_postgres().await else { return };
    let (iam, upstream) = (fake_iam().await, upstream().await);
    let authority = url.rsplit_once('@').and_then(|(_, tail)| tail.split('/').next()).expect("a host and a port");
    let target = tokio::net::lookup_host(authority).await.expect("resolve").next().expect("an address");
    let gate = TcpGate::new(target, GateMode::Closed).await;
    let mut service = spawn_serving(&gate.url_of(&url), &iam, &upstream.base_url).await;
    service.gateway.wait_ready().await;
    // The capability follows the configuration, not the database.
    assert!(service.capabilities().await.contains("gateway.usage"));
    let mut client = service.client().await;
    let status = client.get_usage_report(bearer(ADMIN, report_of(org_prn(ORG), today()))).await.unwrap_err();
    assert_eq!((status.code(), reason(&status).as_str()), (Code::Unavailable, "store-unavailable"), "{}", service.gateway.log());
    gate.set(GateMode::Forward);
    service.until_metric("gateway_usage_store_up 1").await;
    client.get_usage_report(bearer(ADMIN, report_of(org_prn(ORG), today()))).await.expect("a report");
}

/// A gateway with usage and no `grpc_addr`: records, no reads and no capability (owner decision
/// 2026-12-31).
#[tokio::test]
async fn usage_without_a_grpc_address_still_writes() {
    let Some((_pg, url)) = usage_pg::empty_postgres().await else { return };
    let (iam, upstream) = (fake_iam().await, upstream().await);
    let mut service = spawn("", &usage_tables(&url), &iam, &upstream.base_url).await;
    service.wait_store().await;
    assert_eq!(service.gateway.chat().await, StatusCode::OK);
    let capabilities = service.capabilities().await;
    assert!(capabilities.contains("gateway.") && !capabilities.contains("gateway.usage"), "{capabilities}");
    let log = service.gateway.log();
    assert!(log.contains("serves no usage reads"), "{log}");
    assert!(service.stop(Duration::from_secs(30)).await.success());
    let db = connect(&url).await;
    assert_eq!(scalar_i64(&db, "SELECT count(*)::bigint AS n FROM usage_record").await, 1);
}

/// With usage off the gateway opens no new port, also with `grpc_addr` set.
#[tokio::test]
async fn usage_off_opens_no_port() {
    let (iam, upstream) = (fake_iam().await, upstream().await);
    let mut service = spawn("grpc_addr = \"{grpc}\"", "", &iam, &upstream.base_url).await;
    service.gateway.wait_ready().await;
    assert_eq!(service.gateway.chat().await, StatusCode::OK);
    // Each check has its control: the answers are there, and other names are in them.
    let capabilities = service.capabilities().await;
    assert!(capabilities.contains("gateway.") && !capabilities.contains("gateway.usage"), "{capabilities}");
    assert!(tokio::net::TcpStream::connect(service.grpc).await.is_err(), "{}", service.gateway.log());
    let metrics = service.metrics().await;
    assert!(metrics.contains("gateway_iam_calls_total") && !metrics.contains("gateway_usage_"), "{metrics}");
}

#[tokio::test]
async fn a_taken_grpc_port_stops_the_binary() {
    let (iam, upstream) = (fake_iam().await, upstream().await);
    let taken = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let top = format!("grpc_addr = \"{}\"", taken.local_addr().expect("addr"));
    let url = format!("postgres://usage:u@{}/usage", closed_addr().await);
    let mut service = spawn(&top, &usage_tables(&url), &iam, &upstream.base_url).await;
    let deadline = Instant::now() + Duration::from_secs(30);
    let status = loop {
        if let Some(status) = service.gateway.child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "the gateway did not stop: {}", service.gateway.log());
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let log = service.gateway.log();
    assert!(!status.success() && log.contains("cannot listen on grpc_addr"), "{status}: {log}");
}

/// Locks the table of the losses. A report reads it; the writer of a call with no loss does not.
async fn lock_losses(url: &str) -> sea_orm::DatabaseTransaction {
    let db = connect(url).await;
    let transaction = db.begin().await.expect("begin");
    transaction.execute_unprepared("LOCK TABLE usage_loss IN ACCESS EXCLUSIVE MODE").await.expect("lock");
    transaction
}

#[tokio::test]
async fn a_blocked_read_does_not_stop_the_writer_and_ends_with_a_typed_answer() {
    let Some((_pg, url)) = usage_pg::empty_postgres().await else { return };
    let (iam, upstream) = (fake_iam().await, upstream().await);
    let mut service = spawn_serving(&url, &iam, &upstream.base_url).await;
    service.wait_store().await;
    let lock = lock_losses(&url).await;
    let mut client = service.client().await;
    let reads: Vec<_> = (0..4)
        .map(|_| {
            let mut client = client.clone();
            tokio::spawn(async move { client.get_usage_report(bearer(ADMIN, report_of(org_prn(ORG), today()))).await })
        })
        .collect();
    tokio::time::sleep(Duration::from_millis(500)).await;
    // A fifth read of the same person is refused at once.
    let status = client.get_usage_report(bearer(ADMIN, report_of(org_prn(ORG), today()))).await.unwrap_err();
    assert_eq!((status.code(), reason(&status).as_str()), (Code::ResourceExhausted, "rate-limited"));
    assert_eq!(service.gateway.chat().await, StatusCode::OK);
    service.until_metric("gateway_usage_written_total{sink=\"store\"} 1").await;
    // One person has 2 places at the store: 2 reads end with the limit of the store, and 2 got no
    // place in time.
    let mut ends = Vec::new();
    for read in reads {
        let status = read.await.expect("a task").unwrap_err();
        let retryable = status.get_details_error_info().expect("info").metadata["retryable"].clone();
        ends.push((reason(&status), retryable));
    }
    ends.sort();
    let end = |reason: &str, retryable: &str| (reason.to_owned(), retryable.to_owned());
    let slow = end("store-unavailable", "false");
    assert_eq!(ends, [end("rate-limited", "true"), end("rate-limited", "true"), slow.clone(), slow]);
    lock.rollback().await.expect("rollback");
    client.get_usage_report(bearer(KEY, report_of(org_prn(ORG), today()))).await.expect("a report");
}

#[tokio::test]
async fn a_stop_with_a_blocked_read_ends_in_time() {
    let Some((_pg, url)) = usage_pg::empty_postgres().await else { return };
    let (iam, upstream) = (fake_iam().await, upstream().await);
    let mut service = spawn_serving(&url, &iam, &upstream.base_url).await;
    service.wait_store().await;
    let _lock = lock_losses(&url).await;
    let mut client = service.client().await;
    // An open client, with one call that waits.
    let mut waiting = client.clone();
    let read = tokio::spawn(async move { waiting.get_usage_report(bearer(ADMIN, report_of(org_prn(ORG), today()))).await });
    tokio::time::sleep(Duration::from_millis(500)).await;
    let status = service.stop(Duration::from_secs(20)).await;
    assert!(status.success(), "{status}: {}", service.gateway.log());
    let _ = read.await.expect("a task");
    assert!(client.get_usage_report(bearer(ADMIN, report_of(org_prn(ORG), today()))).await.is_err());
}

/// SMA-1173: a judged tool call of a real gateway process is a system call in the usage service.
#[tokio::test]
async fn a_judged_tool_call_is_in_the_system_calls() {
    let Some((_pg, url)) = usage_pg::empty_postgres().await else { return };
    let iam = fake_iam().await;
    let upstream = MockOpenAi::spawn_json(
        StatusCode::OK,
        r#"{"id":"c","object":"chat.completion","created":1,"model":"vendor-chat","choices":[{"index":0,"message":{"role":"assistant","content":null,"tool_calls":[{"id":"call_1","type":"function","function":{"name":"fetch","arguments":"{}"}}]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}"#,
    )
    .await;
    let judge = JudgeMock::spawn(|_, _| JudgeReply::verdict(false, "", 40));
    let policies = TempDir::new().unwrap();
    // An empty floor: with no floor file, the policy is unavailable and no judge call goes out.
    std::fs::write(policies.path().join("floor.cedar"), "").expect("a floor");
    let tables = format!(
        "{}[tool_interception]\nenabled = true\n[tool_policy]\nenabled = true\non_policy_unavailable = \"closed\"\ndefault_mode = \"enforce\"\nsource = {{ kind = \"file\", dir = \"{}\" }}\n\
         [tool_policy.detectors.judge]\nbase_url = \"{}\"\nmodel = \"mock-judge\"\napi_key_env = \"JUDGE_API_KEY\"\nalways_tools = [\"fetch\"]\n\
         [[tool_policy.org]]\nid = \"{ORG}\"\nmode = \"enforce\"\njudge = true\n",
        usage_tables(&url),
        policies.path().display(),
        judge.base_url()
    );
    let mut service = spawn_with_env("grpc_addr = \"{grpc}\"", &tables, &iam, &upstream.base_url, &[("JUDGE_API_KEY", "judge-key-of-the-test")]).await;
    service.wait_store().await;
    let status = service
        .gateway
        .chat_with(r#"{"model":"chat","messages":[{"role":"user","content":"fetch it"}],"tools":[{"type":"function","function":{"name":"fetch","parameters":{"type":"object"}}}]}"#)
        .await;
    assert_eq!(status, StatusCode::OK, "{}", service.gateway.log());
    assert_eq!(judge.requests().len(), 1, "{}", service.gateway.log());
    let mut client = service.client().await;

    let of = |calls: pb::UsageCalls| pb::ListUsageRecordsRequest {
        filter: Some(pb::UsageFilter {
            calls: calls as i32,
            ..Default::default()
        }),
        ..records_of(org_prn(ORG), today())
    };
    let deadline = Instant::now() + Duration::from_secs(60);
    let (parent, system) = loop {
        let user = client.list_usage_records(bearer(ADMIN, of(pb::UsageCalls::User))).await.expect("user calls").into_inner();
        let system = client.list_usage_records(bearer(ADMIN, of(pb::UsageCalls::System))).await.expect("system calls").into_inner();
        if !user.records.is_empty() && !system.records.is_empty() {
            assert_eq!((user.records.len(), system.records.len()), (1, 1));
            break (user.records[0].clone(), system.records[0].clone());
        }
        assert!(Instant::now() < deadline, "{}", service.gateway.log());
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(system.kind, pb::UsageKind::Judge as i32);
    assert_eq!(system.parent_id, parent.id);
    assert_eq!((&system.request_id, &system.correlation_id), (&parent.request_id, &parent.correlation_id));
    assert_eq!((system.api_key_id.as_str(), parent.api_key_id.as_str()), (KEY_ID.to_string().as_str(), KEY_ID.to_string().as_str()));
    assert_eq!((system.cost_status, system.cost_usd.as_deref()), (pb::CostStatus::NoPrice as i32, None));
    assert_eq!((system.principal_prn.as_str(), system.principal_name.as_str()), ("", ""));
    assert_eq!((system.model_name.as_str(), system.model_id.as_str()), ("mock-judge", ""));
    assert_eq!((system.input_tokens, system.output_tokens), (Some(30), Some(10)));

    let report = |calls: pb::UsageCalls| pb::GetUsageReportRequest {
        filter: Some(pb::UsageFilter {
            calls: calls as i32,
            ..Default::default()
        }),
        ..report_of(org_prn(ORG), today())
    };
    let systems = client.get_usage_report(bearer(ADMIN, report(pb::UsageCalls::System))).await.expect("system report").into_inner();
    let totals = systems.totals.expect("totals");
    assert_eq!((totals.requests, totals.priced_requests, totals.no_price_requests, totals.cost_usd), (1, 0, 1, None));
    let users = client.get_usage_report(bearer(ADMIN, report(pb::UsageCalls::User))).await.expect("user report").into_inner();
    assert_eq!((users.totals.expect("totals").requests, users.excluded_system_requests), (1, Some(1)));

    // A member sees their own calls only, and a judge call has no person.
    let mine = client.list_usage_records(bearer(MEMBER, of(pb::UsageCalls::System))).await.expect("member").into_inner();
    assert!(mine.records.is_empty(), "{:?}", mine.records);
    let request = pb::GetUsageRecordRequest {
        scope_prn: org_prn(ORG),
        id: system.id.clone(),
    };
    client.get_usage_record(bearer(ADMIN, request.clone())).await.expect("the control: the record is there");
    let status = client.get_usage_record(bearer(MEMBER, request)).await.unwrap_err();
    assert_eq!((status.code(), reason(&status).as_str()), (Code::NotFound, "usage-record-not-found"));

    service.until_metric("gateway_usage_records_total{kind=\"judge\"} 1").await;
    assert!(service.stop(Duration::from_secs(30)).await.success());
}
