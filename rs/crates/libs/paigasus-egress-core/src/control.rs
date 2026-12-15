// SPDX-License-Identifier: Apache-2.0

//! The control protocol between the agent host and the sidecar (spec B4).
//!
//! A frame is a `FRAME_LENGTH_BYTES`-byte big-endian length and then one JSON message of at
//! most `MAX_FRAME_BYTES` bytes. The sidecar server and the agent-host client both build their
//! codec from these constants, so the two sides cannot disagree.

use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::seal::{CredentialAad, SealedBlob};

/// The largest frame payload: 1 MiB.
pub const MAX_FRAME_BYTES: usize = 1 << 20;
/// The length prefix of a frame: 4 bytes, big endian.
pub const FRAME_LENGTH_BYTES: usize = 4;
/// The sidecar starts only when the agent-host database has this migration.
pub const REQUIRED_MIGRATION: &str = "m0013_create_pending_tool_call";

/// A request from the agent host.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ControlRequest {
    Seal {
        id: String,
        aad: CredentialAad,
        plaintext_b64: PlaintextB64,
    },
    /// Register a run (spec §7.2). The sidecar reads the org, the principal and the agent from
    /// the database, never from this request.
    RegisterRun {
        id: String,
        run_id: Uuid,
        inbox_id: Uuid,
        lease_token: i64,
        deadline: DateTime<Utc>,
    },
    /// Remove a run at once. An unknown run is not an error.
    UnregisterRun {
        id: String,
        run_id: Uuid,
    },
}

/// The base64 of a plaintext to seal. The string is zeroized on drop, and `Debug` hides it.
pub struct PlaintextB64(Zeroizing<String>);

impl PlaintextB64 {
    pub fn encode(plaintext: &[u8]) -> PlaintextB64 {
        PlaintextB64(Zeroizing::new(STANDARD.encode(plaintext)))
    }

    /// The plaintext bytes; `None` when the string is not standard base64.
    pub fn decode(&self) -> Option<Zeroizing<Vec<u8>>> {
        STANDARD.decode(self.0.as_bytes()).ok().map(Zeroizing::new)
    }
}

impl fmt::Debug for PlaintextB64 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PlaintextB64([REDACTED])")
    }
}

impl Serialize for PlaintextB64 {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for PlaintextB64 {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d).map(|s| PlaintextB64(Zeroizing::new(s)))
    }
}

/// The answer of the sidecar to one request.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlResponse {
    /// The `id` of the request; empty when the request did not parse.
    pub id: String,
    #[serde(flatten)]
    pub result: ControlResult,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlResult {
    Ok(ControlOk),
    Error { code: ControlErrorCode },
}

/// A successful answer. A seal answer is `{"sealed": {…}}`, as in PR 1.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlOk {
    Sealed(SealedReply),
    Registered(RegisteredReply),
    Unregistered {},
}

/// The answer to `RegisterRun`: the proxy socket of the run and its CA certificate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisteredReply {
    pub socket_path: String,
    pub ca_pem: String,
}

/// A sealed blob on the wire.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SealedReply {
    pub key_id: String,
    pub sealed_b64: String,
}

impl SealedReply {
    pub fn from_blob(blob: &SealedBlob) -> SealedReply {
        SealedReply {
            key_id: blob.key_id.clone(),
            sealed_b64: STANDARD.encode(&blob.bytes),
        }
    }

    /// The blob; `None` when `sealed_b64` is not standard base64.
    pub fn to_blob(&self) -> Option<SealedBlob> {
        let bytes = STANDARD.decode(self.sealed_b64.as_bytes()).ok()?;
        Some(SealedBlob { key_id: self.key_id.clone(), bytes })
    }
}

impl fmt::Debug for SealedReply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SealedReply").field("key_id", &self.key_id).field("sealed_b64_len", &self.sealed_b64.len()).finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlErrorCode {
    BadRequest,
    SealFailed,
    Internal,
    /// The sidecar holds `max_runs` runs.
    Capacity,
    /// The registration predicate failed. One code for every failed part, so the answer tells a
    /// caller nothing about which part (decision D4).
    Refused,
    /// The database cannot be reached (decision D5).
    StoreUnavailable,
}

