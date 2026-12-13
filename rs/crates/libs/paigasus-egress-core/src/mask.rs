// SPDX-License-Identifier: Apache-2.0

//! The response masker: no form of an injected secret leaves the sidecar in a response.
//!
//! A masker works on a stream. It replaces every byte that lies inside an occurrence of a form
//! with `*`, so the length of the response does not change. It holds back the last bytes of a
//! chunk when they could start an occurrence that the next chunk completes.

use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE, URL_SAFE_NO_PAD};
use bytes::Bytes;
use http::{HeaderMap, HeaderValue};
use http_body::{Body, Frame, SizeHint};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_encode};
use zeroize::Zeroizing;

/// RFC 3986 unreserved characters stay as they are; every other byte is encoded.
const ENCODE: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_').remove(b'~');

/// The byte forms of a secret that the masker removes from a response: the secret, standard
/// base64, base64url (padded and not), percent encoding (upper and lower case hex) and, for a
/// `Basic` credential, `base64(user:secret)`. Duplicates and empty forms are left out.
pub fn mask_forms(secret: &[u8], basic_user: Option<&str>) -> Vec<Zeroizing<Vec<u8>>> {
    let mut forms: Vec<Zeroizing<Vec<u8>>> = Vec::new();
    let mut add = |form: Vec<u8>| {
        let form = Zeroizing::new(form);
        if !form.is_empty() && !forms.iter().any(|f| f.as_slice() == form.as_slice()) {
            forms.push(form);
        }
    };
    add(secret.to_vec());
    add(STANDARD.encode(secret).into_bytes());
    add(URL_SAFE.encode(secret).into_bytes());
    add(URL_SAFE_NO_PAD.encode(secret).into_bytes());
    let upper = percent_encode(secret, ENCODE).to_string().into_bytes();
    if upper != secret {
        // Lower-case only the two hex digits after each `%`.
        let mut lower = upper.clone();
        let mut i = 0;
        while i < lower.len() {
            if lower[i] == b'%' {
                lower[i + 1..i + 3].make_ascii_lowercase();
                i += 3;
            } else {
                i += 1;
            }
        }
        add(upper);
        add(lower);
    }
    if let Some(user) = basic_user {
        let mut pair = Zeroizing::new(Vec::with_capacity(user.len() + 1 + secret.len()));
        pair.extend_from_slice(user.as_bytes());
        pair.push(b':');
        pair.extend_from_slice(secret);
        add(STANDARD.encode(&*pair).into_bytes());
    }
    forms
}

/// A streaming masker. Feed chunks to `push`, then call `finish` at the end of the stream.
pub struct Masker {
    forms: Vec<Zeroizing<Vec<u8>>>,
    longest: usize,
    /// The bytes held back from earlier chunks, at most `longest - 1`.
    carry: Zeroizing<Vec<u8>>,
    /// `carry_covered[i]`: carry byte `i` lies inside an occurrence that already matched.
    carry_covered: Vec<bool>,
}

impl Masker {
    pub fn new(forms: &[Zeroizing<Vec<u8>>]) -> Masker {
        let forms: Vec<Zeroizing<Vec<u8>>> = forms.iter().filter(|f| !f.is_empty()).cloned().collect();
        let longest = forms.iter().map(|f| f.len()).max().unwrap_or(0);
        Masker {
            forms,
            longest,
            carry: Zeroizing::new(Vec::new()),
            carry_covered: Vec::new(),
        }
    }

    /// Mask `chunk`. The result holds the bytes that cannot be part of a later match.
    pub fn push(&mut self, chunk: &[u8]) -> Bytes {
        if self.forms.is_empty() {
            return Bytes::copy_from_slice(chunk);
        }
        let mut buf = Zeroizing::new(Vec::with_capacity(self.carry.len() + chunk.len()));
        buf.extend_from_slice(&self.carry);
        buf.extend_from_slice(chunk);
        let n = buf.len();
        // `covered[i]`: byte `i` lies inside an occurrence of any form.
        let mut covered = vec![false; n];
        covered[..self.carry_covered.len()].copy_from_slice(&self.carry_covered);
        for i in 0..n {
            for form in &self.forms {
                if buf[i..].starts_with(form) {
                    covered[i..i + form.len()].fill(true);
                }
            }
        }
        // Hold back from the first position in the last `longest - 1` bytes where the rest of
        // the buffer is a proper prefix of a form.
        let mut hold = n;
        for i in n.saturating_sub(self.longest - 1)..n {
            if self.forms.iter().any(|f| f.len() > n - i && f.starts_with(&buf[i..])) {
                hold = i;
                break;
            }
        }
        let out: Vec<u8> = (0..hold).map(|i| if covered[i] { b'*' } else { buf[i] }).collect();
        self.carry_covered = covered[hold..].to_vec();
        self.carry = Zeroizing::new(buf[hold..].to_vec());
        Bytes::from(out)
    }

