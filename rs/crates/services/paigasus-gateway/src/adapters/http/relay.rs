// SPDX-License-Identifier: Apache-2.0

//! The stream relay helpers that every OpenAI-shaped endpoint shares (SMA-769 D6): the plain
//! relay with its mid-stream terminal frame, and the usage feed that the intercepting relay uses
//! too. They do not depend on an endpoint; the endpoint gives its terminal frame and its usage
//! reader.
//!
//! The relay forwards the bytes of the vendor. The one exception is a chat stream for which the
//! gateway asked for the usage numbers (SMA-1155): a `UsageRecordFilter` removes the usage
//! record.
//!
//! ## Mid-stream terminal SSE error (spec §5)
//! Once a stream's `200 OK` head has been sent and `data:` frames are flowing, the HTTP status can
//! no longer change — so a mid-stream upstream failure cannot become a `502`. Instead the stream is
//! adapted so that on the FIRST inner error it emits one terminal SSE event and then ends. The
//! adapted stream is returned DIRECTLY (never spawned onto a detached task) so reqwest's
//! cancel-on-drop stays intact: if the downstream client disconnects, axum drops the response
//! body, which drops the inner reqwest stream and cancels the upstream request (G8 proves this
//! abort).

use std::convert::Infallible;

use axum::body::Bytes;
use futures::{Stream, StreamExt};

use crate::adapters::http::usage::{StreamEnd, StreamUsage};
use crate::adapters::http::usage_filter::UsageRecordFilter;
use crate::adapters::upstream::UpstreamByteStream;
use crate::application::request_meter::RequestMeter;
use crate::domain::usage::UsageOutcome;

/// The small state machine [`terminal_sse_error_stream`] unfolds over: still forwarding upstream
/// chunks, or terminated (after emitting the terminal error event, or after the upstream ended).
enum StreamState {
    Streaming(UpstreamByteStream),
    Done,
}

/// The unfold state. The request meter is a FIELD here, not a `Drop` on `StreamState`: the closure
/// destructures the state by move, which a type with `Drop` forbids (E0509). When the stream ends,
/// fails, or is dropped, this value drops once, and the guard and the usage draft with it
/// (SMA-677 § 4.6, SMA-1122). The clean end and the first error call `UsageScanner::finish()`
/// first; a drop (client disconnect) does not, so a last record with no blank line counts only when
/// the upstream ended (SMA-730 D3).
struct Relay {
    phase: StreamState,
    scan: StreamUsage,
    meter: RequestMeter,
    /// SMA-1155: `Some` only when the gateway asked for the usage record.
    filter: Option<UsageRecordFilter>,
}

/// One upstream chunk, read for billing and for the usage record before anything else sees it
/// (SMA-677, SMA-749 D24, SMA-1122). With an inactive meter (no `[limits]`, usage off) nothing is
/// parsed at all. Shared with the intercepting relay.
pub(crate) fn feed_scan(scan: &mut StreamUsage, meter: &mut RequestMeter, chunk: &[u8]) {
    if meter.is_active() {
        scan.feed(chunk);
        meter.set_stream_progress(scan);
    }
}

/// SMA-730: the upstream ended or failed. A last record with no blank line after it still
/// counts. With an inactive meter the scanner reads nothing, as in the chunk arm. Shared with the
/// intercepting relay (SMA-749 D24).
pub(crate) fn finish_scan(scan: &mut StreamUsage, meter: &mut RequestMeter, end: StreamEnd) {
    if meter.is_active() {
        scan.finish(end);
        meter.set_stream_progress(scan);
    }
}

