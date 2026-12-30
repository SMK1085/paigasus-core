// SPDX-License-Identifier: Apache-2.0

//! The port that seals the bearer credential of an external agent (SMA-1045, spec 5.4).
//!
//! The agent host seals with the public key of the gateway. It cannot open a blob. The adapter is
//! `adapters::agent_credential`. The repository gets the blob only, never the clear value.

use async_trait::async_trait;
use paigasus_model_seal::{AgentCredentialAad, KeyId};

use crate::application::agents::AdminError;

/// A seal that failed. It holds no data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SealerError {
    /// The host has no `external_agents.recipient_public_key_file`.
    #[error("no recipient public key file is set")]
    NotConfigured,
    /// The key file is missing, cannot be read, or does not hold exactly 32 bytes.
    #[error("the recipient public key file cannot be used")]
    KeyFile,
    /// The HPKE seal failed.
    #[error("the credential could not be sealed")]
    Seal,
}

impl From<SealerError> for AdminError {
    fn from(err: SealerError) -> Self {
        match err {
            SealerError::NotConfigured => AdminError::AgentCredentialNotConfigured,
            SealerError::KeyFile | SealerError::Seal => AdminError::AgentCredentialSealingFailed,
        }
    }
}

/// Seals a clear credential, bound to the context of its agent, and names the key that it seals to.
#[async_trait]
pub trait AgentCredentialSealer: Send + Sync {
    async fn seal(&self, aad: &AgentCredentialAad<'_>, secret: &str) -> Result<Vec<u8>, SealerError>;

    /// The id of the current recipient key: the key that a seal uses now.
    async fn recipient_key_id(&self) -> Result<KeyId, SealerError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_sealer_error_has_its_answer() {
        assert_eq!(AdminError::from(SealerError::NotConfigured), AdminError::AgentCredentialNotConfigured);
        assert_eq!(AdminError::from(SealerError::KeyFile), AdminError::AgentCredentialSealingFailed);
        assert_eq!(AdminError::from(SealerError::Seal), AdminError::AgentCredentialSealingFailed);
    }
}
