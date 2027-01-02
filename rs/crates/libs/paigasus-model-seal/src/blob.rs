// SPDX-License-Identifier: Apache-2.0

//! The sealed blob: `version (1 byte, = 1) ‖ key id (8 bytes) ‖ enc (32 bytes) ‖ ciphertext`.

use zeroize::{Zeroize as _, Zeroizing};

use crate::aad::{AgentCredentialAad, CredentialAad, SealContext, UsageExportAad};
use crate::hpke::{self, ENC_LEN};
use crate::keys::{KEY_ID_LEN, KeyId, KeyRing, RecipientPublicKey};

/// The HPKE `info` of every model credential seal. [`SealContext::INFO`] holds the value of each type.
pub const INFO: &[u8] = b"paigasus/model-credential/v1";

/// The only blob version.
pub const BLOB_VERSION: u8 = 1;

/// version, key id, enc.
const HEADER_LEN: usize = 1 + KEY_ID_LEN + ENC_LEN;

/// The AES-256-GCM tag.
const TAG_LEN: usize = 16;

/// The size of a blob of an empty secret, which is the shortest valid blob. A blob is this size
/// plus the number of bytes of its secret.
pub const BLOB_OVERHEAD: usize = HEADER_LEN + TAG_LEN;

/// A seal failed. It holds no data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SealError {
    #[error("the credential could not be sealed")]
    Seal,
}

/// An open failed. It holds no data. `as_reason` is the metric label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
pub enum OpenError {
    #[error("the sealed credential names a key id that is not in the key ring")]
    UnknownKeyId,
    #[error("the sealed credential does not open for this credential")]
    AadMismatch,
    #[error("the sealed credential is not a valid blob")]
    Format,
    /// aws-lc could not make a context or a key (for example an allocation failure). It says
    /// nothing about the blob, so it is not reported as tampering.
    #[error("the sealed credential could not be opened because of an internal failure")]
    Internal,
}

impl OpenError {
    /// Each variant one time, for example to start a counter at 0 for each reason.
    pub const ALL: [Self; 4] = [Self::UnknownKeyId, Self::AadMismatch, Self::Format, Self::Internal];

    pub fn as_reason(&self) -> &'static str {
        match self {
            Self::UnknownKeyId => "unknown_key_id",
            Self::AadMismatch => "aad_mismatch",
            Self::Format => "format",
            Self::Internal => "internal",
        }
    }
}

/// Seals the vendor key of a model to `pk`, bound to `aad`.
pub fn seal(pk: &RecipientPublicKey, aad: &CredentialAad<'_>, secret: &str) -> Result<Vec<u8>, SealError> {
    seal_with(pk, aad, secret)
}

/// Opens a model credential `blob` with the key of its key id. The secret is zeroized on drop.
pub fn open(ring: &KeyRing, aad: &CredentialAad<'_>, blob: &[u8]) -> Result<Zeroizing<String>, OpenError> {
    open_with(ring, aad, blob)
}

/// Seals the bearer credential of an external agent to `pk`, bound to `aad`.
pub fn seal_agent_credential(pk: &RecipientPublicKey, aad: &AgentCredentialAad<'_>, secret: &str) -> Result<Vec<u8>, SealError> {
    seal_with(pk, aad, secret)
}

/// Opens an agent credential `blob` with the key of its key id. The secret is zeroized on drop.
pub fn open_agent_credential(ring: &KeyRing, aad: &AgentCredentialAad<'_>, blob: &[u8]) -> Result<Zeroizing<String>, OpenError> {
    open_with(ring, aad, blob)
}

/// Seals the secret of a usage export target to `pk`, bound to `aad`.
pub fn seal_usage_export(pk: &RecipientPublicKey, aad: &UsageExportAad<'_>, secret: &str) -> Result<Vec<u8>, SealError> {
    seal_with(pk, aad, secret)
}

/// Opens a usage export `blob` with the key of its key id. The secret is zeroized on drop.
pub fn open_usage_export(ring: &KeyRing, aad: &UsageExportAad<'_>, blob: &[u8]) -> Result<Zeroizing<String>, OpenError> {
    open_with(ring, aad, blob)
}

