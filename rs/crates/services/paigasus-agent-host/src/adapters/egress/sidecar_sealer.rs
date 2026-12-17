// SPDX-License-Identifier: Apache-2.0

//! The `Sealer` that asks the egress sidecar over its control socket (spec B4). One connection
//! carries one request. The whole call, from connect to the last read, runs under one time
//! limit, so a silent sidecar ends as `Unavailable` and never holds a request open.
//!
//! The plaintext leaves the agent host only through this call. The request frame is written from
//! a zeroizing buffer, and nothing here logs the plaintext or the sealed blob.

use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use paigasus_egress_core::control::MAX_FRAME_BYTES;
use paigasus_egress_core::{ControlOk, ControlRequest, CredentialAad, PlaintextB64, SealedBlob, Sealer, SealerError};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::control_client::{ControlCallError, ControlClient};

/// Seals through the control socket of the sidecar.
#[derive(Debug, Clone)]
pub struct SidecarSealer {
    client: ControlClient,
}

impl SidecarSealer {
    #[must_use]
    pub fn new(socket: PathBuf, timeout: Duration) -> SidecarSealer {
        SidecarSealer {
            client: ControlClient::new(socket, timeout),
        }
    }

    async fn call(&self, request_id: &str, frame: &[u8]) -> Result<SealedBlob, SealerError> {
        match self.client.call_frame(request_id, frame).await {
            Ok(ControlOk::Sealed(sealed)) => sealed.to_blob().ok_or(SealerError::Unavailable),
            // An answer to another request kind is a broken sidecar, not a refusal.
            Ok(_) => Err(SealerError::Unavailable),
            Err(ControlCallError::Unreachable | ControlCallError::Protocol) => Err(SealerError::Unavailable),
            Err(ControlCallError::Code(code)) => Err(SealerError::Refused(code.as_str())),
        }
    }
}

/// Counts the bytes that a serializer writes, so the frame buffer is allocated once.
struct Counter(usize);

impl std::io::Write for Counter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The JSON frame of a request. The buffer has its final size from the start, so it never moves
/// and no freed copy of the base64 plaintext remains.
fn frame_of(request: &ControlRequest) -> Result<Zeroizing<Vec<u8>>, SealerError> {
    let mut counter = Counter(0);
    serde_json::to_writer(&mut counter, request).map_err(|_| SealerError::Refused("internal"))?;
    let mut frame = Zeroizing::new(Vec::with_capacity(counter.0));
    serde_json::to_writer(&mut *frame, request).map_err(|_| SealerError::Refused("internal"))?;
    Ok(frame)
}

