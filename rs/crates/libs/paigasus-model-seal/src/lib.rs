// SPDX-License-Identifier: Apache-2.0

//! The HPKE seal and open of model credentials (SMA-986).
//!
//! IAM seals a vendor key to the gateway's recipient public key. The gateway opens it with its key
//! ring. This crate is the only place that calls the `aws-lc-sys` HPKE functions, and the only
//! place with `unsafe` code for them (ADR-0029, C5).
//!
//! The suite: base mode, DHKEM(X25519, HKDF-SHA256), HKDF-SHA256, AES-256-GCM, with the `info`
//! [`INFO`]. The blob: `version (1) ‖ key id (8) ‖ enc (32) ‖ ciphertext`. The key id is
//! `SHA-256(recipient public key)[..8]`.
#![deny(unsafe_code)]
#![deny(unsafe_op_in_unsafe_fn)]

mod aad;
mod blob;
// The only module with `unsafe` code: the aws-lc-sys FFI.
#[allow(unsafe_code)]
mod hpke;
mod keys;

pub use aad::{CredentialAad, ScopeRef};
pub use blob::{BLOB_VERSION, INFO, OpenError, SealError, blob_key_id, open, seal};
pub use keys::{KeyFileError, KeyId, KeyRing, KeyRingError, KeyRingLoadError, RecipientPublicKey};
