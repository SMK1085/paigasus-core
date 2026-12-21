// SPDX-License-Identifier: Apache-2.0
//! SMA-986 A1: remove the vendor key from a forwarded non-2xx vendor answer.
//!
//! A vendor error body can repeat the key that the gateway sent (for example "Incorrect API key
//! provided: sk-..."). The gateway forwards a non-2xx body to the caller, and the caller must not
//! see the key of the organization. So each exact copy of the key bytes is replaced with
//! [`REDACTED`]. A vendor's own masked form of the key (for example `sk-...abcd`) is not the key,
//! and it stays.
//!
//! A streamed body is scrubbed chunk by chunk. A copy of the key can cross the border of two
//! chunks, so the scrubber holds back the last `key.len() - 1` bytes of each chunk until the next
//! chunk (or the end) arrives. The held bytes are in a `Zeroizing` buffer.

use bytes::Bytes;
use futures::StreamExt;
use zeroize::Zeroizing;

use crate::adapters::upstream::UpstreamByteStream;
use crate::application::model_routes::UpstreamKey;

/// The text that replaces each copy of the key.
pub const REDACTED: &[u8] = b"[redacted]";

/// `body` with each copy of `key` replaced by [`REDACTED`]. A body with no copy is returned as it is.
#[must_use]
pub fn scrub_body(body: Bytes, key: &UpstreamKey) -> Bytes {
    let key = key.expose().as_bytes();
    if key.is_empty() || find(&body, key, 0).is_none() {
        return body;
    }
    let mut out = Vec::with_capacity(body.len());
    let end = scrub_into(&body, key, body.len(), &mut out);
    out.extend_from_slice(&body[end..]);
    Bytes::from(out)
}

/// `stream` with each copy of `key` replaced by [`REDACTED`], also a copy that crosses two chunks.
/// An error item ends the scrubbed stream after the held bytes.
pub fn scrub_stream(stream: UpstreamByteStream, key: UpstreamKey) -> UpstreamByteStream {
    if key.expose().is_empty() {
        return stream;
    }
    struct State {
        inner: UpstreamByteStream,
        key: UpstreamKey,
        carry: Zeroizing<Vec<u8>>,
        done: bool,
    }
    let state = State {
        inner: stream,
        key,
        carry: Zeroizing::new(Vec::new()),
        done: false,
    };
    futures::stream::unfold(state, |mut st| async move {
        loop {
            if st.done {
                return None;
            }
            match st.inner.next().await {
                Some(Ok(chunk)) => {
                    let key = st.key.expose().as_bytes();
                    let mut buf = Zeroizing::new(std::mem::take(&mut *st.carry));
                    buf.extend_from_slice(&chunk);
                    // A copy that starts in the last `key.len() - 1` bytes cannot be complete yet.
                    let hold_from = buf.len().saturating_sub(key.len() - 1);
                    let mut out = Vec::with_capacity(buf.len());
                    let end = scrub_into(&buf, key, hold_from, &mut out);
                    st.carry.extend_from_slice(&buf[end..]);
                    if out.is_empty() {
                        continue;
                    }
                    return Some((Ok(Bytes::from(out)), st));
                }
                Some(Err(e)) => {
                    st.done = true;
                    // The held bytes hold no complete copy, so they go out as they are.
                    let rest = std::mem::take(&mut *st.carry);
                    if rest.is_empty() {
                        return Some((Err(e), st));
                    }
                    // Send the held bytes, then the error.
                    st.inner = futures::stream::iter([Err(e)]).boxed();
                    st.done = false;
                    return Some((Ok(Bytes::from(rest)), st));
                }
                None => {
                    st.done = true;
                    let rest = std::mem::take(&mut *st.carry);
                    if rest.is_empty() {
                        return None;
                    }
                    return Some((Ok(Bytes::from(rest)), st));
                }
            }
        }
    })
    .boxed()
}