fn seal_with<C: SealContext>(pk: &RecipientPublicKey, context: &C, secret: &str) -> Result<Vec<u8>, SealError> {
    let (enc, ct) = hpke::seal_base(pk.bytes(), C::INFO, &context.encode(), secret.as_bytes()).map_err(|_| SealError::Seal)?;
    Ok(assemble(pk.id(), &enc, &ct))
}

fn open_with<C: SealContext>(ring: &KeyRing, context: &C, blob: &[u8]) -> Result<Zeroizing<String>, OpenError> {
    let (id, enc, ct) = parse(blob).ok_or(OpenError::Format)?;
    let sk = ring.find(&id).ok_or(OpenError::UnknownKeyId)?;
    let pt = hpke::open_base(sk, enc, C::INFO, &context.encode(), ct).map_err(open_error)?;
    into_secret(pt)
}

/// A recipient setup or decryption failure (a wrong key, a changed enc, AAD or ciphertext) is an
/// AAD mismatch. A failure to make a context or a key is internal.
fn open_error(e: hpke::HpkeError) -> OpenError {
    match e {
        hpke::HpkeError::Open => OpenError::AadMismatch,
        hpke::HpkeError::Setup | hpke::HpkeError::Seal => OpenError::Internal,
    }
}

/// The key id of a well-formed blob, or `None`.
pub fn blob_key_id(blob: &[u8]) -> Option<KeyId> {
    parse(blob).map(|(id, _, _)| id)
}

fn assemble(id: KeyId, enc: &[u8; ENC_LEN], ct: &[u8]) -> Vec<u8> {
    let mut blob = Vec::with_capacity(HEADER_LEN + ct.len());
    blob.push(BLOB_VERSION);
    blob.extend_from_slice(id.as_bytes());
    blob.extend_from_slice(enc);
    blob.extend_from_slice(ct);
    blob
}

fn parse(blob: &[u8]) -> Option<(KeyId, &[u8; ENC_LEN], &[u8])> {
    if blob.len() < BLOB_OVERHEAD || blob[0] != BLOB_VERSION {
        return None;
    }
    let id: [u8; KEY_ID_LEN] = blob[1..1 + KEY_ID_LEN].try_into().ok()?;
    let enc: &[u8; ENC_LEN] = blob[1 + KEY_ID_LEN..HEADER_LEN].try_into().ok()?;
    Some((KeyId::from_bytes(id), enc, &blob[HEADER_LEN..]))
}

