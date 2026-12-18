// SPDX-License-Identifier: Apache-2.0

//! Shared model of the credential egress proxy: host patterns and the Public Suffix List checks,
//! the credential model, the seal format, the vault ports and the sidecar control messages.

pub mod address;
pub mod control;
mod credential;
pub mod host;
pub mod layer;
pub mod marker;
pub mod mask;
pub mod outcome;
pub mod policy;
pub mod ports;
mod psl;
pub mod seal;
mod validate;

pub use control::{ControlErrorCode, ControlOk, ControlRequest, ControlResponse, ControlResult, PlaintextB64, RegisteredReply, SealedReply};
pub use credential::{Binding, ClientAuth, CredentialDraft, CredentialKind, CredentialSecret, CredentialState, HeaderFormat, OperatorLimits};
pub use host::{HostError, HostPattern, HostRules, check_dns_name, covered_by, overlaps, parse_domain_pattern, parse_host_pattern};
pub use layer::{EgressPolicy, EgressPolicyLayer, InjectError, Injector, MaskSkipped, TokenStamp};
pub use marker::{AGENT_EGRESS_HEADER, is_marked};
pub use mask::{MaskedBody, Masker, mask_forms, mask_header_value};
pub use outcome::Outcome;
pub use policy::{ALWAYS_STRIPPED, Authority, AuthorityError, Denial, HeaderPolicy, Injection, InjectionError, UriError, check_request, parse_connect};
pub use ports::{CredentialRecord, CredentialVault, DisplayColumns, NewCredentialRow, ReplaceCredentialRow, Sealer, SealerError, StateChange, Unsealer, VaultError};
pub use seal::{AccessTokenAad, CredentialAad, KeyId, KeyRing, KeyRingError, OpenError, SealError, SealedBlob, SealedCredential};
pub use validate::{
    DEFAULT_TOKEN_LIFETIME_SECS, FieldError, MAX_HOSTS_PER_CREDENTIAL, MIN_SECRET_LEN, PLACEHOLDER_VALUE, check_credential_header, find_overlap, is_valid_placeholder_env, validate_draft,
    validate_name,
};
