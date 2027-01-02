// SPDX-License-Identifier: Apache-2.0

//! The OpenAI wire readers for the charge (SMA-677 D14, § 4.6): the request estimate, the
//! non-stream completion estimate, and `UsageScanner`, which reads a COPY of a forwarded SSE
//! stream. None of them changes a byte that reaches the client (A5). The one exception to A5 is
//! the model setting `ask_stream_usage` (SMA-1155): `ask_usage` edits the request, and
//! `usage_filter` removes the usage record after these readers read it.

use metrics::counter;
use paigasus_observability::names;
use serde_json::Value;

use super::anthropic_usage::AnthropicUsageScanner;
use super::responses_usage::ResponsesUsageScanner;
use crate::application::charge_guard::CacheTokens;
use crate::domain::usage::TokenCounts;

/// § 4.6: the bound on one partial SSE record. A larger record is skipped, not buffered, and
/// still counts as one record. The same bound as the console parser (`chat-stream.ts`).
pub const MAX_RECORD_BYTES: usize = 64 * 1024;
/// D14: the fallback request estimate is capped.
pub(crate) const FALLBACK_REQUEST_CAP: u64 = 32_768;
/// D14: an image, audio or other non-text part counts OpenAI's low-detail image cost.
pub(crate) const NON_TEXT_PART_TOKENS: u64 = 85;

pub(crate) fn bytes_to_tokens(bytes: usize) -> u64 {
    u64::try_from(bytes).unwrap_or(u64::MAX).div_ceil(4)
}

/// D14: `ceil(text_bytes / 4)` over every string `content` and every `text` part, plus 85 per
/// non-text part. A `null` or absent `content` counts 0. Any other shape falls back to
/// `ceil(body_len / 4)`, capped at 32768.
pub fn request_tokens_estimate(messages: &[Value], body_len: usize) -> u64 {
    let fallback = bytes_to_tokens(body_len).min(FALLBACK_REQUEST_CAP);
    let mut text_bytes = 0usize;
    let mut other_parts = 0u64;
    for message in messages {
        let Some(message) = message.as_object() else { return fallback };
        match message.get("content") {
            None | Some(Value::Null) => {}
            Some(Value::String(text)) => text_bytes = text_bytes.saturating_add(text.len()),
            Some(Value::Array(parts)) => {
                for part in parts {
                    match (part.get("type").and_then(Value::as_str), part.get("text").and_then(Value::as_str)) {
                        (Some("text"), Some(text)) => text_bytes = text_bytes.saturating_add(text.len()),
                        (Some(_), _) => other_parts = other_parts.saturating_add(1),
                        (None, _) => return fallback,
                    }
                }
            }
            Some(_) => return fallback,
        }
    }
    bytes_to_tokens(text_bytes).saturating_add(other_parts.saturating_mul(NON_TEXT_PART_TOKENS))
}

/// What a non-stream `2xx` body says about its tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyUsage {
    /// `usage.total_tokens`.
    Reported(u64),
    /// D14: `ceil(len / 4)` of every `choices[].message.content` and tool-call `arguments`.
    Completion(u64),
}

pub fn non_stream_usage(body: &[u8]) -> BodyUsage {
    let Ok(value) = serde_json::from_slice::<Value>(body) else {
        return BodyUsage::Completion(0);
    };
    if let Some(total) = value.pointer("/usage/total_tokens").and_then(Value::as_u64) {
        return BodyUsage::Reported(total);
    }
    let mut bytes = 0usize;
    for choice in value.get("choices").and_then(Value::as_array).into_iter().flatten() {
        if let Some(content) = choice.pointer("/message/content").and_then(Value::as_str) {
            bytes = bytes.saturating_add(content.len());
        }
        for call in choice.pointer("/message/tool_calls").and_then(Value::as_array).into_iter().flatten() {
            if let Some(arguments) = call.pointer("/function/arguments").and_then(Value::as_str) {
                bytes = bytes.saturating_add(arguments.len());
            }
        }
    }
    BodyUsage::Completion(bytes_to_tokens(bytes))
}

/// The four numbers of a chat usage object, when it holds `total_tokens`: the same test that makes
/// [`non_stream_usage`] say `Reported` (SMA-1122).
fn chat_tokens(value: &Value) -> Option<TokenCounts> {
    value.pointer("/usage/total_tokens").and_then(Value::as_u64)?;
    let number = |pointer| value.pointer(pointer).and_then(Value::as_u64);
    Some(TokenCounts::from_openai(number("/usage/prompt_tokens"), number("/usage/completion_tokens"), chat_cache_read(value)))
}

/// What the usage record reads from a non-stream `2xx` body, with one parse (SMA-1122).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct BodyRecord {
    /// The token split, or `None` when the body holds no final usage.
    pub tokens: Option<TokenCounts>,
    /// The vendor reported a failure in the body, by the rules of its stream reader.
    pub failed: bool,
}

/// The usage record of a non-stream chat `2xx` body.
pub fn non_stream_tokens(body: &[u8]) -> BodyRecord {
    let Ok(value) = serde_json::from_slice::<Value>(body) else {
        return BodyRecord::default();
    };
    BodyRecord {
        tokens: chat_tokens(&value),
        failed: is_error_record(&value),
    }
}

