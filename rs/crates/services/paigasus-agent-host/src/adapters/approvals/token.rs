// SPDX-License-Identifier: Apache-2.0

//! The approval token: `v1.<b64url(id ‖ nonce)>.<b64url(mac)>`, base64url with no padding.
//!
//! The MAC is HMAC-SHA256 (`aws_lc_rs::hmac`) over length-prefixed fields: each field is a
//! 4-byte big-endian length, then its bytes. The order is `paigasus-approval-v1`, `inbox_id`,
//! `thread_id`, `id`, `deferral_id`, `call_id`, `args_hash`, `expires_at` and `nonce`. A UUID is
//! 16 raw bytes, the hash is 32 raw bytes, and `expires_at` is the decimal text of Unix seconds.
//!
//! A format error gives `None`, never a reason, so every bad token gets the same answer. No
//! `Debug` output of this module holds a key, a nonce or a MAC.

use std::path::Path;

use aws_lc_rs::constant_time::verify_slices_are_equal;
use aws_lc_rs::hmac;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use jiff::Timestamp;
use paigasus_agent_host_core::deferral::ArgsHash;
use paigasus_agent_host_core::ids::{CallId, DeferralId, InboxId, PendingCallId, ThreadId};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::config::ConfigError;

/// The smallest key, in bytes.
pub const MIN_KEY_BYTES: usize = 32;

/// The largest key file, in bytes.
pub const MAX_KEY_BYTES: usize = 4096;

/// The first MAC field. It binds the MAC to this token version.
const MAC_LABEL: &[u8] = b"paigasus-approval-v1";

/// The version prefix of a token.
const PREFIX: &str = "v1.";

/// The base64url length of 32 bytes with no padding.
const PART_CHARS: usize = 43;

/// The keys of the tokens. The current key signs and verifies. The previous key only verifies,
/// for a two-phase key rotation.
pub struct TokenKeys {
    current: hmac::Key,
    previous: Option<hmac::Key>,
}

impl std::fmt::Debug for TokenKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenKeys")
            .field("current", &"<redacted>")
            .field("previous", &self.previous.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// Read one key file. The whole file is the key. It must hold from [`MIN_KEY_BYTES`] to
/// [`MAX_KEY_BYTES`] bytes.
fn read_key_file(key: &'static str, path: &Path) -> Result<Zeroizing<Vec<u8>>, ConfigError> {
    use std::io::Read as _;
    let read_err = || ConfigError::ApprovalsKeyRead { key, path: path.to_path_buf() };
    let file = std::fs::File::open(path).map_err(|_| read_err())?;
    // The buffer has its full size before the read, so the read does not grow it. A growth frees
    // the old buffer, and `Zeroizing` does not clear freed memory.
    let mut bytes = Zeroizing::new(Vec::with_capacity(MAX_KEY_BYTES + 1));
    // Read at most one byte more than the cap, so a wrong path (a log, a device) costs little.
    file.take(MAX_KEY_BYTES as u64 + 1).read_to_end(&mut bytes).map_err(|_| read_err())?;
    if bytes.len() > MAX_KEY_BYTES {
        return Err(ConfigError::ApprovalsKeyLong { key, path: path.to_path_buf() });
    }
    if bytes.len() < MIN_KEY_BYTES {
        return Err(ConfigError::ApprovalsKeyShort { key, path: path.to_path_buf() });
    }
    Ok(bytes)
}

impl TokenKeys {
    /// Read the key files of `[approvals]`. Each file must exist and hold at least 32 bytes.
    ///
    /// # Errors
    /// `ConfigError::ApprovalsKeyRead` or `ConfigError::ApprovalsKeyShort`. The error names the
    /// key and the path, never the content.
    pub fn from_files(current: &Path, previous: Option<&Path>) -> Result<Self, ConfigError> {
        let current = read_key_file("approvals.token_key_file", current)?;
        let previous = previous.map(|p| read_key_file("approvals.previous_token_key_file", p)).transpose()?;
        Ok(Self::from_bytes(&current, previous.as_deref().map(Vec::as_slice)))
    }

    /// Build the keys from raw bytes. The length check is the job of [`TokenKeys::from_files`].
    #[must_use]
    pub fn from_bytes(current: &[u8], previous: Option<&[u8]>) -> Self {
        Self {
            current: hmac::Key::new(hmac::HMAC_SHA256, current),
            previous: previous.map(|p| hmac::Key::new(hmac::HMAC_SHA256, p)),
        }
    }
}

/// The fields of the MAC. The verifier takes them from the stored row, never from the token.
/// `Debug` does not show the nonce.
#[derive(Clone, Copy)]
pub struct MacFields<'a> {
    pub inbox: &'a InboxId,
    pub thread: ThreadId,
    pub id: PendingCallId,
    pub deferral_id: &'a DeferralId,
    pub call_id: &'a CallId,
    pub args_hash: &'a ArgsHash,
    pub expires_at: Timestamp,
    pub nonce: &'a [u8; 16],
}

