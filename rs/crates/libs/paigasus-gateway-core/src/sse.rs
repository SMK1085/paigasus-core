// SPDX-License-Identifier: Apache-2.0
//! SSE framing (spec D2–D4).
//!
//! Input follows WHATWG HTML § 9.2.6 line splitting, with one difference: the last record is
//! dispatched at the end of the stream even without a blank line (D4), as `UsageScanner::finish`
//! does. Output is ALWAYS re-framed by [`frame`]: no upstream byte reaches the client unless the
//! record that carried it was classified (D3). So a BOM, a lax line or an unknown field cannot
//! smuggle a record past the classifier into a client that reads SSE differently.
//!
//! Unlike `UsageScanner`, nothing is ever skipped silently. A record over the cap becomes
//! [`SseItem::Oversized`], which the interceptor treats as a stream-level failure (D8).

use bytes::Bytes;

use crate::report::sanitize_name;

/// One dispatched SSE record.
#[derive(Clone, PartialEq, Eq)]
pub struct Record {
    pub event: Option<String>,
    /// The joined `data` lines, without the final `\n`. Never empty (P-2).
    pub data: Vec<u8>,
}

/// `data` is raw upstream content, so only its length is printed (SMA-760).
impl std::fmt::Debug for Record {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self { event, data } = self;
        f.debug_struct("Record")
            .field("event", &event.as_deref().map(sanitize_name))
            .field("data_len", &data.len())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SseItem {
    Record(Record),
    /// A record passed `max_record_bytes`. Its bytes were discarded (P-3).
    Oversized,
    /// A comment line. Only a splitter from [`SseSplitter::with_comments`] gives it (SMA-1040).
    Comment(Comment),
}

/// One comment line, with the `:` and without the line end.
#[derive(Clone, PartialEq, Eq)]
pub struct Comment(Vec<u8>);

impl Comment {
    /// The comment as a frame of its own. The line cannot hold a CR or LF: the splitter ended it there.
    #[must_use]
    pub fn frame(&self) -> Bytes {
        Bytes::from([&self.0[..], b"\n\n"].concat())
    }
}

/// The text is raw upstream content, so only its length is printed (SMA-760).
impl std::fmt::Debug for Comment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Comment").field("len", &self.0.len()).finish_non_exhaustive()
    }
}

const BOM: &[u8] = b"\xEF\xBB\xBF";

/// The SSE comment sent while anything is held (D15).
pub(crate) const KEEP_ALIVE: &[u8] = b": keep-alive\n\n";

/// The keep-alive of an Anthropic stream (spec D12): a `ping` event, the type the SDKs ignore.
pub(crate) const ANTHROPIC_PING: &[u8] = b"event: ping\ndata: {\"type\":\"ping\"}\n\n";

enum BomState {
    /// Bytes seen so far that could still be a BOM.
    Pending(Vec<u8>),
    Done,
}

pub struct SseSplitter {
    max_record_bytes: usize,
    bom: BomState,
    line: Vec<u8>,
    /// Bytes in the current line, counted even while skipping.
    line_bytes: usize,
    after_cr: bool,
    record_bytes: usize,
    data: Vec<u8>,
    has_data: bool,
    event: Option<String>,
    skipping: bool,
    comments: bool,
}

impl SseSplitter {
    #[must_use]
    pub fn new(max_record_bytes: usize) -> Self {
        SseSplitter {
            max_record_bytes,
            bom: BomState::Pending(Vec::with_capacity(BOM.len())),
            line: Vec::new(),
            line_bytes: 0,
            after_cr: false,
            record_bytes: 0,
            data: Vec::new(),
            has_data: false,
            event: None,
            skipping: false,
            comments: false,
        }
    }

    /// A splitter that also gives each comment line, at its place before the record that it is in
    /// (SMA-1040). A comment counts toward the record size, as with [`new`](Self::new).
    #[must_use]
    pub fn with_comments(max_record_bytes: usize) -> Self {
        SseSplitter {
            comments: true,
            ..Self::new(max_record_bytes)
        }
    }

    pub fn push(&mut self, chunk: &[u8]) -> Vec<SseItem> {
        let mut out = Vec::new();
        if let BomState::Pending(buf) = &mut self.bom {
            buf.extend_from_slice(chunk);
            if buf.len() < BOM.len() && BOM.starts_with(buf) {
                return out;
            }
            let head = std::mem::take(buf);
            self.bom = BomState::Done;
            let start = if head.starts_with(BOM) { BOM.len() } else { 0 };
            self.scan(&head[start..], &mut out);
            return out;
        }
        self.scan(chunk, &mut out);
        out
    }

