// SPDX-License-Identifier: Apache-2.0

//! The egress-proxy sidecar (SMA-919, SMA-921). It holds the key-encryption keys, serves `Seal`,
//! `RegisterRun` and `UnregisterRun` on the control socket, and keeps a CA and the credential
//! bindings of each registered run, and serves the proxy of each run on its run socket. Only the
//! worker uid may connect.

// SMA-925 decision D4: the test harness relaxes the uid rule and the address policy. It must never
// reach a release binary.
#[cfg(all(feature = "test-harness", not(debug_assertions)))]
compile_error!("the test-harness feature is for debug test builds only");

pub mod audit;
pub mod bindings;
pub mod ca;
pub mod config;
pub mod control;
pub mod forward;
pub mod hardening;
pub mod http;
pub mod keys;
pub mod metrics;
pub mod migrations;
pub mod net;
pub mod oauth;
pub mod proxy;
pub mod recheck;
pub mod registry;
pub mod sampler;
pub mod store;
pub mod tunnel;
pub mod upstream;

#[cfg(test)]
mod scratch_red {
    #[test]
    fn scratch_must_fail() {
        assert_eq!(1, 2, "scratch: this test must fail");
    }
}
