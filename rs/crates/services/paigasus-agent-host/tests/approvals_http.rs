// SPDX-License-Identifier: Apache-2.0

//! The REST routes of the reply endpoint of deferred tool calls (spec 6.10). The routes run in
//! process with an in-memory approval store and a fake IAM on a loopback port, so no test needs
//! Docker. The Postgres store has its own tests in `approvals_reply_pg.rs`.

mod support;

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::header::AUTHORIZATION;
use axum::http::{Method, Request, StatusCode};
use metrics_util::debugging::{DebugValue, DebuggingRecorder};
use paigasus_agent_host::adapters::approvals::token::TokenKeys;
use paigasus_agent_host::adapters::http::{AppState, app_router};
use paigasus_agent_host::adapters::memory_commit::MemoryCommit;
use paigasus_agent_host::adapters::persistence::memory::PgMemoryStore;
use paigasus_agent_host::application::approvals::ApprovalDesk;
use paigasus_agent_host_core::deferral::{Decision, PendingToolCallState};
use sea_orm::DatabaseConnection;
use serde_json::Value;
use support::approvals::{KEY, MemoryApprovals, OTHER_KEY, OTHER_USER_TOKEN, OWNER, OWNER_KEY, OWNER_TOKEN, fake_iam, open_row, principal_prn, token_of};
use support::fake_iam::{APPROVER_CLIENT, FAKE_ISSUER, FakeIam};
use tower::ServiceExt;

struct Fixture {
    app: Router,
    store: Arc<MemoryApprovals>,
    fake: Arc<FakeIam>,
    _iam: tokio::task::JoinHandle<()>,
}

fn state(approvals: Option<Arc<ApprovalDesk>>) -> AppState {
    AppState {
        db: DatabaseConnection::default(),
        inboxes: Arc::new(support::fake_inbox::FakeInbox::empty()),
        ingress: None,
        agents: None,
        external_agents: None,
        delivery: None,
        approvals,
        memory: MemoryCommit::InTransaction(PgMemoryStore::new(DatabaseConnection::default())),
    }
}

/// The app router with the reply endpoint, the keys `keys`, and two open rows (1 and 2).
async fn fixture_with(keys: TokenKeys) -> Fixture {
    let (fake, iam, task) = fake_iam().await;
    let store = Arc::new(MemoryApprovals::default());
    store.insert(open_row(1));
    store.insert(open_row(2));
    let desk = Arc::new(ApprovalDesk::new(store.clone(), Arc::new(keys), iam, support::approvals::approver_clients()));
    Fixture {
        app: app_router(state(Some(desk)), None),
        store,
        fake,
        _iam: task,
    }
}

async fn fixture() -> Fixture {
    fixture_with(TokenKeys::from_bytes(KEY, None)).await
}

/// One request. `bearer` is the credential, `body` the raw body of a POST.
async fn send(app: &Router, method: Method, path: &str, bearer: Option<&str>, body: Option<&str>) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(path);
    if let Some(bearer) = bearer {
        req = req.header(AUTHORIZATION, format!("Bearer {bearer}"));
    }
    let body = body.map_or_else(Body::empty, |b| Body::from(b.to_owned()));
    let resp = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn path(token: &str) -> String {
    format!("/v1/approvals/{token}")
}

const APPROVE: &str = r#"{"decision":"approve"}"#;

/// Change one base64url character of the MAC part.
fn flip_one(token: &str) -> String {
    let mut chars: Vec<char> = token.chars().collect();
    let i = chars.len() - 5;
    chars[i] = if chars[i] == 'A' { 'B' } else { 'A' };
    chars.into_iter().collect()
}

