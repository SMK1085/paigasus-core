// SPDX-License-Identifier: Apache-2.0

//! The answer edit of the model setting `ask_stream_usage` (SMA-1155): remove the usage record
//! that the gateway asked for from a chat stream. `UsageScanner` reads each chunk before the
//! filter. The filter closes a record at the same byte as the scanner does.

use axum::body::Bytes;
use serde_json::Value;

use super::usage::{MAX_RECORD_BYTES, has_usage_object, is_error_record};

/// Removes the usage record that the gateway asked for. It holds the bytes of one incomplete
/// record, at most [`MAX_RECORD_BYTES`] with its line ends. A larger record passes unchanged.
/// It has no `Debug`: it holds answer text.
#[derive(Default)]
pub(crate) struct UsageRecordFilter {
    /// The bytes of the current record.
    held: Vec<u8>,
    /// The content bytes of the current line.
    line_len: usize,
    /// The last byte was CR: an LF right after it belongs to the same terminator.
    after_cr: bool,
    /// The last byte closed a record.
    between: bool,
    /// The last closed record was removed.
    removed: bool,
    /// The current record passed the bound: its bytes go out at once.
    over: bool,
}

impl UsageRecordFilter {
    // The pipeline is the caller, in the next commit.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// The bytes that can go to the client now. Empty: nothing yet.
    pub(crate) fn push(&mut self, chunk: &[u8]) -> Bytes {
        let mut out = Vec::new();
        for &byte in chunk {
            let lf_of_crlf = std::mem::replace(&mut self.after_cr, false) && byte == b'\n';
            if lf_of_crlf && self.between {
                if !self.removed {
                    out.push(byte);
                }
                continue;
            }
            self.between = false;
            self.hold(byte, &mut out);
            match byte {
                _ if lf_of_crlf => {}
                b'\n' | b'\r' => {
                    if self.line_len == 0 {
                        self.end_record(&mut out);
                    }
                    self.line_len = 0;
                    self.after_cr = byte == b'\r';
                }
                _ => self.line_len = self.line_len.saturating_add(1),
            }
        }
        Bytes::from(out)
    }

    /// The upstream ended or failed. The held bytes, or nothing when they are a usage record with
    /// no blank line: the scanner reads such a record, and the terminal frame closes it for the
    /// client.
    pub(crate) fn finish(&mut self) -> Bytes {
        let held = std::mem::take(&mut self.held);
        if !self.over && is_usage_record(&held) {
            return Bytes::new();
        }
        Bytes::from(held)
    }

    fn hold(&mut self, byte: u8, out: &mut Vec<u8>) {
        if self.over {
            out.push(byte);
            return;
        }
        self.held.push(byte);
        if self.held.len() > MAX_RECORD_BYTES {
            out.append(&mut self.held);
            self.over = true;
        }
    }

    fn end_record(&mut self, out: &mut Vec<u8>) {
        self.removed = !self.over && is_usage_record(&self.held);
        if !self.removed {
            out.extend_from_slice(&self.held);
        }
        self.held.clear();
        self.over = false;
        self.between = true;
    }
}