impl std::fmt::Debug for MacFields<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MacFields")
            .field("inbox", self.inbox)
            .field("thread", &self.thread)
            .field("id", &self.id)
            .field("deferral_id", self.deferral_id)
            .field("call_id", self.call_id)
            .field("args_hash", self.args_hash)
            .field("expires_at", &self.expires_at)
            .field("nonce", &"<redacted>")
            .finish()
    }
}

fn push_field(out: &mut Vec<u8>, field: &[u8]) {
    let len = u32::try_from(field.len()).expect("a MAC field is shorter than 4 GiB");
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(field);
}

/// The MAC input: the length-prefixed fields in the fixed order.
fn mac_input(f: &MacFields<'_>) -> Vec<u8> {
    let mut out = Vec::with_capacity(256);
    push_field(&mut out, MAC_LABEL);
    push_field(&mut out, f.inbox.uuid().as_bytes());
    push_field(&mut out, f.thread.uuid().as_bytes());
    push_field(&mut out, f.id.uuid().as_bytes());
    push_field(&mut out, f.deferral_id.as_str().as_bytes());
    push_field(&mut out, f.call_id.as_str().as_bytes());
    push_field(&mut out, f.args_hash.as_bytes());
    push_field(&mut out, f.expires_at.as_second().to_string().as_bytes());
    push_field(&mut out, f.nonce);
    out
}

/// Sign the fields with the current key and give the token text.
#[must_use]
pub fn sign(keys: &TokenKeys, f: &MacFields<'_>) -> String {
    let tag = hmac::sign(&keys.current, &mac_input(f));
    let mut body = [0u8; 32];
    body[..16].copy_from_slice(f.id.uuid().as_bytes());
    body[16..].copy_from_slice(f.nonce);
    format!("{PREFIX}{}.{}", URL_SAFE_NO_PAD.encode(body), URL_SAFE_NO_PAD.encode(tag.as_ref()))
}

/// A token in parts. `Debug` shows only the row id: the nonce and the MAC make the token.
/// It has no `PartialEq`, so nothing compares a token with a non-constant-time `==`.
#[derive(Clone, Copy)]
pub struct ParsedToken {
    pub id: PendingCallId,
    pub nonce: [u8; 16],
    mac: [u8; 32],
}

impl std::fmt::Debug for ParsedToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ParsedToken").field("id", &self.id).field("nonce", &"<redacted>").field("mac", &"<redacted>").finish()
    }
}

/// Decode one part: exactly 43 base64url characters with no padding, which give 32 bytes.
fn decode_part(part: &str) -> Option<[u8; 32]> {
    // The decode and the 32-byte check below refuse every other length too. This check runs
    // first so that a long path costs no decode work.
    if part.len() != PART_CHARS {
        return None;
    }
    let bytes = URL_SAFE_NO_PAD.decode(part).ok()?;
    bytes.try_into().ok()
}

