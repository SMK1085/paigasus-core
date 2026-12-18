// SPDX-License-Identifier: Apache-2.0

//! The client of the control socket of the egress sidecar. One connection carries one request.
//! The whole call, from connect to the last read, runs under one time limit. A silent sidecar
//! ends as `Unreachable` and never holds a request open.

use std::path::PathBuf;
use std::time::Duration;

use futures::StreamExt as _;
use paigasus_egress_core::control::{FRAME_LENGTH_BYTES, MAX_FRAME_BYTES};
use paigasus_egress_core::{ControlErrorCode, ControlOk, ControlRequest, ControlResponse, ControlResult};
use tokio::io::AsyncWriteExt as _;
use tokio::net::UnixStream;
use tokio_util::codec::{FramedRead, LengthDelimitedCodec};

/// Why a call to the control socket failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlCallError {
    /// The connect failed, the stream ended, or the time limit ended.
    Unreachable,
    /// The sidecar answered with this code.
    Code(ControlErrorCode),
    /// A frame that does not parse, or a reply with another `id`.
    Protocol,
}

/// Calls the control socket of the sidecar.
#[derive(Debug, Clone)]
pub struct ControlClient {
    socket: PathBuf,
    timeout: Duration,
}

impl ControlClient {
    #[must_use]
    pub fn new(socket: PathBuf, timeout: Duration) -> Self {
        ControlClient { socket, timeout }
    }

    /// A client for the same socket with another time limit.
    #[must_use]
    pub fn with_timeout(&self, timeout: Duration) -> Self {
        ControlClient { socket: self.socket.clone(), timeout }
    }

    #[must_use]
    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Send one frame that holds the JSON of a request with `request_id`. Read one reply.
    pub async fn call_frame(&self, request_id: &str, frame: &[u8]) -> Result<ControlOk, ControlCallError> {
        match tokio::time::timeout(self.timeout, self.exchange(request_id, frame)).await {
            Ok(result) => result,
            Err(_) => Err(ControlCallError::Unreachable),
        }
    }

    /// Serialise `request` and call `call_frame`.
    pub async fn call(&self, request: &ControlRequest) -> Result<ControlOk, ControlCallError> {
        let frame = serde_json::to_vec(request).map_err(|_| ControlCallError::Protocol)?;
        if frame.len() > MAX_FRAME_BYTES {
            return Err(ControlCallError::Protocol);
        }
        let id = match request {
            ControlRequest::Seal { id, .. } | ControlRequest::RegisterRun { id, .. } | ControlRequest::UnregisterRun { id, .. } => id,
        };
        self.call_frame(id, &frame).await
    }

    async fn exchange(&self, request_id: &str, frame: &[u8]) -> Result<ControlOk, ControlCallError> {
        let mut stream = UnixStream::connect(&self.socket).await.map_err(|_| ControlCallError::Unreachable)?;
        // The length prefix is the low `FRAME_LENGTH_BYTES` bytes of the big-endian length. The
        // caller checked that the frame is at most `MAX_FRAME_BYTES`, which fits in them.
        let len = (frame.len() as u64).to_be_bytes();
        stream.write_all(&len[len.len() - FRAME_LENGTH_BYTES..]).await.map_err(|_| ControlCallError::Unreachable)?;
        stream.write_all(frame).await.map_err(|_| ControlCallError::Unreachable)?;
        let (read, _write) = stream.into_split();
        let mut reader = FramedRead::new(read, codec());
        let reply = match reader.next().await {
            Some(Ok(reply)) => reply,
            // The stream ended with no reply, or the frame is bad.
            _ => return Err(ControlCallError::Unreachable),
        };
        let response: ControlResponse = serde_json::from_slice(&reply).map_err(|_| ControlCallError::Protocol)?;
        if response.id != request_id {
            return Err(ControlCallError::Protocol);
        }
        match response.result {
            ControlResult::Ok(ok) => Ok(ok),
            ControlResult::Error { code } => Err(ControlCallError::Code(code)),
        }
    }
}

/// The codec of both sides of the control socket, built from the shared constants.
pub(crate) fn codec() -> LengthDelimitedCodec {
    LengthDelimitedCodec::builder()
        .length_field_length(FRAME_LENGTH_BYTES)
        .big_endian()
        .max_frame_length(MAX_FRAME_BYTES)
        .new_codec()
}

/// A fake sidecar for tests.
#[cfg(test)]
pub(crate) mod test_sidecar {
    use std::path::PathBuf;

    use futures::{SinkExt as _, StreamExt as _};
    use paigasus_egress_core::{ControlRequest, ControlResponse};
    use tokio::net::UnixListener;
    use tokio_util::bytes::Bytes;
    use tokio_util::codec::Framed;