    /// The upstream ended: close the pending line, then dispatch the pending record (D4).
    pub fn finish(&mut self) -> Vec<SseItem> {
        let mut out = Vec::new();
        if let BomState::Pending(buf) = &mut self.bom {
            let head = std::mem::take(buf);
            self.bom = BomState::Done;
            self.scan(&head, &mut out);
        }
        if self.line_bytes > 0 {
            self.end_line(&mut out);
        }
        self.after_cr = false;
        if self.skipping {
            self.skipping = false;
            self.reset_record();
        } else {
            self.dispatch(&mut out);
        }
        out
    }

    /// Splits `bytes` at each CR, LF and CRLF (SMA-761: `memchr2`, not one byte at a time). A CR
    /// at the end of `bytes` sets `after_cr`, so an LF at the start of the next chunk is skipped.
    fn scan(&mut self, mut bytes: &[u8], out: &mut Vec<SseItem>) {
        if self.after_cr {
            let Some(&first) = bytes.first() else { return };
            self.after_cr = false;
            if first == b'\n' {
                bytes = &bytes[1..];
            }
        }
        while let Some(i) = memchr::memchr2(b'\r', b'\n', bytes) {
            self.run(&bytes[..i], out);
            let end = bytes[i];
            self.end_line(out);
            bytes = &bytes[i + 1..];
            if end == b'\r' {
                match bytes.first() {
                    Some(b'\n') => bytes = &bytes[1..],
                    Some(_) => {}
                    None => self.after_cr = true,
                }
            }
        }
        self.run(bytes, out);
    }

    /// Bytes of one line with no CR or LF. Every byte counts toward `line_bytes` and
    /// `record_bytes`, also on a line that is dropped later. The cap check finds the exact byte at
    /// which `record_bytes` passes `max_record_bytes`, as the byte-wise splitter did.
    fn run(&mut self, run: &[u8], out: &mut Vec<SseItem>) {
        if run.is_empty() {
            return;
        }
        self.line_bytes += run.len();
        if self.skipping {
            self.record_bytes += run.len();
            return;
        }
        // While not skipping, `record_bytes <= max_record_bytes`.
        let room = self.max_record_bytes - self.record_bytes;
        if run.len() > room {
            // The byte at `room` passes the cap. The bytes after it count from a reset record.
            self.skipping = true;
            self.line.clear();
            self.reset_record();
            self.record_bytes = run.len() - room - 1;
            out.push(SseItem::Oversized);
            return;
        }
        self.record_bytes += run.len();
        self.line.extend_from_slice(run);
    }

    fn end_line(&mut self, out: &mut Vec<SseItem>) {
        let blank = self.line_bytes == 0;
        self.line_bytes = 0;
        if blank {
            if self.skipping {
                self.skipping = false;
                self.reset_record();
            } else {
                self.dispatch(out);
            }
            return;
        }
        if !self.skipping {
            self.field(out);
        }
        self.line.clear();
    }

    /// Handles the completed line in `self.line`.
    fn field(&mut self, out: &mut Vec<SseItem>) {
        let line = &self.line[..];
        if line.first() == Some(&b':') {
            // A comment: dropped (D3), except for a caller that asked for it.
            if self.comments {
                out.push(SseItem::Comment(Comment(line.to_vec())));
            }
            return;
        }
        let (name, value) = match memchr::memchr(b':', line) {
            Some(i) => {
                let v = &line[i + 1..];
                (&line[..i], v.strip_prefix(b" ").unwrap_or(v))
            }
            None => (line, &b""[..]),
        };
        match name {
            b"data" => {
                self.data.reserve(value.len() + 1);
                self.data.extend_from_slice(value);
                self.data.push(b'\n');
                self.has_data = true;
            }
            b"event" => self.event = Some(String::from_utf8_lossy(value).into_owned()),
            _ => {} // `id`, `retry` and unknown fields are dropped (D3)
        }
    }

    fn dispatch(&mut self, out: &mut Vec<SseItem>) {
        if self.has_data {
            // The record owns its bytes, so `data` moves out (one allocation per record).
            let mut data = std::mem::take(&mut self.data);
            data.pop();
            if !data.is_empty() {
                out.push(SseItem::Record(Record { event: self.event.take(), data }));
            }
        }
        self.reset_record();
    }