impl ControlErrorCode {
    pub const ALL: [ControlErrorCode; 6] = [Self::BadRequest, Self::SealFailed, Self::Internal, Self::Capacity, Self::Refused, Self::StoreUnavailable];

    /// The wire name. A log line and a metric label use it too.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BadRequest => "bad_request",
            Self::SealFailed => "seal_failed",
            Self::Internal => "internal",
            Self::Capacity => "capacity",
            Self::Refused => "refused",
            Self::StoreUnavailable => "store_unavailable",
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn aad() -> CredentialAad {
        CredentialAad {
            id: Uuid::from_u128(1),
            org: Uuid::from_u128(2),
            principal: Uuid::from_u128(3),
            generation: 5,
        }
    }

    fn aad_json() -> serde_json::Value {
        json!({
            "id": "00000000-0000-0000-0000-000000000001",
            "org": "00000000-0000-0000-0000-000000000002",
            "principal": "00000000-0000-0000-0000-000000000003",
            "generation": 5,
        })
    }

    #[test]
    fn control_messages_have_the_documented_json_shape() {
        let req = ControlRequest::Seal {
            id: "r1".into(),
            aad: aad(),
            plaintext_b64: PlaintextB64::encode(b"hello"),
        };
        let want = json!({"op": "seal", "id": "r1", "aad": aad_json(), "plaintext_b64": "aGVsbG8="});
        assert_eq!(serde_json::to_value(&req).unwrap(), want);
        let ControlRequest::Seal { id, aad: a, plaintext_b64 } = serde_json::from_value(want).unwrap() else {
            panic!("not a seal request");
        };
        assert_eq!((id.as_str(), a), ("r1", aad()));
        assert_eq!(&plaintext_b64.decode().unwrap()[..], b"hello");

        let ok = ControlResponse {
            id: "r1".into(),
            result: ControlResult::Ok(ControlOk::Sealed(SealedReply {
                key_id: "66687aadf862bd77".into(),
                sealed_b64: "AQID".into(),
            })),
        };
        let want = json!({"id": "r1", "ok": {"sealed": {"key_id": "66687aadf862bd77", "sealed_b64": "AQID"}}});
        assert_eq!(serde_json::to_value(&ok).unwrap(), want);
        assert_eq!(serde_json::from_value::<ControlResponse>(want).unwrap(), ok);

        for (code, text) in [
            (ControlErrorCode::BadRequest, "bad_request"),
            (ControlErrorCode::SealFailed, "seal_failed"),
            (ControlErrorCode::Internal, "internal"),
            (ControlErrorCode::Capacity, "capacity"),
            (ControlErrorCode::Refused, "refused"),
            (ControlErrorCode::StoreUnavailable, "store_unavailable"),
        ] {
            let err = ControlResponse {
                id: "r1".into(),
                result: ControlResult::Error { code },
            };
            let want = json!({"id": "r1", "error": {"code": text}});
            assert_eq!(serde_json::to_value(&err).unwrap(), want);
            assert_eq!(serde_json::from_value::<ControlResponse>(want).unwrap(), err);
        }
    }

