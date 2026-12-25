// SPDX-License-Identifier: Apache-2.0

//! Egress round-trips for the OpenAI adapter against the in-process mock upstream
//! ([`support::MockOpenAi`]): non-stream body/status passthrough, non-2xx passthrough, ordered
//! UNBUFFERED streaming, and header/secret hygiene (the real key is injected; the caller's headers
//! are never forwarded; the key never appears in a `Debug` render).

mod support;

use std::time::Duration;

use bytes::Bytes;
use futures::StreamExt;
use support::MockOpenAi;
use zeroize::Zeroizing;

use paigasus_gateway::adapters::openai::{OpenAiClient, UpstreamRoute};
use paigasus_gateway::adapters::upstream::{Provider, Read, UpstreamError, UpstreamResponse, build_client};
use paigasus_gateway::application::model_routes::UpstreamKey;

const REAL_KEY: &str = "sk-real-secret-server-key-9f8e7d";

fn key(secret: &str) -> UpstreamKey {
    UpstreamKey::new(Zeroizing::new(secret.to_owned()))
}

/// An `OpenAiClient` pointed at `base_url`. It holds no key: each request brings one.
fn client_at(base_url: &str) -> OpenAiClient {
    let http = build_client(Provider::OpenAi, None, Duration::from_secs(10), Duration::from_secs(300)).expect("client builds");
    OpenAiClient::new(base_url, http, Duration::from_secs(30))
}

/// An `OpenAiClient` pointed at the mock.
fn client_for(mock: &MockOpenAi) -> OpenAiClient {
    client_at(&mock.base_url)
}

/// A chat completion with the real key.
async fn chat(client: &OpenAiClient, body: Bytes, read: Read) -> Result<UpstreamResponse, UpstreamError> {
    client.send(UpstreamRoute::ChatCompletions, &key(REAL_KEY), body, read).await
}

/// A minimal, valid-looking request body the tests forward upstream.
fn sample_body() -> Bytes {
    Bytes::from(r#"{"model":"gpt-4o-mini","messages":[{"role":"user","content":"hi"}]}"#)
}

#[tokio::test]
async fn non_stream_returns_upstream_status_and_body_verbatim() {
    let canned = r#"{"id":"chatcmpl-1","object":"chat.completion","choices":[]}"#;
    let mock = MockOpenAi::spawn_json(axum::http::StatusCode::OK, canned).await;
    let client = client_for(&mock);

    let resp = chat(&client, sample_body(), Read::Full { max_bytes: usize::MAX }).await.expect("egress succeeds");

    match resp {
        UpstreamResponse::Full { status, body, .. } => {
            assert_eq!(status.as_u16(), 200);
            assert_eq!(body, Bytes::from(canned), "the upstream body is forwarded verbatim");
        }
        UpstreamResponse::Stream { .. } => panic!("expected a Full (non-stream) response"),
    }
}

#[tokio::test]
async fn non_2xx_upstream_is_returned_verbatim_not_an_error() {
    // A non-2xx upstream (e.g. OpenAI's own 429 rate-limit envelope) is NOT an `UpstreamError` — it
    // comes back as `Full` with the upstream status + body so G7 forwards it verbatim.
    let envelope = r#"{"error":{"message":"Rate limit reached","type":"rate_limit_error"}}"#;
    let mock = MockOpenAi::spawn_json(axum::http::StatusCode::TOO_MANY_REQUESTS, envelope).await;
    let client = client_for(&mock);

    let resp = chat(&client, sample_body(), Read::Full { max_bytes: usize::MAX })
        .await
        .expect("a non-2xx upstream is not a send error");

    match resp {
        UpstreamResponse::Full { status, body, .. } => {
            assert_eq!(status.as_u16(), 429);
            assert_eq!(body, Bytes::from(envelope));
        }
        UpstreamResponse::Stream { .. } => panic!("expected a Full response"),
    }
}

#[tokio::test]
async fn stream_yields_chunks_in_order_unbuffered() {
    let events = vec!["first".to_string(), "second".to_string(), "third".to_string(), "[DONE]".to_string()];
    let mock = MockOpenAi::spawn_sse(events.clone()).await;
    let client = client_for(&mock);

    let resp = chat(&client, sample_body(), Read::Stream).await.expect("egress succeeds");

    let mut stream = match resp {
        UpstreamResponse::Stream { status, stream, .. } => {
            assert_eq!(status.as_u16(), 200);
            stream
        }
        UpstreamResponse::Full { .. } => panic!("expected a Stream response"),
    };

    // Consume the UNBUFFERED stream chunk by chunk, concatenating as chunks arrive. Concatenation
    // equality proves ORDER independent of how the bytes were framed across chunks.
    let mut assembled = Vec::new();
    let mut chunk_count = 0usize;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.expect("stream chunk is not an error");
        chunk_count += 1;
        assembled.extend_from_slice(&chunk);
    }

    let expected: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
    assert_eq!(
        String::from_utf8(assembled).expect("utf8 body"),
        expected,
        "SSE frames must arrive in the order the upstream emitted them"
    );
    assert!(chunk_count >= 1, "the stream must yield at least one chunk");
}

