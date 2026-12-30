// SPDX-License-Identifier: Apache-2.0

//! The HPKE seal and open of credentials (SMA-986, SMA-1045).
//!
//! There are two types of credential, each with its own [`SealContext`]:
//!
//! - A model credential. IAM seals a vendor key to the gateway's recipient public key. The gateway
//!   opens it with its key ring ([`seal`], [`open`], [`CredentialAad`]).
//! - An agent credential. It is the bearer credential of an external agent, sealed to the same
//!   gateway key ([`seal_agent_credential`], [`open_agent_credential`], [`AgentCredentialAad`]).
//!
//! A blob of one type does not open as the other type. This crate is the only place that calls the
//! `aws-lc-sys` HPKE functions, and the only place with `unsafe` code for them (ADR-0029, C5).
//!
//! The suite: base mode, DHKEM(X25519, HKDF-SHA256), HKDF-SHA256, AES-256-GCM, with the `info`
//! [`SealContext::INFO`] of the type ([`INFO`] is the value of a model credential). The blob:
//! `version (1) ‖ key id (8) ‖ enc (32) ‖ ciphertext`. The key id is
//! `SHA-256(recipient public key)[..8]`.
//!
//! The rule to remove an old private key: before an operator removes it,
//! `paigasus-gateway model-credentials reseal --dry-run` proves that no blob in IAM needs it. A
//! new type of blob that is sealed to the gateway key, also one outside IAM, must add its own
//! proof, and the runbook must require it (SMA-1045 is the first).
#![deny(unsafe_code)]
#![deny(unsafe_op_in_unsafe_fn)]

mod aad;
mod blob;
// The only module with `unsafe` code: the aws-lc-sys FFI.
#[allow(unsafe_code)]
mod hpke;
mod keys;

pub use aad::{AgentCredentialAad, CredentialAad, ScopeRef, SealContext};
pub use blob::{BLOB_OVERHEAD, BLOB_VERSION, INFO, OpenError, SealError, blob_key_id, open, open_agent_credential, seal, seal_agent_credential};
pub use keys::{KeyFileError, KeyId, KeyRing, KeyRingError, KeyRingLoadError, RecipientPublicKey};
