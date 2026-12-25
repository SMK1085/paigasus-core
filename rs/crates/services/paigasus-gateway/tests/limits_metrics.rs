// SPDX-License-Identifier: Apache-2.0

//! A7: the limit counters move by the right NUMBER. The recorder is process-global, so each test
//! reads a delta (after - before) of one series, parsed from the Prometheus text.

mod support;

use axum::http::StatusCode;
use paigasus_gateway::adapters::limits::MemoryLimitStore;
use paigasus_gateway::domain::limits::UnavailableKind;
use std::sync::Arc;
use support::MockOpenAi;
use support::limits::{FailingStore, NON_STREAM_BODY, ORG_A_PRN, PRINCIPAL_1, STREAM_BODY, ScopedIam, UNSCOPED, USAGE_BODY, app, chunk, limits, rules, sample, send};

fn read(name: &str, labels: &[(&str, &str)]) -> f64 {
    sample(&paigasus_observability::init("test-gateway-limits-metrics").render(), name, labels).unwrap_or(0.0)
}

#[tokio::test]
async fn a_budget_refusal_adds_one_org_budget_refusal() {
    let mock = MockOpenAi::spawn_json(StatusCode::OK, USAGE_BODY).await;
    let app = app(
        ScopedIam::arc(PRINCIPAL_1, ORG_A_PRN),
        &mock.base_url,
        Some(limits(rules(None, None, Some(1)), Arc::new(MemoryLimitStore::new()))),
    );
    assert_eq!(send(&app, NON_STREAM_BODY).await.status, StatusCode::OK);
    let before = read("gateway_limit_refusals_total", &[("reason", "org_budget")]);
    assert_eq!(send(&app, NON_STREAM_BODY).await.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(read("gateway_limit_refusals_total", &[("reason", "org_budget")]) - before, 1.0);
}

#[tokio::test]
async fn a_reported_charge_adds_its_tokens() {
    let mock = MockOpenAi::spawn_json(StatusCode::OK, USAGE_BODY).await;
    let app = app(
        ScopedIam::arc(PRINCIPAL_1, ORG_A_PRN),
        &mock.base_url,
        Some(limits(rules(None, None, Some(1_000)), Arc::new(MemoryLimitStore::new()))),
    );
    let before = read("gateway_tokens_charged_total", &[("source", "reported")]);
    assert_eq!(send(&app, NON_STREAM_BODY).await.status, StatusCode::OK);
    assert_eq!(read("gateway_tokens_charged_total", &[("source", "reported")]) - before, 5.0);
}

#[tokio::test]
async fn a_fail_open_admission_adds_one_check_failure_of_its_kind() {
    let mock = MockOpenAi::spawn_json(StatusCode::OK, USAGE_BODY).await;
    let app = app(
        ScopedIam::arc(PRINCIPAL_1, ORG_A_PRN),
        &mock.base_url,
        Some(limits(rules(Some(1), None, None), FailingStore::new(UnavailableKind::Server))),
    );
    let before = read("gateway_limit_store_unavailable_total", &[("op", "check"), ("kind", "server")]);
    assert_eq!(send(&app, NON_STREAM_BODY).await.status, StatusCode::OK);
    assert_eq!(read("gateway_limit_store_unavailable_total", &[("op", "check"), ("kind", "server")]) - before, 1.0);
}

#[tokio::test]
async fn an_unscoped_request_is_refused_before_the_limits() {
    // SMA-986: a key with no org scope gets 403 `model-scope-invalid` from the model route, before
    // the limits, so the unscoped counter does not move.
    let mock = MockOpenAi::spawn_json(StatusCode::OK, USAGE_BODY).await;
    let app = app(
        ScopedIam::arc(PRINCIPAL_1, UNSCOPED),
        &mock.base_url,
        Some(limits(rules(None, None, Some(10)), Arc::new(MemoryLimitStore::new()))),
    );
    let before = read("gateway_limit_unscoped_requests_total", &[]);
    assert_eq!(send(&app, NON_STREAM_BODY).await.status, StatusCode::FORBIDDEN);
    assert_eq!(read("gateway_limit_unscoped_requests_total", &[]) - before, 0.0);
}

/// The answer's cached tokens reach `gateway_cache_tokens_total`, on the non-stream path and on the
/// stream path. One test, so that the two deltas of the process-global series do not overlap.
#[tokio::test]
async fn a_chat_answer_adds_its_cached_tokens() {
    const CACHED_BODY: &str = r#"{"id":"chatcmpl-1","object":"chat.completion","choices":[{"index":0,"message":{"role":"assistant","content":"hello"},"finish_reason":"stop"}],"usage":{"prompt_tokens":20,"completion_tokens":3,"total_tokens":23,"prompt_tokens_details":{"cached_tokens":16}}}"#;
    let labels = [("route", "chat_completions"), ("kind", "read")];
    let store = || Arc::new(MemoryLimitStore::new());
    let mock = MockOpenAi::spawn_json(StatusCode::OK, CACHED_BODY).await;
    let app_json = app(ScopedIam::arc(PRINCIPAL_1, ORG_A_PRN), &mock.base_url, Some(limits(rules(None, None, Some(1_000)), store())));
    let before = read("gateway_cache_tokens_total", &labels);
    assert_eq!(send(&app_json, NON_STREAM_BODY).await.status, StatusCode::OK);
    assert_eq!(read("gateway_cache_tokens_total", &labels) - before, 16.0, "the non-stream body");

    let usage =
        "data: {\"id\":\"chatcmpl-1\",\"choices\":[],\"usage\":{\"prompt_tokens\":20,\"completion_tokens\":3,\"total_tokens\":23,\"prompt_tokens_details\":{\"cached_tokens\":9}}}\n\n".to_owned();
    let mock = MockOpenAi::spawn_raw_sse(vec![chunk("hi", true), usage, "data: [DONE]\n\n".to_owned()]).await;
    let app_sse = app(ScopedIam::arc(PRINCIPAL_1, ORG_A_PRN), &mock.base_url, Some(limits(rules(None, None, Some(1_000)), store())));
    let before = read("gateway_cache_tokens_total", &labels);
    assert_eq!(send(&app_sse, STREAM_BODY).await.status, StatusCode::OK);
    assert_eq!(read("gateway_cache_tokens_total", &labels) - before, 9.0, "the stream");

    // The last record has no blank line after it: only the end-of-stream read sees it.
    let unterminated = "data: {\"choices\":[],\"usage\":{\"total_tokens\":23,\"prompt_tokens_details\":{\"cached_tokens\":4}}}".to_owned();
    let mock = MockOpenAi::spawn_raw_sse(vec![chunk("hi", true), unterminated]).await;
    let app_cut = app(ScopedIam::arc(PRINCIPAL_1, ORG_A_PRN), &mock.base_url, Some(limits(rules(None, None, Some(1_000)), store())));
    let before = read("gateway_cache_tokens_total", &labels);
    assert_eq!(send(&app_cut, STREAM_BODY).await.status, StatusCode::OK);
    assert_eq!(read("gateway_cache_tokens_total", &labels) - before, 4.0, "the unterminated last record");
}
