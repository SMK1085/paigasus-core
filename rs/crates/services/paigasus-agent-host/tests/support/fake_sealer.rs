// SPDX-License-Identifier: Apache-2.0

//! A `Sealer` and `Unsealer` with one in-memory key, for tests of the credential API. The
//! tests open a stored blob with it, to prove which row identity the blob is bound to.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use paigasus_egress_core::seal::{self, KeyId};
use paigasus_egress_core::{CredentialAad, KeyRing, OpenError, SealedBlob, Sealer, SealerError, Unsealer};
use zeroize::Zeroizing;

/// The test key. It is not a secret.
const TEST_KEY: [u8; 32] = [7; 32];

#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub struct FakeSealer {
    ring: KeyRing,
    /// The AAD of every `seal` call, in order.
    pub calls: Mutex<Vec<CredentialAad>>,
    /// When true, `seal` answers `Unavailable`.
    pub fail: AtomicBool,
}

#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
impl FakeSealer {
    pub fn new() -> FakeSealer {
        let ring = KeyRing::new(vec![Zeroizing::new(TEST_KEY)], &KeyId::of(&TEST_KEY).to_hex()).expect("test key ring");
        FakeSealer {
            ring,
            calls: Mutex::new(Vec::new()),
            fail: AtomicBool::new(false),
        }
    }
}

impl Default for FakeSealer {
    fn default() -> Self {
        FakeSealer::new()
    }
}

#[async_trait]
impl Sealer for FakeSealer {
    async fn seal(&self, aad: &CredentialAad, plaintext: Zeroizing<Vec<u8>>) -> Result<SealedBlob, SealerError> {
        self.calls.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(*aad);
        if self.fail.load(Ordering::SeqCst) {
            return Err(SealerError::Unavailable);
        }
        seal::seal(&self.ring, &aad.encode(), &plaintext).map_err(|_| SealerError::Refused("seal_failed"))
    }
}

impl Unsealer for FakeSealer {
    fn open(&self, aad: &CredentialAad, blob: &[u8]) -> Result<Zeroizing<Vec<u8>>, OpenError> {
        self.ring.open(aad, blob)
    }
}
