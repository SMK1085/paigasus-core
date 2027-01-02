// SPDX-License-Identifier: Apache-2.0

//! The security rules of each call on the link to the agent host: no call while the name of the host is not
//! resolved, the credential of the link read for each call, a time limit for the complete call, and no text
//! of the peer in an error.

use std::sync::Arc;
use std::time::Duration;

use tonic::{Code, Request, Response, Status};

use super::AgentHostAddress;
use super::source::LinkCredential;
use crate::adapters::iam::client::with_correlation;
use crate::domain::agent_routes::AgentSourceError;

/// What each client of the link uses for its calls.
pub(super) struct AgentLink {
    credential: LinkCredential,
    call_timeout: Duration,
    address: Arc<AgentHostAddress>,
}

impl AgentLink {
    pub(super) fn new(credential: LinkCredential, call_timeout: Duration, address: Arc<AgentHostAddress>) -> Self {
        Self { credential, call_timeout, address }
    }

    /// A request with the credential of the link.
    pub(super) async fn request<T>(&self, message: T) -> Result<Request<T>, AgentSourceError> {
        if self.address.addresses().is_none() {
            return Err(AgentSourceError::Unresolved);
        }
        let bearer = self.credential.read().await.map_err(AgentSourceError::Unavailable)?;
        let mut request = with_correlation(Request::new(message));
        request.metadata_mut().insert("authorization", bearer);
        Ok(request)
    }

    /// Wait for one call. The timer covers the complete call: the connection, the headers, the message and
    /// the trailers. The errors say if the link failed or only this call (SMA-1175).
    pub(super) async fn answer<T>(&self, call: impl Future<Output = Result<Response<T>, Status>> + Send) -> Result<T, AgentSourceError> {
        match tokio::time::timeout(self.call_timeout, call).await {
            Err(_) => Err(AgentSourceError::Timeout),
            Ok(Ok(response)) => Ok(response.into_inner()),
            // The message of the status can hold text of the peer. The code is sufficient.
            Ok(Err(status)) => Err(match status.code() {
                Code::Unimplemented => AgentSourceError::Unsupported,
                // tonic also gives `Unavailable` when it gets no connection.
                code @ (Code::Unavailable | Code::Unauthenticated | Code::PermissionDenied) => AgentSourceError::Unavailable(format!("agent host {code:?}")),
                code => AgentSourceError::Rejected(code.description()),
            }),
        }
    }
}
