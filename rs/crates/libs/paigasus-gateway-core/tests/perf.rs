// SPDX-License-Identifier: Apache-2.0
//! T-perf (spec § 8.3): 1 MiB of text-only stream, interception on, against a plain copy (off).
//! "off" here is a per-chunk copy baseline; the real off path does no copy at all, so the ratio
//! overstates the cost of interception. The absolute on-time and MiB/s are the numbers to read.
//! `#[ignore]`: it measures, it does not gate. Three probes, one per format:
//! `one_mib_of_text` (chat), `one_mib_of_anthropic_text` and `one_mib_of_responses_text`.
//! Each prints a cold line (one pass, off against on) and a warm line (3 warm-up passes, then
//! 15 timed passes: median, min and max in ms/MiB). Run them and record the numbers in the PR:
//! `cargo nextest run --release --locked -p paigasus-gateway-core --test perf --run-ignored only --no-capture`

use std::time::Instant;

use bytes::Bytes;
use paigasus_gateway_core::{Action, Format, Interceptor, Limits};

const MIB: usize = 1 << 20;

/// Hands the bytes of every `Action::Emit` to `on_emit`. Panics on an `Action::Count`.
fn drain(name: &str, actions: Vec<Action>, mut on_emit: impl FnMut(&[u8])) {
    for a in actions {
        match a {
            Action::Emit(b) => on_emit(&b),
            other @ Action::Count(_) => {
                panic!("{name}: a text-only body produced {other:?}")
            }
            _ => {}
        }
    }
}

/// One untimed pass: push every chunk, then finish. Returns the emitted bytes, concatenated.
fn collect_output(format: Format, name: &str, chunks: &[&[u8]]) -> Vec<u8> {
    let now = Instant::now();
    let mut i = Interceptor::new(format, Limits::defaults(), Bytes::new(), now);
    let mut out = Vec::new();
    for c in chunks {
        drain(name, i.push(c, now), |b| out.extend_from_slice(b));
    }
    drain(name, i.finish(now), |b| out.extend_from_slice(b));
    out
}

/// One pass: push every chunk, then finish. Returns the emitted byte count and the push time.
fn pass(format: Format, name: &str, chunks: &[&[u8]]) -> (usize, std::time::Duration) {
    let now = Instant::now();
    let mut i = Interceptor::new(format, Limits::defaults(), Bytes::new(), now);
    let mut emitted = 0usize;
    let mut count = |actions: Vec<Action>| drain(name, actions, |b| emitted += b.len());
    let t = Instant::now();
    for c in chunks {
        count(i.push(c, now));
    }
    let elapsed = t.elapsed();
    count(i.finish(now));
    (emitted, elapsed)
}

fn measure(format: Format, name: &str, body: &str) {
    let chunks: Vec<&[u8]> = body.as_bytes().chunks(4096).collect();

    let t = Instant::now();
    let mut copied = 0usize;
    for c in &chunks {
        copied += Bytes::copy_from_slice(c).len();
    }
    let off = t.elapsed();
    assert_eq!(copied, body.len());

    let (emitted, on) = pass(format, name, &chunks);
    assert_eq!(emitted, body.len(), "{name}: the output is not the input");
    let mib_s = (body.len() as f64 / MIB as f64) / on.as_secs_f64().max(1e-9);
    println!(
        "T-perf {name}: {} records, {} bytes; off {:?}, on {:?} ({mib_s:.1} MiB/s), ratio {:.1}x",
        body.matches("\n\n").count(),
        body.len(),
        off,
        on,
        on.as_secs_f64() / off.as_secs_f64().max(1e-9)
    );

    let out = collect_output(format, name, &chunks);
    assert_eq!(out, body.as_bytes(), "{name}: the output bytes differ from the input");

    for _ in 0..3 {
        pass(format, name, &chunks);
    }
    let mut ms: Vec<f64> = (0..15)
        .map(|_| {
            let (emitted, d) = pass(format, name, &chunks);
            assert_eq!(emitted, body.len(), "{name}: the output is not the input");
            d.as_secs_f64() * 1000.0 / (body.len() as f64 / MIB as f64)
        })
        .collect();
    ms.sort_by(|a, b| a.total_cmp(b));
    println!("T-perf {name} warm: median {:.3} ms/MiB, min {:.3}, max {:.3} (15 passes)", ms[7], ms[0], ms[14]);
}