/// Copy `buf` into `out` with each copy of `key` that STARTS before `start_limit` replaced. Returns
/// the index after the last byte copied: the end of the last copy, or the first byte not copied.
fn scrub_into(buf: &[u8], key: &[u8], start_limit: usize, out: &mut Vec<u8>) -> usize {
    let mut at = 0;
    while let Some(hit) = find(buf, key, at) {
        if hit >= start_limit {
            break;
        }
        out.extend_from_slice(&buf[at..hit]);
        out.extend_from_slice(REDACTED);
        at = hit + key.len();
    }
    // Copy up to the limit, but not into the held bytes.
    let to = start_limit.max(at).min(buf.len());
    out.extend_from_slice(&buf[at..to]);
    to
}

/// The index of the first copy of `key` in `buf` at or after `from`.
fn find(buf: &[u8], key: &[u8], from: usize) -> Option<usize> {
    if from >= buf.len() || key.len() > buf.len() - from {
        return None;
    }
    buf[from..].windows(key.len()).position(|w| w == key).map(|p| p + from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::upstream::StreamReadError;

    fn key(k: &str) -> UpstreamKey {
        UpstreamKey::new(Zeroizing::new(k.to_owned()))
    }

    async fn run(chunks: &[&str], k: &str) -> String {
        let items: Vec<Result<Bytes, StreamReadError>> = chunks.iter().map(|c| Ok(Bytes::copy_from_slice(c.as_bytes()))).collect();
        let out: Vec<_> = scrub_stream(futures::stream::iter(items).boxed(), key(k)).collect().await;
        out.into_iter().map(|r| String::from_utf8(r.unwrap().to_vec()).unwrap()).collect()
    }

    #[test]
    fn each_copy_of_the_key_in_a_body_is_replaced() {
        let body = Bytes::from_static(br#"{"error":"Incorrect API key provided: sk-secret. Key sk-secret."}"#);
        assert_eq!(scrub_body(body, &key("sk-secret")).as_ref(), br#"{"error":"Incorrect API key provided: [redacted]. Key [redacted]."}"#);
    }

    #[test]
    fn a_body_with_no_copy_and_a_masked_form_stay_the_same() {
        let body = Bytes::from_static(br#"{"error":"Incorrect API key provided: sk-...cret"}"#);
        assert_eq!(scrub_body(body.clone(), &key("sk-secret")), body);
    }

    #[tokio::test]
    async fn a_key_split_across_chunks_is_replaced() {
        let want = "pre [redacted] mid [redacted] end";
        // Every split point of the text, in two chunks.
        let text = "pre sk-secret mid sk-secret end";
        for cut in 0..=text.len() {
            assert_eq!(run(&[&text[..cut], &text[cut..]], "sk-secret").await, want, "cut {cut}");
        }
        // One byte at a time.
        let bytes: Vec<String> = text.chars().map(String::from).collect();
        let refs: Vec<&str> = bytes.iter().map(String::as_str).collect();
        assert_eq!(run(&refs, "sk-secret").await, want);
    }

    #[tokio::test]
    async fn a_prefix_of_the_key_at_the_end_is_sent() {
        assert_eq!(run(&["abc sk-sec"], "sk-secret").await, "abc sk-sec");
        assert_eq!(run(&["sk-sk-secret"], "sk-secret").await, "sk-[redacted]");
    }

    #[tokio::test]
    async fn the_held_bytes_go_out_before_an_error() {
        let items: Vec<Result<Bytes, StreamReadError>> = vec![Ok(Bytes::from_static(b"abc sk")), Err(StreamReadError::Idle(std::time::Duration::from_secs(1)))];
        let out: Vec<_> = scrub_stream(futures::stream::iter(items).boxed(), key("sk-secret")).collect().await;
        assert_eq!(out.len(), 2, "{out:?}");
        assert_eq!(out[0].as_ref().unwrap().as_ref(), b"abc sk");
        assert!(out[1].is_err());
    }
}
