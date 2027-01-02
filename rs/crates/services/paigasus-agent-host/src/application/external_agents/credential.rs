// SPDX-License-Identifier: Apache-2.0

//! Set and clear the bearer credential of an external agent (SMA-1045 spec 5.3 and 5.4).
//!
//! The transports, this module and its parent module hold the clear value as `Zeroizing<String>` or as
//! [`ClearCredential`]. The sealer borrows it. The registry gets only the blob. No log line and no
//! error holds the value.

use std::fmt;

use paigasus_agent_host_core::external_agent::{ExternalAgentRecord, NewCredential, SealedBlob, WrittenAgent};
use paigasus_agent_host_core::ids::AgentId;
use paigasus_agent_host_core::registry::RegistryError;
use paigasus_model_seal::{AgentCredentialAad, blob_key_id};
use zeroize::Zeroizing;

use super::{ExternalAgentAdmin, ExternalAgentView, author};
use crate::application::agents::{AdminError, ResourceKey};
use crate::application::auth::Caller;

/// The longest clear value, in bytes.
pub(super) const MAX_CREDENTIAL_BYTES: usize = 4096;
/// The most tries of each loop that seals again: a different generation, or a different key.
const MAX_SEAL_TRIES: usize = 3;

/// The clear value. `Debug` shows no value.
pub struct ClearCredential(Zeroizing<String>);

impl ClearCredential {
    /// The value has 1 to 4096 bytes, each one from `0x21` to `0x7E`. So a space, a line end and the
    /// prefix `Bearer ` are refused. Nothing is trimmed.
    pub fn parse(raw: Zeroizing<String>) -> Result<Self, AdminError> {
        if !(1..=MAX_CREDENTIAL_BYTES).contains(&raw.len()) || !raw.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(AdminError::InvalidField("credential"));
        }
        Ok(Self(raw))
    }

    /// The value, for the sealer only.
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ClearCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ClearCredential([REDACTED])")
    }
}

/// What an update says about the credential. `Debug` shows no value.
#[derive(Default)]
pub enum CredentialIntent {
    /// The request says nothing.
    #[default]
    Nothing,
    /// The clear value, not checked yet.
    Set(Zeroizing<String>),
    Remove,
}

impl fmt::Debug for CredentialIntent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Nothing => "Nothing",
            Self::Set(_) => "Set([REDACTED])",
            Self::Remove => "Remove",
        })
    }
}

impl ExternalAgentAdmin {
    /// Set or replace the credential of an agent. `version` is the version that the caller read, so
    /// the credential never goes to a URL that the caller did not see.
    pub async fn set_credential(&self, caller: &Caller, agent: ResourceKey, version: u64, raw: Zeroizing<String>) -> Result<ExternalAgentView, AdminError> {
        let row = self.writable(caller, agent).await?;
        let secret = ClearCredential::parse(raw)?;
        let (registry, id, author) = (&self.registry, &row.id.clone(), &author(caller));
        let write = |version, new: NewCredential| async move { registry.set_credential(id, version, &new, author).await };
        let written = self.write_sealed(row, version, None, &secret, write).await?;
        Ok(self.written("SetExternalAgentCredential", caller, written))
    }

    /// Seals `secret` and calls `write` with the version for the write and the sealed credential.
    /// `version` is the version that the caller of the API read. `new_url` is the checked URL that the
    /// write stores, or `None` when the write keeps the URL.
    ///
    /// The checks for an archived agent and for the version run before the seal too. So a host with no
    /// public key setting gives the correct answer. The registry checks them again under its lock.
    pub(super) async fn write_sealed<F>(
        &self,
        mut row: ExternalAgentRecord,
        version: u64,
        new_url: Option<&str>,
        secret: &ClearCredential,
        write: impl Fn(u64, NewCredential) -> F,
    ) -> Result<WrittenAgent, AdminError>
    where
        F: Future<Output = Result<WrittenAgent, RegistryError>>,
    {
        if row.archived_at.is_some() {
            return Err(AdminError::Archived);
        }
        if row.version != version {
            return Err(AdminError::VersionMismatch { current: row.version });
        }
        let mut tries = 1;
        loop {
            let url = new_url.unwrap_or(&row.fields.url);
            let new = self.seal_for(&row.id, url, row.credential_generation, secret).await?;
            // The version of the caller, never the version of a row that was read again.
            match write(version, new).await {
                // A reseal ran after the read. Read again only when a try is left.
                Err(RegistryError::AgentCredentialChanged) if tries < MAX_SEAL_TRIES => {
                    tries += 1;
                    row = self.current(&row.id).await?;
                }
                done => return Ok(done?),
            }
        }
    }

    /// Remove the credential of an agent. It needs no public key. With no stored credential it changes
    /// nothing.
    pub async fn clear_credential(&self, caller: &Caller, agent: ResourceKey, version: u64) -> Result<ExternalAgentView, AdminError> {
        let id = self.writable(caller, agent).await?.id;
        let written = self.registry.clear_credential(&id, version, &author(caller)).await?;
        Ok(self.written("ClearExternalAgentCredential", caller, written))
    }

    /// Seals for the generation after `stored_generation`, to the key that the file holds now. `url` is
    /// the stored form.
    pub(super) async fn seal_for(&self, id: &AgentId, url: &str, stored_generation: i64, secret: &ClearCredential) -> Result<NewCredential, AdminError> {
        let aad = AgentCredentialAad {
            org: id.org(),
            agent_id: id.uuid(),
            generation: stored_generation + 1,
            url,
        };
        for _ in 0..MAX_SEAL_TRIES {
            let blob = self.sealer.seal(&aad, secret.expose()).await?;
            // The file can hold a new key since the seal.
            if blob_key_id(&blob) == Some(self.sealer.recipient_key_id().await?) {
                return Ok(NewCredential {
                    blob: SealedBlob::new(blob),
                    expected_generation: stored_generation,
                });
            }
        }
        Err(AdminError::AgentCredentialChanged)
    }

    /// Reads the row of an agent again.
    async fn current(&self, id: &AgentId) -> Result<ExternalAgentRecord, AdminError> {
        Ok(self.registry.get(id.uuid()).await?.ok_or(RegistryError::NotFound)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_value_has_1_to_4096_visible_ascii_bytes() {
        for ok in ["a", "!~", &"x".repeat(4096)] {
            assert_eq!(ClearCredential::parse(ok.to_owned().into()).unwrap().expose(), ok);
        }
        for bad in ["", " a", "a ", "Bearer x", "a\n", "a\u{7f}", "é", &"x".repeat(4097)] {
            assert_eq!(ClearCredential::parse(bad.to_owned().into()).err(), Some(AdminError::InvalidField("credential")), "{bad:?}");
        }
        assert!(!format!("{:?}", ClearCredential::parse("CANARY".to_owned().into()).unwrap()).contains("CANARY"));
    }

    #[test]
    fn the_debug_text_of_an_intent_holds_no_value() {
        let text = [CredentialIntent::default(), CredentialIntent::Set("CANARY".to_owned().into()), CredentialIntent::Remove].map(|i| format!("{i:?}"));
        assert_eq!(text, ["Nothing", "Set([REDACTED])", "Remove"]);
    }
}
