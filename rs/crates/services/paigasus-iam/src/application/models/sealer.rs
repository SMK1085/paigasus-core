// SPDX-License-Identifier: Apache-2.0

//! The seal of a vendor key on receipt (SMA-986, spec section 5.3).
//!
//! [`FileSealer`] reads the recipient public key from `model_credentials.recipient_public_key_file`
//! on EACH seal and on each read of the key id, so a new gateway key needs no IAM restart. A failure
//! logs the path and the kind of the key file error only, never the secret and never the key bytes.

use std::path::PathBuf;

use async_trait::async_trait;
use paigasus_model_seal::{CredentialAad, KeyFileError, KeyId, RecipientPublicKey, UsageExportAad, seal, seal_usage_export};

/// A seal that failed. It holds no data. The service answers `internal` for both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SealerError {
    /// The key file is missing, cannot be read, or does not hold exactly 32 bytes.
    #[error("the recipient public key file cannot be used")]
    KeyFile,
    /// The HPKE seal failed.
    #[error("the vendor key could not be sealed")]
    Seal,
}

/// Seals a clear vendor key, bound to the AAD of its credential row, and names the key that it
/// seals to.
#[async_trait]
pub trait CredentialSealer: Send + Sync {
    async fn seal(&self, aad: &CredentialAad<'_>, secret: &str) -> Result<Vec<u8>, SealerError>;

    /// Seals the secret of a usage export target, bound to the AAD of its row (SMA-1178).
    async fn seal_usage_export(&self, aad: &UsageExportAad<'_>, secret: &str) -> Result<Vec<u8>, SealerError>;

    /// The id of the current recipient key: the key that a seal uses now (SMA-994).
    async fn recipient_key_id(&self) -> Result<KeyId, SealerError>;
}

/// The sealer of an IAM that has no `model_credentials.recipient_public_key_file`. Each seal
/// fails, so a write of a secret fails closed: IAM never stores an unsealed or an empty blob. It
/// has no key id either, so a reseal fails too.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnconfiguredSealer;

#[async_trait]
impl CredentialSealer for UnconfiguredSealer {
    async fn seal(&self, _aad: &CredentialAad<'_>, _secret: &str) -> Result<Vec<u8>, SealerError> {
        tracing::error!("model_credentials.recipient_public_key_file is not set, so IAM cannot seal a vendor key");
        Err(SealerError::KeyFile)
    }

    async fn seal_usage_export(&self, _aad: &UsageExportAad<'_>, _secret: &str) -> Result<Vec<u8>, SealerError> {
        tracing::error!("model_credentials.recipient_public_key_file is not set, so IAM cannot seal the secret of a usage export target");
        Err(SealerError::KeyFile)
    }

    async fn recipient_key_id(&self) -> Result<KeyId, SealerError> {
        tracing::error!("model_credentials.recipient_public_key_file is not set, so IAM has no recipient key id");
        Err(SealerError::KeyFile)
    }
}

/// Seals to the public key in a file, which it reads again on each seal.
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
            tracing::error!(path = %self.path.display(), kind = key_file_error_kind(&e), "cannot read the recipient public key file of the model credentials");
            SealerError::KeyFile
        })
    }
}

/// The kind of a key file error, for the log line. The error itself names the path, and the log
/// line names the path in its own field.
fn key_file_error_kind(e: &KeyFileError) -> &'static str {
    match e {
        KeyFileError::Io { .. } => "io",
        KeyFileError::Length { .. } => "length",
    }
}

#[async_trait]
impl CredentialSealer for FileSealer {
    async fn seal(&self, aad: &CredentialAad<'_>, secret: &str) -> Result<Vec<u8>, SealerError> {
        let pk = self.read_key().await?;
        seal(&pk, aad, secret).map_err(|_| {
            tracing::error!(key_id = %pk.id().to_hex(), "the seal of a model credential failed");
            SealerError::Seal
        })
    }

