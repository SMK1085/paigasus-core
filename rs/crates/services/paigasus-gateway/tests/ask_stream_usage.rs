// SPDX-License-Identifier: Apache-2.0

//! SMA-1155: the model setting `ask_stream_usage`, through the real router and the pipeline,
//! against the in-process mock upstream. Each test compares whole bytes.

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::http::StatusCode;
use futures::StreamExt;
use paigasus_gateway::domain::usage::{UsageOutcome, UsageRecord, UsageSource};
use paigasus_gateway_core::{AllowAll, Limits as CoreLimits};
use paigasus_iam_core::model_registry::ModelProvider;
use paigasus_logging::test_support::capture_logs;
use support::MockOpenAi;
use support::limits::{RecordingStore, limits, rules};
use support::model_iam::{StaticRoutes, route_cache};
use support::usage::MemorySink;
use support::usage_world::{ENDPOINTS, Ep, World, enforce_policy, interception, limits_on, only, request, send, tool_call_stream};
use tower::ServiceExt;

/// A client body that a parse and a write would not keep: spaces, the key order and a new line.
const CLIENT: &str = " { \"model\":\"gpt-4o-mini\",  \"stream\":true, \"messages\":[{\"role\":\"user\",\"content\":\"hi\"}] }\n";
/// [`CLIENT`] with the option that the gateway adds.
const ASKED: &str = " {\"stream_options\":{\"include_usage\":true}, \"model\":\"gpt-4o-mini\",  \"stream\":true, \"messages\":[{\"role\":\"user\",\"content\":\"hi\"}] }\n";

const CONTENT: &str = "data: {\"id\":\"c\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"a\"}}]}\n\n";
const USAGE: &str = "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5,\"total_tokens\":15,\"prompt_tokens_details\":{\"cached_tokens\":3}}}\n\n";
const DONE: &str = "data: [DONE]\n\n";

async fn vendor(chunks: &[&str]) -> MockOpenAi {
    MockOpenAi::spawn_raw_sse(chunks.iter().map(|c| (*c).to_owned()).collect()).await
}

/// The world of [`World::new`], with the setting of each model.
fn world(base_url: &str, asks: bool) -> (World, Arc<MemorySink>) {
    let (mut world, sink) = World::new(base_url);
    let routes = StaticRoutes {
        extra: vec![("fast".to_owned(), "gpt-test".to_owned(), ModelProvider::OpenAi)],
        ask_stream_usage: asks,
        ..StaticRoutes::for_tests()
    };
    world.routes = Some(route_cache(routes));
    (world, sink)
}

fn vendor_body(mock: &MockOpenAi) -> String {
    String::from_utf8(mock.recorded().expect("the vendor got the request").body.to_vec()).expect("utf-8")
}

/// One chat request with [`world`], with the body that the client got and the record.
async fn chat(mock: &MockOpenAi, asks: bool, body: &str) -> (StatusCode, String, UsageRecord) {
    let (world, sink) = world(&mock.base_url, asks);
    let (status, out) = send(&world.app(), Ep::Chat.path(), body).await;
    (status, String::from_utf8(out).expect("utf-8"), only(&sink))
}

/// The bytes that each endpoint sends to the client and to the vendor with no edit.
async fn assert_no_change(asks: bool, ep: Ep, stream: bool, with_limits: bool, usage_on: bool) {
    let case = format!("{ep:?} stream={stream} limits={with_limits} usage={usage_on}");
    let mock = ep.ok(stream).await;
    let (mut world, sink) = world(&mock.base_url, asks);
    world.limits = with_limits.then(limits_on);
    if !usage_on {
        world.sink = None;
    }
    let request = match (ep, stream) {
        (Ep::Chat, true) => CLIENT.to_owned(),
        _ => ep.body(stream),
    };
    let (status, out) = send(&world.app(), ep.path(), &request).await;
    assert_eq!(status, StatusCode::OK, "{case}");
    let answer = if stream { ep.ok_chunks().concat() } else { ep.ok_body().to_owned() };
    assert_eq!(String::from_utf8(out).expect("utf-8"), answer, "{case}");
    assert_eq!(vendor_body(&mock), request, "{case}");
    if usage_on {
        assert!(!only(&sink).usage_asked, "{case}");
    }
}

#[tokio::test]
async fn with_the_setting_off_no_byte_changes() {
    for ep in ENDPOINTS {
        for stream in [false, true] {
            for with_limits in [false, true] {
                assert_no_change(false, ep, stream, with_limits, true).await;
            }
        }
    }
}

#[tokio::test]
async fn only_a_chat_stream_is_changed() {
    for ep in ENDPOINTS {
        for stream in [false, true] {
            if matches!((ep, stream), (Ep::Chat, true)) {
                continue;
            }
            assert_no_change(true, ep, stream, true, true).await;
        }
    }
}

