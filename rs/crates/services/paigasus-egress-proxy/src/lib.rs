// SPDX-License-Identifier: Apache-2.0

//! The egress-proxy sidecar (SMA-919, PR 1). It holds the key-encryption keys and serves only
//! `Seal` on the control socket. Only the worker uid may connect.

pub mod ca;
pub mod config;
pub mod control;
pub mod hardening;
pub mod http;
pub mod keys;
pub mod migrations;
pub mod store;