/// Moves the plaintext buffer into a `String` without a copy. A non-UTF-8 plaintext is zeroized
/// and gives `Format`.
fn into_secret(mut pt: Zeroizing<Vec<u8>>) -> Result<Zeroizing<String>, OpenError> {
    let bytes = std::mem::take(&mut *pt);
    match String::from_utf8(bytes) {
        Ok(secret) => Ok(Zeroizing::new(secret)),
        Err(e) => {
            e.into_bytes().zeroize();
            Err(OpenError::Format)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aad::ScopeRef;
    use crate::aad::sealed::Sealed;
    use uuid::Uuid;

    const SK: [u8; 32] = [0x11; 32];

    fn aad() -> CredentialAad<'static> {
        CredentialAad {
            org: Uuid::from_u128(1),
            scope: ScopeRef::Org,
            credential_id: Uuid::from_u128(2),
            generation: 1,
            provider: "openai",
            base_url: None,
        }
    }

    #[test]
    fn a_non_utf8_plaintext_is_format() {
        let pk = RecipientPublicKey::from_bytes(hpke::public_key_of(&SK).expect("pk"));
        let (enc, ct) = hpke::seal_base(pk.bytes(), INFO, &aad().encode(), &[0x66, 0xff, 0xfe]).expect("seal");
        let blob = assemble(pk.id(), &enc, &ct);
        let ring = KeyRing::new(vec![Zeroizing::new(SK)]).expect("ring");
        assert_eq!(open(&ring, &aad(), &blob).err(), Some(OpenError::Format));
        // Control: a UTF-8 plaintext in the same layout opens.
        let (enc, ct) = hpke::seal_base(pk.bytes(), INFO, &aad().encode(), b"ok").expect("seal");
        assert_eq!(open(&ring, &aad(), &assemble(pk.id(), &enc, &ct)).expect("open").as_str(), "ok");
    }

    #[test]
    fn another_info_does_not_open() {
        let pk = RecipientPublicKey::from_bytes(hpke::public_key_of(&SK).expect("pk"));
        let (enc, ct) = hpke::seal_base(pk.bytes(), b"paigasus/model-credential/v2", &aad().encode(), b"x").expect("seal");
        let ring = KeyRing::new(vec![Zeroizing::new(SK)]).expect("ring");
        assert_eq!(open(&ring, &aad(), &assemble(pk.id(), &enc, &ct)).err(), Some(OpenError::AadMismatch));
    }

    /// Three contexts with the same AAD bytes and the three real `INFO` values.
    struct ModelInfo;
    struct AgentInfo;
    struct ExportInfo;

    impl Sealed for ModelInfo {}
    impl Sealed for AgentInfo {}
    impl Sealed for ExportInfo {}

    impl SealContext for ExportInfo {
        const INFO: &'static [u8] = <UsageExportAad<'static> as SealContext>::INFO;
        fn encode(&self) -> Vec<u8> {
            b"same".to_vec()
        }
    }

    impl SealContext for ModelInfo {
        const INFO: &'static [u8] = <CredentialAad<'static> as SealContext>::INFO;
        fn encode(&self) -> Vec<u8> {
            b"same".to_vec()
        }
    }

    impl SealContext for AgentInfo {
        const INFO: &'static [u8] = <AgentCredentialAad<'static> as SealContext>::INFO;
        fn encode(&self) -> Vec<u8> {
            b"same".to_vec()
        }
    }

    #[test]
    fn the_info_alone_keeps_the_types_apart() {
        let pk = RecipientPublicKey::from_bytes(hpke::public_key_of(&SK).expect("pk"));
        let ring = KeyRing::new(vec![Zeroizing::new(SK)]).expect("ring");
        assert_eq!(ModelInfo.encode(), AgentInfo.encode());
        let model = seal_with(&pk, &ModelInfo, "m").expect("seal");
        let agent = seal_with(&pk, &AgentInfo, "a").expect("seal");
        // Control: each blob opens as its own type.
        assert_eq!(open_with(&ring, &ModelInfo, &model).expect("open").as_str(), "m");
        assert_eq!(open_with(&ring, &AgentInfo, &agent).expect("open").as_str(), "a");
        assert_eq!(open_with(&ring, &AgentInfo, &model).err(), Some(OpenError::AadMismatch));
        assert_eq!(open_with(&ring, &ModelInfo, &agent).err(), Some(OpenError::AadMismatch));
        let export = seal_with(&pk, &ExportInfo, "e").expect("seal");
        assert_eq!(open_with(&ring, &ExportInfo, &export).expect("open").as_str(), "e");
        assert_eq!(open_with(&ring, &ExportInfo, &model).err(), Some(OpenError::AadMismatch));
        assert_eq!(open_with(&ring, &ExportInfo, &agent).err(), Some(OpenError::AadMismatch));
        assert_eq!(open_with(&ring, &ModelInfo, &export).err(), Some(OpenError::AadMismatch));
        assert_eq!(open_with(&ring, &AgentInfo, &export).err(), Some(OpenError::AadMismatch));
    }

    #[test]
    fn only_an_hpke_open_failure_is_an_aad_mismatch() {
        // aws-lc gives no way to force an allocation failure, so the mapping is tested directly.
        assert_eq!(open_error(hpke::HpkeError::Open), OpenError::AadMismatch);
        assert_eq!(open_error(hpke::HpkeError::Setup), OpenError::Internal);
        assert_eq!(open_error(hpke::HpkeError::Seal), OpenError::Internal);
        assert_eq!(OpenError::Internal.as_reason(), "internal");
    }

    #[test]
    fn the_blob_overhead_is_57() {
        assert_eq!(BLOB_OVERHEAD, 57);
    }
}