    async fn seal_usage_export(&self, aad: &UsageExportAad<'_>, secret: &str) -> Result<Vec<u8>, SealerError> {
        let pk = self.read_key().await?;
        seal_usage_export(&pk, aad, secret).map_err(|_| {
            tracing::error!(key_id = %pk.id().to_hex(), "the seal of the secret of a usage export target failed");
            SealerError::Seal
        })
    }

    async fn recipient_key_id(&self) -> Result<KeyId, SealerError> {
        Ok(self.read_key().await?.id())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use paigasus_model_seal::{KeyRing, ScopeRef, blob_key_id, open_usage_export};
    use uuid::Uuid;

    // RFC 7748 section 6.1 public keys (Alice and Bob).
    const PK1: [u8; 32] = hex32("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a");
    const PK2: [u8; 32] = hex32("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f");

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

    fn aad() -> CredentialAad<'static> {
        CredentialAad {
            org: Uuid::from_u128(1),
            scope: ScopeRef::Org,
            credential_id: Uuid::from_u128(2),
            generation: 1,
            provider: "anthropic",
            base_url: None,
        }
    }

    #[tokio::test]
    async fn the_file_is_read_again_for_each_seal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.pub");
        std::fs::write(&path, PK1).unwrap();
        let sealer = FileSealer::new(path.clone());
        let first = sealer.seal(&aad(), "sk-one").await.unwrap();
        std::fs::write(&path, PK2).unwrap();
        let second = sealer.seal(&aad(), "sk-one").await.unwrap();
        assert_eq!(blob_key_id(&first), Some(RecipientPublicKey::from_bytes(PK1).id()));
        assert_eq!(blob_key_id(&second), Some(RecipientPublicKey::from_bytes(PK2).id()));
    }

    #[tokio::test]
    async fn an_export_secret_is_sealed_to_the_current_key() {
        // The private key of `PK1` (RFC 7748 section 6.1, Alice).
        const SK1: [u8; 32] = hex32("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.pub");
        std::fs::write(&path, PK1).unwrap();
        let blob = FileSealer::new(path).seal_usage_export(&export_aad(), "sk-lf-export").await.unwrap();
        let ring = KeyRing::new(vec![zeroize::Zeroizing::new(SK1)]).unwrap();
        assert_eq!(open_usage_export(&ring, &export_aad(), &blob).unwrap().as_str(), "sk-lf-export");
        assert_eq!(UnconfiguredSealer.seal_usage_export(&export_aad(), "sk-lf-export").await, Err(SealerError::KeyFile));
    }

    fn export_aad() -> UsageExportAad<'static> {
        UsageExportAad {
            org: Uuid::from_u128(1),
            target_id: Uuid::from_u128(2),
            generation: 1,
            kind: "langfuse",
            endpoint: "https://lf.example.com/",
            public_ref: Some("pk-lf-1"),
        }
    }

    #[tokio::test]
    async fn the_unconfigured_sealer_always_fails() {
        assert_eq!(UnconfiguredSealer.seal(&aad(), "sk-one").await, Err(SealerError::KeyFile));
        assert_eq!(UnconfiguredSealer.recipient_key_id().await, Err(SealerError::KeyFile));
    }

    #[tokio::test]
    async fn a_short_file_is_a_key_file_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.pub");
        std::fs::write(&path, [7u8; 31]).unwrap();
        let sealer = FileSealer::new(path);
        assert_eq!(sealer.seal(&aad(), "sk-one").await, Err(SealerError::KeyFile));
        assert_eq!(sealer.recipient_key_id().await, Err(SealerError::KeyFile));
    }

    #[tokio::test]
    async fn the_recipient_key_id_follows_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.pub");
        let sealer = FileSealer::new(path.clone());
        for pk in [PK1, PK2] {
            std::fs::write(&path, pk).unwrap();
            assert_eq!(sealer.recipient_key_id().await, Ok(RecipientPublicKey::from_bytes(pk).id()));
        }
    }
}