/// Whether the record is the usage record: its `data` holds empty `choices`, a `usage` object and
/// no error. The cheap test runs before the parse, so that a normal record is not parsed.
fn is_usage_record(record: &[u8]) -> bool {
    let mut data = Vec::new();
    // A CRLF gives one empty part here, which holds no data.
    for line in record.split(|&b| b == b'\n' || b == b'\r') {
        if let Some(value) = line.strip_prefix(b"data:") {
            if !data.is_empty() {
                data.push(b'\n');
            }
            data.extend_from_slice(value.strip_prefix(b" ").unwrap_or(value));
        }
    }
    if !has_usage_object(&data) {
        return false;
    }
    serde_json::from_slice::<Value>(&data)
        .is_ok_and(|value| value.get("choices").and_then(Value::as_array).is_some_and(Vec::is_empty) && value.get("usage").is_some_and(Value::is_object) && !is_error_record(&value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::http::usage::UsageScanner;
    use crate::debug_guard::assert_no_debug;

    const CONTENT: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}],\"usage\":null}\n\n";
    const USAGE: &str = "data: {\"choices\":[],\"usage\":{\"total_tokens\":12}}\n\n";
    const DONE: &str = "data: [DONE]\n\n";

    /// The output of the filter for `chunks`, with the end of the stream.
    fn filtered(chunks: &[&[u8]]) -> Vec<u8> {
        let mut filter = UsageRecordFilter::new();
        let mut out = Vec::new();
        for chunk in chunks {
            out.extend_from_slice(&filter.push(chunk));
        }
        out.extend_from_slice(&filter.finish());
        out
    }

    fn text(input: &str) -> String {
        String::from_utf8(filtered(&[input.as_bytes()])).expect("utf-8")
    }

    #[test]
    fn the_usage_record_is_removed_and_the_rest_stays() {
        assert_eq!(text(&format!("{CONTENT}{USAGE}{DONE}")), format!("{CONTENT}{DONE}"));
        // All lines of the record go.
        let framed = format!("event: x\nid: 1\n: note\n{USAGE}");
        assert_eq!(text(&format!("{CONTENT}{framed}{DONE}")), format!("{CONTENT}{DONE}"));
        // A data value of two lines is one record.
        let two = "data: {\"choices\":[],\ndata:\"usage\":{\"total_tokens\":12}}\n\n";
        assert_eq!(text(&format!("{two}{DONE}")), DONE);
    }

    #[test]
    fn these_records_pass() {
        for data in [
            // Some servers put the usage into the last record with choices.
            r#"{"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{"total_tokens":12}}"#,
            r#"{"choices":[]}"#,
            r#"{"choices":[],"usage":null}"#,
            r#"{"usage":{"total_tokens":12}}"#,
            r#"{"choices":null,"usage":{"total_tokens":12}}"#,
            r#"{"choices":[],"usage":{"total_tokens":12},"error":{"message":"x"}}"#,
            r#"{"choices":[],"meta":{"usage":{"total_tokens":12}}}"#,
            "[DONE]",
            r#"{"choices":[],"usage":{"#,
        ] {
            let record = format!("data: {data}\n\n");
            assert_eq!(text(&record), record, "{data}");
        }
        assert_eq!(text(": keep-alive\n\n\n\n"), ": keep-alive\n\n\n\n");
    }

    #[test]
    fn every_split_and_every_line_end_gives_the_same_bytes() {
        let commented = "data: {\"choices\":[],\"usage\":{\"total_tokens\":12}}\n: note\n\n";
        for usage in [USAGE, commented] {
            for end in ["\n", "\r", "\r\n"] {
                let input = format!("{CONTENT}{usage}{DONE}").replace('\n', end);
                let want = format!("{CONTENT}{DONE}").replace('\n', end).into_bytes();
                let bytes = input.as_bytes();
                for at in 0..=bytes.len() {
                    assert_eq!(filtered(&[&bytes[..at], &bytes[at..]]), want, "{end:?} at {at}");
                }
                let single: Vec<&[u8]> = bytes.chunks(1).collect();
                assert_eq!(filtered(&single), want, "{end:?} byte by byte");
            }
        }
    }

    /// The LF of a CRLF goes with its record: it goes out at once, or it is removed, also when it
    /// arrives in a later chunk.
    #[test]
    fn the_lf_after_a_record_has_the_fate_of_the_record() {
        let mut filter = UsageRecordFilter::new();
        assert_eq!(filter.push(b"data: a\r\n\r"), "data: a\r\n\r");
        assert_eq!(filter.push(b"\n"), "\n");
        assert_eq!(filter.push(b"data: {\"choices\":[],\"usage\":{}}\r\n\r"), "");
        assert_eq!(filter.push(b"\n"), "");
        assert_eq!(filter.push(b"data: b\r\r"), "data: b\r\r");
    }

    #[test]
    fn a_record_over_the_bound_passes() {
        let big = format!("data: {{\"choices\":[],\"usage\":{{\"total_tokens\":12}},\"x\":\"{}\"}}\n\n", "a".repeat(70_000));
        assert_eq!(text(&format!("{big}{USAGE}{DONE}")), format!("{big}{DONE}"));
    }

    #[test]
    fn the_filter_holds_at_most_the_bound() {
        let mut filter = UsageRecordFilter::new();
        let held = vec![b'a'; MAX_RECORD_BYTES];
        assert_eq!(filter.push(&held), "");
        assert_eq!(filter.push(b"b").len(), MAX_RECORD_BYTES + 1);
        assert_eq!(filter.push(b"c"), "c");
    }

    #[test]
    fn the_end_gives_the_held_bytes() {
        let mut filter = UsageRecordFilter::new();
        assert_eq!(filter.push(b"data: {\"cho"), "");
        assert_eq!(filter.finish(), "data: {\"cho");
        assert_eq!(filter.finish(), "");
    }

    #[test]
    fn the_end_removes_an_unterminated_usage_record() {
        for unterminated in [USAGE.trim_end().to_owned(), format!("{}\n", USAGE.trim_end())] {
            assert_eq!(text(&format!("{CONTENT}{unterminated}")), CONTENT, "{unterminated:?}");
        }
    }

    /// The parts of a recording, each with its blank line.
    fn parts(stream: &str) -> impl Iterator<Item = &str> {
        stream.split_inclusive("\n\n")
    }

    fn is_usage_part(part: &str) -> bool {
        let data: Vec<&str> = part.lines().filter_map(|l| l.strip_prefix("data: ")).collect();
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&data.join("\n")) else { return false };
        value["choices"].as_array().is_some_and(Vec::is_empty) && value["usage"].is_object()
    }

    #[test]
    fn every_recording_loses_only_its_usage_record() {
        let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../libs/paigasus-gateway-core/tests/fixtures/openai");
        let mut read = 0;
        for dir in ["recorded", "upstreams/vllm", "upstreams/ollama"] {
            for entry in std::fs::read_dir(base.join(dir)).expect("a fixture directory") {
                let path = entry.expect("an entry").path();
                if path.extension().is_none_or(|e| e != "sse") {
                    continue;
                }
                read += 1;
                let stream = std::fs::read_to_string(&path).expect("a recording");
                assert!(!stream.contains('\r'), "the split of this test expects LF: {path:?}");
                let want: String = parts(&stream).filter(|p| !is_usage_part(p)).collect();
                let dropped = parts(&stream).filter(|p| is_usage_part(p)).count();
                let no_usage = path.to_string_lossy().contains("auto-think-nousage");
                assert_eq!(dropped, usize::from(!no_usage), "{path:?}");
                for size in [1, 7, 4096] {
                    let chunks: Vec<&[u8]> = stream.as_bytes().chunks(size).collect();
                    assert!(filtered(&chunks) == want.as_bytes(), "{path:?} in chunks of {size}");
                }
                let mut scanner = UsageScanner::new();
                scanner.feed(stream.as_bytes());
                scanner.finish();
                assert_eq!(scanner.reported_total().is_some(), !no_usage, "{path:?}");
            }
        }
        assert!(read >= 30, "only {read} recordings");
    }

    // Holds answer text: a Debug would show it (SMA-760).
    assert_no_debug!(UsageRecordFilter);
}