    use super::codec;

    /// A sidecar that answers one request with `reply(request)`. `None` answers nothing and keeps
    /// the connection open.
    pub(crate) fn sidecar(dir: &tempfile::TempDir, reply: impl FnOnce(ControlRequest) -> Option<ControlResponse> + Send + 'static) -> PathBuf {
        let path = dir.path().join("control.sock");
        let listener = UnixListener::bind(&path).expect("bind");
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let mut framed = Framed::new(stream, codec());
            let frame = framed.next().await.expect("a frame").expect("a good frame");
            let request: ControlRequest = serde_json::from_slice(&frame).expect("a request");
            match reply(request) {
                Some(response) => {
                    framed.send(Bytes::from(serde_json::to_vec(&response).unwrap())).await.expect("send");
                    // Keep the stream open until the client has read.
                    let _ = framed.next().await;
                }
                None => std::future::pending::<()>().await,
            }
        });
        path
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use paigasus_egress_core::{SealedBlob, SealedReply};
    use tokio::net::UnixListener;
    use uuid::Uuid;

    use super::test_sidecar::sidecar;
    use super::*;

    fn unregister(id: &str) -> ControlRequest {
        ControlRequest::UnregisterRun {
            id: id.to_owned(),
            run_id: Uuid::from_u128(9),
        }
    }

    fn client(path: PathBuf) -> ControlClient {
        ControlClient::new(path, Duration::from_secs(5))
    }

    fn request_id(request: &ControlRequest) -> String {
        match request {
            ControlRequest::UnregisterRun { id, .. } => id.clone(),
            _ => panic!("not an unregister request"),
        }
    }

    #[tokio::test]
    async fn a_reply_to_the_request_is_returned() {
        let dir = tempfile::tempdir().unwrap();
        let path = sidecar(&dir, |r| {
            Some(ControlResponse {
                id: request_id(&r),
                result: ControlResult::Ok(ControlOk::Unregistered {}),
            })
        });
        assert_eq!(client(path).call(&unregister("r1")).await, Ok(ControlOk::Unregistered {}));
    }

    #[tokio::test]
    async fn a_reply_with_another_id_is_protocol() {
        let dir = tempfile::tempdir().unwrap();
        let path = sidecar(&dir, |_| {
            Some(ControlResponse {
                id: "another-id".into(),
                result: ControlResult::Ok(ControlOk::Sealed(SealedReply::from_blob(&SealedBlob { key_id: "k".into(), bytes: vec![1] }))),
            })
        });
        assert_eq!(client(path).call(&unregister("r1")).await, Err(ControlCallError::Protocol));
    }

    #[tokio::test]
    async fn a_missing_socket_is_unreachable() {
        let dir = tempfile::tempdir().unwrap();
        let result = client(dir.path().join("none.sock")).call(&unregister("r1")).await;
        assert_eq!(result, Err(ControlCallError::Unreachable));
    }

    #[tokio::test]
    async fn a_silent_sidecar_is_unreachable_at_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = sidecar(&dir, |_| None);
        let start = Instant::now();
        let result = ControlClient::new(path, Duration::from_secs(1)).call(&unregister("r1")).await;
        assert_eq!(result, Err(ControlCallError::Unreachable));
        assert!(start.elapsed() < Duration::from_secs(2), "the call took {:?}", start.elapsed());
    }

    #[tokio::test]
    async fn a_closed_connection_is_unreachable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("control.sock");
        let listener = UnixListener::bind(&path).expect("bind");
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            drop(stream);
        });
        assert_eq!(client(path).call(&unregister("r1")).await, Err(ControlCallError::Unreachable));
    }

    #[tokio::test]
    async fn an_error_code_is_returned_as_code() {
        for code in ControlErrorCode::ALL {
            let dir = tempfile::tempdir().unwrap();
            let path = sidecar(&dir, move |r| {
                Some(ControlResponse {
                    id: request_id(&r),
                    result: ControlResult::Error { code },
                })
            });
            assert_eq!(client(path).call(&unregister("r1")).await, Err(ControlCallError::Code(code)));
        }
    }

    #[test]
    fn the_client_reports_and_changes_its_limit() {
        let c = ControlClient::new(PathBuf::from("/x"), Duration::from_secs(10));
        assert_eq!(c.timeout(), Duration::from_secs(10));
        assert_eq!(c.with_timeout(Duration::from_secs(1)).timeout(), Duration::from_secs(1));
        assert_eq!(c.timeout(), Duration::from_secs(10));
    }
}
