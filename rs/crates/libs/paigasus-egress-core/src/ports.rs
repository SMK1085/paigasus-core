// SPDX-License-Identifier: Apache-2.0

//! The ports of the credential vault. Only the sidecar builds an implementation that holds a
//! key; the agent host reaches it through the control socket.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ipnet::IpNet;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::credential::CredentialState;
use crate::host::HostPattern;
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

/// The columns of a credential row that are not secret. An API answer shows them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayColumns {
    pub hosts: Vec<HostPattern>,
    pub allow_wildcard: bool,
    pub token_url: Option<String>,
    pub scopes: Vec<String>,
    pub placeholder_env: Option<String>,
    pub allow_private_cidrs: Vec<IpNet>,
}

/// A new credential row. The store writes it with `generation` 1 and `state` `active`.
#[derive(Debug)]
pub struct NewCredentialRow {
    pub id: Uuid,
    pub org: Uuid,
    pub principal: Uuid,
    pub name: String,
    pub kind: &'static str,
    pub display: DisplayColumns,
    pub sealed: SealedBlob,
    pub actor: String,
}

/// A new secret and binding for a stored credential. The store writes
/// `generation = seen + 1`. `kind` is written too, because the seal holds the whole kind.
#[derive(Debug)]
pub struct ReplaceCredentialRow {
    pub id: Uuid,
    pub kind: &'static str,
    pub display: DisplayColumns,
    pub sealed: SealedBlob,
    pub actor: String,
}

/// A stored credential without its sealed blob.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialRecord {
    pub id: Uuid,
    pub org: Uuid,
    pub principal: Uuid,
    pub name: String,
    pub kind: String,
    pub generation: i64,
    pub display: DisplayColumns,
    pub state: CredentialState,
    pub created_at: DateTime<Utc>,
    pub created_by: String,
    pub updated_at: DateTime<Utc>,
    pub updated_by: String,
}

/// A state change of an update. The store writes `to` only when the row is still in `from`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StateChange {
    pub from: CredentialState,
    pub to: CredentialState,
}

/// Why a vault operation did not happen. The text of each variant is fixed. `Store` holds a
/// database error text, which never holds a secret: the store binds every value as a parameter.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VaultError {
    /// Another credential of the principal has this name.
    #[error("credential name taken")]
    NameTaken,
    /// A host pattern overlaps a host pattern of another credential of the principal.
    #[error("credential hosts overlap")]
    HostsOverlap,
    /// Another credential of the principal has this `placeholder_env`.
    #[error("credential placeholder taken")]
    PlaceholderTaken,
    /// The principal has the maximum number of credentials.
    #[error("credential limit reached")]
    LimitReached,
    /// The row changed after the caller read it: its generation or its state.
    #[error("credential changed")]
    Changed,
    #[error("credential not found")]
    NotFound,
    #[error("credential store error")]
    Store(String),
}

/// The rows of the credential vault. The agent host implements it on Postgres.
#[async_trait]
pub trait CredentialVault: Send + Sync {
    /// True when the principal has an inbox in the organization.
    async fn has_inbox(&self, org: Uuid, principal: Uuid) -> Result<bool, VaultError>;
    /// Store a new credential. The overlap, placeholder and limit checks see the credentials of
    /// the principal in every state.
    async fn create(&self, row: NewCredentialRow, max_per_principal: u32) -> Result<CredentialRecord, VaultError>;
    async fn get(&self, id: Uuid) -> Result<Option<CredentialRecord>, VaultError>;
    /// The credentials of `org` (of one principal when `principal` is set), ordered by id, after
    /// the id `after`.
    async fn list(&self, org: Uuid, principal: Option<Uuid>, after: Option<Uuid>, limit: u32) -> Result<Vec<CredentialRecord>, VaultError>;
    /// Change the name, the state, or both. A state change applies only when the row is in
    /// `state.from`; else the result is [`VaultError::Changed`].
    async fn update(&self, id: Uuid, name: Option<&str>, state: Option<StateChange>, actor: &str) -> Result<CredentialRecord, VaultError>;
    /// Write a new secret when the stored generation is `seen_generation`. A `disabled`
    /// credential stays `disabled`; every other state becomes `active`.
    async fn replace(&self, row: ReplaceCredentialRow, seen_generation: i64) -> Result<CredentialRecord, VaultError>;
    /// Delete the credential and its token row. False when no row had the id.
    async fn delete(&self, id: Uuid) -> Result<bool, VaultError>;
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
