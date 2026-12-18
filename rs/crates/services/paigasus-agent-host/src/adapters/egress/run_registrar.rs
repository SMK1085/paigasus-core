// SPDX-License-Identifier: Apache-2.0

//! The registrar of runs at the egress sidecar. It sends `RegisterRun` and `UnregisterRun` over
//! the control socket (spec §7.2). The sandbox adapter and its connector call it. Each call has
//! its own time limit.

use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use paigasus_egress_core::{ControlOk, ControlRequest, RegisteredReply};
use uuid::Uuid;

use super::control_client::{ControlCallError, ControlClient};

/// The values that identify a run at the sidecar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRegistration {
    pub run_id: Uuid,
    pub inbox_id: Uuid,
    pub lease_token: i64,
    pub deadline: DateTime<Utc>,
}

/// Registers and removes runs at the sidecar.
#[async_trait]
pub trait RunRegistrar: Send + Sync {
    /// Register a run. The reply holds the proxy socket and the CA certificate of the run.
    async fn register(&self, reg: &RunRegistration, limit: Duration) -> Result<RegisteredReply, ControlCallError>;
    /// Remove a run. An unknown run is not an error.
    async fn unregister(&self, run_id: Uuid, limit: Duration) -> Result<(), ControlCallError>;
}

/// The registrar that calls the control socket of the sidecar.
pub struct SidecarRunRegistrar {
    client: ControlClient,
}

impl SidecarRunRegistrar {
    #[must_use]
    pub fn new(client: ControlClient) -> Self {
        SidecarRunRegistrar { client }
    }
}

#[async_trait]
impl RunRegistrar for SidecarRunRegistrar {
    async fn register(&self, reg: &RunRegistration, limit: Duration) -> Result<RegisteredReply, ControlCallError> {
        let request = ControlRequest::RegisterRun {
            id: Uuid::new_v4().to_string(),
            run_id: reg.run_id,
            inbox_id: reg.inbox_id,
            lease_token: reg.lease_token,
            deadline: reg.deadline,
        };
        match self.client.with_timeout(limit).call(&request).await? {
            ControlOk::Registered(reply) => Ok(reply),
            // An answer to another request kind is a broken sidecar.
            _ => Err(ControlCallError::Protocol),
        }
    }