/// Every `(route, kind)` of `gateway_cache_tokens_total`. The OpenAI routes report only `read`.
pub const CACHE_SERIES: [(&str, &str); 4] = [("chat_completions", "read"), ("responses", "read"), ("messages", "read"), ("messages", "write")];

/// Register every cache series at zero, so that `increase()` sees the first event. Call it where
/// the charge guard exists: the readers run only with `[limits]`.
pub fn prime_cache_metrics() {
    for (route, kind) in CACHE_SERIES {
        counter!(names::GATEWAY_CACHE_TOKENS_TOTAL, "route" => route, "kind" => kind).increment(0);
    }
}

/// `prompt_tokens_details.cached_tokens` of a chat usage object. The judge adapter reads the same
/// field (SMA-1171).
pub(crate) fn cached_prompt_tokens(usage: &Value) -> Option<u64> {
    usage.pointer("/prompt_tokens_details/cached_tokens").and_then(Value::as_u64)
}

/// The cached prompt tokens of a chat body or stream record.
fn chat_cache_read(value: &Value) -> Option<u64> {
    value.get("usage").and_then(cached_prompt_tokens)
}

/// What a non-stream chat `2xx` body says about cached tokens. Only `read` exists on this route.
pub fn non_stream_cache(body: &[u8]) -> CacheTokens {
    let read = serde_json::from_slice::<Value>(body).ok().as_ref().and_then(chat_cache_read);
    CacheTokens { read, write: None }
}

/// How the upstream stream ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamEnd {
    /// The upstream closed the stream.
    Clean,
    /// The read of the stream failed.
    Broken,
}

/// The stream reader for one endpoint (SMA-769).
#[derive(Debug)]
pub enum StreamUsage {
    Chat(UsageScanner),
    /// § 8.2: the Responses reader, with no record size limit.
    Responses(ResponsesUsageScanner),
    /// SMA-750 § 7.2: the Anthropic Messages reader.
    Anthropic(AnthropicUsageScanner),
}

impl StreamUsage {
    pub fn feed(&mut self, chunk: &[u8]) {
        match self {
            StreamUsage::Chat(s) => s.feed(chunk),
            StreamUsage::Responses(s) => s.feed(chunk),
            StreamUsage::Anthropic(s) => s.feed(chunk),
        }
    }

    /// The upstream stream ended (`end`). It closes the last record. After a clean end, the last
    /// usage seen is the final usage.
    pub fn finish(&mut self, end: StreamEnd) {
        let clean = end == StreamEnd::Clean;
        match self {
            StreamUsage::Chat(s) => {
                s.finish();
                s.complete |= clean;
            }
            // Only a terminal event holds usage, so the end of the stream says nothing more.
            StreamUsage::Responses(s) => s.finish(),
            StreamUsage::Anthropic(s) => {
                s.finish();
                if clean {
                    s.mark_complete();
                }
            }
        }
    }

    pub fn completion_records(&self) -> u64 {
        match self {
            StreamUsage::Chat(s) => s.completion_records(),
            StreamUsage::Responses(s) => s.completion_records(),
            StreamUsage::Anthropic(s) => s.completion_records(),
        }
    }

    pub fn reported_total(&self) -> Option<u64> {
        match self {
            StreamUsage::Chat(s) => s.reported_total(),
            StreamUsage::Responses(s) => s.reported_total(),
            StreamUsage::Anthropic(s) => s.reported_total(),
        }
    }

    /// The token split so far (SMA-1122).
    pub fn token_counts(&self) -> Option<TokenCounts> {
        match self {
            StreamUsage::Chat(s) => s.token_counts(),
            StreamUsage::Responses(s) => s.token_counts(),
            StreamUsage::Anthropic(s) => s.token_counts(),
        }
    }

    /// The numbers of [`token_counts`](Self::token_counts) are the final usage of the vendor. A
    /// vendor can send a cumulative usage in each record, so usage alone does not make it final.
    pub fn is_final(&self) -> bool {
        match self {
            StreamUsage::Chat(s) => s.is_final(),
            // Only a terminal event gives these numbers.
            StreamUsage::Responses(s) => s.token_counts().is_some(),
            StreamUsage::Anthropic(s) => s.is_final(),
        }
    }

    /// The end marker of the stream arrived, so the answer is whole, with or without usage
    /// (SMA-1122): `[DONE]` for a chat stream; a terminal record or `[DONE]` for Responses;
    /// `message_stop`, or a `message_delta` with a stop reason, for Anthropic.
    pub fn ended(&self) -> bool {
        match self {
            StreamUsage::Chat(s) => s.ended(),
            StreamUsage::Responses(s) => s.ended(),
            StreamUsage::Anthropic(s) => s.ended(),
        }
    }

    /// The vendor reported a failure inside the stream (SMA-1122). A `response.incomplete` is not
    /// one: the vendor stopped at a limit, as with the finish reason `length` of a chat answer.
    pub fn failed(&self) -> bool {
        match self {
            StreamUsage::Chat(s) => s.failed,
            StreamUsage::Responses(s) => s.failed(),
            StreamUsage::Anthropic(s) => s.failed(),
        }
    }