#[tokio::test]
async fn the_owner_reads_and_approves() {
    let f = fixture().await;
    let token = token_of(KEY, &f.store.row(open_row(1).id));
    let (status, body) = send(&f.app, Method::GET, &path(&token), Some(OWNER_TOKEN), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["deferral_id"], "def-1");
    assert_eq!(body["state"], "open");
    assert_eq!(body["decision"], Value::Null);
    assert_eq!(body["agent_name"], "Helper");
    assert!(!body.to_string().contains(&token), "the answer holds no token: {body}");

    let (status, body) = send(&f.app, Method::POST, &path(&token), Some(OWNER_TOKEN), Some(APPROVE)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["state"], "decided");
    assert_eq!(body["decision"], "approve");
    let row = f.store.row(open_row(1).id);
    assert_eq!(row.state, PendingToolCallState::Decided);
    assert_eq!(row.decision, Some(Decision::Approve));
    assert_eq!(row.decided_by, Some(principal_prn(OWNER)));
    assert_eq!(f.store.events(), 1);
}

#[tokio::test]
async fn every_bad_token_gets_the_same_not_found_body() {
    let f = fixture().await;
    let good = token_of(KEY, &f.store.row(open_row(1).id));
    // A row id that is not in the store, with a valid shape.
    let unknown = token_of(KEY, &open_row(3));
    let other_row = token_of(KEY, &open_row(2));
    // The id of row 1 with the MAC of row 2.
    let mixed = format!("{}.{}", good.rsplit_once('.').unwrap().0, other_row.rsplit_once('.').unwrap().1);
    let bad = [
        flip_one(&good),
        mixed,
        unknown,
        token_of(OTHER_KEY, &f.store.row(open_row(1).id)),
        "v1.short.mac".to_owned(),
        format!("{good}="),
        format!("{good}/"),
        format!("{good}/extra"),
        good.replacen("v1.", "v1%2E", 1),
        good.replacen("v1.", "v2.", 1),
        "x".to_owned(),
    ];
    let mut bodies = Vec::new();
    for token in &bad {
        for method in [Method::GET, Method::POST] {
            let (status, body) = send(&f.app, method.clone(), &path(token), Some(OWNER_TOKEN), Some(APPROVE)).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {token}: {body}");
            bodies.push(body);
        }
    }
    assert_eq!(bodies[0]["error"]["code"], "approval-not-found");
    assert!(bodies.iter().all(|b| b == &bodies[0]), "one body for every bad token: {bodies:?}");
    // The good token still works, and nothing was decided by a bad one.
    assert_eq!(f.store.events(), 0);
    let (status, _) = send(&f.app, Method::GET, &path(&good), Some(OWNER_TOKEN), None).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn a_token_under_the_previous_key_verifies() {
    let f = fixture_with(TokenKeys::from_bytes(OTHER_KEY, Some(KEY))).await;
    let old = token_of(KEY, &f.store.row(open_row(1).id));
    let (status, body) = send(&f.app, Method::GET, &path(&old), Some(OWNER_TOKEN), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn no_bearer_is_401_before_the_token_check() {
    let f = fixture().await;
    let good = token_of(KEY, &f.store.row(open_row(1).id));
    for token in [good.as_str(), "not-a-token"] {
        for method in [Method::GET, Method::POST] {
            let (status, body) = send(&f.app, method.clone(), &path(token), None, Some(APPROVE)).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {token}");
            assert_eq!(body["error"]["code"], "invalid-token");
            let (status, body) = send(&f.app, method, &path(token), Some("unknown-credential"), Some(APPROVE)).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
            assert_eq!(body["error"]["code"], "invalid-token");
        }
    }
    assert_eq!(f.store.events(), 0);
}

#[tokio::test]
async fn an_api_key_and_another_user_are_forbidden_before_the_token_is_read() {
    let f = fixture().await;
    // An API key is refused at step 2, so a bad token gives 403, not 404.
    let (status, body) = send(&f.app, Method::GET, &path("not-a-token"), Some(OWNER_KEY), None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"]["code"], "approval-forbidden");
    // Another user of the org passes step 2, so a bad token is 404 and a good one 403.
    let (status, _) = send(&f.app, Method::GET, &path("not-a-token"), Some(OTHER_USER_TOKEN), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let good = token_of(KEY, &f.store.row(open_row(1).id));
    let (status, body) = send(&f.app, Method::POST, &path(&good), Some(OTHER_USER_TOKEN), Some(APPROVE)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"]["code"], "approval-forbidden");
    assert_eq!(f.store.events(), 0);
}

#[tokio::test]
async fn a_bad_body_is_400() {
    let f = fixture().await;
    let good = token_of(KEY, &f.store.row(open_row(1).id));
    let big = format!(r#"{{"decision":"approve","pad":"{}"}}"#, "x".repeat(4096));
    for body in [
        "",
        "{}",
        "not json",
        r#"{"decision":"maybe"}"#,
        r#"{"decision":"approve","extra":1}"#,
        r#"{"decision":"APPROVE"}"#,
        big.as_str(),
    ] {
        let (status, answer) = send(&f.app, Method::POST, &path(&good), Some(OWNER_TOKEN), Some(body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body:?}");
        assert_eq!(answer["error"]["code"], "invalid-request-body");
    }
    // The body is judged after the token: a bad token with a bad body is 404.
    let (status, _) = send(&f.app, Method::POST, &path("not-a-token"), Some(OWNER_TOKEN), Some("not json")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(f.store.events(), 0);
    assert_eq!(f.store.row(open_row(1).id).state, PendingToolCallState::Open);
}

/// The ledger ruling: a decided row past its expiry answers by its decision. The same decision is
/// 200, another decision is 409 `approval-closed`, not 410.
#[tokio::test]
async fn a_decided_row_past_its_expiry_answers_by_its_decision() {
    let f = fixture().await;
    let mut row = open_row(3);
    row.expires_at = jiff::Timestamp::from_second(jiff::Timestamp::now().as_second() - 5).unwrap();
    row.state = PendingToolCallState::Decided;
    row.decision = Some(Decision::Deny);
    row.decided_at = Some(jiff::Timestamp::now());
    row.decided_by = Some(principal_prn(OWNER));
    f.store.insert(row.clone());
    let token = token_of(KEY, &row);

    let (status, body) = send(&f.app, Method::POST, &path(&token), Some(OWNER_TOKEN), Some(r#"{"decision":"deny"}"#)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["decision"], "deny");
    let (status, body) = send(&f.app, Method::POST, &path(&token), Some(OWNER_TOKEN), Some(APPROVE)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "approval-closed");
    assert_eq!(f.store.events(), 0);
}

#[tokio::test]
async fn the_routes_are_absent_without_approvals() {
    let app = app_router(state(None), None);
    let (status, body) = send(&app, Method::GET, "/v1/approvals/v1.abc.def", Some(OWNER_TOKEN), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "not-found");
    let (status, body) = send(&app, Method::POST, "/v1/approvals/v1.abc.def", Some(OWNER_TOKEN), Some(APPROVE)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "not-found");
}

#[tokio::test]
async fn an_iam_outage_is_503() {
    let f = fixture().await;
    f.fake.fail_introspection();
    let good = token_of(KEY, &f.store.row(open_row(1).id));
    for method in [Method::GET, Method::POST] {
        let (status, body) = send(&f.app, method, &path(&good), Some(OWNER_TOKEN), Some(APPROVE)).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["error"]["code"], "iam-unavailable");
    }
}

#[tokio::test]
async fn a_store_error_is_503() {
    let f = fixture().await;
    f.store.fail();
    let good = token_of(KEY, &f.store.row(open_row(1).id));
    for method in [Method::GET, Method::POST] {
        let (status, body) = send(&f.app, method, &path(&good), Some(OWNER_TOKEN), Some(APPROVE)).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["error"]["code"], "store-unavailable");
    }
}

#[tokio::test]
async fn no_log_line_holds_the_token() {
    let f = fixture().await;
    let good = token_of(KEY, &f.store.row(open_row(1).id));
    let recorder = DebuggingRecorder::new();
    let _metrics = metrics::set_default_local_recorder(&recorder);
    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    let (status, _) = send(&f.app, Method::GET, &path(&good), Some(OWNER_TOKEN), None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(&f.app, Method::POST, &path(&good), Some(OWNER_TOKEN), Some(APPROVE)).await;
    assert_eq!(status, StatusCode::OK);
    // A bad token and a store error write their own lines.
    let (status, _) = send(&f.app, Method::GET, &path(&flip_one(&good)), Some(OWNER_TOKEN), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    f.store.fail();
    let (status, _) = send(&f.app, Method::POST, &path(&good), Some(OWNER_TOKEN), Some(APPROVE)).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);

    let text = logs.text();
    assert!(text.contains("recorded a decision"), "the decision has an info line: {text}");
    assert!(text.contains("cannot be"), "the store error has an error line: {text}");
    let mac = good.rsplit('.').next().unwrap();
    for line in text.lines() {
        assert!(!line.contains(&good) && !line.contains(mac), "a log line holds the token: {line}");
        assert!(!line.contains("/v1/approvals/v1."), "a log line holds the path: {line}");
    }
    let series = recorder.snapshotter().snapshot().into_vec();
    assert!(!series.is_empty(), "the request metrics are recorded");
    for (key, ..) in series {
        let text = format!("{:?}", key.key());
        assert!(!text.contains(mac) && !text.contains("/v1/approvals/v1."), "a metric holds the token: {text}");
    }
    assert_eq!(f.store.events(), 1);
}

/// The owner of the rows, with a token from `issuer` and the client `client`.
fn add_owner_from(f: &Fixture, token: &str, issuer: &str, client: &str) {
    f.fake.add_oidc_user_from(token, OWNER, &[support::approvals::ORG], issuer, client);
}

#[tokio::test]
async fn another_client_of_the_owner_is_forbidden_for_read_and_decide() {
    let f = fixture().await;
    add_owner_from(&f, "owner-cli", FAKE_ISSUER, "paigasus-cli");
    let good = token_of(KEY, &f.store.row(open_row(1).id));
    for method in [Method::GET, Method::POST] {
        let (status, body) = send(&f.app, method, &path(&good), Some("owner-cli"), Some(APPROVE)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body["error"]["code"], "approval-forbidden");
    }
    assert_eq!(f.store.row(open_row(1).id).state, PendingToolCallState::Open);
    assert_eq!(f.store.events(), 0);
}

#[tokio::test]
async fn the_approver_client_on_another_issuer_is_forbidden() {
    let f = fixture().await;
    add_owner_from(&f, "owner-other-idp", "https://idp.other/realms/paigasus", APPROVER_CLIENT);
    let good = token_of(KEY, &f.store.row(open_row(1).id));
    for method in [Method::GET, Method::POST] {
        let (status, body) = send(&f.app, method, &path(&good), Some("owner-other-idp"), Some(APPROVE)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body["error"]["code"], "approval-forbidden");
    }
    assert_eq!(f.store.row(open_row(1).id).state, PendingToolCallState::Open);
}

#[tokio::test]
async fn an_empty_or_differently_cased_client_is_forbidden() {
    let f = fixture().await;
    add_owner_from(&f, "owner-empty", FAKE_ISSUER, "");
    add_owner_from(&f, "owner-cased", FAKE_ISSUER, "Paigasus-Console");
    let good = token_of(KEY, &f.store.row(open_row(1).id));
    for bearer in ["owner-empty", "owner-cased"] {
        for method in [Method::GET, Method::POST] {
            let (status, body) = send(&f.app, method, &path(&good), Some(bearer), Some(APPROVE)).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{bearer}: {body}");
            assert_eq!(body["error"]["code"], "approval-forbidden");
        }
    }
    assert_eq!(f.store.row(open_row(1).id).state, PendingToolCallState::Open);
}

#[tokio::test]
async fn a_wrong_client_with_a_bad_token_is_403_not_404() {
    let f = fixture().await;
    add_owner_from(&f, "owner-cli", FAKE_ISSUER, "paigasus-cli");
    for method in [Method::GET, Method::POST] {
        let (status, body) = send(&f.app, method, &path("v1.garbage.garbage"), Some("owner-cli"), Some(APPROVE)).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"]["code"], "approval-forbidden");
    }
}

#[tokio::test]
async fn an_issuer_with_a_trailing_slash_is_refused_and_logged() {
    let f = fixture().await;
    let slash = format!("{FAKE_ISSUER}/");
    add_owner_from(&f, "owner-slash", &slash, APPROVER_CLIENT);
    let good = token_of(KEY, &f.store.row(open_row(1).id));
    let (logs, _guard) = paigasus_logging::test_support::capture_logs_at(tracing::Level::WARN);
    let (status, _) = send(&f.app, Method::GET, &path(&good), Some("owner-slash"), None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let text = logs.text();
    assert!(text.contains("approval refused: the token is not from an approver client"), "{text}");
    assert!(text.contains(&principal_prn(OWNER)), "{text}");
    assert!(text.contains(&slash), "{text}");
    assert!(text.contains(APPROVER_CLIENT), "{text}");
    assert!(!text.contains(&good), "{text}");
}

#[tokio::test]
async fn a_client_refusal_is_counted() {
    let f = fixture().await;
    add_owner_from(&f, "owner-cli", FAKE_ISSUER, "paigasus-cli");
    let good = token_of(KEY, &f.store.row(open_row(1).id));
    let recorder = DebuggingRecorder::new();
    let _metrics = metrics::set_default_local_recorder(&recorder);
    for method in [Method::GET, Method::POST] {
        let (status, _) = send(&f.app, method, &path(&good), Some("owner-cli"), Some(APPROVE)).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    let series = recorder.snapshotter().snapshot().into_vec();
    let value = series.iter().find_map(|(key, _, _, value)| {
        let labels: Vec<(&str, &str)> = key.key().labels().map(|l| (l.key(), l.value())).collect();
        (key.key().name() == "agent_host_approval_refusals_total" && labels == [("reason", "client")]).then_some(value)
    });
    assert_eq!(value, Some(&DebugValue::Counter(2)));
}

/// One request with extra headers, as a request through the egress sidecar has.
async fn send_with(app: &Router, method: Method, path: &str, bearer: &str, headers: &[(&str, &str)]) -> StatusCode {
    let mut req = Request::builder().method(method).uri(path).header(AUTHORIZATION, format!("Bearer {bearer}"));
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    app.clone().oneshot(req.body(Body::from(APPROVE)).unwrap()).await.unwrap().status()
}

#[tokio::test]
async fn a_marked_request_is_refused_before_iam() {
    let f = fixture().await;
    let token = token_of(KEY, &f.store.row(open_row(1).id));
    let calls = f.fake.introspections();
    let (logs, _guard) = paigasus_logging::test_support::capture_logs_at(tracing::Level::WARN);
    let recorder = DebuggingRecorder::new();
    let _metrics = metrics::set_default_local_recorder(&recorder);
    let name = paigasus_egress_core::AGENT_EGRESS_HEADER;
    let variants: [Vec<(&str, &str)>; 4] = [vec![(name, "1")], vec![(name, "")], vec![(name, "0")], vec![(name, "1"), (name, "1")]];
    let mut refused = 0_u64;
    for headers in &variants {
        for method in [Method::GET, Method::POST] {
            let status = send_with(&f.app, method, &path(&token), OWNER_TOKEN, headers).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{headers:?}");
            refused += 1;
        }
    }
    assert_eq!(f.fake.introspections(), calls, "a marked request makes no IAM call");
    assert_eq!(f.store.row(open_row(1).id).state, PendingToolCallState::Open);
    assert_eq!(f.store.events(), 0);
    let text = logs.text();
    assert!(text.contains("agent_marker"), "{text}");
    let series = recorder.snapshotter().snapshot().into_vec();
    let value = series.iter().find_map(|(key, _, _, value)| {
        let labels: Vec<(&str, &str)> = key.key().labels().map(|l| (l.key(), l.value())).collect();
        (key.key().name() == "agent_host_approval_refusals_total" && labels == [("reason", "agent_marker")]).then_some(value)
    });
    assert_eq!(value, Some(&DebugValue::Counter(refused)));
    // The same request without the header is not refused for the marker.
    let status = send_with(&f.app, Method::GET, &path(&token), OWNER_TOKEN, &[]).await;
    assert_eq!(status, StatusCode::OK);
}