/// Adapt an [`UpstreamByteStream`] into a body stream that forwards each upstream chunk UNBUFFERED
/// and, on the FIRST upstream error, emits one `terminal` event and ends.
///
/// With a `filter` (SMA-1155) the usage record that the gateway asked for does not reach the
/// client. The scanner reads each chunk first. The bytes of an incomplete record wait in the
/// filter, and go out before the end or the terminal frame.
///
/// Items are `Result<Bytes, Infallible>`: the outgoing stream never errors (a mid-stream upstream
/// failure becomes a data event, not a transport error), which keeps `Body::from_stream` from
/// aborting the response body. The inner stream is owned by the unfold state and dropped when this
/// stream is dropped — preserving reqwest's cancel-on-drop of the upstream request.
///
/// Runs with `paigasus_observability::current_ids() == None` (SMA-504 spec §4.3, situation 3):
/// this function is polled by hyper after the request-head future — the one the
/// `CorrelationLayer` task-local scope covers — has already resolved. See the call site's
/// comment in [`pipeline::proxy`](super::pipeline::proxy).
pub(crate) fn terminal_sse_error_stream(
    inner: UpstreamByteStream,
    meter: RequestMeter,
    usage: StreamUsage,
    filter: Option<UsageRecordFilter>,
    terminal: &'static str,
) -> impl Stream<Item = Result<Bytes, Infallible>> + Send + 'static {
    let start = Relay {
        phase: StreamState::Streaming(inner),
        scan: usage,
        meter,
        filter,
    };
    futures::stream::unfold(
        start,
        move |Relay {
                  phase,
                  mut scan,
                  mut meter,
                  mut filter,
              }| async move {
            let StreamState::Streaming(mut inner) = phase else { return None };
            loop {
                match inner.next().await {
                    // Forward each chunk as it arrived (unbuffered). The scanner reads a copy, and only
                    // with an active meter (no `[limits]`, usage off: no parsing at all).
                    Some(Ok(chunk)) => {
                        feed_scan(&mut scan, &mut meter, &chunk);
                        let out = match filter.as_mut() {
                            Some(filter) => filter.push(&chunk),
                            None => chunk,
                        };
                        // The filter holds the whole chunk: read on, and send no empty chunk.
                        if filter.is_some() && out.is_empty() {
                            continue;
                        }
                        if let Some(usage) = meter.usage.as_mut() {
                            usage.first_byte();
                        }
                        let phase = StreamState::Streaming(inner);
                        return Some((Ok(out), Relay { phase, scan, meter, filter }));
                    }
                    // First upstream error: count the last record (the frame's leading blank line
                    // closes it for the client too), emit the terminal event, then end.
                    Some(Err(_)) => {
                        finish_scan(&mut scan, &mut meter, StreamEnd::Broken);
                        if let Some(usage) = meter.usage.as_mut() {
                            usage.finish(UsageOutcome::UpstreamError, None);
                        }
                        let terminal = Bytes::from_static(terminal.as_bytes());
                        let out = match filter.as_mut().map(UsageRecordFilter::finish) {
                            Some(held) if !held.is_empty() => Bytes::from([held, terminal].concat()),
                            _ => terminal,
                        };
                        let phase = StreamState::Done;
                        return Some((Ok(out), Relay { phase, scan, meter, filter }));
                    }
                    // Clean upstream end: count the last record, send the held bytes, then drop the
                    // relay and the meter.
                    None => {
                        finish_scan(&mut scan, &mut meter, StreamEnd::Clean);
                        if let Some(usage) = meter.usage.as_mut() {
                            usage.finish(UsageOutcome::Succeeded, None);
                        }
                        let held = filter.as_mut().map(UsageRecordFilter::finish).filter(|held| !held.is_empty())?;
                        let phase = StreamState::Done;
                        return Some((Ok(held), Relay { phase, scan, meter, filter }));
                    }
                }
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::adapters::http::chat::TERMINAL_SSE_ERROR;
    use crate::adapters::http::chat::tests::make_reqwest_error;
    use crate::adapters::http::usage::UsageScanner;
    use crate::adapters::http::usage_filter::UsageRecordFilter;
    use crate::debug_guard::assert_no_debug;
    use crate::domain::usage::UsageSource;
    use crate::test_support::{MemorySink, usage_meter};

    /// A client that disconnects drops the stream before the upstream ends, so `finish_scan` never
    /// runs. The cache tokens of `message_start` then reach the counter only through `feed_scan`.
    #[tokio::test]
    async fn a_dropped_stream_records_the_cache_tokens_of_the_message_start() {
        use crate::adapters::http::anthropic_usage::AnthropicUsageScanner;
        use crate::adapters::http::chat::tests::{admit, sent_guard};
        use crate::adapters::http::messages::MESSAGES_TERMINAL_SSE_ERROR;
        use crate::test_support::{ScriptedStore, cache_series};
        use metrics_util::debugging::DebuggingRecorder;

        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        // The test runtime has one thread, so the stream runs on the thread of this recorder.
        let _recorder = metrics::set_default_local_recorder(&recorder);
        let store = ScriptedStore::new(admit);
        let mut guard = sent_guard(&store);
        guard.set_endpoint("messages");
        let start = Bytes::from_static(
            b"event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":5,\"cache_creation_input_tokens\":40,\"cache_read_input_tokens\":300,\"output_tokens\":1}}}\n\n",
        );
        // The upstream stays open after the first chunk.
        let upstream = futures::stream::iter(vec![Ok(start.clone())]).chain(futures::stream::pending()).boxed();
        let mut stream = Box::pin(terminal_sse_error_stream(
            upstream,
            RequestMeter { guard: Some(guard), usage: None },
            StreamUsage::Anthropic(AnthropicUsageScanner::new()),
            None,
            MESSAGES_TERMINAL_SSE_ERROR,
        ));
        assert_eq!(stream.next().await, Some(Ok(start)));
        drop(stream);
        let want = [(("messages".to_owned(), "read".to_owned()), 300), (("messages".to_owned(), "write".to_owned()), 40)];
        assert_eq!(cache_series(&snapshotter), want.into());
    }

    /// A stream with a final usage record.
    const USAGE_STREAM: &[u8] =
        b"data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":2,\"total_tokens\":12}}\n\ndata: [DONE]\n\n";
    /// One content record and no usage.
    const DELTA: &[u8] = b"data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\n";

    fn chat_relay(inner: UpstreamByteStream, meter: RequestMeter) -> impl Stream<Item = Result<Bytes, Infallible>> + Send + 'static {
        terminal_sse_error_stream(inner, meter, StreamUsage::Chat(UsageScanner::new()), None, TERMINAL_SSE_ERROR)
    }

    #[tokio::test]
    async fn a_clean_stream_gives_one_succeeded_record() {
        let sink = Arc::new(MemorySink::default());
        let inner = futures::stream::iter(vec![Ok(Bytes::from_static(USAGE_STREAM))]).boxed();
        let out: Vec<Bytes> = chat_relay(inner, usage_meter(&sink)).map(|r| r.expect("infallible")).collect().await;
        assert_eq!(out.concat(), USAGE_STREAM);
        let r = sink.only();
        assert_eq!((r.outcome, r.usage_source), (UsageOutcome::Succeeded, UsageSource::Reported));
        assert_eq!((r.tokens.input, r.tokens.output), (Some(10), Some(2)));
        assert!(r.first_byte_ms.is_some());
    }

    #[tokio::test]
    async fn a_failed_stream_gives_one_upstream_error_record() {
        let sink = Arc::new(MemorySink::default());
        let inner = futures::stream::iter(vec![Ok(Bytes::from_static(DELTA))])
            .chain(futures::stream::once(async { Err(make_reqwest_error().await.into()) }))
            .boxed();
        let _out: Vec<Bytes> = chat_relay(inner, usage_meter(&sink)).map(|r| r.expect("infallible")).collect().await;
        let r = sink.only();
        assert_eq!(
            (r.outcome, r.usage_source, r.tokens.input, r.tokens.output),
            (UsageOutcome::UpstreamError, UsageSource::Estimated, Some(12), Some(1))
        );
    }

    #[tokio::test]
    async fn a_dropped_stream_gives_one_cancelled_record_with_an_estimate() {
        let sink = Arc::new(MemorySink::default());
        let inner = futures::stream::iter(vec![Ok(Bytes::from_static(DELTA))]).chain(futures::stream::pending()).boxed();
        let mut relay = Box::pin(chat_relay(inner, usage_meter(&sink)));
        relay.next().await.expect("one chunk").expect("infallible");
        assert!(sink.records().is_empty(), "no record while the stream is open");
        drop(relay);
        let r = sink.only();
        assert_eq!((r.outcome, r.usage_source, r.tokens.output), (UsageOutcome::Cancelled, UsageSource::Estimated, Some(1)));
    }

    /// A vendor that sends a cumulative `usage` object in each chunk.
    const CUMULATIVE: &[u8] = b"data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":3,\"total_tokens\":13}}\n\n";
    const DONE: &[u8] = b"data: [DONE]\n\n";

    /// Usage before the end of the stream is not the final usage. A client that leaves then gets a
    /// `cancelled` record with an estimate, and a broken stream gives an estimate too.
    #[tokio::test]
    async fn a_cumulative_usage_is_not_final_before_the_end() {
        let sink = Arc::new(MemorySink::default());
        let inner = futures::stream::iter(vec![Ok(Bytes::from_static(CUMULATIVE))]).chain(futures::stream::pending()).boxed();
        let mut relay = Box::pin(chat_relay(inner, usage_meter(&sink)));
        relay.next().await.expect("one chunk").expect("infallible");
        drop(relay);
        let r = sink.only();
        assert_eq!((r.outcome, r.usage_source), (UsageOutcome::Cancelled, UsageSource::Estimated));
        assert_eq!((r.tokens.input, r.tokens.output), (Some(10), Some(3)), "the estimate uses the numbers of the vendor");

        let sink = Arc::new(MemorySink::default());
        let inner = futures::stream::iter(vec![Ok(Bytes::from_static(CUMULATIVE))])
            .chain(futures::stream::once(async { Err(make_reqwest_error().await.into()) }))
            .boxed();
        let _out: Vec<Bytes> = chat_relay(inner, usage_meter(&sink)).map(|r| r.expect("infallible")).collect().await;
        let r = sink.only();
        assert_eq!((r.outcome, r.usage_source), (UsageOutcome::UpstreamError, UsageSource::Estimated));
    }

    /// `[DONE]` makes the usage final, also when the client leaves before the end. So does a clean
    /// end with no `[DONE]`.
    #[tokio::test]
    async fn done_or_a_clean_end_makes_the_usage_final() {
        let sink = Arc::new(MemorySink::default());
        let chunks = vec![Ok(Bytes::from_static(CUMULATIVE)), Ok(Bytes::from_static(DONE))];
        let mut relay = Box::pin(chat_relay(futures::stream::iter(chunks).chain(futures::stream::pending()).boxed(), usage_meter(&sink)));
        for _ in 0..2 {
            relay.next().await.expect("a chunk").expect("infallible");
        }
        drop(relay);
        let r = sink.only();
        assert_eq!((r.outcome, r.usage_source), (UsageOutcome::Succeeded, UsageSource::Reported));

        let sink = Arc::new(MemorySink::default());
        let inner = futures::stream::iter(vec![Ok(Bytes::from_static(CUMULATIVE))]).boxed();
        let _out: Vec<Bytes> = chat_relay(inner, usage_meter(&sink)).map(|r| r.expect("infallible")).collect().await;
        let r = sink.only();
        assert_eq!((r.outcome, r.usage_source), (UsageOutcome::Succeeded, UsageSource::Reported));
    }

    /// The same rule for an Anthropic stream: a `message_delta` with no stop reason is not the last.
    #[tokio::test]
    async fn an_anthropic_delta_with_no_stop_reason_is_not_final() {
        use crate::adapters::http::anthropic_usage::AnthropicUsageScanner;
        use crate::adapters::http::messages::MESSAGES_TERMINAL_SSE_ERROR;

        const START: &str = "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":5,\"output_tokens\":1}}}\n\n";
        for (stop, outcome, source) in [
            ("null", UsageOutcome::Cancelled, UsageSource::Estimated),
            ("\"end_turn\"", UsageOutcome::Succeeded, UsageSource::Reported),
        ] {
            let sink = Arc::new(MemorySink::default());
            let chunk = format!("{START}data: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":{stop}}},\"usage\":{{\"output_tokens\":3}}}}\n\n");
            let inner = futures::stream::iter(vec![Ok(Bytes::from(chunk))]).chain(futures::stream::pending()).boxed();
            let scan = StreamUsage::Anthropic(AnthropicUsageScanner::new());
            let mut relay = Box::pin(terminal_sse_error_stream(inner, usage_meter(&sink), scan, None, MESSAGES_TERMINAL_SSE_ERROR));
            relay.next().await.expect("one chunk").expect("infallible");
            drop(relay);
            let r = sink.only();
            assert_eq!((r.outcome, r.usage_source, r.tokens.output), (outcome, source, Some(3)), "{stop}");
        }
    }

    /// A client can close after the end marker of the stream and before the relay reads the end of
    /// the vendor body. The client has the whole answer then, also with no usage of the vendor, and
    /// the tokens stay an estimate. A close before the marker is a cancel.
    #[tokio::test]
    async fn a_client_that_leaves_after_the_end_marker_is_succeeded() {
        use crate::adapters::http::anthropic_usage::AnthropicUsageScanner;
        use crate::adapters::http::responses_usage::ResponsesUsageScanner;

        const DELTA: &str = r#"data: {"choices":[{"delta":{"content":"a"}}]}"#;
        const START: &str = r#"data: {"type":"message_start","message":{"usage":{"input_tokens":5,"output_tokens":1}}}"#;
        const TEXT: &str = r#"data: {"type":"content_block_delta","index":0}"#;
        const OUTPUT: &str = r#"data: {"type":"response.output_text.delta","delta":"a"}"#;
        let chat: fn() -> StreamUsage = || StreamUsage::Chat(UsageScanner::new());
        let responses: fn() -> StreamUsage = || StreamUsage::Responses(ResponsesUsageScanner::new());
        let anthropic: fn() -> StreamUsage = || StreamUsage::Anthropic(AnthropicUsageScanner::new());
        let ended = |ty: &str| format!(r#"data: {{"type":"{ty}","response":{{}}}}"#);
        let (ok, left) = (UsageOutcome::Succeeded, UsageOutcome::Cancelled);
        let cases = vec![
            (chat, vec![DELTA.to_owned(), "data: [DONE]".to_owned()], ok, 1),
            (chat, vec![DELTA.to_owned()], left, 1),
            (anthropic, vec![START.to_owned(), TEXT.to_owned(), r#"data: {"type":"message_stop"}"#.to_owned()], ok, 2),
            (anthropic, vec![START.to_owned(), TEXT.to_owned()], left, 1),
            (responses, vec![OUTPUT.to_owned(), ended("response.completed")], ok, 2),
            (responses, vec![OUTPUT.to_owned(), ended("response.incomplete")], ok, 2),
            (responses, vec![OUTPUT.to_owned(), "data: [DONE]".to_owned()], ok, 1),
            (responses, vec![OUTPUT.to_owned()], left, 1),
        ];
        let mut wrong = Vec::new();
        for (scan, records, want, output) in cases {
            let sink = Arc::new(MemorySink::default());
            let chunk: String = records.iter().map(|r| format!("{r}\n\n")).collect();
            let inner = futures::stream::iter(vec![Ok(Bytes::from(chunk))]).chain(futures::stream::pending()).boxed();
            let mut relay = Box::pin(terminal_sse_error_stream(inner, usage_meter(&sink), scan(), None, TERMINAL_SSE_ERROR));
            relay.next().await.expect("one chunk").expect("infallible");
            drop(relay);
            let r = sink.only();
            if (r.outcome, r.usage_source, r.tokens.output) != (want, UsageSource::Estimated, Some(output)) {
                wrong.push((records, r.outcome, r.usage_source, r.tokens.output));
            }
        }
        assert!(wrong.is_empty(), "wrong record for {wrong:#?}");
    }

    /// A vendor can report its failure inside a stream that then closes cleanly.
    #[tokio::test]
    async fn a_failure_inside_the_stream_is_an_upstream_error() {
        use crate::adapters::http::anthropic_usage::AnthropicUsageScanner;
        use crate::adapters::http::responses_usage::ResponsesUsageScanner;

        const USAGE: &str = r#""usage":{"input_tokens":10,"output_tokens":2,"total_tokens":12}"#;
        let chat = || StreamUsage::Chat(UsageScanner::new());
        let responses = || StreamUsage::Responses(ResponsesUsageScanner::new());
        let anthropic = || StreamUsage::Anthropic(AnthropicUsageScanner::new());
        let terminal = |ty: &str| format!(r#"{{"type":"{ty}","error":null,"response":{{"error":null,{USAGE}}}}}"#);
        let error = r#"{"error":{"message":"busy"}}"#.to_owned();
        let (failed, fine) = (UsageOutcome::UpstreamError, UsageOutcome::Succeeded);
        let cases: Vec<(StreamUsage, String, UsageOutcome)> = vec![
            (chat(), error, failed),
            (chat(), r#"{"error":"busy"}"#.to_owned(), failed),
            (chat(), r#"{"choices":[{"delta":{},"finish_reason":"error"}],"error":{"code":502}}"#.to_owned(), failed),
            (chat(), r#"{"choices":[{"delta":{"content":"a"}}],"error":null}"#.to_owned(), fine),
            (chat(), r#"{"choices":[{"delta":{"content":"{\"error\":{}}"}}]}"#.to_owned(), fine),
            (responses(), terminal("response.failed"), failed),
            (responses(), r#"{"type":"error","code":"server_error","message":"busy"}"#.to_owned(), failed),
            (responses(), r#"{"type":"response.created","error":{"message":"busy"}}"#.to_owned(), failed),
            (responses(), r#"{"type":"response.created","error":"busy"}"#.to_owned(), failed),
            (responses(), r#"{"type":"response.created","error":""}"#.to_owned(), fine),
            // The vendor stopped at a limit that the caller set. The answer is a full answer.
            (responses(), terminal("response.incomplete"), fine),
            (responses(), terminal("response.completed"), fine),
            (anthropic(), r#"{"type":"error","error":{"type":"overloaded_error","message":"busy"}}"#.to_owned(), failed),
            (anthropic(), r#"{"type":"ping"}"#.to_owned(), fine),
        ];
        let mut wrong = Vec::new();
        for (scan, record, want) in cases {
            let sink = Arc::new(MemorySink::default());
            let inner = futures::stream::iter(vec![Ok(Bytes::from(format!("data: {record}\n\n")))]).boxed();
            let relay = terminal_sse_error_stream(inner, usage_meter(&sink), scan, None, TERMINAL_SSE_ERROR);
            let _out: Vec<Bytes> = relay.map(|r| r.expect("infallible")).collect().await;
            if sink.only().outcome != want {
                wrong.push(record);
            }
        }
        assert!(wrong.is_empty(), "wrong outcome for {wrong:#?}");
    }

    /// The failure counts from its record on: a client that then leaves does not change it.
    #[tokio::test]
    async fn a_client_that_leaves_after_the_failure_does_not_hide_it() {
        use crate::adapters::http::responses_usage::ResponsesUsageScanner;

        let sink = Arc::new(MemorySink::default());
        let record = Bytes::from_static(b"data: {\"type\":\"response.failed\",\"response\":{\"usage\":{\"input_tokens\":10,\"output_tokens\":2,\"total_tokens\":12}}}\n\n");
        let inner = futures::stream::iter(vec![Ok(record)]).chain(futures::stream::pending()).boxed();
        let scan = StreamUsage::Responses(ResponsesUsageScanner::new());
        let mut relay = Box::pin(terminal_sse_error_stream(inner, usage_meter(&sink), scan, None, TERMINAL_SSE_ERROR));
        relay.next().await.expect("one chunk").expect("infallible");
        drop(relay);
        let r = sink.only();
        assert_eq!((r.outcome, r.usage_source, r.tokens.output), (UsageOutcome::UpstreamError, UsageSource::Reported, Some(2)));
    }

    fn filtered_relay(inner: UpstreamByteStream, meter: RequestMeter) -> impl Stream<Item = Result<Bytes, Infallible>> + Send + 'static {
        terminal_sse_error_stream(inner, meter, StreamUsage::Chat(UsageScanner::new()), Some(UsageRecordFilter::new()), TERMINAL_SSE_ERROR)
    }

    /// The usage record of [`USAGE_STREAM`].
    const USAGE_ONLY: &str = "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":2,\"total_tokens\":12}}\n\n";

    // A generic bound, not an `impl` argument: `repo:http-extractor-envelope` reads parameter lists.
    async fn collect<S: Stream<Item = Result<Bytes, Infallible>>>(relay: S) -> Vec<Bytes> {
        relay.map(|r| r.expect("infallible")).collect().await
    }

    #[tokio::test]
    async fn a_filtered_stream_hides_the_usage_and_reports_it() {
        let sink = Arc::new(MemorySink::default());
        let inner = futures::stream::iter(vec![Ok(Bytes::from_static(USAGE_STREAM))]).boxed();
        let out = collect(filtered_relay(inner, usage_meter(&sink))).await;
        assert_eq!(out.concat(), [DELTA, DONE].concat());
        let r = sink.only();
        assert_eq!((r.outcome, r.usage_source), (UsageOutcome::Succeeded, UsageSource::Reported));
        assert_eq!((r.tokens.input, r.tokens.output), (Some(10), Some(2)));
        assert!(r.first_byte_ms.is_some());
    }

    #[tokio::test]
    async fn a_removed_chunk_is_not_an_empty_chunk() {
        let sink = Arc::new(MemorySink::default());
        let chunks = vec![Ok(Bytes::from_static(DELTA)), Ok(Bytes::from_static(USAGE_ONLY.as_bytes())), Ok(Bytes::from_static(DONE))];
        let out = collect(filtered_relay(futures::stream::iter(chunks).boxed(), usage_meter(&sink))).await;
        assert_eq!(out, [Bytes::from_static(DELTA), Bytes::from_static(DONE)]);
    }

    #[tokio::test]
    async fn held_bytes_go_out_before_the_terminal_frame() {
        let sink = Arc::new(MemorySink::default());
        let inner = futures::stream::iter(vec![Ok(Bytes::from_static(b"data: {\"cho"))])
            .chain(futures::stream::once(async { Err(make_reqwest_error().await.into()) }))
            .boxed();
        let out = collect(filtered_relay(inner, usage_meter(&sink))).await;
        assert_eq!(out.concat(), format!("data: {{\"cho{TERMINAL_SSE_ERROR}").into_bytes());
        assert!(out.iter().all(|c| !c.is_empty()));
        assert_eq!(sink.only().outcome, UsageOutcome::UpstreamError);
    }

    #[tokio::test]
    async fn held_bytes_go_out_at_a_clean_end() {
        let sink = Arc::new(MemorySink::default());
        let inner = futures::stream::iter(vec![Ok(Bytes::from_static(b"data: {\"cho"))]).boxed();
        let out = collect(filtered_relay(inner, usage_meter(&sink))).await;
        assert_eq!(out.concat(), b"data: {\"cho");
        assert!(out.iter().all(|c| !c.is_empty()));
        assert_eq!(sink.only().outcome, UsageOutcome::Succeeded);
    }

    #[tokio::test]
    async fn a_client_that_leaves_a_filtered_stream_is_cancelled() {
        let sink = Arc::new(MemorySink::default());
        let inner = futures::stream::iter(vec![Ok(Bytes::from_static(DELTA))]).chain(futures::stream::pending()).boxed();
        let mut relay = Box::pin(filtered_relay(inner, usage_meter(&sink)));
        relay.next().await.expect("one chunk").expect("infallible");
        drop(relay);
        let r = sink.only();
        assert_eq!((r.outcome, r.usage_source), (UsageOutcome::Cancelled, UsageSource::Estimated));
    }

    #[tokio::test]
    async fn a_filtered_stream_charges_the_reported_total() {
        use crate::adapters::http::chat::tests::{admit, sent_guard};
        use crate::test_support::ScriptedStore;

        let store = ScriptedStore::new(admit);
        let meter = RequestMeter {
            guard: Some(sent_guard(&store)),
            usage: None,
        };
        let inner = futures::stream::iter(vec![Ok(Bytes::from_static(USAGE_STREAM))]).boxed();
        collect(filtered_relay(inner, meter)).await;
        assert_eq!(store.charges(), vec![12]);
    }

    #[test]
    fn no_meter_reads_nothing() {
        let mut scan = StreamUsage::Chat(UsageScanner::new());
        let mut meter = RequestMeter { guard: None, usage: None };
        feed_scan(&mut scan, &mut meter, USAGE_STREAM);
        finish_scan(&mut scan, &mut meter, StreamEnd::Clean);
        assert_eq!((scan.completion_records(), scan.reported_total(), scan.token_counts()), (0, None, None));
    }

    // Holds raw content: a Debug must redact it (SMA-760).
    assert_no_debug!(Relay);
}