    /// The cached tokens that the stream reported so far.
    pub fn cache_tokens(&self) -> CacheTokens {
        match self {
            StreamUsage::Chat(s) => s.cache_tokens(),
            StreamUsage::Responses(s) => s.cache_tokens(),
            StreamUsage::Anthropic(s) => s.cache_tokens(),
        }
    }
}

/// Reads a copy of a forwarded SSE stream (§ 4.6). Every complete `data:` record that is not
/// `[DONE]` and holds no usage object adds one to the completion estimate (an OpenAI chunk
/// usually carries one token). A record that holds `"usage":{` is parsed, and the last
/// `usage.total_tokens` seen wins. A blank line completes a record. At the end of the stream,
/// `finish()` also completes the last record (SMA-730).
#[derive(Default)]
pub struct UsageScanner {
    /// The current partial line, bounded by `MAX_RECORD_BYTES`.
    line: Vec<u8>,
    /// Bytes of the current line, also when they were not buffered.
    line_len: usize,
    /// The last byte was CR: an LF right after it belongs to the same terminator.
    after_cr: bool,
    /// The current record's `data` value (lines joined with LF), bounded.
    data: Vec<u8>,
    has_data: bool,
    record_bytes: usize,
    oversized: bool,
    records: u64,
    reported: Option<u64>,
    /// `usage.prompt_tokens_details.cached_tokens` of the last usage record that has it.
    cache_read: Option<u64>,
    /// The token split of the last usage record with a total (SMA-1122). Numbers only.
    tokens: Option<TokenCounts>,
    /// `[DONE]` arrived, or the stream ended cleanly: no later usage record can follow.
    complete: bool,
    /// A record with a top-level `error` arrived.
    failed: bool,
}

/// SMA-760: shows the lengths and the counters, never `line` or `data` (the buffered stream bytes).
impl std::fmt::Debug for UsageScanner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            line: _,
            line_len,
            after_cr,
            data,
            has_data,
            record_bytes,
            oversized,
            records,
            reported,
            cache_read: _,
            tokens: _,
            complete: _,
            failed: _,
        } = self;
        f.debug_struct("UsageScanner")
            .field("line_len", line_len)
            .field("after_cr", after_cr)
            .field("data_len", &data.len())
            .field("has_data", has_data)
            .field("record_bytes", record_bytes)
            .field("oversized", oversized)
            .field("records", records)
            .field("reported", reported)
            .finish_non_exhaustive()
    }
}

impl UsageScanner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn feed(&mut self, chunk: &[u8]) {
        for &byte in chunk {
            if self.after_cr {
                self.after_cr = false;
                if byte == b'\n' {
                    continue;
                }
            }
            match byte {
                b'\n' => self.end_line(),
                b'\r' => {
                    self.end_line();
                    self.after_cr = true;
                }
                _ => {
                    self.line_len = self.line_len.saturating_add(1);
                    self.record_bytes = self.record_bytes.saturating_add(1);
                    if self.record_bytes > MAX_RECORD_BYTES {
                        self.oversized = true;
                        self.line.clear();
                        self.data.clear();
                    } else {
                        self.line.push(byte);
                    }
                }
            }
        }
    }

    /// The upstream stream ended, or failed. Close a pending line and a pending record, as a
    /// blank line does (SMA-730). A second call does nothing.
    pub fn finish(&mut self) {
        self.feed(b"\n\n");
    }

    pub fn completion_records(&self) -> u64 {
        self.records
    }

    pub fn reported_total(&self) -> Option<u64> {
        self.reported
    }

    /// The cached tokens of the last usage record. A record without them keeps the earlier value.
    pub fn cache_tokens(&self) -> CacheTokens {
        CacheTokens { read: self.cache_read, write: None }
    }

    /// `[DONE]` arrived, or the stream ended cleanly.
    pub(super) fn ended(&self) -> bool {
        self.complete
    }

    /// The token split of the last usage record so far, or `None` when no usage arrived.
    pub fn token_counts(&self) -> Option<TokenCounts> {
        self.tokens
    }

    /// The split is that of the last usage record of the whole stream.
    fn is_final(&self) -> bool {
        self.complete && self.tokens.is_some()
    }

    fn end_line(&mut self) {
        if self.line_len == 0 {
            self.end_record();
            return;
        }
        self.line_len = 0;
        let line = std::mem::take(&mut self.line);
        if self.oversized {
            return;
        }
        if let Some(value) = line.strip_prefix(b"data:") {
            let value = value.strip_prefix(b" ").unwrap_or(value);
            if self.has_data {
                self.data.push(b'\n');
            }
            self.data.extend_from_slice(value);
            self.has_data = true;
        }
    }

    fn end_record(&mut self) {
        if self.oversized {
            self.records = self.records.saturating_add(1);
        } else if self.has_data {
            self.dispatch();
        }
        self.data.clear();
        self.has_data = false;
        self.oversized = false;
        self.record_bytes = 0;
    }

    fn dispatch(&mut self) {
        if self.data.as_slice() == b"[DONE]" {
            self.complete = true;
            return;
        }
        if has_key(&self.data, b"\"error\"", |first| matches!(first, b'{' | b'"')) {
            self.failed |= serde_json::from_slice::<Value>(&self.data).is_ok_and(|value| is_error_record(&value));
        }
        if has_usage_object(&self.data)
            && let Some(value) = serde_json::from_slice::<Value>(&self.data).ok()
        {
            // The cache count does not need a usable total. The last count replaces an earlier one.
            if let Some(read) = chat_cache_read(&value) {
                self.cache_read = Some(read);
            }
            if let Some(total) = value.pointer("/usage/total_tokens").and_then(Value::as_u64) {
                self.reported = Some(total);
                self.tokens = chat_tokens(&value);
                return;
            }
        }
        self.records = self.records.saturating_add(1);
    }
}

