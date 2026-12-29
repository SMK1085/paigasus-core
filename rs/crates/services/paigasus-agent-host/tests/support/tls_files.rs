// SPDX-License-Identifier: Apache-2.0

//! A self-signed certificate for `localhost` and its key, as the two files of `[grpc_tls]` (SMA-1064).

use std::path::Path;

use rcgen::{CertificateParams, KeyPair};

#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub struct Pair {
    pub cert: String,
    pub key: String,
}

impl Pair {
    #[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
    pub fn new() -> Self {
        let key = KeyPair::generate().unwrap();
        let cert = CertificateParams::new(vec!["localhost".to_owned()]).unwrap().self_signed(&key).unwrap();
        Self {
            cert: cert.pem(),
            key: key.serialize_pem(),
        }
    }
}

/// Writes `tls.crt` and `tls.key` into `dir`.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn write(dir: &Path, pair: &Pair) {
    std::fs::write(dir.join("tls.crt"), &pair.cert).unwrap();
    std::fs::write(dir.join("tls.key"), &pair.key).unwrap();
}