    /// Release the held bytes at the end of the stream. A partial prefix is not a match.
    pub fn finish(&mut self) -> Bytes {
        let out: Vec<u8> = self
            .carry
            .iter()
            .enumerate()
            .map(|(i, b)| if self.carry_covered.get(i).copied().unwrap_or(false) { b'*' } else { *b })
            .collect();
        self.carry = Zeroizing::new(Vec::new());
        self.carry_covered = Vec::new();
        Bytes::from(out)
    }
}

/// Mask every form in a header value (or trailer value).
pub fn mask_header_value(value: &HeaderValue, forms: &[Zeroizing<Vec<u8>>]) -> HeaderValue {
    let mut masker = Masker::new(forms);
    let mut out = masker.push(value.as_bytes()).to_vec();
    out.extend_from_slice(&masker.finish());
    // `*` is a valid header byte, and the length and the other bytes did not change.
    let mut masked = HeaderValue::from_bytes(&out).unwrap_or_else(|_| HeaderValue::from_static(""));
    masked.set_sensitive(value.is_sensitive());
    masked
}

fn mask_trailers(trailers: &HeaderMap, forms: &[Zeroizing<Vec<u8>>]) -> HeaderMap {
    let mut out = HeaderMap::with_capacity(trailers.len());
    for (name, value) in trailers {
        out.append(name.clone(), mask_header_value(value, forms));
    }
    out
}

/// A response body whose data and trailers pass through a `Masker`.
pub struct MaskedBody<B> {
    inner: Pin<Box<B>>,
    /// The forms for trailers. They can differ from the data forms: a compressed body is not
    /// masked, but its trailers still are.
    trailer_forms: Arc<[Zeroizing<Vec<u8>>]>,
    masker: Masker,
    /// Trailers that wait for the held-back data to go out first.
    pending: Option<Frame<Bytes>>,
    done: bool,
}

impl<B> MaskedBody<B> {
    pub fn new(inner: B, forms: Arc<[Zeroizing<Vec<u8>>]>) -> Self {
        Self::with_trailer_forms(inner, Arc::clone(&forms), forms)
    }

    /// Mask the data with `data_forms` and the trailers with `trailer_forms`.
    pub fn with_trailer_forms(inner: B, data_forms: Arc<[Zeroizing<Vec<u8>>]>, trailer_forms: Arc<[Zeroizing<Vec<u8>>]>) -> Self {
        let masker = Masker::new(&data_forms);
        MaskedBody {
            inner: Box::pin(inner),
            trailer_forms,
            masker,
            pending: None,
            done: false,
        }
    }
}

impl<B: Body<Data = Bytes>> Body for MaskedBody<B> {
    type Data = Bytes;
    type Error = B::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, B::Error>>> {
        let this = &mut *self;
        loop {
            if let Some(frame) = this.pending.take() {
                return Poll::Ready(Some(Ok(frame)));
            }
            if this.done {
                return Poll::Ready(None);
            }
            match this.inner.as_mut().poll_frame(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Some(Err(e))) => return Poll::Ready(Some(Err(e))),
                Poll::Ready(None) => {
                    this.done = true;
                    let rest = this.masker.finish();
                    if !rest.is_empty() {
                        return Poll::Ready(Some(Ok(Frame::data(rest))));
                    }
                }
                Poll::Ready(Some(Ok(frame))) => match frame.into_data() {
                    Ok(data) => {
                        let out = this.masker.push(&data);
                        if !out.is_empty() {
                            return Poll::Ready(Some(Ok(Frame::data(out))));
                        }
                    }
                    Err(frame) => match frame.into_trailers() {
                        Ok(trailers) => {
                            this.done = true;
                            this.pending = Some(Frame::trailers(mask_trailers(&trailers, &this.trailer_forms)));
                            let rest = this.masker.finish();
                            if !rest.is_empty() {
                                return Poll::Ready(Some(Ok(Frame::data(rest))));
                            }
                        }
                        Err(other) => return Poll::Ready(Some(Ok(other))),
                    },
                },
            }
        }
    }

    fn is_end_stream(&self) -> bool {
        self.pending.is_none() && (self.done || self.inner.is_end_stream() && self.masker.carry.is_empty())
    }

    fn size_hint(&self) -> SizeHint {
        // The held bytes are still to come out, so they count in the remaining size.
        let held = self.masker.carry.len() as u64;
        let inner = self.inner.size_hint();
        let mut hint = SizeHint::new();
        hint.set_lower(inner.lower().saturating_add(held));
        if let Some(upper) = inner.upper().and_then(|u| u.checked_add(held)) {
            hint.set_upper(upper);
        }
        hint
    }
}

