// SPDX-License-Identifier: Apache-2.0

//! The ports of the outbox dispatcher.

use async_trait::async_trait;

use super::{ChannelKind, ClaimRequest, ClaimedSend, Housekept, Recorded, SendResult, WebhookSecret};
use crate::ports::RepositoryError;

/// A delivery channel. It sends one claimed send and reports the result.
#[async_trait]
pub trait Channel: Send + Sync {
    /// The kind of this channel.
    fn kind(&self) -> ChannelKind;
    /// Send the claim. `secrets` are the open signing secrets (current first).
    async fn send(&self, claim: &ClaimedSend, secrets: &[WebhookSecret]) -> SendResult;
}

/// The durable queue of deliveries.
#[async_trait]
pub trait DeliveryQueue: Send + Sync {
    /// Claim the next send. `None` means that nothing is due.
    async fn claim(&self, req: &ClaimRequest) -> Result<Option<ClaimedSend>, RepositoryError>;
    /// Record the result of a send.
    async fn record(&self, claim: &ClaimedSend, result: &SendResult) -> Result<Recorded, RepositoryError>;
    /// Give back a claim that was never sent: the delivery is `pending` again, at once, and the
    /// attempt of the claim does not count. The channel does not change.
    async fn release(&self, claim: &ClaimedSend) -> Result<Recorded, RepositoryError>;
    /// Expire stale claims and delete old rows.
    async fn housekeep(&self) -> Result<Housekept, RepositoryError>;
}
