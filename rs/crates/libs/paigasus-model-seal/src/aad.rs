// SPDX-License-Identifier: Apache-2.0

//! The additional authenticated data (AAD) of a sealed credential, and the three seal contexts.
//!
//! The AAD of a model credential binds a blob to one credential row: its org, owner scope, id,
//! generation, provider and base URL. The AAD of an agent credential binds a blob to its org,
//! agent, generation and URL. The AAD of a usage export secret binds a blob to its org, target,
//! generation, kind, endpoint and public reference. A blob copied to another row, or kept across a secret
//! replace, does not open.

use uuid::Uuid;

/// Only this crate can implement [`SealContext`].
pub(crate) mod sealed {
    pub trait Sealed {}
}

/// The context of one type of sealed credential. A blob of one type does not open as another type.
pub trait SealContext: sealed::Sealed {
    /// The HPKE `info` of every seal of this type.
    const INFO: &'static [u8];

    /// The canonical AAD bytes.
    fn encode(&self) -> Vec<u8>;
}

/// The first AAD field of an agent credential. It names the type.
const AGENT_TAG: &[u8] = b"agent-credential";

/// The first AAD field of a usage export secret. It names the type.
const USAGE_EXPORT_TAG: &[u8] = b"usage-export";

/// The owner scope of a credential, as the AAD encodes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScopeRef {
    /// The org itself owns the credential.
    Org,
    /// A team of the org owns the credential.
    Team(Uuid),
    /// A project of the org owns the credential.
    Project(Uuid),
}

/// The fields that a sealed model credential is bound to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CredentialAad<'a> {
    pub org: Uuid,
    pub scope: ScopeRef,
    pub credential_id: Uuid,
    pub generation: i64,
    pub provider: &'a str,
    /// `None` encodes as an empty field, the same as `Some("")`.
    pub base_url: Option<&'a str>,
}

impl CredentialAad<'_> {
    /// The canonical bytes. For each field in the order org, scope, credential id, generation,
    /// provider, base URL: a `u32` big-endian length, then the bytes. A UUID is its 16 bytes. The
    /// scope is one tag byte (`0` org, `1` team, `2` project), then the 16 id bytes of a team or a
    /// project. The generation is 8 bytes big-endian.
    pub fn encode(&self) -> Vec<u8> {
        let provider = self.provider.as_bytes();
        let base_url = self.base_url.unwrap_or("").as_bytes();
        let mut out = Vec::with_capacity(6 * 4 + 16 + 17 + 16 + 8 + provider.len() + base_url.len());
        push_field(&mut out, self.org.as_bytes());
        let mut scope = [0u8; 17];
        let scope = match self.scope {
            ScopeRef::Org => &scope[..1],
            ScopeRef::Team(id) | ScopeRef::Project(id) => {
                scope[0] = if matches!(self.scope, ScopeRef::Team(_)) { 1 } else { 2 };
                scope[1..].copy_from_slice(id.as_bytes());
                &scope[..]
            }
        };
        push_field(&mut out, scope);
        push_field(&mut out, self.credential_id.as_bytes());
        push_field(&mut out, &self.generation.to_be_bytes());
        push_field(&mut out, provider);
        push_field(&mut out, base_url);
        out
    }
}

impl sealed::Sealed for CredentialAad<'_> {}

impl SealContext for CredentialAad<'_> {
    const INFO: &'static [u8] = crate::blob::INFO;

    fn encode(&self) -> Vec<u8> {
        // The inherent method. It takes precedence over this trait method.
        CredentialAad::encode(self)
    }
}

/// The fields that a sealed agent credential is bound to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentCredentialAad<'a> {
    pub org: Uuid,
    pub agent_id: Uuid,
    pub generation: i64,
    pub url: &'a str,
}

impl sealed::Sealed for AgentCredentialAad<'_> {}

