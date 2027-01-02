// SPDX-License-Identifier: Apache-2.0

//! The reseal of the agent credentials to a new gateway key: list the blobs that are not for the
//! current key, and store one new blob (SMA-1045 spec 8.2 and 8.3). Only the reseal command of the
//! gateway calls it.
//!
//! **An operator removes the old private key when the list is empty.** The gateway can never open a
//! blob that the list leaves out. So each failure here is an error, and never a short list.
//!
//! **The host cannot open a blob.** So it cannot check that a new blob holds the same credential. The
//! right, the check of the blob header and the comparison under the row lock are the protection.
//!
//! **The right** is `ResealAgentCredentials` at Root, over all organizations. See [`authorize_root`].

use paigasus_agent_host_core::external_agent::{ResealCandidate, ResealWrite, SealedBlob};
use paigasus_agent_host_core::registry::{PAGE_SIZE_DEFAULT, PAGE_SIZE_MAX};
use paigasus_model_seal::{BLOB_OVERHEAD, BLOB_VERSION, KeyId, blob_key_id};
use uuid::Uuid;

use super::credential::MAX_CREDENTIAL_BYTES;
use super::sealer::SealerError;
use super::{ExternalAgentAdmin, author};
use crate::application::agents::AdminError;
use crate::application::auth::{Caller, RESEAL_AGENT_CREDENTIALS_ACTION, authorize_root};

/// One page of the blobs that are not for the current public key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResealPage {
    /// The id of the current public key. `None` when the host has no public key setting. Then each
    /// stored blob is a candidate.
    pub recipient_key_id: Option<KeyId>,
    /// The candidates, in order of the agent id.
    pub candidates: Vec<ResealCandidate>,
    /// The id of the last candidate. `None` on the last page.
    pub next_cursor: Option<Uuid>,
}

/// The number of rows of a page: 0 is the default, and a larger value than the maximum is the
/// maximum.
fn page_rows(limit: u32) -> u32 {
    if limit == 0 { PAGE_SIZE_DEFAULT } else { limit.min(PAGE_SIZE_MAX) }
}

/// The first 9 bytes of each blob for `key`: the version and the key id.
fn header_of(key: KeyId) -> [u8; 9] {
    let mut header = [BLOB_VERSION; 9];
    header[1..].copy_from_slice(key.as_bytes());
    header
}

/// The new blob has the length of a sealed credential and the header of the current key.
fn check_blob(blob: &SealedBlob, current: KeyId) -> Result<(), AdminError> {
    let blob = blob.as_bytes();
    // A blob of `BLOB_OVERHEAD` bytes holds an empty value, and the host never stores one.
    let length = BLOB_OVERHEAD + 1..=BLOB_OVERHEAD + MAX_CREDENTIAL_BYTES;
    // `blob_key_id` also refuses a different version.
    if !length.contains(&blob.len()) || blob_key_id(blob) != Some(current) {
        return Err(AdminError::InvalidField("sealed_blob"));
    }
    Ok(())
}

impl ExternalAgentAdmin {
    /// The stored blobs of all organizations that are not for the current public key, after `cursor`.
    /// The list holds the disabled agents and each blob with a different version.
    ///
    /// With no public key setting, each blob is a candidate. A key file that cannot be used is an
    /// error.
    pub async fn reseal_candidates(&self, caller: &Caller, cursor: Option<Uuid>, limit: u32) -> Result<ResealPage, AdminError> {
        authorize_root(self.iam.as_ref(), caller, RESEAL_AGENT_CREDENTIALS_ACTION).await?;
        let recipient_key_id = match self.sealer.recipient_key_id().await {
            Ok(id) => Some(id),
            Err(SealerError::NotConfigured) => None,
            Err(e) => return Err(e.into()),
        };
        let rows = page_rows(limit);
        // One row more than the page shows if there is a next page.
        let mut candidates = self.registry.reseal_candidates(recipient_key_id.map(header_of), cursor, rows + 1).await?;
        let has_next = candidates.len() > rows as usize;
        candidates.truncate(rows as usize);
        let next_cursor = if has_next { candidates.last().map(|c| c.agent.uuid()) } else { None };
        Ok(ResealPage {
            recipient_key_id,
            candidates,
            next_cursor,
        })
    }

    /// Store a new blob of the same credential, and return the new generation. The version of the
    /// agent, its route generation and its times stay.
    ///
    /// When the stored blob is not the one that the caller opened, the answer is
    /// [`AdminError::AgentCredentialChanged`]. An agent that is archived or unknown gives it too.
    pub async fn reseal_credential(&self, caller: &Caller, write: ResealWrite) -> Result<i64, AdminError> {
        authorize_root(self.iam.as_ref(), caller, RESEAL_AGENT_CREDENTIALS_ACTION).await?;
        check_blob(&write.blob, self.sealer.recipient_key_id().await?)?;
        let (generation, stamp) = self.registry.reseal_credential(&write, &author(caller)).await?;
        self.events.route_changed(&stamp);
        tracing::info!(
            action = "ResealExternalAgentCredential",
            principal = %caller.principal.as_prn().canonical(),
            agent = %write.agent.as_prn().canonical(),
            credential_generation = generation,
            "the registry of external agents answered a write"
        );
        Ok(generation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_has_50_rows_by_default_and_100_at_most() {
        for (limit, rows) in [(0, 50), (1, 1), (100, 100), (101, 100), (u32::MAX, 100)] {
            assert_eq!(page_rows(limit), rows, "{limit}");
        }
    }

    #[test]
    fn the_header_is_the_version_and_the_key_id() {
        assert_eq!(header_of(KeyId::from_bytes([2, 3, 4, 5, 6, 7, 8, 9])), [1, 2, 3, 4, 5, 6, 7, 8, 9]);
    }
}