#[cfg(test)]
mod tests {
    use futures::executor::block_on;
    use http::HeaderMap;
    use http_body_util::{BodyExt as _, StreamBody};

    use super::*;

    const SECRET: &[u8] = b"s3cr/t+key=value ~x";

    fn zs(v: &[&[u8]]) -> Vec<Zeroizing<Vec<u8>>> {
        v.iter().map(|b| Zeroizing::new(b.to_vec())).collect()
    }

    fn run(forms: &[Zeroizing<Vec<u8>>], chunks: &[&[u8]]) -> Vec<u8> {
        let mut m = Masker::new(forms);
        let mut out = Vec::new();
        for c in chunks {
            out.extend_from_slice(&m.push(c));
        }
        out.extend_from_slice(&m.finish());
        out
    }

    #[test]
    fn a_match_after_a_prefix_in_the_held_bytes_is_still_masked() {
        // The whole input is a proper prefix of the long form, so it is held to the end. The short
        // form matches inside it, after a leading byte pair that no form covers.
        let forms = zs(&[b"secret", b"aasecretZZ"]);
        let out = run(&forms, &[b"aasecret"]);
        assert!(!find(&out, b"secret"), "{out:?}");
        let masked = mask_header_value(&HeaderValue::from_static("aasecret"), &forms);
        assert!(!find(masked.as_bytes(), b"secret"));
    }

    fn find(hay: &[u8], needle: &[u8]) -> bool {
        hay.windows(needle.len()).any(|w| w == needle)
    }

    #[test]
    fn each_form_is_masked_with_the_same_length() {
        let forms = mask_forms(SECRET, None);
        let enc = |s: &str| s.as_bytes().to_vec();
        let expected: Vec<Vec<u8>> = vec![
            SECRET.to_vec(),
            enc(&STANDARD.encode(SECRET)),
            enc(&URL_SAFE.encode(SECRET)),
            enc(&URL_SAFE_NO_PAD.encode(SECRET)),
            enc("s3cr%2Ft%2Bkey%3Dvalue%20~x"),
            enc("s3cr%2ft%2bkey%3dvalue%20~x"),
        ];
        for want in &expected {
            assert!(forms.iter().any(|f| f.as_slice() == want.as_slice()), "form missing: {}", String::from_utf8_lossy(want));
        }
        for form in &expected {
            let mut body = b"head ".to_vec();
            body.extend_from_slice(form);
            body.extend_from_slice(b" tail");
            let out = run(&forms, &[&body]);
            assert_eq!(out.len(), body.len(), "length for {}", String::from_utf8_lossy(form));
            let mut want = b"head ".to_vec();
            want.extend(std::iter::repeat_n(b'*', form.len()));
            want.extend_from_slice(b" tail");
            assert_eq!(out, want);
            for f in &forms {
                assert!(!find(&out, f), "a form is left");
            }
        }
    }