    fn reset_record(&mut self) {
        self.data.clear();
        self.has_data = false;
        self.event = None;
        self.record_bytes = 0;
    }

    /// The length of the pending line, for the oracle's bound check (SMA-761).
    #[cfg(test)]
    pub(super) fn line_len(&self) -> usize {
        self.line.len()
    }
}

/// Re-frame one record (D3): an optional `event:` line, one `data:` line per payload line, and the
/// blank line. The payload cannot hold a CR: the splitter ended a line at every CR.
#[must_use]
pub fn frame(event: Option<&str>, payload: &[u8]) -> Bytes {
    let mut out = Vec::with_capacity(payload.len() + 24);
    if let Some(e) = event {
        out.extend_from_slice(b"event: ");
        out.extend_from_slice(e.as_bytes());
        out.push(b'\n');
    }
    for line in payload.split(|&b| b == b'\n') {
        out.extend_from_slice(b"data: ");
        out.extend_from_slice(line);
        out.push(b'\n');
    }
    out.push(b'\n');
    Bytes::from(out)
}

/// One SSE comment. A CR or LF in `text` would end the comment early, so each becomes a space.
pub(crate) fn comment(text: &str) -> Bytes {
    let clean: String = text.chars().map(|c| if c == '\r' || c == '\n' { ' ' } else { c }).collect();
    Bytes::from(format!(": {clean}\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::debug_guard::assert_no_debug;

    // Holds raw content: a Debug must redact it (SMA-760).
    assert_no_debug!(SseSplitter, BomState);

    /// A verbatim copy of the byte-wise splitter before SMA-761, the oracle for the `memchr` one.
    mod oracle {
        use super::super::{BOM, Record, SseItem};

        enum BomState {
            /// Bytes seen so far that could still be a BOM.
            Pending(Vec<u8>),
            Done,
        }

        pub(super) struct OldSplitter {
            max_record_bytes: usize,
            bom: BomState,
            line: Vec<u8>,
            /// Bytes in the current line, counted even while skipping.
            line_bytes: usize,
            after_cr: bool,
            record_bytes: usize,
            data: Vec<u8>,
            has_data: bool,
            event: Option<String>,
            skipping: bool,
        }

        impl OldSplitter {
            pub(super) fn new(max_record_bytes: usize) -> Self {
                OldSplitter {
                    max_record_bytes,
                    bom: BomState::Pending(Vec::with_capacity(BOM.len())),
                    line: Vec::new(),
                    line_bytes: 0,
                    after_cr: false,
                    record_bytes: 0,
                    data: Vec::new(),
                    has_data: false,
                    event: None,
                    skipping: false,
                }
            }

            pub(super) fn push(&mut self, chunk: &[u8]) -> Vec<SseItem> {
                let mut out = Vec::new();
                if let BomState::Pending(buf) = &mut self.bom {
                    buf.extend_from_slice(chunk);
                    if buf.len() < BOM.len() && BOM.starts_with(buf) {
                        return out;
                    }
                    let mut head = std::mem::take(buf);
                    self.bom = BomState::Done;
                    if head.starts_with(BOM) {
                        head.drain(..BOM.len());
                    }
                    for &b in &head {
                        self.byte(b, &mut out);
                    }
                    return out;
                }
                for &b in chunk {
                    self.byte(b, &mut out);
                }
                out
            }

            /// The upstream ended: close the pending line, then dispatch the pending record (D4).
            pub(super) fn finish(&mut self) -> Vec<SseItem> {
                let mut out = Vec::new();
                if let BomState::Pending(buf) = &mut self.bom {
                    let head = std::mem::take(buf);
                    self.bom = BomState::Done;
                    for &b in &head {
                        self.byte(b, &mut out);
                    }
                }
                if self.line_bytes > 0 {
                    self.end_line(&mut out);
                }
                self.after_cr = false;
                if self.skipping {
                    self.skipping = false;
                    self.reset_record();
                } else {
                    self.dispatch(&mut out);
                }
                out
            }

            fn byte(&mut self, b: u8, out: &mut Vec<SseItem>) {
                if self.after_cr {
                    self.after_cr = false;
                    if b == b'\n' {
                        return;
                    }
                }
                match b {
                    b'\r' => {
                        self.after_cr = true;
                        self.end_line(out);
                    }
                    b'\n' => self.end_line(out),
                    _ => {
                        self.line_bytes += 1;
                        self.record_bytes += 1;
                        if self.skipping {
                            return;
                        }
                        if self.record_bytes > self.max_record_bytes {
                            self.skipping = true;
                            self.line.clear();
                            self.reset_record();
                            out.push(SseItem::Oversized);
                            return;
                        }
                        self.line.push(b);
                    }
                }
            }

            fn end_line(&mut self, out: &mut Vec<SseItem>) {
                let blank = self.line_bytes == 0;
                self.line_bytes = 0;
                let line = std::mem::take(&mut self.line);
                if blank {
                    if self.skipping {
                        self.skipping = false;
                        self.reset_record();
                    } else {
                        self.dispatch(out);
                    }
                    return;
                }
                if !self.skipping {
                    self.field(&line);
                }
            }

            fn field(&mut self, line: &[u8]) {
                if line.first() == Some(&b':') {
                    return; // a comment (dropped, D3)
                }
                let (name, value) = match line.iter().position(|&b| b == b':') {
                    Some(i) => {
                        let v = &line[i + 1..];
                        (&line[..i], v.strip_prefix(b" ").unwrap_or(v))
                    }
                    None => (line, &b""[..]),
                };
                match name {
                    b"data" => {
                        self.data.extend_from_slice(value);
                        self.data.push(b'\n');
                        self.has_data = true;
                    }
                    b"event" => self.event = Some(String::from_utf8_lossy(value).into_owned()),
                    _ => {} // `id`, `retry` and unknown fields are dropped (D3)
                }
            }

            fn dispatch(&mut self, out: &mut Vec<SseItem>) {
                if self.has_data {
                    let mut data = std::mem::take(&mut self.data);
                    data.pop();
                    if !data.is_empty() {
                        out.push(SseItem::Record(Record { event: self.event.take(), data }));
                    }
                }
                self.reset_record();
            }

            fn reset_record(&mut self) {
                self.data.clear();
                self.has_data = false;
                self.event = None;
                self.record_bytes = 0;
            }
        }
    }

    fn records(items: Vec<SseItem>) -> Vec<(Option<String>, String)> {
        items
            .into_iter()
            .map(|i| match i {
                SseItem::Record(r) => (r.event, String::from_utf8(r.data).unwrap()),
                SseItem::Oversized => (None, "<oversized>".to_owned()),
                SseItem::Comment(_) => unreachable!("only with_comments gives a comment"),
            })
            .collect()
    }

    fn split_all(input: &[u8], max: usize) -> Vec<(Option<String>, String)> {
        let mut s = SseSplitter::new(max);
        let mut out = s.push(input);
        out.extend(s.finish());
        records(out)
    }

    #[test]
    fn all_three_line_endings_end_a_record() {
        for input in [&b"data: a\n\ndata: b\n\n"[..], b"data: a\r\n\r\ndata: b\r\n\r\n", b"data: a\r\rdata: b\r\r"] {
            assert_eq!(split_all(input, 1024), vec![(None, "a".into()), (None, "b".into())], "{input:?}");
        }
    }

    #[test]
    fn every_split_point_gives_the_same_records() {
        let input = b"\xEF\xBB\xBFevent: e\r\ndata: {\"x\":1}\r\n\r\n: c\ndata: l1\ndata: l2\n\ndata: tail";
        let whole = split_all(input, 1024);
        assert_eq!(whole, vec![(Some("e".into()), "{\"x\":1}".into()), (None, "l1\nl2".into()), (None, "tail".into())]);
        for i in 0..=input.len() {
            for j in i..=input.len() {
                let mut s = SseSplitter::new(1024);
                let mut out = s.push(&input[..i]);
                out.extend(s.push(&input[i..j]));
                out.extend(s.push(&input[j..]));
                out.extend(s.finish());
                assert_eq!(records(out), whole, "split at {i},{j}");
            }
        }
    }

    #[test]
    fn a_bom_is_stripped_once_and_only_at_the_start() {
        assert_eq!(split_all(b"\xEF\xBB\xBFdata: a\n\n", 64), vec![(None, "a".into())]);
        // A second BOM is part of the field name, so the line is an unknown field and is dropped.
        assert_eq!(split_all(b"\xEF\xBB\xBF\xEF\xBB\xBFdata: a\n\n", 64), vec![]);
        // A BOM-like prefix that is not a BOM is kept.
        assert_eq!(split_all(b"\xEF\xBBdata: a\n\n", 64), vec![]);
    }

    #[test]
    fn comments_ids_retries_and_unknown_fields_are_dropped() {
        assert_eq!(split_all(b": hi\nid: 7\nretry: 10\nfoo: bar\ndata: a\n\n", 64), vec![(None, "a".into())]);
    }

    #[test]
    fn a_lax_line_is_an_unknown_field_not_data() {
        // `  data: x` and `Data: x` are what a trimming or case-blind client would read as data.
        assert_eq!(split_all(b"  data: x\n\nData: y\n\n", 64), vec![]);
    }

    #[test]
    fn data_without_a_space_and_with_two_spaces() {
        assert_eq!(split_all(b"data:a\n\ndata:  b\n\n", 64), vec![(None, "a".into()), (None, " b".into())]);
    }

    #[test]
    fn an_empty_data_buffer_dispatches_nothing() {
        assert_eq!(split_all(b"data:\n\nevent: x\n\n", 64), vec![]);
    }

    #[test]
    fn the_unterminated_tail_is_dispatched_by_finish() {
        let mut s = SseSplitter::new(64);
        assert!(s.push(b"data: a").is_empty());
        assert_eq!(records(s.finish()), vec![(None, "a".into())]);
    }

    #[test]
    fn an_oversized_record_is_reported_once_and_the_next_record_survives() {
        let mut input = b"data: ".to_vec();
        input.extend(std::iter::repeat_n(b'x', 100));
        input.extend_from_slice(b"\ndata: more\n\ndata: ok\n\n");
        assert_eq!(split_all(&input, 32), vec![(None, "<oversized>".into()), (None, "ok".into())]);
    }

    #[test]
    fn frame_writes_one_data_line_per_payload_line() {
        assert_eq!(&frame(None, b"{}")[..], b"data: {}\n\n");
        assert_eq!(&frame(Some("ping"), b"a\nb")[..], b"event: ping\ndata: a\ndata: b\n\n");
    }

    #[test]
    fn comments_are_items_only_for_a_caller_that_asks() {
        let input = b":\r\ndata: a\r\n: x\r\n\r\n:tail";
        let mut s = SseSplitter::with_comments(100);
        let mut items = s.push(input);
        items.extend(s.finish());
        let comment = |c: &[u8]| SseItem::Comment(Comment(c.to_vec()));
        let record = SseItem::Record(Record { event: None, data: b"a".to_vec() });
        assert_eq!(items, vec![comment(b":"), comment(b": x"), record.clone(), comment(b":tail")]);
        assert!(!format!("{items:?}").contains("tail"));
        let mut s = SseSplitter::new(100);
        let mut items = s.push(input);
        items.extend(s.finish());
        assert_eq!(items, vec![record]);
    }

    #[test]
    fn comment_never_breaks_the_frame() {
        assert_eq!(&comment("x")[..], b": x\n\n");
        assert_eq!(&comment("a\r\nb")[..], b": a  b\n\n");
        assert_eq!(KEEP_ALIVE, b": keep-alive\n\n");
    }

    #[test]
    fn debug_hides_record_data() {
        let data = b"{\"a\":\"CANARY-ARGS-7f3a\"}".to_vec();
        let len = data.len();
        let r = Record {
            event: Some("message\n".to_owned()),
            data,
        };
        assert_eq!(format!("{r:?}"), format!("Record {{ event: Some(\"message_\"), data_len: {len}, .. }}"));
        assert_eq!(len, 24);
        let item = SseItem::Record(r);
        assert!(!format!("{item:#?}").contains("CANARY"));
    }

    use oracle::OldSplitter;
    use proptest::prelude::*;

    /// SSE-shaped bytes (spec 7.1): an optional BOM (whole or partial), then 0 to 12 lines.
    fn sse_grammar() -> impl Strategy<Value = Vec<u8>> {
        const HEADS: [&[u8]; 9] = [b"data:", b"data: ", b"data", b"event:", b":comment", b"id:", b"retry: 5", b"x-unknown: v", b""];
        const VALUE: &[u8] = b"abcdefghijklmnopqrstuvwxyz :{}\"";
        const ENDS: [&[u8]; 3] = [b"\r", b"\n", b"\r\n"];
        // A line is (bytes before the line end, line end). The second arm is a blank line alone, so
        // blank lines, and "oversized, blank line, new record", come often.
        let field = (0..HEADS.len(), prop::collection::vec(prop::sample::select(VALUE), 0..=20), 0..ENDS.len()).prop_map(|(head, value, end)| {
            let mut body = HEADS[head].to_vec();
            body.extend_from_slice(&value);
            (body, end)
        });
        let blank = (0..ENDS.len()).prop_map(|end| (Vec::new(), end));
        let line = prop_oneof![3 => field, 1 => blank];
        (0usize..4, prop::collection::vec(line, 0..=12), any::<bool>()).prop_map(|(bom, lines, open_tail)| {
            let mut out = match bom {
                0 => Vec::new(),
                1 => BOM.to_vec(),
                n => BOM[..n - 1].to_vec(),
            };
            let last = lines.len().saturating_sub(1);
            for (i, (body, end)) in lines.into_iter().enumerate() {
                out.extend_from_slice(&body);
                if !(open_tail && i == last) {
                    out.extend_from_slice(ENDS[end]);
                }
            }
            out
        })
    }

    /// Pushes `chunks` into both splitters and asserts equal items per call, then for `finish`.
    fn same_as_old(chunks: &[&[u8]], max: usize) -> Vec<SseItem> {
        let mut new = SseSplitter::new(max);
        let mut old = OldSplitter::new(max);
        let mut all = Vec::new();
        for (n, chunk) in chunks.iter().enumerate() {
            let items = new.push(chunk);
            assert_eq!(items, old.push(chunk), "push {n}");
            assert!(new.line_len() <= max, "line {} > max {max} after push {n}", new.line_len());
            all.extend(items);
        }
        let items = new.finish();
        assert_eq!(items, old.finish(), "finish");
        all.extend(items);
        all
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 4096, ..ProptestConfig::default() })]
        #[test]
        fn the_new_splitter_matches_the_old_one_at_every_push(
            input in sse_grammar(),
            cuts in prop::collection::vec(any::<prop::sample::Index>(), 1..=8),
            max in 0usize..=64,
        ) {
            let mut at: Vec<usize> = cuts.iter().map(|c| c.index(input.len() + 1)).collect();
            at.push(0);
            at.push(input.len());
            at.sort_unstable();
            at.dedup();
            let chunks: Vec<&[u8]> = at.windows(2).map(|w| &input[w[0]..w[1]]).collect();
            let mut new = SseSplitter::new(max);
            let mut old = OldSplitter::new(max);
            for (n, chunk) in chunks.iter().enumerate() {
                prop_assert_eq!(new.push(chunk), old.push(chunk), "push {}", n);
                prop_assert!(new.line_len() <= max, "line {} > max {} after push {}", new.line_len(), max, n);
            }
            prop_assert_eq!(new.finish(), old.finish());
        }
    }

    #[test]
    fn a_lone_cr_at_a_chunk_end_ends_one_line() {
        let items = same_as_old(&[b"data: a\r", b"data: b\n\n"], 1024);
        assert_eq!(records(items), vec![(None, "a\nb".into())]);
    }

    #[test]
    fn a_bom_split_into_single_bytes_is_stripped() {
        let items = same_as_old(&[b"\xEF", b"\xBB", b"\xBF", b"data: x\n\n"], 1024);
        assert_eq!(records(items), vec![(None, "x".into())]);
    }

    #[test]
    fn the_cap_is_reached_inside_a_comment_line() {
        let items = same_as_old(&[b": 0123456789ab\ndata: x\n\n"], 10);
        // The comment passes the cap at its 11th byte. `data: x` belongs to the skipped record.
        assert_eq!(items, vec![SseItem::Oversized]);
    }

    #[test]
    fn a_crlf_split_across_chunks_ends_one_line() {
        // The LF that starts the second chunk ends no line: one record `a\nb`, not `a` and `b`.
        let items = same_as_old(&[b"data: a\r", b"\ndata: b\n\n"], 1024);
        assert_eq!(records(items), vec![(None, "a\nb".into())]);
    }

    #[test]
    fn an_empty_chunk_keeps_the_cr_state() {
        // The empty chunk does not clear `after_cr`, so the LF after it is still skipped.
        let items = same_as_old(&[b"data: a\r", b"", b"\ndata: b\n\n"], 1024);
        assert_eq!(records(items), vec![(None, "a\nb".into())]);
    }
}
