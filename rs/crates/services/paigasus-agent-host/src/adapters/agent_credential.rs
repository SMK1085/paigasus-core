// SPDX-License-Identifier: Apache-2.0

//! The seal of the bearer credential of an external agent (SMA-1045, spec 5.4).
//!
//! [`FileSealer`] reads the recipient public key from
//! `external_agents.recipient_public_key_file` on EACH seal and on each read of the key id, so a
//! new gateway key needs no restart. A failure logs the path and the kind of the key file error
//! only, never the secret and never the key bytes. This module uses the public key only.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use paigasus_model_seal::{AgentCredentialAad, KeyFileError, KeyId, RecipientPublicKey, seal_agent_credential};

use crate::application::external_agents::sealer::{AgentCredentialSealer, SealerError};
use crate::config::ExternalAgentsConfig;

/// Seals to the public key in a file, which it reads again on each call.
#[derive(Debug, Clone)]
pub struct FileSealer {
    path: PathBuf,
}

impl FileSealer {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    /// Reads the public key file. A failure logs the path and the kind of the error.
    async fn read_key(&self) -> Result<RecipientPublicKey, SealerError> {
        let path = self.path.clone();
        // A file read of 33 bytes at most, off the async workers.
        let read = tokio::task::spawn_blocking(move || RecipientPublicKey::read_file(&path)).await.map_err(|_| SealerError::KeyFile)?;
        read.map_err(|e| {
            let kind = match e {
                KeyFileError::Io { .. } => "io",
                KeyFileError::Length { .. } => "length",
            };
            tracing::error!(path = %self.path.display(), kind, "cannot read the recipient public key file of the agent credentials");
            SealerError::KeyFile
        })
    }
}

#[async_trait]
impl AgentCredentialSealer for FileSealer {
    async fn seal(&self, aad: &AgentCredentialAad<'_>, secret: &str) -> Result<Vec<u8>, SealerError> {
        let pk = self.read_key().await?;
        seal_agent_credential(&pk, aad, secret).map_err(|_| {
            tracing::error!(key_id = %pk.id().to_hex(), "the seal of an agent credential failed");
            SealerError::Seal
        })
    }

    async fn recipient_key_id(&self) -> Result<KeyId, SealerError> {
        Ok(self.read_key().await?.id())
    }
}

/// The sealer of a host with no `external_agents.recipient_public_key_file`. It refuses each call,
/// so the host never stores a clear or an empty credential.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnconfiguredSealer;

#[async_trait]
impl AgentCredentialSealer for UnconfiguredSealer {
    async fn seal(&self, _aad: &AgentCredentialAad<'_>, _secret: &str) -> Result<Vec<u8>, SealerError> {
        Err(SealerError::NotConfigured)
    }

    async fn recipient_key_id(&self) -> Result<KeyId, SealerError> {
        Err(SealerError::NotConfigured)
    }
}

/// The sealer that the configuration asks for.
pub fn sealer_of(config: &ExternalAgentsConfig) -> Arc<dyn AgentCredentialSealer> {
    match &config.recipient_public_key_file {
        Some(path) => Arc::new(FileSealer::new(path.clone())),
        None => Arc::new(UnconfiguredSealer),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use paigasus_model_seal::{AgentCredentialAad, RecipientPublicKey, blob_key_id};
    use uuid::Uuid;

    // RFC 7748 section 6.1 public keys (Alice and Bob). The agent host holds no private key.
    const PK1: [u8; 32] = hex32("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a");
    const PK2: [u8; 32] = hex32("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f");
    const SECRET: &str = "secret-bearer-value";

    const fn hex32(s: &str) -> [u8; 32] {
        const fn nibble(c: u8) -> u8 {
            match c {
                b'0'..=b'9' => c - b'0',
                _ => c - b'a' + 10,
            }
        }
        let b = s.as_bytes();
        let mut out = [0u8; 32];
        let mut i = 0;
        while i < 32 {
            out[i] = (nibble(b[2 * i]) << 4) | nibble(b[2 * i + 1]);
            i += 1;
        }
        out
    }

    fn aad() -> AgentCredentialAad<'static> {
        AgentCredentialAad {
            org: Uuid::from_u128(1),
            agent_id: Uuid::from_u128(2),
            generation: 1,
            url: "https://a.example.com/",
        }
    }

    #[tokio::test]
    async fn the_file_is_read_again_for_each_seal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("public-key");
        let sealer = FileSealer::new(path.clone());
        for pk in [PK1, PK2] {
            std::fs::write(&path, pk).unwrap();
            let id = RecipientPublicKey::from_bytes(pk).id();
            let blob = sealer.seal(&aad(), SECRET).await.unwrap();
            assert_eq!(blob_key_id(&blob), Some(id));
            assert_eq!(sealer.recipient_key_id().await, Ok(id));
        }
    }

    #[tokio::test]
    async fn a_missing_file_and_a_31_byte_file_give_key_file() {
        let dir = tempfile::tempdir().unwrap();
        let short = dir.path().join("short");
        std::fs::write(&short, [7u8; 31]).unwrap();
        for (path, kind) in [(dir.path().join("missing"), "io"), (short, "length")] {
            let (logs, _guard) = paigasus_logging::test_support::capture_logs();
            let sealer = FileSealer::new(path.clone());
            assert_eq!(sealer.seal(&aad(), SECRET).await, Err(SealerError::KeyFile), "{kind}");
            assert_eq!(sealer.recipient_key_id().await, Err(SealerError::KeyFile), "{kind}");
            let text = logs.text();
            assert!(text.contains(&path.display().to_string()), "{text}");
            assert!(text.contains(&format!("kind=\"{kind}\"")), "{text}");
            assert!(!text.contains(SECRET), "{text}");
        }
    }

    #[tokio::test]
    async fn no_setting_refuses_a_seal_and_a_key_id() {
        assert_eq!(UnconfiguredSealer.seal(&aad(), SECRET).await, Err(SealerError::NotConfigured));
        assert_eq!(UnconfiguredSealer.recipient_key_id().await, Err(SealerError::NotConfigured));
    }

    #[tokio::test]
    async fn sealer_of_follows_the_setting() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("public-key");
        std::fs::write(&path, PK1).unwrap();
        let mut config = ExternalAgentsConfig::default();
        assert_eq!(sealer_of(&config).recipient_key_id().await, Err(SealerError::NotConfigured));
        config.recipient_public_key_file = Some(path);
        assert_eq!(sealer_of(&config).recipient_key_id().await, Ok(RecipientPublicKey::from_bytes(PK1).id()));
    }
}