/// `"usage"` + optional whitespace + `:` + optional whitespace + `{`. With `include_usage`,
/// OpenAI sends `"usage":null` in every chunk, so a match on `"usage"` alone would parse every
/// record.
pub(super) fn has_usage_object(data: &[u8]) -> bool {
    has_key(data, b"\"usage\"", |first| first == b'{')
}

/// A record or a body that holds an error: a top-level `error` that is an object or a text. The
/// chat stream reader and the three non-stream readers share it.
pub(super) fn is_error_record(value: &Value) -> bool {
    value.get("error").is_some_and(|e| e.is_object() || e.as_str().is_some_and(|s| !s.is_empty()))
}

/// `key` (with its quotes) + optional whitespace + `:` + optional whitespace + a value whose first
/// byte passes `value`. It is a cheap test before a parse, at any depth of the record.
fn has_key(data: &[u8], key: &[u8], value: fn(u8) -> bool) -> bool {
    let mut rest = data;
    while let Some(pos) = rest.windows(key.len()).position(|w| w == key) {
        rest = &rest[pos + key.len()..];
        if let Some(after_colon) = trim_start(rest).strip_prefix(b":")
            && trim_start(after_colon).first().is_some_and(|first| value(*first))
        {
            return true;
        }
    }
    false
}

