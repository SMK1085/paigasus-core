// SPDX-License-Identifier: Apache-2.0

//! The port for webhook secrets at rest (SMA-792).

use uuid::Uuid;

use super::{SealedSecret, WebhookSecret};

/// A secret operation failed. No variant carries a secret, a key or a nonce.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SecretError {
    /// The host has no secret key.
    #[error("no secret key is configured")]
    NoKey,
    /// The sealed bytes did not open: wrong key, wrong channel or changed bytes.
    #[error("the sealed secret did not open")]
    Decrypt,
    /// The system random source failed.
    #[error("the random source failed")]
    Random,
}

/// Make, seal and open webhook secrets.
pub trait WebhookSecrets: Send + Sync {
    /// Make a new secret of 32 random bytes.
    fn generate(&self) -> Result<WebhookSecret, SecretError>;
    /// Seal the secret of one channel. The channel ID is bound to the sealed bytes.
    fn seal(&self, channel: Uuid, secret: &WebhookSecret) -> Result<SealedSecret, SecretError>;
    /// Open sealed bytes. They open only for the channel that they were sealed for.
    fn open(&self, channel: Uuid, sealed: &[u8]) -> Result<WebhookSecret, SecretError>;
}