    async fn unregister(&self, run_id: Uuid, limit: Duration) -> Result<(), ControlCallError> {
        let request = ControlRequest::UnregisterRun {
            id: Uuid::new_v4().to_string(),
            run_id,
        };
        match self.client.with_timeout(limit).call(&request).await? {
            ControlOk::Unregistered {} => Ok(()),
            _ => Err(ControlCallError::Protocol),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    use futures::{SinkExt as _, StreamExt as _};
    use paigasus_egress_core::{ControlResponse, ControlResult, SealedBlob, SealedReply};
    use tokio_util::bytes::Bytes;
    use tokio_util::codec::Framed;

    use super::super::control_client::codec;
    use super::super::control_client::test_sidecar::sidecar;
    use super::*;

    fn reg() -> RunRegistration {
        RunRegistration {
            run_id: Uuid::from_u128(11),
            inbox_id: Uuid::from_u128(12),
            lease_token: 77,
            deadline: DateTime::parse_from_rfc3339("2026-12-17T10:00:00Z").unwrap().with_timezone(&Utc),
        }
    }

    fn id_of(request: &ControlRequest) -> String {
        match request {
            ControlRequest::Seal { id, .. } | ControlRequest::RegisterRun { id, .. } | ControlRequest::UnregisterRun { id, .. } => id.clone(),
        }
    }

    #[tokio::test]
    async fn register_sends_the_run_and_maps_the_reply() {
        let dir = tempfile::tempdir().unwrap();
        let seen = Arc::new(Mutex::new(None));
        let seen_in = Arc::clone(&seen);
        let path = sidecar(&dir, move |request| {
            let id = id_of(&request);
            *seen_in.lock().unwrap() = Some(request);
            Some(ControlResponse {
                id,
                result: ControlResult::Ok(ControlOk::Registered(RegisteredReply {
                    socket_path: "/r/run.sock".into(),
                    ca_pem: "PEM".into(),
                })),
            })
        });
        let registrar = SidecarRunRegistrar::new(ControlClient::new(path, Duration::from_secs(10)));
        let reply = registrar.register(&reg(), Duration::from_secs(5)).await.expect("a reply");
        assert_eq!(reply.socket_path, "/r/run.sock");
        assert_eq!(reply.ca_pem, "PEM");
        let request = seen.lock().unwrap().take().expect("a request");
        let ControlRequest::RegisterRun {
            run_id,
            inbox_id,
            lease_token,
            deadline,
            ..
        } = request
        else {
            panic!("not a RegisterRun request");
        };
        let want = reg();
        assert_eq!((run_id, inbox_id, lease_token, deadline), (want.run_id, want.inbox_id, want.lease_token, want.deadline));
    }

    #[tokio::test]
    async fn register_maps_a_sealed_reply_to_protocol() {
        let dir = tempfile::tempdir().unwrap();
        let path = sidecar(&dir, |request| {
            Some(ControlResponse {
                id: id_of(&request),
                result: ControlResult::Ok(ControlOk::Sealed(SealedReply::from_blob(&SealedBlob { key_id: "k".into(), bytes: vec![1] }))),
            })
        });
        let registrar = SidecarRunRegistrar::new(ControlClient::new(path, Duration::from_secs(10)));
        assert_eq!(registrar.register(&reg(), Duration::from_secs(5)).await, Err(ControlCallError::Protocol));
    }

    #[tokio::test]
    async fn unregister_sends_the_run_id() {
        let dir = tempfile::tempdir().unwrap();
        let seen = Arc::new(Mutex::new(None));
        let seen_in = Arc::clone(&seen);
        let path = sidecar(&dir, move |request| {
            let id = id_of(&request);
            *seen_in.lock().unwrap() = Some(request);
            Some(ControlResponse {
                id,
                result: ControlResult::Ok(ControlOk::Unregistered {}),
            })
        });
        let registrar = SidecarRunRegistrar::new(ControlClient::new(path, Duration::from_secs(10)));
        registrar.unregister(Uuid::from_u128(11), Duration::from_secs(5)).await.expect("unregistered");
        let request = seen.lock().unwrap().take().expect("a request");
        let ControlRequest::UnregisterRun { run_id, .. } = request else {
            panic!("not an UnregisterRun request");
        };
        assert_eq!(run_id, Uuid::from_u128(11));
    }

    #[tokio::test]
    async fn unregister_maps_another_reply_kind_to_protocol() {
        let dir = tempfile::tempdir().unwrap();
        let path = sidecar(&dir, |request| {
            Some(ControlResponse {
                id: id_of(&request),
                result: ControlResult::Ok(ControlOk::Registered(RegisteredReply {
                    socket_path: "/r/run.sock".into(),
                    ca_pem: "PEM".into(),
                })),
            })
        });
        let registrar = SidecarRunRegistrar::new(ControlClient::new(path, Duration::from_secs(10)));
        assert_eq!(registrar.unregister(Uuid::from_u128(11), Duration::from_secs(5)).await, Err(ControlCallError::Protocol));
    }

    /// A whole frame that is not a control response.
    #[tokio::test]
    async fn an_unparsable_reply_is_protocol() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("control.sock");
        let listener = tokio::net::UnixListener::bind(&path).expect("bind");
        tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.expect("accept");
                let mut framed = Framed::new(stream, codec());
                framed.next().await.expect("a frame").expect("a good frame");
                framed.send(Bytes::from_static(b"not json")).await.expect("send");
                // Keep the stream open until the client has read.
                let _ = framed.next().await;
            }
        });
        let registrar = SidecarRunRegistrar::new(ControlClient::new(path, Duration::from_secs(10)));
        assert_eq!(registrar.unregister(Uuid::from_u128(11), Duration::from_secs(5)).await, Err(ControlCallError::Protocol));
        assert_eq!(registrar.register(&reg(), Duration::from_secs(5)).await, Err(ControlCallError::Protocol));
    }

    #[tokio::test]
    async fn register_uses_the_given_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = sidecar(&dir, |_| None);
        let registrar = SidecarRunRegistrar::new(ControlClient::new(path, Duration::from_secs(10)));
        let start = Instant::now();
        let result = registrar.register(&reg(), Duration::from_secs(1)).await;
        assert_eq!(result, Err(ControlCallError::Unreachable));
        assert!(start.elapsed() < Duration::from_secs(2), "the call took {:?}", start.elapsed());
    }
}
