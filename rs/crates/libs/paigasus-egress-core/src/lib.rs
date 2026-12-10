// SPDX-License-Identifier: Apache-2.0

//! Shared model of the credential egress proxy: host patterns and the Public Suffix List checks.

mod credential;
pub mod host;
mod psl;
mod validate;

pub use credential::{Binding, ClientAuth, CredentialDraft, CredentialKind, CredentialSecret, CredentialState, HeaderFormat, OperatorLimits};
pub use host::{HostError, HostPattern, HostRules, covered_by, overlaps, parse_domain_pattern, parse_host_pattern};
pub use validate::{DEFAULT_TOKEN_LIFETIME_SECS, FieldError, MAX_HOSTS_PER_CREDENTIAL, MIN_SECRET_LEN, PLACEHOLDER_VALUE, find_overlap, validate_draft, validate_name};
