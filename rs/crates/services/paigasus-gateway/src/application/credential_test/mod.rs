// SPDX-License-Identifier: Apache-2.0

//! The test of a stored vendor key (SMA-995): the ports of the use case. The gateway opens the
//! sealed key one time, sends one model list request to the vendor and reads only the status.
//!
//! - [`CredentialOpener`] opens the key. `SealedResolver` implements it.
//! - [`VendorProbe`] asks the vendor. `adapters::vendor_probe::ModelClientsProbe` implements it.

use async_trait::async_trait;
use paigasus_iam_core::model_registry::{ModelProvider, RouteCredential};
use uuid::Uuid;

use crate::application::model_routes::{ResolveError, UpstreamKey};
use crate::domain::model_routes::SealedSecret;

/// Opens a sealed key for one use. It does not read or write the cache of opened keys.
pub trait CredentialOpener: Send + Sync {
    /// The clear key of `credential` in `org`.
    ///
    /// # Errors
    /// [`ResolveError::Missing`] for a credential that is not active, and [`ResolveError::Open`]
    /// when the blob does not open.
    fn open_once(&self, org: Uuid, credential: &RouteCredential, sealed: &SealedSecret) -> Result<UpstreamKey, ResolveError>;
}

/// What one probe of a vendor gave. It holds no key, no URL and no text of the vendor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeResult {
    /// The server answered. `vendor_address` is true when the request went to the address of the
    /// vendor itself, so a 2xx proves the key.
    Answered { status: u16, vendor_address: bool },
    /// No answer. `cause` is a short fixed word, for the log of the operator only. It must not go
    /// to the caller: `address_refused` would tell which internal names exist.
    Unreachable { cause: &'static str },
    /// The gateway refuses the scheme, or an IP address that the base URL contains.
    AddressRefused,
    /// The gateway has no client for the provider.
    ProviderOff,
    /// The key is not a valid header value.
    KeyInvalid,
}

/// Sends the model list request of a provider and reads only the status.
#[async_trait]
pub trait VendorProbe: Send + Sync {
    /// Probe the server of `base_url` (with none, the operator's default of `provider`) with `key`.
    async fn probe(&self, org: Uuid, provider: ModelProvider, base_url: Option<&str>, key: &UpstreamKey) -> ProbeResult;
}
