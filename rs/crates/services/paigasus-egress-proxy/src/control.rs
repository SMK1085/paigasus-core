// SPDX-License-Identifier: Apache-2.0

//! The control socket (spec §7.1): `Seal`, `RegisterRun` and `UnregisterRun`. Each connection
//! must come from `worker_uid` (`SO_PEERCRED`). A frame is a 4-byte big-endian length and one JSON message of at
//! most 1 MiB.

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use futures::{SinkExt as _, StreamExt as _};
use paigasus_egress_core::control::{FRAME_LENGTH_BYTES, MAX_FRAME_BYTES};
use paigasus_egress_core::seal;
use paigasus_egress_core::{ControlErrorCode, ControlOk, ControlRequest, ControlResponse, ControlResult, SealedReply};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio_util::codec::{Framed, LengthDelimitedCodec};
use zeroize::{Zeroize as _, Zeroizing};

use crate::registry::{RegisterRunArgs, RunRegistry};

/// A connection with no complete frame for this long is closed.
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);

/// The mode of the control socket: the owner and the group of the worker.
const SOCKET_MODE: u32 = 0o660;
/// The mode of `runs_dir`.
const RUNS_DIR_MODE: u32 = 0o750;

/// Remove a stale socket file, bind, and set the mode to `0660`. The run sockets use it too.
pub fn bind_control_socket(path: &Path) -> io::Result<UnixListener> {
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(SOCKET_MODE))?;
    Ok(listener)
}

/// Create `dir` when it is missing, set its mode to `0750`, and delete every `*.sock` in it.
pub fn clear_runs_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    fs::set_permissions(dir, fs::Permissions::from_mode(RUNS_DIR_MODE))?;
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "sock") {
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
    }
    Ok(())
}

/// The codec of both sides of the control socket.
fn codec() -> LengthDelimitedCodec {
    LengthDelimitedCodec::builder()
        .length_field_length(FRAME_LENGTH_BYTES)
        .big_endian()
        .max_frame_length(MAX_FRAME_BYTES)
        .new_codec()
}

/// Accept connections until `shutdown` turns true (or its sender is gone). The open connections
/// end with the server. Only `registry.deps().worker_uid` may connect.
pub async fn serve_control(listener: UnixListener, registry: Arc<RunRegistry>, mut shutdown: watch::Receiver<bool>) {
    let worker_uid = registry.deps().worker_uid;
    let mut conns = JoinSet::new();
    loop {
        if *shutdown.borrow() {
            break;
        }
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() {
                    break;
                }
            }
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    conns.spawn(serve_connection(stream, worker_uid, Arc::clone(&registry)));
                }
                Err(e) => {
                    tracing::warn!(error = %e, "control socket: accept failed");
                    // An accept error such as EMFILE repeats at once; do not spin on it.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            },
            // Reap the ended connections, so the set does not grow.
            Some(_) = conns.join_next(), if !conns.is_empty() => {}
        }
    }
    conns.abort_all();
}

async fn serve_connection(stream: UnixStream, worker_uid: u32, registry: Arc<RunRegistry>) {
    let peer_uid = match stream.peer_cred() {
        Ok(cred) => cred.uid(),
        Err(e) => {
            tracing::warn!(error = %e, "control socket: the peer credentials cannot be read; connection dropped");
            return;
        }
    };
    if peer_uid != worker_uid {
        tracing::warn!(peer_uid, "control socket: a peer with another uid connected; connection dropped");
        return;
    }
    let mut framed = Framed::new(stream, codec());
    loop {
        let frame = match tokio::time::timeout(IDLE_TIMEOUT, framed.next()).await {
            Err(_) => {
                tracing::debug!("control socket: idle timeout; connection closed");
                return;
            }
            Ok(None) => return,
            Ok(Some(Err(e))) => {
                // An oversized frame is refused at its header: no byte of it is read, and no
                // answer is sent.
                tracing::warn!(error = %e, "control socket: a frame was refused; connection closed");
                return;
            }
            Ok(Some(Ok(mut frame))) => {
                let copy = Zeroizing::new(frame.to_vec());
                frame[..].zeroize();
                copy
            }
        };
        let (response, close) = match serde_json::from_slice::<ControlRequest>(&frame) {
            Ok(request) => (handle(request, &registry).await, false),
            Err(_) => {
                // The request id is unknown, so the answer has an empty id. The parse error is not
                // logged: its text can quote the input.
                tracing::warn!("control socket: a frame is not a valid request; answered bad_request");
                (error_response(String::new(), ControlErrorCode::BadRequest), true)
            }
        };
        drop(frame);
        let body = match serde_json::to_vec(&response) {
            Ok(body) => body,
            Err(_) => return,
        };
        // A peer that never reads its answers must not hold the connection open.
        match tokio::time::timeout(IDLE_TIMEOUT, framed.send(tokio_util::bytes::Bytes::from(body))).await {
            Ok(Ok(())) if !close => {}
            Ok(Ok(())) => return,
            Ok(Err(_)) => return,
            Err(_) => {
                tracing::debug!("control socket: write timeout; connection closed");
                return;
            }
        }
    }
}

async fn handle(request: ControlRequest, registry: &RunRegistry) -> ControlResponse {
    match request {
        ControlRequest::Seal { id, aad, plaintext_b64 } => {
            let Some(plaintext) = plaintext_b64.decode() else {
                return error_response(id, ControlErrorCode::BadRequest);
            };
            match seal::seal(&registry.deps().ring, &aad.encode(), &plaintext) {
                Ok(blob) => ControlResponse {
                    id,
                    result: ControlResult::Ok(ControlOk::Sealed(SealedReply::from_blob(&blob))),
                },
                Err(e) => {
                    tracing::warn!(error = %e, "control socket: the seal failed");
                    error_response(id, ControlErrorCode::SealFailed)
                }
            }
        }
        ControlRequest::RegisterRun {
            id,
            run_id,
            inbox_id,
            lease_token,
            deadline,
        } => {
            let args = RegisterRunArgs {
                run_id,
                inbox_id,
                lease_token,
                deadline,
            };
            match registry.register(args).await {
                Ok(reply) => ControlResponse {
                    id,
                    result: ControlResult::Ok(ControlOk::Registered(reply)),
                },
                Err(code) => error_response(id, code),
            }
        }
        ControlRequest::UnregisterRun { id, run_id } => {
            registry.unregister(run_id).await;
            ControlResponse {
                id,
                result: ControlResult::Ok(ControlOk::Unregistered {}),
            }
        }
    }
}

fn error_response(id: String, code: ControlErrorCode) -> ControlResponse {
    ControlResponse {
        id,
        result: ControlResult::Error { code },
    }
}