#[tokio::test]
async fn injects_the_real_key_and_never_forwards_caller_headers() {
    let mock = MockOpenAi::spawn_json(axum::http::StatusCode::OK, "{}").await;
    let client = client_for(&mock);
    let body = sample_body();

    let _ = chat(&client, body.clone(), Read::Full { max_bytes: usize::MAX }).await.expect("egress succeeds");

    let recorded = mock.recorded().expect("the mock recorded the upstream request");

    // The real key was injected as a FRESH `Authorization: Bearer <key>` header...
    assert_eq!(
        recorded.header("authorization"),
        Some(format!("Bearer {REAL_KEY}").as_str()),
        "the real OpenAI key must be injected as the upstream bearer"
    );
    // ...and the curated content negotiation headers are present and correct.
    assert_eq!(recorded.header("content-type"), Some("application/json"));
    assert_eq!(recorded.header("accept"), Some("application/json"), "the non-stream path advertises JSON");
    // No caller-supplied credential-bearing headers are ever forwarded (the client never even
    // receives the caller's headers — it is handed only the body).
    assert!(recorded.header("cookie").is_none(), "a caller cookie must never reach the upstream");
    // The body flows upstream byte-for-byte (lossless passthrough).
    assert_eq!(recorded.body, body, "the caller's raw body is forwarded verbatim");
}

#[tokio::test]
async fn stream_path_advertises_event_stream_accept() {
    let mock = MockOpenAi::spawn_sse(vec!["x".to_string()]).await;
    let client = client_for(&mock);

    let resp = chat(&client, sample_body(), Read::Stream).await.expect("egress succeeds");
    // Drain the stream so the request completes and the header is recorded.
    if let UpstreamResponse::Stream { mut stream, .. } = resp {
        while stream.next().await.is_some() {}
    }

    let recorded = mock.recorded().expect("recorded");
    assert_eq!(recorded.header("accept"), Some("text/event-stream"), "the stream path advertises SSE");
    assert_eq!(recorded.header("authorization"), Some(format!("Bearer {REAL_KEY}").as_str()));
}

#[tokio::test]
async fn debug_render_never_contains_the_real_key() {
    let mock = MockOpenAi::spawn_json(axum::http::StatusCode::OK, "{}").await;
    let client = client_for(&mock);
    // The client holds no key; a request that used one leaves none behind either.
    let _ = chat(&client, sample_body(), Read::Full { max_bytes: usize::MAX }).await.expect("egress succeeds");
    let rendered = format!("{client:?}");
    assert!(!rendered.contains(REAL_KEY), "the real key must never appear in a Debug render: {rendered}");
}

#[tokio::test]
async fn the_key_of_each_request_is_sent() {
    // One client, two calls with two keys: each call sends its own key, never the other one.
    let mock = MockOpenAi::spawn_json(axum::http::StatusCode::OK, "{}").await;
    let client = client_for(&mock);
    let mut seen = Vec::new();
    for secret in ["sk-org-a-key-1111", "sk-org-b-key-2222"] {
        client
            .send(UpstreamRoute::ChatCompletions, &key(secret), sample_body(), Read::Full { max_bytes: usize::MAX })
            .await
            .expect("egress succeeds");
        let recorded = mock.recorded().expect("recorded");
        assert_eq!(recorded.headers.get_all("authorization").iter().count(), 1, "one authorization header");
        seen.push(recorded.header("authorization").map(str::to_owned));
    }
    assert_eq!(seen, vec![Some("Bearer sk-org-a-key-1111".to_owned()), Some("Bearer sk-org-b-key-2222".to_owned())]);
    assert_eq!(mock.request_count(), 2);
}

/// Every text of an error and of its source chain.
fn error_texts(err: &UpstreamError) -> String {
    let mut out = format!("{err} {err:?}");
    let mut next = std::error::Error::source(err);
    while let Some(e) = next {
        out.push_str(&format!(" {e} {e:?}"));
        next = e.source();
    }
    out
}

#[tokio::test]
async fn a_request_error_does_not_contain_the_key() {
    // A connection that fails: nothing listens on port 1.
    let client = client_at("http://127.0.0.1:1");
    for read in [Read::Full { max_bytes: usize::MAX }, Read::Stream] {
        let err = chat(&client, sample_body(), read).await.expect_err("the connection fails");
        let texts = error_texts(&err);
        assert!(!texts.contains(REAL_KEY), "the key must not appear in an error: {texts}");
    }
    // A key that is not a valid header value: the error names the setting, never the value.
    let bad = "sk-bad-key-\nwith-a-newline-7c6b";
    let err = client
        .send(UpstreamRoute::ChatCompletions, &key(bad), sample_body(), Read::Full { max_bytes: usize::MAX })
        .await
        .expect_err("not a header value");
    assert!(
        matches!(
            err,
            UpstreamError::InvalidHeaderValue {
                provider: Provider::OpenAi,
                setting: "api_key"
            }
        ),
        "{err:?}"
    );
    let texts = error_texts(&err);
    assert!(!texts.contains("sk-bad-key"), "{texts}");
}
