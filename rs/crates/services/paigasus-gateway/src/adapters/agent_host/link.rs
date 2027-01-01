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
    /// the trailers.
    pub(super) async fn answer<T>(&self, call: impl Future<Output = Result<Response<T>, Status>> + Send) -> Result<T, AgentSourceError> {
        match tokio::time::timeout(self.call_timeout, call).await {
            Err(_) => Err(AgentSourceError::Unavailable("the call timed out".to_owned())),
            Ok(Ok(response)) => Ok(response.into_inner()),
            Ok(Err(status)) if status.code() == Code::Unimplemented => Err(AgentSourceError::Unsupported),
            // The message of the status can hold text of the peer. The code is sufficient.
            Ok(Err(status)) => Err(AgentSourceError::Unavailable(format!("agent host {:?}", status.code()))),
        }
    }
}