    #[test]
    fn the_run_messages_have_the_documented_json_shape() {
        let run_id = Uuid::from_u128(0x10);
        let inbox_id = Uuid::from_u128(0x11);
        let deadline: DateTime<Utc> = "2026-12-12T10:00:00Z".parse().unwrap();
        let req = ControlRequest::RegisterRun {
            id: "r2".into(),
            run_id,
            inbox_id,
            lease_token: 7,
            deadline,
        };
        let want = json!({
            "op": "register_run",
            "id": "r2",
            "run_id": "00000000-0000-0000-0000-000000000010",
            "inbox_id": "00000000-0000-0000-0000-000000000011",
            "lease_token": 7,
            "deadline": "2026-12-12T10:00:00Z",
        });
        assert_eq!(serde_json::to_value(&req).unwrap(), want);
        let ControlRequest::RegisterRun {
            id,
            run_id: r,
            inbox_id: i,
            lease_token,
            deadline: d,
        } = serde_json::from_value(want).unwrap()
        else {
            panic!("not a register_run request");
        };
        assert_eq!((id.as_str(), r, i, lease_token, d), ("r2", run_id, inbox_id, 7, deadline));

        let req = ControlRequest::UnregisterRun { id: "r3".into(), run_id };
        let want = json!({"op": "unregister_run", "id": "r3", "run_id": "00000000-0000-0000-0000-000000000010"});
        assert_eq!(serde_json::to_value(&req).unwrap(), want);
        let ControlRequest::UnregisterRun { id, run_id: r } = serde_json::from_value(want).unwrap() else {
            panic!("not an unregister_run request");
        };
        assert_eq!((id.as_str(), r), ("r3", run_id));

        let registered = ControlResponse {
            id: "r2".into(),
            result: ControlResult::Ok(ControlOk::Registered(RegisteredReply {
                socket_path: "/r/x.sock".into(),
                ca_pem: "-----BEGIN CERTIFICATE-----".into(),
            })),
        };
        let want = json!({"id": "r2", "ok": {"registered": {"socket_path": "/r/x.sock", "ca_pem": "-----BEGIN CERTIFICATE-----"}}});
        assert_eq!(serde_json::to_value(&registered).unwrap(), want);
        assert_eq!(serde_json::from_value::<ControlResponse>(want).unwrap(), registered);

        let unregistered = ControlResponse {
            id: "r3".into(),
            result: ControlResult::Ok(ControlOk::Unregistered {}),
        };
        let want = json!({"id": "r3", "ok": {"unregistered": {}}});
        assert_eq!(serde_json::to_value(&unregistered).unwrap(), want);
        assert_eq!(serde_json::from_value::<ControlResponse>(want).unwrap(), unregistered);
    }

    #[test]
    fn as_str_is_the_wire_name() {
        for code in ControlErrorCode::ALL {
            assert_eq!(serde_json::to_value(code).unwrap(), json!(code.as_str()));
        }
    }

    #[test]
    fn an_unknown_op_or_a_bad_base64_is_refused() {
        let unknown = json!({"op": "unseal", "id": "r1", "aad": aad_json(), "plaintext_b64": "aGVsbG8="});
        assert!(serde_json::from_value::<ControlRequest>(unknown).is_err());
        let req: ControlRequest = serde_json::from_value(json!({"op": "seal", "id": "r1", "aad": aad_json(), "plaintext_b64": "not base64!"})).unwrap();
        let ControlRequest::Seal { plaintext_b64, .. } = req else {
            panic!("not a seal request");
        };
        assert!(plaintext_b64.decode().is_none());
    }

    #[test]
    fn the_seal_request_debug_hides_the_plaintext() {
        let req = ControlRequest::Seal {
            id: "r1".into(),
            aad: aad(),
            plaintext_b64: PlaintextB64::encode(b"top secret value"),
        };
        let shown = format!("{req:?}");
        assert!(shown.contains("[REDACTED]"), "{shown}");
        assert!(!shown.contains(&STANDARD.encode(b"top secret value")), "{shown}");
        assert!(!shown.contains("top secret"), "{shown}");
    }

    #[test]
    fn the_sealed_reply_debug_hides_the_blob_and_round_trips_it() {
        let blob = SealedBlob {
            key_id: "66687aadf862bd77".into(),
            bytes: vec![1, 2, 3, 0xff],
        };
        let reply = SealedReply::from_blob(&blob);
        assert_eq!(reply.sealed_b64, "AQID/w==");
        assert_eq!(reply.to_blob(), Some(blob));
        let shown = format!("{reply:?}");
        assert!(!shown.contains("AQID"), "{shown}");
        let bad = SealedReply {
            key_id: "x".into(),
            sealed_b64: "!!".into(),
        };
        assert_eq!(bad.to_blob(), None);
    }

    #[test]
    fn the_frame_constants_are_4_bytes_and_1_mib() {
        assert_eq!(FRAME_LENGTH_BYTES, 4);
        assert_eq!(MAX_FRAME_BYTES, 1_048_576);
        assert_eq!(REQUIRED_MIGRATION, "m0013_create_pending_tool_call");
    }
}