/// Read a token. Any format error gives `None`: a wrong prefix, a missing or extra part, a
/// wrong length, padding, a character outside base64url, or a trailing `/`.
#[must_use]
pub fn parse(token: &str) -> Option<ParsedToken> {
    let rest = token.strip_prefix(PREFIX)?;
    let mut parts = rest.split('.');
    let (body, mac, extra) = (parts.next()?, parts.next()?, parts.next());
    if extra.is_some() {
        return None;
    }
    let body = decode_part(body)?;
    let mac = decode_part(mac)?;
    let mut id = [0u8; 16];
    id.copy_from_slice(&body[..16]);
    let mut nonce = [0u8; 16];
    nonce.copy_from_slice(&body[16..]);
    Some(ParsedToken {
        id: PendingCallId::from_uuid(Uuid::from_bytes(id)),
        nonce,
        mac,
    })
}

/// Check a token against the fields of the stored row. The MAC check is `hmac::verify` (constant
/// time), with the current key first and the previous key second. The id and the nonce of the
/// token must equal the fields; the nonce compare is constant time too.
#[must_use]
pub fn verify(keys: &TokenKeys, t: &ParsedToken, f: &MacFields<'_>) -> bool {
    let input = mac_input(f);
    let mac_ok = hmac::verify(&keys.current, &input, &t.mac).is_ok() || keys.previous.as_ref().is_some_and(|k| hmac::verify(k, &input, &t.mac).is_ok());
    let nonce_ok = verify_slices_are_equal(&t.nonce, f.nonce).is_ok();
    // `&`, not `&&`: every check runs.
    mac_ok & nonce_ok & (t.id == f.id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::hmac::{KeyInit, Mac};

    const KEY: &[u8; 32] = b"0123456789abcdef0123456789abcdef";
    const OTHER_KEY: &[u8; 32] = b"fedcba9876543210fedcba9876543210";
    const NONCE: [u8; 16] = [7; 16];

    struct Row {
        inbox: InboxId,
        thread: ThreadId,
        id: PendingCallId,
        deferral_id: DeferralId,
        call_id: CallId,
        args_hash: ArgsHash,
        expires_at: Timestamp,
        nonce: [u8; 16],
    }

    fn row() -> Row {
        Row {
            inbox: InboxId::new(Uuid::from_u128(1), Uuid::from_u128(2)),
            thread: ThreadId::from_uuid(Uuid::from_u128(3)),
            id: PendingCallId::from_uuid(Uuid::from_u128(0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10)),
            deferral_id: DeferralId::parse("def-1").unwrap(),
            call_id: CallId::parse("call_1").unwrap(),
            args_hash: ArgsHash::from_bytes([0xab; 32]),
            expires_at: "2026-12-18T10:00:01Z".parse().unwrap(),
            nonce: NONCE,
        }
    }

    fn fields(r: &Row) -> MacFields<'_> {
        MacFields {
            inbox: &r.inbox,
            thread: r.thread,
            id: r.id,
            deferral_id: &r.deferral_id,
            call_id: &r.call_id,
            args_hash: &r.args_hash,
            expires_at: r.expires_at,
            nonce: &r.nonce,
        }
    }

    fn keys() -> TokenKeys {
        TokenKeys::from_bytes(KEY, None)
    }

    fn checks(keys: &TokenKeys, token: &str, r: &Row) -> bool {
        parse(token).is_some_and(|t| verify(keys, &t, &fields(r)))
    }

    #[test]
    fn a_signed_token_verifies() {
        let r = row();
        let token = sign(&keys(), &fields(&r));
        let parsed = parse(&token).expect("a signed token parses");
        assert_eq!(parsed.id, r.id);
        assert_eq!(parsed.nonce, NONCE);
        assert!(verify(&keys(), &parsed, &fields(&r)));
    }

    #[test]
    fn the_mac_matches_the_hmac_oracle() {
        let r = row();
        let mut msg = Vec::new();
        let lp = |m: &mut Vec<u8>, b: &[u8]| {
            m.extend_from_slice(&(b.len() as u32).to_be_bytes());
            m.extend_from_slice(b);
        };
        lp(&mut msg, b"paigasus-approval-v1");
        lp(&mut msg, &Uuid::from_u128(2).into_bytes());
        lp(&mut msg, &Uuid::from_u128(3).into_bytes());
        lp(&mut msg, &Uuid::from_u128(0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10).into_bytes());
        lp(&mut msg, b"def-1");
        lp(&mut msg, b"call_1");
        lp(&mut msg, &[0xab; 32]);
        lp(&mut msg, b"1797588001");
        lp(&mut msg, &NONCE);
        let mut mac = <::hmac::Hmac<sha2::Sha256> as KeyInit>::new_from_slice(KEY).unwrap();
        mac.update(&msg);
        let oracle = mac.finalize().into_bytes();

        let token = sign(&keys(), &fields(&r));
        let mac_part = token.rsplit('.').next().unwrap();
        assert_eq!(URL_SAFE_NO_PAD.decode(mac_part).unwrap(), oracle.as_slice());
        let mut body = Vec::from(Uuid::from_u128(0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10).into_bytes());
        body.extend_from_slice(&NONCE);
        assert_eq!(token, format!("v1.{}.{}", URL_SAFE_NO_PAD.encode(&body), URL_SAFE_NO_PAD.encode(oracle)));
    }

    /// Change one base64url character of `part` (0, 1 or 2) at `index`.
    fn flip(token: &str, part: usize, index: usize) -> String {
        let mut parts: Vec<String> = token.split('.').map(str::to_owned).collect();
        let mut chars: Vec<char> = parts[part].chars().collect();
        chars[index] = if chars[index] == 'A' { 'B' } else { 'A' };
        parts[part] = chars.into_iter().collect();
        parts.join(".")
    }

    #[test]
    fn a_changed_byte_does_not_verify() {
        let r = row();
        let token = sign(&keys(), &fields(&r));
        assert!(checks(&keys(), &token, &r));
        // The prefix.
        assert!(!checks(&keys(), &token.replacen("v1.", "v2.", 1), &r));
        // The id half and the nonce half of the body, and the MAC. Index 30 is inside the
        // nonce (bytes 16..32 start at character 21.3).
        for (part, index) in [(1, 0), (1, 10), (1, 30), (1, 42), (2, 0), (2, 20), (2, 42)] {
            let changed = flip(&token, part, index);
            assert_ne!(changed, token);
            assert!(!checks(&keys(), &changed, &r), "part {part} index {index}");
        }
    }

    #[test]
    fn a_token_of_another_row_does_not_verify() {
        let r = row();
        let token = sign(&keys(), &fields(&r));
        let mut others = Vec::new();
        others.push(Row {
            inbox: InboxId::new(Uuid::from_u128(1), Uuid::from_u128(9)),
            ..row()
        });
        others.push(Row {
            thread: ThreadId::from_uuid(Uuid::from_u128(9)),
            ..row()
        });
        others.push(Row {
            id: PendingCallId::from_uuid(Uuid::from_u128(9)),
            ..row()
        });
        others.push(Row {
            deferral_id: DeferralId::parse("def-2").unwrap(),
            ..row()
        });
        others.push(Row {
            call_id: CallId::parse("call_2").unwrap(),
            ..row()
        });
        others.push(Row {
            args_hash: ArgsHash::from_bytes([0xac; 32]),
            ..row()
        });
        others.push(Row {
            expires_at: "2026-12-18T10:00:02Z".parse().unwrap(),
            ..row()
        });
        others.push(Row { nonce: [8; 16], ..row() });
        for (i, other) in others.iter().enumerate() {
            assert!(!checks(&keys(), &token, other), "field {i}");
        }
    }

    #[test]
    fn a_token_under_another_key_does_not_verify() {
        let r = row();
        let token = sign(&TokenKeys::from_bytes(OTHER_KEY, None), &fields(&r));
        assert!(!checks(&keys(), &token, &r));
    }

    #[test]
    fn a_token_under_the_previous_key_verifies() {
        let r = row();
        let old = sign(&TokenKeys::from_bytes(OTHER_KEY, None), &fields(&r));
        // Phase 2 of a rotation: the new key signs, the old key only verifies.
        let rotated = TokenKeys::from_bytes(KEY, Some(OTHER_KEY));
        assert!(checks(&rotated, &old, &r));
        assert!(checks(&rotated, &sign(&rotated, &fields(&r)), &r));
        // The new key signs: a token of the rotated keys equals a token of the new key alone.
        assert_eq!(sign(&rotated, &fields(&r)), sign(&keys(), &fields(&r)));
        // Without the previous key, the old token fails.
        assert!(!checks(&keys(), &old, &r));
    }

    #[test]
    fn a_token_of_the_wrong_length_is_not_found() {
        let r = row();
        let token = sign(&keys(), &fields(&r));
        assert!(parse(&token).is_some());
        let mac = token.rsplit('.').next().unwrap();
        let body = |n: usize| URL_SAFE_NO_PAD.encode(vec![1u8; n]);
        let bad = [
            format!("v1.{}.{mac}", body(31)),
            format!("v1.{}.{mac}", body(33)),
            format!("v1.{}=.{mac}", body(32)),
            format!("{token}="),
            format!("v1.{}", body(32)),
            format!("v1..{mac}"),
            format!("v1.{}.", body(32)),
            format!("{token}.x"),
            token.replacen("v1.", "v2.", 1),
            token.replacen("v1.", "", 1),
            format!("{token}/"),
            format!("/{token}"),
            format!(" {token}"),
            token.replace('-', "+").replace('_', "/"),
            String::new(),
            "v1.".to_owned(),
        ];
        for b in &bad {
            if b != &token {
                assert!(parse(b).is_none(), "{b:?}");
            }
        }
        // A 43-character part with non-zero trailing bits is not canonical base64url. The last
        // character of a canonical part is one of 16 letters; the next letter sets a low bit.
        let last = mac.as_bytes()[42];
        assert!(b"AEIMQUYcgkosw048".contains(&last));
        let odd = format!("{}{}", &mac[..42], char::from(last + 1));
        assert!(parse(&token.replace(mac, &odd)).is_none());
    }

    #[test]
    fn the_token_needs_no_url_escape() {
        for i in 0..64u8 {
            let r = Row {
                nonce: [i.wrapping_mul(37); 16],
                args_hash: ArgsHash::from_bytes([i; 32]),
                ..row()
            };
            let token = sign(&keys(), &fields(&r));
            assert_eq!(token.len(), 3 + 43 + 1 + 43);
            assert!(token.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)), "{token}");
        }
    }

    #[test]
    fn no_debug_output_holds_a_key_or_a_token() {
        let r = row();
        let k = TokenKeys::from_bytes(KEY, Some(OTHER_KEY));
        let token = sign(&k, &fields(&r));
        let parsed = parse(&token).unwrap();
        assert_eq!(format!("{k:?}"), r#"TokenKeys { current: "<redacted>", previous: Some("<redacted>") }"#);
        let mac_fields = format!("{:?}", fields(&r));
        assert!(mac_fields.contains(r#"nonce: "<redacted>""#) && !mac_fields.contains("7, 7"), "{mac_fields}");
        assert_eq!(
            format!("{parsed:?}"),
            r#"ParsedToken { id: PendingCallId(01020304-0506-0708-090a-0b0c0d0e0f10), nonce: "<redacted>", mac: "<redacted>" }"#
        );
    }
}