fn sse(event: &str, data: &str) -> String {
    format!("event: {event}\ndata: {data}\n\n")
}

#[test]
#[ignore = "a measurement, not a gate"]
fn one_mib_of_text() {
    let rec =
        "data: {\"id\":\"c\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"lorem ipsum dolor \"},\"finish_reason\":null}]}\n\n";
    let n = MIB / rec.len();
    let body = rec.repeat(n);
    measure(Format::OpenAiChat, "chat", &body);
}

#[test]
#[ignore = "a measurement, not a gate"]
fn one_mib_of_anthropic_text() {
    let mut body = String::new();
    body += &sse(
        "message_start",
        r#"{"type":"message_start","message":{"id":"msg_fx","type":"message","role":"assistant","content":[],"model":"claude-x","stop_reason":null,"usage":{"input_tokens":1,"output_tokens":1}}}"#,
    );
    body += &sse("content_block_start", r#"{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#);
    let delta = sse(
        "content_block_delta",
        r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"lorem ipsum dolor "}}"#,
    );
    while body.len() < MIB {
        body += &delta;
    }
    body += &sse("content_block_stop", r#"{"type":"content_block_stop","index":0}"#);
    body += &sse(
        "message_delta",
        r#"{"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":7}}"#,
    );
    body += &sse("message_stop", r#"{"type":"message_stop"}"#);
    measure(Format::AnthropicMessages, "anthropic", &body);
}

#[test]
#[ignore = "a measurement, not a gate"]
fn one_mib_of_responses_text() {
    let mut body = String::new();
    body += &sse(
        "response.created",
        r#"{"type":"response.created","response":{"id":"resp_1","object":"response","status":"in_progress","output":[]}}"#,
    );
    body += &sse(
        "response.output_item.added",
        r#"{"type":"response.output_item.added","item":{"type":"message","id":"msg_0","status":"in_progress","content":[],"role":"assistant"},"output_index":0}"#,
    );
    body += &sse(
        "response.content_part.added",
        r#"{"type":"response.content_part.added","content_index":0,"part":{"type":"output_text","annotations":[],"logprobs":[],"text":""},"item_id":"msg_0","output_index":0}"#,
    );
    let delta = sse(
        "response.output_text.delta",
        r#"{"type":"response.output_text.delta","content_index":0,"delta":"lorem ipsum dolor ","logprobs":[],"item_id":"msg_0","output_index":0,"obfuscation":"ob"}"#,
    );
    while body.len() < MIB {
        body += &delta;
    }
    body += &sse(
        "response.output_text.done",
        r#"{"type":"response.output_text.done","content_index":0,"logprobs":[],"text":"lorem","item_id":"msg_0","output_index":0}"#,
    );
    body += &sse(
        "response.content_part.done",
        r#"{"type":"response.content_part.done","content_index":0,"part":{"type":"output_text","annotations":[],"logprobs":[],"text":"lorem"},"item_id":"msg_0","output_index":0}"#,
    );
    body += &sse(
        "response.output_item.done",
        r#"{"type":"response.output_item.done","item":{"type":"message","id":"msg_0","status":"completed","content":[{"type":"output_text","annotations":[],"logprobs":[],"text":"lorem"}],"role":"assistant"},"output_index":0}"#,
    );
    body += &sse(
        "response.completed",
        r#"{"type":"response.completed","response":{"id":"resp_1","object":"response","status":"completed","output":[{"type":"message","id":"msg_0","status":"completed","content":[{"type":"output_text","annotations":[],"logprobs":[],"text":"lorem"}],"role":"assistant"}],"usage":{"input_tokens":3,"output_tokens":5,"total_tokens":8}}}"#,
    );
    measure(Format::OpenAiResponses, "responses", &body);
}
