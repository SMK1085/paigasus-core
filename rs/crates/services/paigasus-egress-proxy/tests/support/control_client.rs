// SPDX-License-Identifier: Apache-2.0

//! A client for the control socket: one request frame, one answer frame, per connection.

use std::path::Path;
use std::time::Duration;

use chrono::{DateTime, Utc};
use paigasus_egress_core::{ControlRequest, ControlResponse, ControlResult};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::UnixStream;
use uuid::Uuid;

/// A call that waits longer than this has hung.
const CALL_LIMIT: Duration = Duration::from_secs(30);

/// Send `request` on a new connection and return the answer.
pub async fn call(socket: &Path, request: &ControlRequest) -> ControlResponse {
    let body = serde_json::to_vec(request).expect("a request serializes");
    let mut stream = UnixStream::connect(socket).await.expect("connect to the control socket");
    let answer = tokio::time::timeout(CALL_LIMIT, async {
        stream.write_all(&(body.len() as u32).to_be_bytes()).await.expect("write the length");
        stream.write_all(&body).await.expect("write the frame");
        let mut len = [0u8; 4];
        stream.read_exact(&mut len).await.expect("read the length");
        let mut answer = vec![0u8; u32::from_be_bytes(len) as usize];
        stream.read_exact(&mut answer).await.expect("read the frame");
        answer
    })
    .await
    .expect("the control call hung");
    serde_json::from_slice(&answer).expect("an answer")
}

/// `RegisterRun`; the result of the answer, whose id is checked.
pub async fn register(socket: &Path, run_id: Uuid, inbox_id: Uuid, lease_token: i64, deadline: DateTime<Utc>) -> ControlResult {
    let request = ControlRequest::RegisterRun {
        id: "reg".to_owned(),
        run_id,
        inbox_id,
        lease_token,
        deadline,
    };
    let answer = call(socket, &request).await;
    assert_eq!(answer.id, "reg");
    answer.result
}

/// `UnregisterRun`; the result of the answer, whose id is checked.
pub async fn unregister(socket: &Path, run_id: Uuid) -> ControlResult {
    let answer = call(socket, &ControlRequest::UnregisterRun { id: "unreg".to_owned(), run_id }).await;
    assert_eq!(answer.id, "unreg");
    answer.result
}