    #[test]
    fn the_forms_are_exactly_the_named_ones_without_duplicates() {
        // No byte needs encoding and standard equals url-safe here: one base64 form, no percent form.
        let forms = mask_forms(b"abc", None);
        let as_str: Vec<String> = forms.iter().map(|f| String::from_utf8(f.to_vec()).unwrap()).collect();
        assert_eq!(as_str, vec!["abc", "YWJj"]);
        // 0xff percent-encodes byte-wise, in both cases of hex.
        let forms = mask_forms(&[0xff, b'a'], None);
        assert!(forms.iter().any(|f| f.as_slice() == b"%FFa"));
        assert!(forms.iter().any(|f| f.as_slice() == b"%ffa"));
        // Upper and lower case hex are equal when the escape has no letter: one form.
        let forms = mask_forms(b"a b", None);
        assert_eq!(forms.iter().filter(|f| f.as_slice() == b"a%20b").count(), 1);
        // RFC 3986 unreserved characters are never encoded.
        let forms = mask_forms(b"a-._~Z9", None);
        assert!(!forms.iter().any(|f| find(f, b"%")));
    }

    #[test]
    fn the_basic_encoding_is_masked() {
        let forms = mask_forms(b"hunter2-secret", Some("bot"));
        let pair = STANDARD.encode(b"bot:hunter2-secret");
        assert!(forms.iter().any(|f| f.as_slice() == pair.as_bytes()));
        let body = format!("{{\"auth\":\"Basic {pair}\"}}");
        let out = run(&forms, &[body.as_bytes()]);
        assert_eq!(out.len(), body.len());
        assert!(!find(&out, pair.as_bytes()));
        assert_eq!(String::from_utf8(out).unwrap(), format!("{{\"auth\":\"Basic {}\"}}", "*".repeat(pair.len())));
        // Without a user there is no pair form.
        let forms = mask_forms(b"hunter2-secret", None);
        assert!(!forms.iter().any(|f| f.as_slice() == pair.as_bytes()));
    }

    #[test]
    fn a_match_across_chunk_boundaries_is_masked() {
        let forms = mask_forms(SECRET, Some("bot"));
        for form in &forms {
            let mut body = b"aa".to_vec();
            body.extend_from_slice(form);
            body.extend_from_slice(b"zz");
            for cut in 3..(2 + form.len()) {
                let out = run(&forms, &[&body[..cut], &body[cut..]]);
                assert_eq!(out.len(), body.len());
                assert!(!find(&out, form), "form leaked at cut {cut}");
                assert_eq!(&out[..2], b"aa");
                assert_eq!(&out[2 + form.len()..], b"zz");
            }
            let singles: Vec<&[u8]> = body.chunks(1).collect();
            let out = run(&forms, &singles);
            assert!(!find(&out, form));
            assert_eq!(out.len(), body.len());
        }
    }

    #[test]
    fn a_secret_at_the_very_end_is_masked_by_finish() {
        let forms = zs(&[b"endsecret"]);
        let mut m = Masker::new(&forms);
        let first = m.push(b"xx endsecret");
        let rest = m.finish();
        assert!(!find(&first, b"endsecret"));
        assert_eq!([first.to_vec(), rest.to_vec()].concat(), b"xx *********");
        // A possible prefix at the end is held back, then released unchanged by finish.
        let mut m = Masker::new(&forms);
        let a = m.push(b"xx ends");
        let b = m.finish();
        assert_eq!([a.to_vec(), b.to_vec()].concat(), b"xx ends");
        assert!(a.len() < 7, "a possible prefix is held back");
        // The carry holds at most longest - 1 bytes.
        let mut m = Masker::new(&forms);
        let a = m.push(b"xxxxxxxxxxend");
        assert!(a.len() >= 13 - 8);
    }

    #[test]
    fn overlapping_and_adjacent_occurrences_are_masked() {
        let forms = zs(&[b"aba"]);
        // Overlapping occurrences: every covered byte is masked, not only the leftmost match.
        assert_eq!(run(&forms, &[b"xababax"]), b"x*****x");
        let body = b"abababa";
        for cut in 1..7 {
            assert_eq!(run(&forms, &[&body[..cut], &body[cut..]]), b"*******", "cut {cut}");
        }
        let forms = zs(&[b"key"]);
        assert_eq!(run(&forms, &[b"keykeykey!"]), b"*********!");
        let body = b"keykeykey";
        for cut in 1..9 {
            assert_eq!(run(&forms, &[&body[..cut], &body[cut..]]), b"*********", "cut {cut}");
        }
        // Two different forms that overlap each other.
        let forms = zs(&[b"abcd", b"cdef"]);
        assert_eq!(run(&forms, &[b"abcdef"]), b"******");
        assert_eq!(run(&forms, &[b"abc", b"def"]), b"******");
        // A match whose tail lies in the carry of the next push stays masked.
        let forms = zs(&[b"abc", b"cdefgh"]);
        assert_eq!(run(&forms, &[b"abcdef", b"gh!"]), b"********!");
        // A byte of a finished match that sits in the carry stays masked when the other form fails.
        assert_eq!(run(&forms, &[b"abcdef", b"xx!"]), b"***defxx!");
        assert_eq!(run(&forms, &[b"abcdef"]), b"***def");
    }