fn trim_start(bytes: &[u8]) -> &[u8] {
    let start = bytes.iter().position(|b| !b.is_ascii_whitespace()).unwrap_or(bytes.len());
    &bytes[start..]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn scan(chunks: &[&str]) -> UsageScanner {
        let mut scanner = UsageScanner::new();
        for chunk in chunks {
            scanner.feed(chunk.as_bytes());
        }
        scanner
    }

    /// A real-shaped OpenAI chunk (spec § 5.4), optionally with `"usage":null`.
    fn chunk(content: &str, usage_null: bool) -> String {
        let usage = if usage_null { ",\"usage\":null" } else { "" };
        format!(
            "data: {{\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"created\":1790942400,\"model\":\"gpt-4o-mini\",\"system_fingerprint\":\"fp_1\",\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"{content}\"}},\"finish_reason\":null}}]{usage}}}\n\n"
        )
    }

    fn usage_chunk(total: u64) -> String {
        format!("data: {{\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"choices\":[],\"usage\":{{\"prompt_tokens\":3,\"completion_tokens\":4,\"total_tokens\":{total}}}}}\n\n")
    }

    #[test]
    fn records_end_at_a_blank_line_with_every_line_ending() {
        for input in ["data: a\n\ndata: b\n\n", "data: a\r\n\r\ndata: b\r\n\r\n", "data: a\r\rdata: b\r\r", "data: a\r\n\ndata: b\n\r\n"] {
            assert_eq!(scan(&[input]).completion_records(), 2, "{input:?}");
        }
    }

    /// Review Focus 3.
    #[test]
    fn a_crlf_split_across_chunks_is_one_terminator() {
        assert_eq!(scan(&["data: a\r", "\n\r", "\n"]).completion_records(), 1);
        assert_eq!(scan(&["data: a\r\n\r", "\ndata: b\r\n\r\n"]).completion_records(), 2);
        // A lone CR followed by a non-LF byte is a terminator of its own.
        assert_eq!(scan(&["data: a\r", "\rdata: b\r\r"]).completion_records(), 2);
    }

    #[test]
    fn a_record_split_byte_by_byte_counts_once() {
        let record = chunk(" the", true);
        let mut scanner = UsageScanner::new();
        for byte in record.as_bytes() {
            scanner.feed(std::slice::from_ref(byte));
        }
        assert_eq!(scanner.completion_records(), 1);
    }

    #[test]
    fn done_comments_and_empty_records_are_not_counted() {
        assert_eq!(scan(&["\n\n: keep-alive\n\ndata: [DONE]\n\n"]).completion_records(), 0);
    }

    #[test]
    fn a_null_usage_is_a_record_and_a_usage_object_is_reported() {
        let stream = format!("{}{}{}{}data: [DONE]\n\n", chunk("Hel", true), chunk("lo", true), chunk("!", false), usage_chunk(7));
        let scanner = scan(&[stream.as_str()]);
        assert_eq!(scanner.completion_records(), 3, "`\"usage\":null` must not be read as a usage record");
        assert_eq!(scanner.reported_total(), Some(7));
    }

    #[test]
    fn the_last_usage_wins_and_whitespace_after_the_colon_matches() {
        let stream = format!("{}data: {{\"choices\":[],\"usage\": {{\"total_tokens\":9}}}}\n\n", usage_chunk(7));
        assert_eq!(scan(&[stream.as_str()]).reported_total(), Some(9));
    }

    #[test]
    fn a_usage_record_that_does_not_parse_counts_as_a_record() {
        let scanner = scan(&["data: {\"usage\":{\"total_tokens\":\n\n"]);
        assert_eq!((scanner.completion_records(), scanner.reported_total()), (1, None));
    }

    #[test]
    fn an_oversized_record_counts_once_and_is_not_buffered() {
        let mut scanner = UsageScanner::new();
        scanner.feed(b"data: ");
        let filler = vec![b'x'; 8 * 1024];
        for _ in 0..10 {
            scanner.feed(&filler);
        }
        assert!(scanner.line.len() <= MAX_RECORD_BYTES && scanner.data.len() <= MAX_RECORD_BYTES, "the tail stays bounded");
        scanner.feed(b"\n\n");
        scanner.feed(chunk("next", true).as_bytes());
        assert_eq!(scanner.completion_records(), 2, "the oversized record counts as one, and the next record still parses");
    }

    fn finished(chunks: &[&str]) -> UsageScanner {
        let mut scanner = scan(chunks);
        scanner.finish();
        scanner
    }

    /// SMA-730 U1: a usage record with no blank line after it is read at the end of the stream,
    /// with every line ending, also a lone CR in its own chunk.
    #[test]
    fn finish_reads_a_last_usage_record_without_a_blank_line() {
        let record = usage_chunk(7);
        let body = record.trim_end_matches('\n');
        for ending in ["", "\n", "\r", "\r\n"] {
            let input = format!("{body}{ending}");
            assert_eq!(scan(&[input.as_str()]).reported_total(), None, "not read before finish: {input:?}");
            assert_eq!(finished(&[input.as_str()]).reported_total(), Some(7), "{input:?}");
            assert_eq!(finished(&[body, ending]).reported_total(), Some(7), "split: {input:?}");
        }
    }

    /// SMA-730 U2: the tails that `finish()` closes, and what each one counts.
    #[test]
    fn finish_closes_every_kind_of_tail() {
        let cut_usage = "data: {\"choices\":[],\"usage\":{\"total_tokens\":";
        for (tail, records) in [
            ("data: a", 1),
            ("data: a\ndata: b", 1),
            ("data: a\n: keep-alive", 1),
            (": keep-alive", 0),
            (cut_usage, 1),
            ("data: [DO", 1),
        ] {
            let scanner = finished(&[tail]);
            assert_eq!((scanner.completion_records(), scanner.reported_total()), (records, None), "{tail:?}");
        }
    }

    /// SMA-730 U3: after a blank line `finish()` changes nothing, and a second call changes nothing.
    #[test]
    fn finish_is_a_no_op_after_a_blank_line_and_when_called_twice() {
        let stream = format!("{}{}", chunk("a", true), usage_chunk(7));
        let mut scanner = finished(&[stream.as_str()]);
        assert_eq!((scanner.completion_records(), scanner.reported_total()), (1, Some(7)));
        scanner.finish();
        assert_eq!((scanner.completion_records(), scanner.reported_total()), (1, Some(7)));
        let mut once = finished(&["data: a"]);
        once.finish();
        assert_eq!(once.completion_records(), 1, "a second finish does not count the record again");
    }

    /// Review Focus 1: an unterminated `[DONE]` after the usage record keeps the usage.
    #[test]
    fn finish_after_an_unterminated_done_keeps_the_usage() {
        let stream = format!("{}data: [DONE]", usage_chunk(7));
        let scanner = finished(&[stream.as_str()]);
        assert_eq!((scanner.completion_records(), scanner.reported_total()), (0, Some(7)));
    }

    /// SMA-730 U4: an oversized partial record at the end counts once.
    #[test]
    fn finish_counts_an_oversized_partial_record_once() {
        let mut scanner = UsageScanner::new();
        scanner.feed(b"data: ");
        scanner.feed(&vec![b'x'; MAX_RECORD_BYTES + 1]);
        scanner.finish();
        assert_eq!(scanner.completion_records(), 1);
    }

    /// Review Focus 4 and D14.
    #[test]
    fn request_estimate_shapes() {
        let est = |messages: serde_json::Value, body_len: usize| request_tokens_estimate(messages.as_array().expect("an array"), body_len);
        // String contents: 5 + 2 bytes → ceil(7 / 4) = 2.
        assert_eq!(est(json!([{"role": "system", "content": "hello"}, {"role": "user", "content": "hi"}]), 999), 2);
        // A text part and an image part: ceil(4 / 4) + 85.
        assert_eq!(
            est(
                json!([{"role": "user", "content": [{"type": "text", "text": "abcd"}, {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}}]}]),
                999
            ),
            86
        );
        // `content: null` with tool calls counts 0, and is not a reason for the fallback.
        assert_eq!(
            est(json!([{"role": "assistant", "content": null, "tool_calls": [{"id": "c1"}]}, {"role": "user", "content": "abcd"}]), 999),
            1
        );
        // An unknown shape uses ceil(body_len / 4), capped at 32768.
        assert_eq!(est(json!([{"role": "user", "content": 42}]), 400), 100);
        assert_eq!(est(json!(["not an object"]), 400), 100);
        assert_eq!(est(json!([{"role": "user", "content": [{"text": "no type"}]}]), 401), 101);
        assert_eq!(est(json!([{"role": "user", "content": 42}]), 1_000_000), 32_768);
        assert_eq!(est(json!([]), 10), 0);
    }

    #[test]
    fn non_stream_usage_reads_usage_or_estimates_the_completion() {
        assert_eq!(non_stream_usage(br#"{"choices":[],"usage":{"total_tokens":12}}"#), BodyUsage::Reported(12));
        // 8 content bytes + 7 argument bytes (`{"a":1}`) → ceil(15 / 4) = 4.
        let body = br#"{"choices":[{"message":{"content":"abcdefgh","tool_calls":[{"function":{"name":"f","arguments":"{\"a\":1}"}}]}}]}"#;
        assert_eq!(non_stream_usage(body), BodyUsage::Completion(4));
        assert_eq!(non_stream_usage(b"not json"), BodyUsage::Completion(0));
        assert_eq!(non_stream_usage(br#"{"usage":{"total_tokens":"many"},"choices":[]}"#), BodyUsage::Completion(0));
    }

    fn usage_chunk_cached(total: u64, cached: u64) -> String {
        format!("data: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":3,\"total_tokens\":{total},\"prompt_tokens_details\":{{\"cached_tokens\":{cached}}}}}}}\n\n")
    }

    /// SMA-1171: the judge shares only the cached-token reader. These are the numbers that the chat
    /// endpoint charges and records, for shapes where a shared full reader would differ.
    #[test]
    fn the_chat_numbers_do_not_move() {
        type Row = (&'static str, BodyUsage, Option<TokenCounts>, Option<u64>);
        let counts = |prompt, completion, cached| Some(TokenCounts::from_openai(prompt, completion, cached));
        let rows: [Row; 6] = [
            (
                r#"{"usage":{"prompt_tokens":100,"completion_tokens":20,"total_tokens":120,"prompt_tokens_details":{"cached_tokens":40}}}"#,
                BodyUsage::Reported(120),
                counts(Some(100), Some(20), Some(40)),
                Some(40),
            ),
            // The total is that of the vendor, also when it is below prompt plus completion.
            (
                r#"{"usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":1}}"#,
                BodyUsage::Reported(1),
                counts(Some(7), Some(3), None),
                None,
            ),
            // A total alone is enough for a charge.
            (r#"{"usage":{"total_tokens":10}}"#, BodyUsage::Reported(10), counts(None, None, None), None),
            // No total: the charge uses the completion estimate, and there is no split.
            (
                r#"{"usage":{"prompt_tokens":7,"completion_tokens":3,"prompt_tokens_details":{"cached_tokens":2}}}"#,
                BodyUsage::Completion(0),
                None,
                Some(2),
            ),
            (
                r#"{"usage":{"total_tokens":10,"prompt_tokens_details":{"cached_tokens":"4"}}}"#,
                BodyUsage::Reported(10),
                counts(None, None, None),
                None,
            ),
            (r#"{"usage":null,"choices":[{"message":{"content":"abcdefgh"}}]}"#, BodyUsage::Completion(2), None, None),
        ];
        for (body, charge, tokens, cached) in rows {
            assert_eq!(non_stream_usage(body.as_bytes()), charge, "{body}");
            assert_eq!(non_stream_tokens(body.as_bytes()).tokens, tokens, "{body}");
            assert_eq!(non_stream_cache(body.as_bytes()), CacheTokens { read: cached, write: None }, "{body}");
            let stream = format!("data: {body}\n\ndata: [DONE]\n\n");
            let scanner = scan(&[stream.as_str()]);
            let total = match charge {
                BodyUsage::Reported(total) => Some(total),
                BodyUsage::Completion(_) => None,
            };
            assert_eq!(scanner.reported_total(), total, "{body}");
            assert_eq!(scanner.token_counts(), tokens, "{body}");
        }
        let stream = usage_chunk_cached(10, 3);
        let scanner = scan(&[stream.as_str()]);
        assert_eq!((scanner.reported_total(), scanner.cache_tokens().read), (Some(10), Some(3)));
    }

    #[test]
    fn the_chat_body_reports_cached_tokens() {
        let cache = non_stream_cache(br#"{"usage":{"total_tokens":10,"prompt_tokens_details":{"cached_tokens":4}}}"#);
        assert_eq!(cache, CacheTokens { read: Some(4), write: None });
        assert_eq!(non_stream_cache(br#"{"usage":{"total_tokens":10}}"#), CacheTokens::default(), "no details");
        assert_eq!(
            non_stream_cache(br#"{"usage":{"prompt_tokens_details":{"cached_tokens":"4"}}}"#),
            CacheTokens::default(),
            "not a number"
        );
        assert_eq!(non_stream_cache(b"not json"), CacheTokens::default());
    }

    #[test]
    fn the_chat_stream_reports_the_last_cached_tokens() {
        let stream = format!("{}{}", usage_chunk_cached(10, 3), usage_chunk_cached(12, 5));
        assert_eq!(scan(&[stream.as_str()]).cache_tokens(), CacheTokens { read: Some(5), write: None });
        assert_eq!(scan(&[usage_chunk_cached(10, 3).as_str()]).cache_tokens().read, Some(3));
        assert_eq!(scan(&[usage_chunk(7).as_str()]).cache_tokens(), CacheTokens::default(), "a usage record without details");
        assert_eq!(scan(&[chunk("a", true).as_str()]).cache_tokens(), CacheTokens::default());
        // Byte by byte, and through `StreamUsage`.
        let mut reader = StreamUsage::Chat(UsageScanner::new());
        for byte in usage_chunk_cached(10, 3).as_bytes() {
            reader.feed(std::slice::from_ref(byte));
        }
        assert_eq!(reader.cache_tokens().read, Some(3));
    }

    /// The cache count does not need a usable total. The completion fallback does not change.
    #[test]
    fn the_chat_stream_reads_the_cache_without_a_usable_total() {
        let details = |cached: u64| format!("\"prompt_tokens_details\":{{\"cached_tokens\":{cached}}}");
        for total in ["", "\"total_tokens\":null,", "\"total_tokens\":\"many\",", "\"total_tokens\":-1,"] {
            let record = format!("data: {{\"choices\":[],\"usage\":{{{total}{}}}}}\n\n", details(4));
            let scanner = scan(&[record.as_str()]);
            assert_eq!(scanner.cache_tokens(), CacheTokens { read: Some(4), write: None }, "{total:?}");
            assert_eq!((scanner.completion_records(), scanner.reported_total()), (1, None), "the fallback counts the record: {total:?}");
        }
        // The last count replaces the earlier one, with or without a total. Nothing is added.
        let no_total = |cached: u64| format!("data: {{\"usage\":{{{}}}}}\n\n", details(cached));
        for (stream, read, records, total) in [
            (format!("{}{}", no_total(4), no_total(6)), 6, 2, None),
            (format!("{}{}", usage_chunk_cached(10, 3), no_total(5)), 5, 1, Some(10)),
            (format!("{}{}", no_total(5), usage_chunk_cached(10, 3)), 3, 1, Some(10)),
            (format!("{}{}", no_total(5), usage_chunk(7)), 5, 1, Some(7)),
        ] {
            let scanner = scan(&[stream.as_str()]);
            let got = (scanner.cache_tokens().read, scanner.completion_records(), scanner.reported_total());
            assert_eq!(got, (Some(read), records, total), "{stream}");
        }
    }

    #[test]
    fn each_stream_reader_names_its_endpoint_route() {
        use crate::adapters::http::{chat::CHAT, messages::MESSAGES, responses::RESPONSES};
        for endpoint in [&CHAT, &RESPONSES, &MESSAGES] {
            assert!(CACHE_SERIES.contains(&(endpoint.name, "read")), "{} has no read series", endpoint.name);
        }
        assert!(CACHE_SERIES.contains(&(MESSAGES.name, "write")));
        assert_eq!(CACHE_SERIES.len(), 4);
    }

    /// Each descriptor wires the reader of its own wire format (a swap would still compile).
    #[test]
    fn each_endpoint_reads_the_cache_of_its_own_wire_format() {
        use crate::adapters::http::{chat::CHAT, messages::MESSAGES, responses::RESPONSES};
        let chat = br#"{"usage":{"total_tokens":9,"prompt_tokens_details":{"cached_tokens":1}}}"#;
        let responses = br#"{"usage":{"total_tokens":9,"input_tokens_details":{"cached_tokens":2}}}"#;
        let messages = br#"{"usage":{"cache_read_input_tokens":3,"cache_creation_input_tokens":4}}"#;
        assert_eq!((CHAT.non_stream_cache)(chat), CacheTokens { read: Some(1), write: None });
        assert_eq!((RESPONSES.non_stream_cache)(responses), CacheTokens { read: Some(2), write: None });
        assert_eq!((MESSAGES.non_stream_cache)(messages), CacheTokens { read: Some(3), write: Some(4) });
        // The stream readers, one record each.
        let mut reader = (CHAT.stream_usage)();
        reader.feed(format!("data: {}\n\n", std::str::from_utf8(chat).unwrap()).as_bytes());
        assert_eq!(reader.cache_tokens(), CacheTokens { read: Some(1), write: None });
        let mut reader = (RESPONSES.stream_usage)();
        let terminal = r#"{"type":"response.completed","response":{"usage":{"input_tokens_details":{"cached_tokens":2},"total_tokens":9}}}"#;
        reader.feed(format!("data: {terminal}\n\n").as_bytes());
        assert_eq!(reader.cache_tokens(), CacheTokens { read: Some(2), write: None });
        let mut reader = (MESSAGES.stream_usage)();
        let start = r#"{"type":"message_start","message":{"usage":{"input_tokens":5,"cache_creation_input_tokens":4,"cache_read_input_tokens":3,"output_tokens":1}}}"#;
        reader.feed(format!("data: {start}\n\n").as_bytes());
        assert_eq!(reader.cache_tokens(), CacheTokens { read: Some(3), write: Some(4) });
    }

    #[test]
    fn prime_cache_metrics_sets_every_series_to_zero() {
        let recorder = metrics_util::debugging::DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, prime_cache_metrics);
        let series = crate::test_support::cache_series(&snapshotter);
        assert_eq!(series.len(), CACHE_SERIES.len());
        for (route, kind) in CACHE_SERIES {
            assert_eq!(series.get(&(route.to_owned(), kind.to_owned())), Some(&0), "{route}/{kind}");
        }
    }

    /// SMA-760: the Debug output shows counts, never the buffered stream bytes.
    #[test]
    fn debug_hides_stream_bytes() {
        let mut scanner = UsageScanner::new();
        scanner.feed(b"data: {\"x\":\"CANARY-ARGS-7f3a\"");
        for out in [format!("{scanner:?}"), format!("{scanner:#?}")] {
            assert!(!out.contains("CANARY"), "Debug leaked stream bytes: {out}");
            assert!(out.contains("data_len:"), "Debug lacks data_len: {out}");
        }
    }

    /// SMA-760: the exact `Debug` of a fresh scanner pins the field list and its order.
    #[test]
    fn debug_of_a_new_scanner_is_exact() {
        assert_eq!(
            format!("{:?}", UsageScanner::new()),
            "UsageScanner { line_len: 0, after_cr: false, data_len: 0, has_data: false, record_bytes: 0, oversized: false, records: 0, reported: None, .. }"
        );
    }

    fn sum(t: &TokenCounts) -> u64 {
        [t.input, t.output, t.cache_read, t.cache_write].into_iter().flatten().sum()
    }

    const CACHED_USAGE: &str = r#""usage":{"prompt_tokens":100,"completion_tokens":20,"total_tokens":120,"prompt_tokens_details":{"cached_tokens":60}}"#;

    fn expected_split() -> TokenCounts {
        TokenCounts {
            input: Some(40),
            output: Some(20),
            cache_read: Some(60),
            cache_write: None,
        }
    }

    #[test]
    fn the_chat_body_splits_into_numbers_that_do_not_overlap() {
        let body = format!("{{{CACHED_USAGE}}}");
        let t = non_stream_tokens(body.as_bytes()).tokens.unwrap();
        assert_eq!(t, expected_split());
        assert_eq!(BodyUsage::Reported(sum(&t)), non_stream_usage(body.as_bytes()));
    }

    #[test]
    fn an_absent_cache_number_is_not_zero() {
        let t = non_stream_tokens(br#"{"usage":{"prompt_tokens":3,"completion_tokens":4,"total_tokens":7}}"#).tokens.unwrap();
        assert_eq!((t.input, t.cache_read), (Some(3), None));
    }

    #[test]
    fn a_body_without_usage_has_no_split() {
        assert_eq!(non_stream_tokens(br#"{"choices":[]}"#).tokens, None);
        assert_eq!(non_stream_tokens(b"not json"), BodyRecord::default());
    }

    #[test]
    fn the_chat_stream_splits_its_last_usage_record() {
        let stream = format!("{}data: {{\"choices\":[],{CACHED_USAGE}}}\n\ndata: [DONE]\n\n", chunk("a", true));
        let mut scanner = UsageScanner::new();
        for byte in stream.as_bytes() {
            scanner.feed(std::slice::from_ref(byte));
        }
        assert_eq!(scanner.token_counts(), Some(expected_split()));
        assert_eq!(scan(&[&chunk("a", true)]).token_counts(), None);
    }

    #[test]
    fn each_endpoint_splits_its_own_wire_format() {
        use crate::adapters::http::{chat::CHAT, messages::MESSAGES, responses::RESPONSES};

        let chat = br#"{"usage":{"prompt_tokens":10,"completion_tokens":2,"total_tokens":12,"prompt_tokens_details":{"cached_tokens":4}}}"#;
        let responses = br#"{"usage":{"input_tokens":10,"output_tokens":2,"total_tokens":12,"input_tokens_details":{"cached_tokens":4}}}"#;
        let messages = br#"{"usage":{"input_tokens":10,"output_tokens":2,"cache_read_input_tokens":4,"cache_creation_input_tokens":1}}"#;
        let split = |input, cache_write| {
            Some(TokenCounts {
                input: Some(input),
                output: Some(2),
                cache_read: Some(4),
                cache_write,
            })
        };
        assert_eq!((CHAT.non_stream_tokens)(chat).tokens, split(6, None));
        assert_eq!((RESPONSES.non_stream_tokens)(responses).tokens, split(6, None));
        assert_eq!((MESSAGES.non_stream_tokens)(messages).tokens, split(10, Some(1)));
    }
}