#[async_trait]
impl Sealer for SidecarSealer {
    async fn seal(&self, aad: &CredentialAad, plaintext: Zeroizing<Vec<u8>>) -> Result<SealedBlob, SealerError> {
        let request_id = Uuid::new_v4().to_string();
        let request = ControlRequest::Seal {
            id: request_id.clone(),
            aad: *aad,
            plaintext_b64: PlaintextB64::encode(&plaintext),
        };
        drop(plaintext);
        let frame = frame_of(&request)?;
        drop(request);
        // The sidecar would close the connection on a frame over the limit. Refuse it here.
        if frame.len() > MAX_FRAME_BYTES {
            return Err(SealerError::Refused("bad_request"));
        }
        self.call(&request_id, &frame).await
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use paigasus_egress_core::{ControlErrorCode, ControlResponse, ControlResult, RegisteredReply, SealedReply};
    use tokio::net::UnixListener;

    use super::super::control_client::test_sidecar;
    use super::*;

    fn aad() -> CredentialAad {
        CredentialAad {
            id: Uuid::from_u128(1),
            org: Uuid::from_u128(2),
            principal: Uuid::from_u128(3),
            generation: 1,
        }
    }

    #[test]
    fn the_frame_buffer_is_sized_once() {
        let request = ControlRequest::Seal {
            id: "r1".to_owned(),
            aad: aad(),
            plaintext_b64: PlaintextB64::encode(&[7u8; 5000]),
        };
        let frame = frame_of(&request).unwrap();
        assert_eq!(frame.capacity(), frame.len());
        assert_eq!(&frame[..], &serde_json::to_vec(&request).unwrap()[..]);
    }

    fn secret() -> Zeroizing<Vec<u8>> {
        Zeroizing::new(b"0123456789abcdef-secret".to_vec())
    }

    /// A sidecar that answers one seal request with `reply(request id)`. `None` answers nothing
    /// and keeps the connection open.
    fn sidecar(dir: &tempfile::TempDir, reply: impl FnOnce(String) -> Option<ControlResponse> + Send + 'static) -> PathBuf {
        test_sidecar::sidecar(dir, move |request| {
            let ControlRequest::Seal { id, plaintext_b64, .. } = request else {
                panic!("not a seal request");
            };
            assert_eq!(&plaintext_b64.decode().expect("base64")[..], b"0123456789abcdef-secret");
            reply(id)
        })
    }

    fn ok_reply(id: String) -> ControlResponse {
        ControlResponse {
            id,
            result: ControlResult::Ok(ControlOk::Sealed(SealedReply::from_blob(&SealedBlob {
                key_id: "66687aadf862bd77".into(),
                bytes: vec![1, 2, 3, 0xff],
            }))),
        }
    }

    #[tokio::test]
    async fn a_seal_reply_maps_to_a_blob() {
        let dir = tempfile::tempdir().unwrap();
        let sealer = SidecarSealer::new(sidecar(&dir, |id| Some(ok_reply(id))), Duration::from_secs(5));
        let blob = sealer.seal(&aad(), secret()).await.expect("a blob");
        assert_eq!(blob.key_id, "66687aadf862bd77");
        assert_eq!(blob.bytes, vec![1, 2, 3, 0xff]);
    }

    #[tokio::test]
    async fn an_error_reply_maps_to_refused() {
        for (code, text) in [
            (ControlErrorCode::BadRequest, "bad_request"),
            (ControlErrorCode::SealFailed, "seal_failed"),
            (ControlErrorCode::Internal, "internal"),
            (ControlErrorCode::Capacity, "capacity"),
            (ControlErrorCode::Refused, "refused"),
            (ControlErrorCode::StoreUnavailable, "store_unavailable"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = sidecar(&dir, move |id| {
                Some(ControlResponse {
                    id,
                    result: ControlResult::Error { code },
                })
            });
            let err = SidecarSealer::new(path, Duration::from_secs(5)).seal(&aad(), secret()).await.expect_err("a refusal");
            assert_eq!(err, SealerError::Refused(text));
        }
    }

    #[tokio::test]
    async fn a_registered_reply_to_a_seal_is_unavailable() {
        for ok in [
            ControlOk::Registered(RegisteredReply {
                socket_path: "/r/x.sock".into(),
                ca_pem: "pem".into(),
            }),
            ControlOk::Unregistered {},
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = sidecar(&dir, move |id| Some(ControlResponse { id, result: ControlResult::Ok(ok) }));
            let err = SidecarSealer::new(path, Duration::from_secs(5)).seal(&aad(), secret()).await.expect_err("not a seal answer");
            assert_eq!(err, SealerError::Unavailable);
        }
    }

    #[tokio::test]
    async fn a_missing_socket_is_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let sealer = SidecarSealer::new(dir.path().join("none.sock"), Duration::from_secs(5));
        assert_eq!(sealer.seal(&aad(), secret()).await.expect_err("no sidecar"), SealerError::Unavailable);
    }

    #[tokio::test]
    async fn a_silent_sidecar_times_out_as_vault_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let sealer = SidecarSealer::new(sidecar(&dir, |_| None), Duration::from_secs(1));
        let start = Instant::now();
        let err = sealer.seal(&aad(), secret()).await.expect_err("a timeout");
        assert_eq!(err, SealerError::Unavailable);
        assert!(start.elapsed() < Duration::from_secs(2), "the call took {:?}", start.elapsed());
    }

    #[tokio::test]
    async fn a_reply_with_another_id_is_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let sealer = SidecarSealer::new(sidecar(&dir, |_| Some(ok_reply("another-id".into()))), Duration::from_secs(5));
        assert_eq!(sealer.seal(&aad(), secret()).await.expect_err("an id mismatch"), SealerError::Unavailable);
    }

    #[tokio::test]
    async fn a_closed_connection_with_no_reply_is_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("control.sock");
        let listener = UnixListener::bind(&path).expect("bind");
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            drop(stream);
        });
        let sealer = SidecarSealer::new(path, Duration::from_secs(5));
        assert_eq!(sealer.seal(&aad(), secret()).await.expect_err("no reply"), SealerError::Unavailable);
    }
}