    #[test]
    fn bytes_without_a_match_pass_unchanged_and_in_order() {
        let forms = mask_forms(SECRET, Some("bot"));
        let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
        let data: Vec<u8> = (0..1024 * 1024)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                (x >> 24) as u8
            })
            .collect();
        let chunks: Vec<&[u8]> = data.chunks(1000).collect();
        assert_eq!(run(&forms, &chunks), data);
    }

    #[test]
    fn empty_forms_and_no_forms_change_nothing() {
        assert_eq!(run(&zs(&[b""]), &[b"abc", b"def"]), b"abcdef");
        assert_eq!(run(&[], &[b"abc"]), b"abc");
    }

    #[test]
    fn a_header_value_is_masked() {
        let forms = mask_forms(b"tok-123456", None);
        let v = HeaderValue::from_static("Bearer tok-123456; id=1");
        assert_eq!(mask_header_value(&v, &forms), "Bearer **********; id=1");
        let v = HeaderValue::from_static("nothing here");
        assert_eq!(mask_header_value(&v, &forms), "nothing here");
        let mut v = HeaderValue::from_static("tok-123456");
        v.set_sensitive(true);
        assert!(mask_header_value(&v, &forms).is_sensitive());
    }

    type Frames = futures::stream::Iter<std::vec::IntoIter<Result<Frame<Bytes>, std::convert::Infallible>>>;

    fn body_of(frames: Vec<Frame<Bytes>>) -> StreamBody<Frames> {
        StreamBody::new(futures::stream::iter(frames.into_iter().map(Ok).collect::<Vec<_>>()))
    }

    #[test]
    fn masked_body_masks_data_across_frames_and_the_trailers() {
        let forms: Arc<[Zeroizing<Vec<u8>>]> = mask_forms(b"tok-123456", None).into();
        let mut trailers = HeaderMap::new();
        trailers.insert("x-echo", HeaderValue::from_static("tok-123456"));
        let inner = body_of(vec![
            Frame::data(Bytes::from_static(b"hello tok-12")),
            Frame::data(Bytes::from_static(b"3456 bye")),
            Frame::trailers(trailers),
        ]);
        let mut body = MaskedBody::new(inner, forms);
        let mut data = Vec::new();
        let mut got_trailers = None;
        block_on(async {
            while let Some(frame) = body.frame().await {
                match frame.unwrap().into_data() {
                    Ok(d) => {
                        assert!(got_trailers.is_none(), "data after trailers");
                        data.extend_from_slice(&d);
                    }
                    Err(f) => got_trailers = Some(f.into_trailers().unwrap()),
                }
            }
        });
        assert_eq!(data, b"hello ********** bye");
        assert_eq!(got_trailers.unwrap()["x-echo"], "**********");
    }

    #[test]
    fn trailers_are_masked_when_the_data_forms_are_empty() {
        let forms: Arc<[Zeroizing<Vec<u8>>]> = mask_forms(b"tok-123456", None).into();
        let none: Arc<[Zeroizing<Vec<u8>>]> = Arc::from(Vec::new());
        let mut trailers = HeaderMap::new();
        trailers.insert("x-echo", HeaderValue::from_static("tok-123456"));
        let inner = body_of(vec![Frame::data(Bytes::from_static(b"tok-123456")), Frame::trailers(trailers)]);
        let mut body = MaskedBody::with_trailer_forms(inner, none, forms);
        let mut data = Vec::new();
        let mut got = None;
        block_on(async {
            while let Some(frame) = body.frame().await {
                match frame.unwrap().into_data() {
                    Ok(d) => data.extend_from_slice(&d),
                    Err(f) => got = Some(f.into_trailers().unwrap()),
                }
            }
        });
        assert_eq!(data, b"tok-123456", "the data is not masked");
        assert_eq!(got.unwrap()["x-echo"], "**********");
    }

    #[test]
    fn the_size_hint_counts_the_held_bytes() {
        let forms: Arc<[Zeroizing<Vec<u8>>]> = zs(&[b"secret"]).into();
        let inner = body_of(vec![Frame::data(Bytes::from_static(b"head sec"))]);
        let mut body = MaskedBody::new(inner, forms);
        // The inner stream has no hint here, so the lower bound is the held bytes alone.
        let first = block_on(body.frame()).unwrap().unwrap().into_data().unwrap();
        assert_eq!(&first[..], b"head ");
        let hint = body.size_hint();
        assert_eq!(hint.lower(), 3, "the held bytes are still to come");
        assert_eq!(hint.upper(), None, "an unknown upper bound stays unknown");

        let forms: Arc<[Zeroizing<Vec<u8>>]> = zs(&[b"secret"]).into();
        let mut body = MaskedBody::new(http_body_util::Full::new(Bytes::from_static(b"head sec")), forms);
        assert_eq!(body.size_hint().exact(), Some(8));
        let first = block_on(body.frame()).unwrap().unwrap().into_data().unwrap();
        assert_eq!(&first[..], b"head ");
        assert_eq!(body.size_hint().exact(), Some(3));
    }

    #[test]
    fn masked_body_releases_a_held_prefix_at_the_end_of_the_stream() {
        let forms: Arc<[Zeroizing<Vec<u8>>]> = zs(&[b"secretvalue"]).into();
        let inner = body_of(vec![Frame::data(Bytes::from_static(b"abc secret"))]);
        let collected = block_on(MaskedBody::new(inner, forms).collect()).unwrap().to_bytes();
        assert_eq!(&collected[..], b"abc secret");
    }

    #[test]
    fn masked_body_releases_held_data_before_the_trailers() {
        let forms: Arc<[Zeroizing<Vec<u8>>]> = zs(&[b"secretvalue"]).into();
        let mut t = HeaderMap::new();
        t.insert("x-a", HeaderValue::from_static("plain"));
        let inner = body_of(vec![Frame::data(Bytes::from_static(b"abc secret")), Frame::trailers(t)]);
        let mut body = MaskedBody::new(inner, forms);
        let mut data = Vec::new();
        let mut trailers_seen = false;
        block_on(async {
            while let Some(frame) = body.frame().await {
                match frame.unwrap().into_data() {
                    Ok(d) => {
                        assert!(!trailers_seen, "data after the trailers");
                        data.extend_from_slice(&d);
                    }
                    Err(_) => trailers_seen = true,
                }
            }
        });
        assert!(trailers_seen);
        assert_eq!(data, b"abc secret");
    }

    struct Hinted(SizeHint);
    impl http_body::Body for Hinted {
        type Data = Bytes;
        type Error = std::convert::Infallible;
        fn poll_frame(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
            Poll::Ready(None)
        }
        fn size_hint(&self) -> SizeHint {
            self.0
        }
    }

    #[test]
    fn masked_body_preserves_size_hint_and_trailers() {
        let forms: Arc<[Zeroizing<Vec<u8>>]> = zs(&[b"secretvalue"]).into();
        let mut hint = SizeHint::new();
        hint.set_lower(5);
        hint.set_upper(42);
        let h = MaskedBody::new(Hinted(hint), forms.clone()).size_hint();
        assert_eq!((h.lower(), h.upper()), (5, Some(42)));
        assert_eq!(MaskedBody::new(Hinted(SizeHint::with_exact(9)), forms.clone()).size_hint().exact(), Some(9));
        // Trailers that hold no secret pass through unchanged, with every value of a repeated name.
        let mut t = HeaderMap::new();
        t.insert("x-a", HeaderValue::from_static("plain"));
        t.append("x-a", HeaderValue::from_static("plain2"));
        let mut body = MaskedBody::new(body_of(vec![Frame::trailers(t.clone())]), forms);
        let frame = block_on(body.frame()).unwrap().unwrap();
        assert_eq!(frame.into_trailers().unwrap(), t);
        assert!(block_on(body.frame()).is_none());
    }
}