impl SealContext for AgentCredentialAad<'_> {
    const INFO: &'static [u8] = b"paigasus/agent-credential/v1";

    /// For each field in the order tag (`agent-credential`), org, agent id, generation, URL: a
    /// `u32` big-endian length, then the bytes. A UUID is its 16 bytes. The generation is 8 bytes
    /// big-endian.
    fn encode(&self) -> Vec<u8> {
        let url = self.url.as_bytes();
        let mut out = Vec::with_capacity(5 * 4 + AGENT_TAG.len() + 16 + 16 + 8 + url.len());
        push_field(&mut out, AGENT_TAG);
        push_field(&mut out, self.org.as_bytes());
        push_field(&mut out, self.agent_id.as_bytes());
        push_field(&mut out, &self.generation.to_be_bytes());
        push_field(&mut out, url);
        out
    }
}

/// The fields that the sealed secret of a usage export target is bound to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsageExportAad<'a> {
    pub org: Uuid,
    pub target_id: Uuid,
    pub generation: i64,
    pub kind: &'a str,
    /// The stored text, byte for byte.
    pub endpoint: &'a str,
    /// The public part of the key, for a kind that has one: the Langfuse public key. `None`
    /// encodes as an empty field, the same as `Some("")`.
    pub public_ref: Option<&'a str>,
}

impl sealed::Sealed for UsageExportAad<'_> {}

impl SealContext for UsageExportAad<'_> {
    const INFO: &'static [u8] = b"paigasus/usage-export/v1";

    /// For each field in the order tag (`usage-export`), org, target id, generation, kind,
    /// endpoint, public reference: a `u32` big-endian length, then the bytes. A UUID is its 16
    /// bytes. The generation is 8 bytes big-endian.
    fn encode(&self) -> Vec<u8> {
        let kind = self.kind.as_bytes();
        let endpoint = self.endpoint.as_bytes();
        let public_ref = self.public_ref.unwrap_or("").as_bytes();
        let mut out = Vec::with_capacity(7 * 4 + USAGE_EXPORT_TAG.len() + 16 + 16 + 8 + kind.len() + endpoint.len() + public_ref.len());
        push_field(&mut out, USAGE_EXPORT_TAG);
        push_field(&mut out, self.org.as_bytes());
        push_field(&mut out, self.target_id.as_bytes());
        push_field(&mut out, &self.generation.to_be_bytes());
        push_field(&mut out, kind);
        push_field(&mut out, endpoint);
        push_field(&mut out, public_ref);
        out
    }
}

fn push_field(out: &mut Vec<u8>, bytes: &[u8]) {
    // The callers validate their text fields long before a seal; no field comes near 4 GiB.
    let len = u32::try_from(bytes.len()).expect("an AAD field is shorter than 4 GiB");
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(bytes);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn aad(scope: ScopeRef) -> CredentialAad<'static> {
        CredentialAad {
            org: Uuid::from_u128(1),
            scope,
            credential_id: Uuid::from_u128(2),
            generation: -1,
            provider: "p",
            base_url: Some("u"),
        }
    }

    #[test]
    fn the_scope_field_has_a_tag_and_an_id() {
        let id = Uuid::from_u128(9);
        let org = aad(ScopeRef::Org).encode();
        let team = aad(ScopeRef::Team(id)).encode();
        let project = aad(ScopeRef::Project(id)).encode();
        // org(4+16) then the scope length.
        assert_eq!(&org[20..25], &[0, 0, 0, 1, 0]);
        assert_eq!(&team[20..25], &[0, 0, 0, 17, 1]);
        assert_eq!(&project[20..25], &[0, 0, 0, 17, 2]);
        assert_eq!(&team[25..41], id.as_bytes());
        assert_eq!(team.len(), org.len() + 16);
        assert_ne!(team, project);
    }

    #[test]
    fn a_negative_generation_is_twos_complement_big_endian() {
        let e = aad(ScopeRef::Org).encode();
        // org 20, scope 5, credential 20, then the generation field.
        assert_eq!(&e[45..57], &[0, 0, 0, 8, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]);
    }

    #[test]
    fn the_length_prefix_keeps_provider_and_base_url_apart() {
        let a = CredentialAad {
            provider: "ab",
            base_url: Some("c"),
            ..aad(ScopeRef::Org)
        };
        let b = CredentialAad {
            provider: "a",
            base_url: Some("bc"),
            ..aad(ScopeRef::Org)
        };
        assert_ne!(a.encode(), b.encode());
    }
}
