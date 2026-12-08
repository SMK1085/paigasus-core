// SPDX-License-Identifier: Apache-2.0

//! The delivery settings of a principal, its channels, and the `DeliveryStore` port (spec 5.3).

use std::fmt;

use async_trait::async_trait;
use jiff::Timestamp;
use uuid::Uuid;

use super::ChannelKind;
use crate::ids::{OutboxMessageId, PrincipalId};
use crate::ports::RepositoryError;
use crate::registry::{Page, PageRequest};

/// The quiet hours of a principal, as wall-clock times in its time zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuietHours {
    pub start: jiff::civil::Time,
    pub end: jiff::civil::Time,
}

/// The delivery settings of a principal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliverySettings {
    pub time_zone: String,
    pub quiet: Option<QuietHours>,
}

/// A delivery channel as the console reads it. It holds no secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelRecord {
    pub id: Uuid,
    pub kind: ChannelKind,
    pub target: String,
    pub enabled: bool,
    pub rate_limit_per_hour: u32,
    pub updated_at: Timestamp,
    pub updated_by: String,
}

/// The settings and the channels of a principal. `settings` is `None` until a first write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryView {
    /// The settings, the time of the last change, and who changed them.
    pub settings: Option<(DeliverySettings, Timestamp, String)>,
    pub channels: Vec<ChannelRecord>,
}

/// A sealed (encrypted) webhook secret and the ID of the key that sealed it.
#[derive(Clone, PartialEq, Eq)]
pub struct SealedSecret {
    pub ciphertext: Vec<u8>,
    pub key_id: String,
}

impl fmt::Debug for SealedSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SealedSecret").field("ciphertext", &"..").field("key_id", &self.key_id).finish()
    }
}

/// A write of one channel. `new_id` and `new_secret` are used only when the channel does not
/// exist: an update never changes the secret. A `target` of `None` keeps the stored target. It
/// is valid only for an update: with no channel of the kind, the store writes nothing and
/// returns `RepositoryError::NotFound`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelWrite {
    pub new_id: Uuid,
    pub kind: ChannelKind,
    pub target: Option<String>,
    pub enabled: bool,
    pub rate_limit_per_hour: u32,
    pub new_secret: Option<SealedSecret>,
}

/// The result of a channel write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PutChannelOutcome {
    Created(ChannelRecord),
    Updated(ChannelRecord),
}

/// A dead delivery, as the console lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeadDelivery {
    pub id: Uuid,
    pub message: OutboxMessageId,
    /// `None` when the channel was deleted.
    pub channel_kind: Option<ChannelKind>,
    pub subject: Option<String>,
    pub last_error: Option<String>,
    /// The time that the message was queued.
    pub created_at: Timestamp,
    pub attempts: i32,
}

/// The result of a redrive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedriveOutcome {
    Redriven,
    NotDead,
    ChannelDeleted,
    NotFound,
}

/// The store of the delivery settings, the channels and the dead deliveries of a principal.
#[async_trait]
pub trait DeliveryStore: Send + Sync {
    /// True when the principal has an inbox in the organization.
    async fn has_inbox(&self, org: Uuid, principal: &PrincipalId) -> Result<bool, RepositoryError>;
    /// The settings and the channels of the principal.
    async fn get(&self, org: Uuid, principal: &PrincipalId) -> Result<DeliveryView, RepositoryError>;
    /// Write the settings. It clears the pacing hint of every channel of the principal.
    async fn put_settings(&self, org: Uuid, principal: &PrincipalId, s: &DeliverySettings, by: &str) -> Result<(), RepositoryError>;
    /// Create or update the channel of this kind. It clears the pacing hint of every channel.
    /// With no `target`, it only updates, and `NotFound` means that no channel of the kind exists.
    async fn put_channel(&self, org: Uuid, principal: &PrincipalId, w: &ChannelWrite, by: &str) -> Result<PutChannelOutcome, RepositoryError>;
    /// Delete the channel. Its waiting deliveries become `dead`. `false` means no such channel.
    async fn delete_channel(&self, org: Uuid, principal: &PrincipalId, kind: ChannelKind) -> Result<bool, RepositoryError>;
    /// Replace the secret of the webhook channel `channel`. The old secret stays valid for 24
    /// hours. The channel keeps only one previous secret: a second rotation inside those 24 hours
    /// replaces it, so the secret from before the first rotation stops at once. `false` means that the principal has no webhook channel with this ID (none, or a
    /// delete and a create replaced it), and nothing was written.
    async fn rotate_secret(&self, org: Uuid, principal: &PrincipalId, channel: Uuid, sealed: &SealedSecret, by: &str) -> Result<bool, RepositoryError>;
    /// The ID of the channel of this kind.
    async fn channel_id(&self, org: Uuid, principal: &PrincipalId, kind: ChannelKind) -> Result<Option<Uuid>, RepositoryError>;
    /// The dead deliveries of the principal, in delivery-ID order.
    async fn list_dead(&self, org: Uuid, principal: &PrincipalId, page: PageRequest) -> Result<Page<DeadDelivery>, RepositoryError>;
    /// Set a dead delivery of the principal back to `pending`.
    async fn redrive(&self, org: Uuid, principal: &PrincipalId, delivery: Uuid) -> Result<RedriveOutcome, RepositoryError>;
}