#[tokio::test]
async fn with_no_meter_nothing_changes() {
    assert_no_change(true, Ep::Chat, true, false, false).await;
}

#[tokio::test]
async fn the_gateway_asks_and_hides_the_answer() {
    let mock = vendor(&[CONTENT, USAGE, DONE]).await;
    let (status, out, r) = chat(&mock, true, CLIENT).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(vendor_body(&mock), ASKED);
    assert_eq!(out, [CONTENT, DONE].concat());
    assert_eq!((r.outcome, r.usage_source, r.usage_asked), (UsageOutcome::Succeeded, UsageSource::Reported, true));
    assert_eq!((r.tokens.input, r.tokens.cache_read, r.tokens.output), (Some(7), Some(3), Some(5)));
}

/// [`CLIENT`] with more members after `stream`.
fn client_with(members: &str) -> String {
    CLIENT.replace("\"stream\":true,", &format!("\"stream\":true,{members},"))
}

#[tokio::test]
async fn a_client_that_asks_keeps_its_choice() {
    let asks_itself = client_with(r#""stream_options":{"include_usage":true}"#);
    let mock = vendor(&[CONTENT, USAGE, DONE]).await;
    let (_, out, r) = chat(&mock, true, &asks_itself).await;
    assert_eq!(vendor_body(&mock), asks_itself);
    assert_eq!(out, [CONTENT, USAGE, DONE].concat(), "the client asked, so it gets the record");
    assert_eq!((r.usage_source, r.usage_asked), (UsageSource::Reported, false));
}

/// Each value of `stream_options` that does not ask, with the value that the vendor gets.
const OVERRIDDEN: [(&str, &str); 11] = [
    (r#"{"include_usage":false}"#, r#"{"include_usage":true}"#),
    (r#"{"include_usage":null}"#, r#"{"include_usage":true}"#),
    (r#"{"include_usage":"false"}"#, r#"{"include_usage":true}"#),
    (r#"{"include_usage":"true"}"#, r#"{"include_usage":true}"#),
    (r#"{"include_usage":0}"#, r#"{"include_usage":true}"#),
    (r#"{"include_usage":{"a":1},"x":2}"#, r#"{"include_usage":true,"x":2}"#),
    ("null", r#"{"include_usage":true}"#),
    ("false", r#"{"include_usage":true}"#),
    ("1", r#"{"include_usage":true}"#),
    (r#""x""#, r#"{"include_usage":true}"#),
    (r#"[{"include_usage":false}]"#, r#"{"include_usage":true}"#),
];

/// The setting of the administrator wins: the budget charges the total of the vendor, and the
/// client gets no usage record.
#[tokio::test]
async fn the_setting_wins_over_a_client_that_does_not_ask() {
    for (sent, wanted) in OVERRIDDEN {
        let mock = vendor(&[CONTENT, USAGE, DONE]).await;
        let store = RecordingStore::new();
        let (mut world, sink) = world(&mock.base_url, true);
        world.limits = Some(limits(rules(Some(1000), None, Some(1_000_000)), store.clone()));
        let (status, out) = send(&world.app(), Ep::Chat.path(), &client_with(&format!(r#""stream_options":{sent}"#))).await;
        assert_eq!(status, StatusCode::OK, "{sent}");
        assert_eq!(vendor_body(&mock), client_with(&format!(r#""stream_options":{wanted}"#)), "{sent}");
        assert_eq!(String::from_utf8(out).expect("utf-8"), [CONTENT, DONE].concat(), "{sent}");
        let r = only(&sink);
        assert_eq!((r.usage_source, r.usage_asked), (UsageSource::Reported, true), "{sent}");
        assert_eq!(store.charges(), vec![15], "{sent}");
    }
}

/// Members for which the gateway cannot know what the vendor reads: a key that is there twice, or
/// a key in another letter case, which a Go server reads as the same key.
const UNCERTAIN: [&str; 6] = [
    r#""stream_options":{"include_usage":true},"stream_options":{"include_usage":false}"#,
    r#""stream_options":{"include_usage":true,"include_usage":false}"#,
    r#""Stream_Options":{"include_usage":false}"#,
    r#""stream_options":{"INCLUDE_USAGE":false}"#,
    r#""stream_options":{"include_usage":true,"Include_Usage":false}"#,
    r#""Stream":false"#,
];

#[tokio::test]
async fn an_option_that_the_gateway_cannot_set_is_refused() {
    for members in UNCERTAIN {
        let mock = vendor(&[CONTENT, USAGE, DONE]).await;
        let store = RecordingStore::new();
        let (mut world, sink) = world(&mock.base_url, true);
        world.limits = Some(limits(rules(Some(1000), None, Some(1_000_000)), store.clone()));
        let (status, out) = send(&world.app(), Ep::Chat.path(), &client_with(members)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{members}");
        assert!(String::from_utf8(out).expect("utf-8").contains("invalid-request-body"), "{members}");
        assert_eq!(mock.request_count(), 0, "{members}");
        assert!(store.charges().is_empty(), "{members}");
        let r = only(&sink);
        assert_eq!((r.outcome, r.usage_asked), (UsageOutcome::Refused, false), "{members}");
    }
}

/// With the setting off, the gateway reads none of this.
#[tokio::test]
async fn with_the_setting_off_no_option_changes() {
    let overridden = OVERRIDDEN.map(|(sent, _)| format!(r#""stream_options":{sent}"#));
    for members in overridden.iter().map(String::as_str).chain(UNCERTAIN) {
        let mock = vendor(&[CONTENT, DONE]).await;
        let body = client_with(members);
        let (status, out, r) = chat(&mock, false, &body).await;
        assert_eq!((status, out), (StatusCode::OK, [CONTENT, DONE].concat()), "{members}");
        assert_eq!(vendor_body(&mock), body, "{members}");
        assert!(!r.usage_asked, "{members}");
    }
}

#[tokio::test]
async fn a_vendor_that_refuses_the_option() {
    const ERROR: &str = r#"{"error":{"message":"Unrecognized request argument: stream_options","type":"invalid_request_error"}}"#;
    let mock = MockOpenAi::spawn_json(StatusCode::BAD_REQUEST, ERROR).await;
    let store = RecordingStore::new();
    let (mut world, sink) = world(&mock.base_url, true);
    world.limits = Some(limits(rules(Some(1000), None, Some(1_000_000)), store.clone()));
    let (status, out) = send(&world.app(), Ep::Chat.path(), CLIENT).await;
    assert_eq!((status, out), (StatusCode::BAD_REQUEST, ERROR.as_bytes().to_vec()));
    assert_eq!(mock.request_count(), 1, "there is no retry");
    assert_eq!(vendor_body(&mock), ASKED);
    let r = only(&sink);
    assert_eq!(
        (r.outcome, r.usage_source, r.usage_asked, r.http_status),
        (UsageOutcome::UpstreamError, UsageSource::None, true, Some(400))
    );
    assert!(store.charges().is_empty(), "{:?}", store.charges());
}

#[tokio::test]
async fn a_vendor_that_ignores_the_option() {
    let mock = vendor(&[CONTENT, DONE]).await;
    let (_, out, r) = chat(&mock, true, CLIENT).await;
    assert_eq!(out, [CONTENT, DONE].concat());
    assert_eq!((r.outcome, r.usage_source, r.usage_asked), (UsageOutcome::Succeeded, UsageSource::Estimated, true));
}

#[tokio::test]
async fn an_error_record_reaches_the_client() {
    const ERROR: &str = "data: {\"error\":{\"message\":\"no\",\"type\":\"server_error\"}}\n\n";
    let mock = vendor(&[ERROR]).await;
    let (status, out, r) = chat(&mock, true, CLIENT).await;
    assert_eq!((status, out.as_str()), (StatusCode::OK, ERROR));
    assert_eq!((r.outcome, r.usage_source, r.usage_asked), (UsageOutcome::UpstreamError, UsageSource::Estimated, true));
}

#[tokio::test]
async fn a_client_that_leaves_and_a_stream_that_breaks() {
    let (mock, cancelled) = MockOpenAi::spawn_abortable_stream().await;
    let (leaving, sink) = world(&mock.base_url, true);
    let app = leaving.app();
    let resp = app.clone().oneshot(request(Ep::Chat.path(), CLIENT)).await.expect("answers");
    let mut body = resp.into_body().into_data_stream();
    body.next().await.expect("one chunk").expect("a chunk");
    drop(body);
    let r = only(&sink);
    assert_eq!((r.outcome, r.usage_source, r.usage_asked), (UsageOutcome::Cancelled, UsageSource::Estimated, true));
    wait_for(&cancelled).await;

    let base = support::spawn_truncated_sse().await;
    let (broken, sink) = world(&base, true);
    send(&broken.app(), Ep::Chat.path(), CLIENT).await;
    let r = only(&sink);
    assert_eq!((r.outcome, r.usage_source, r.usage_asked), (UsageOutcome::UpstreamError, UsageSource::Estimated, true));
}

/// The upstream request stops when the client leaves.
async fn wait_for(cancelled: &AtomicBool) {
    for _ in 0..200 {
        if cancelled.load(Ordering::SeqCst) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the upstream request did not stop");
}

/// Usage off and `[limits]` on: the budget charges the total that the vendor reports, and the
/// estimate when the gateway does not ask.
#[tokio::test]
async fn the_budget_charges_the_reported_total() {
    for (asks, chunks, want) in [(true, vec![CONTENT, USAGE, DONE], 15), (false, vec![CONTENT, DONE], 2)] {
        let mock = vendor(&chunks).await;
        let store = RecordingStore::new();
        let (mut world, _) = world(&mock.base_url, asks);
        world.sink = None;
        world.limits = Some(limits(rules(Some(1000), None, Some(1_000_000)), store.clone()));
        send(&world.app(), Ep::Chat.path(), CLIENT).await;
        assert_eq!(store.charges(), vec![want], "asks={asks}");
        assert_eq!(vendor_body(&mock), if asks { ASKED } else { CLIENT });
    }
}

#[tokio::test]
async fn a_refused_request_is_not_asked() {
    let mock = vendor(&[CONTENT, USAGE, DONE]).await;
    let (mut world, sink) = world(&mock.base_url, true);
    world.limits = Some(limits(rules(Some(1), None, None), RecordingStore::new()));
    let app = world.app();
    send(&app, Ep::Chat.path(), CLIENT).await;
    send(&app, Ep::Chat.path(), CLIENT).await;
    let records = sink.records();
    assert_eq!(records.len(), 2);
    assert!(records[0].usage_asked);
    assert_eq!((records[1].outcome, records[1].usage_asked), (UsageOutcome::Refused, false));
    assert_eq!(mock.request_count(), 1);
}

#[tokio::test]
async fn the_edit_comes_after_the_rewrite_and_the_tool_policy() {
    let mock = vendor(&[CONTENT, USAGE, DONE]).await;
    let (dir, policy) = enforce_policy();
    let (mut world, sink) = world(&mock.base_url, true);
    world.tool_policy = Some(policy);
    let body = r#"{"model":"fast","stream":true,"messages":[],"tools":[{"type":"function","function":{"name":"floor_rm"}},{"type":"function","function":{"name":"keep"}}]}"#;
    let (status, _) = send(&world.app(), Ep::Chat.path(), body).await;
    assert_eq!(status, StatusCode::OK);
    let sent = vendor_body(&mock);
    assert!(sent.starts_with(r#"{"stream_options":{"include_usage":true},"#), "{sent}");
    assert!(sent.contains(r#""model":"gpt-test""#) && sent.contains("keep") && !sent.contains("floor_rm"), "{sent}");
    assert!(only(&sink).usage_asked);
    drop(dir);
}

#[tokio::test]
async fn interception_gives_the_same_bytes() {
    let with_usage = tool_call_stream();
    let no_usage: Vec<String> = with_usage.iter().filter(|r| !r.contains("\"usage\"")).cloned().collect();
    assert_eq!(no_usage.len() + 1, with_usage.len());
    // OpenAI sends `"usage":null` in each other record. The gateway keeps it.
    let nulls = |records: &[String]| records.iter().map(|r| r.replace("\"object\":", "\"usage\":null,\"object\":")).collect::<Vec<_>>();
    let mut with_nulls = nulls(&with_usage);
    assert!(with_nulls[0].contains("\"usage\":null"));
    // The usage record itself keeps its one `usage` object.
    let at = with_usage.iter().position(|r| r.contains("\"usage\"")).expect("a usage record");
    with_nulls[at] = with_usage[at].clone();
    for (asked_stream, plain_stream) in [(with_usage, no_usage.clone()), (with_nulls, nulls(&no_usage))] {
        let mut outs = Vec::new();
        for (asks, stream) in [(true, asked_stream), (false, plain_stream)] {
            let mock = MockOpenAi::spawn_raw_sse(stream).await;
            let (mut world, _) = world(&mock.base_url, asks);
            world.tool_interception = Some(interception(Arc::new(AllowAll)));
            assert_eq!(world.tool_interception.as_ref().map(|t| t.limits.keepalive), Some(CoreLimits::defaults().keepalive));
            let (_, out) = send(&world.app(), Ep::Chat.path(), CLIENT).await;
            outs.push(String::from_utf8(out).expect("utf-8"));
        }
        assert!(outs[0].contains(": paigasus-decision") && outs[0].contains("[DONE]"), "the interceptor ran: {}", outs[0]);
        assert_eq!(outs[0], outs[1]);
    }
}

#[tokio::test]
async fn the_log_line_says_that_the_gateway_asked() {
    for asks in [true, false] {
        let (logs, _guard) = capture_logs();
        let mock = vendor(&[CONTENT, USAGE, DONE]).await;
        let body = CLIENT.replace("hi", "canary-prompt-8d21");
        chat(&mock, asks, &body).await;
        let text = logs.text();
        assert!(text.contains("chat completion proxied"), "{text}");
        assert_eq!(text.contains("usage_asked"), asks, "{text}");
        assert!(!text.contains("canary-prompt-8d21"), "{text}");
    }
}
