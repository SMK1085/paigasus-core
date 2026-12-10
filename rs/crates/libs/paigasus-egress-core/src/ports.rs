// SPDX-License-Identifier: Apache-2.0

//! The ports of the credential vault. Only the sidecar builds an implementation that holds a
//! key; the agent host reaches it through the control socket.

use async_trait::async_trait;
use zeroize::Zeroizing;

use crate::seal::{self, CredentialAad, KeyRing, OpenError, SealedBlob};

/// Why a seal did not happen. No variant holds a secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SealerError {
    /// The sealer cannot be reached.
    #[error("the sealer is unavailable")]
    Unavailable,
    /// The sealer answered with a refusal; the value is a fixed code.
    #[error("the sealer refused the request: {0}")]
    Refused(&'static str),
}

/// Seals a credential plaintext for one row identity.
#[async_trait]
pub trait Sealer: Send + Sync {
    async fn seal(&self, aad: &CredentialAad, plaintext: Zeroizing<Vec<u8>>) -> Result<SealedBlob, SealerError>;
}

/// Opens a credential blob for one row identity.
pub trait Unsealer: Send + Sync {
    fn open(&self, aad: &CredentialAad, blob: &[u8]) -> Result<Zeroizing<Vec<u8>>, OpenError>;
}

impl Unsealer for KeyRing {
    fn open(&self, aad: &CredentialAad, blob: &[u8]) -> Result<Zeroizing<Vec<u8>>, OpenError> {
        seal::open(self, &aad.encode(), blob)
    }
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;
    use crate::seal::KeyId;

    #[test]
    fn the_key_ring_unsealer_binds_the_credential_aad() {
        let ring = KeyRing::new(vec![Zeroizing::new([3; 32])], &KeyId::of(&[3; 32]).to_hex()).unwrap();
        let aad = CredentialAad {
            id: Uuid::from_u128(1),
            org: Uuid::from_u128(2),
            principal: Uuid::from_u128(3),
            generation: 1,
        };
        let blob = seal::seal(&ring, &aad.encode(), b"secret").unwrap();
        let unsealer: &dyn Unsealer = &ring;
        assert_eq!(&unsealer.open(&aad, &blob.bytes).unwrap()[..], b"secret");
        let next = CredentialAad { generation: 2, ..aad };
        assert_eq!(unsealer.open(&next, &blob.bytes).unwrap_err(), OpenError::AuthFailed);
    }
}
