// SPDX-License-Identifier: Apache-2.0

//! Webhook secrets at rest: AES-256-GCM with the channel ID as AAD (SMA-792).
//!
//! The sealed form is `nonce (12 bytes) || ciphertext+tag`. No error, log or `Debug`
//! text holds a secret, the key or a nonce.

use std::fmt;
use std::path::Path;

use anyhow::{Context, bail};
use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use aws_lc_rs::digest;
use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use base64::Engine as _;
use paigasus_agent_host_core::outbox::{SealedSecret, SecretError, WebhookSecret, WebhookSecrets};
use uuid::Uuid;

const KEY_LEN: usize = 32;
const SECRET_LEN: usize = 32;

/// Seals and opens the secrets of webhook channels.
pub struct SecretBox {
    key: LessSafeKey,
    key_id: String,
    rng: SystemRandom,
}

impl SecretBox {
    /// Read the key from a file. The file holds exactly 32 bytes.
    pub fn from_key_file(path: &Path) -> anyhow::Result<SecretBox> {
        let bytes = std::fs::read(path).with_context(|| format!("cannot read the secret key file {}", path.display()))?;
        if bytes.len() != KEY_LEN {
            bail!("the secret key file {} must hold exactly {KEY_LEN} bytes", path.display());
        }
        Self::from_bytes(&bytes).with_context(|| format!("the secret key file {} is not a valid key", path.display()))
    }

    fn from_bytes(bytes: &[u8]) -> anyhow::Result<SecretBox> {
        let unbound = UnboundKey::new(&AES_256_GCM, bytes).map_err(|_| anyhow::anyhow!("not a valid AES-256 key"))?;
        let hash = digest::digest(&digest::SHA256, bytes);
        let key_id = hash.as_ref()[..4].iter().map(|b| format!("{b:02x}")).collect();
        Ok(SecretBox {
            key: LessSafeKey::new(unbound),
            key_id,
            rng: SystemRandom::new(),
        })
    }

    /// Seal with a given nonce. `seal` draws a random nonce and calls this. Only the tests pass a fixed one.
    fn seal_with_nonce(&self, channel: Uuid, secret: &WebhookSecret, nonce_bytes: [u8; NONCE_LEN]) -> Result<SealedSecret, SecretError> {
        let mut buf = secret.as_bytes().to_vec();
        self.key
            .seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce_bytes), Aad::from(channel.as_bytes()), &mut buf)
            // aws-lc-rs fails here only for an input over its length limit. The interface has no
            // better variant, and a 32-byte secret never reaches the limit.
            .map_err(|_| SecretError::Random)?;
        let mut ciphertext = Vec::with_capacity(NONCE_LEN + buf.len());
        ciphertext.extend_from_slice(&nonce_bytes);
        ciphertext.extend_from_slice(&buf);
        Ok(SealedSecret {
            ciphertext,
            key_id: self.key_id.clone(),
        })
    }
}

impl fmt::Debug for SecretBox {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SecretBox {{ key_id: {:?}, .. }}", self.key_id)
    }
}

impl WebhookSecrets for SecretBox {
    fn generate(&self) -> Result<WebhookSecret, SecretError> {
        let mut bytes = vec![0u8; SECRET_LEN];
        self.rng.fill(&mut bytes).map_err(|_| SecretError::Random)?;
        Ok(WebhookSecret::new(bytes))
    }

    fn seal(&self, channel: Uuid, secret: &WebhookSecret) -> Result<SealedSecret, SecretError> {
        let mut nonce_bytes = [0u8; NONCE_LEN];
        self.rng.fill(&mut nonce_bytes).map_err(|_| SecretError::Random)?;
        self.seal_with_nonce(channel, secret, nonce_bytes)
    }

    fn open(&self, channel: Uuid, sealed: &[u8]) -> Result<WebhookSecret, SecretError> {
        if sealed.len() < NONCE_LEN + AES_256_GCM.tag_len() {
            return Err(SecretError::Decrypt);
        }
        let (nonce_bytes, rest) = sealed.split_at(NONCE_LEN);
        let nonce = Nonce::try_assume_unique_for_key(nonce_bytes).map_err(|_| SecretError::Decrypt)?;
        let mut buf = rest.to_vec();
        let plain = self.key.open_in_place(nonce, Aad::from(channel.as_bytes()), &mut buf).map_err(|_| SecretError::Decrypt)?;
        Ok(WebhookSecret::new(plain.to_vec()))
    }
}

/// The display form of a secret: `whsec_` and standard base64. The API shows it once.
pub fn display_secret(s: &WebhookSecret) -> String {
    format!("whsec_{}", base64::engine::general_purpose::STANDARD.encode(s.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: [u8; 32] = [7; 32];

    const FIXTURE_KEY: [u8; 32] = [0x11; 32];
    const FIXTURE_CHANNEL: Uuid = Uuid::from_u128(0x0193_0000_0000_7000_8000_0000_0000_0001);
    const FIXTURE_NONCE: [u8; 12] = [0x24; 12];
    const FIXTURE_SECRET: [u8; 32] = [0x5a; 32];
    const FIXTURE_SEALED_HEX: &str = "24242424242424242424242454648dd450c610fa2d4ee44eeb39845dcd5e51bae2d511274c9a4923a9175947e9cb8948ccf7ff3cacbbfab20cc420d0";
    const FIXTURE_KEY_ID: &str = "02d449a3";

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    #[test]
    fn the_fixture_opens_to_the_fixture_secret() {
        let b = SecretBox::from_bytes(&FIXTURE_KEY).unwrap();
        let plain = b.open(FIXTURE_CHANNEL, &unhex(FIXTURE_SEALED_HEX)).unwrap();
        assert_eq!(plain.as_bytes(), &FIXTURE_SECRET);
    }

    #[test]
    fn a_fixed_nonce_seals_to_the_fixture_bytes() {
        let b = SecretBox::from_bytes(&FIXTURE_KEY).unwrap();
        let sealed = b.seal_with_nonce(FIXTURE_CHANNEL, &WebhookSecret::new(FIXTURE_SECRET.to_vec()), FIXTURE_NONCE).unwrap();
        assert_eq!(hex(&sealed.ciphertext), FIXTURE_SEALED_HEX);
        assert_eq!(sealed.key_id, FIXTURE_KEY_ID);
    }

    #[test]
    fn the_fixture_key_has_the_fixture_key_id() {
        assert_eq!(SecretBox::from_bytes(&FIXTURE_KEY).unwrap().key_id, FIXTURE_KEY_ID);
    }

    fn boxed() -> SecretBox {
        SecretBox::from_bytes(&KEY).unwrap()
    }

    #[test]
    fn seal_then_open_round_trips() {
        let b = boxed();
        let s = b.generate().unwrap();
        assert_eq!(s.as_bytes().len(), 32);
        let c = Uuid::from_u128(1);
        let sealed = b.seal(c, &s).unwrap();
        assert_eq!(b.open(c, &sealed.ciphertext).unwrap().as_bytes(), s.as_bytes());
        assert_eq!(sealed.ciphertext.len(), 12 + 32 + 16);
    }

    #[test]
    fn a_ciphertext_of_another_channel_does_not_open() {
        let b = boxed();
        let s = b.generate().unwrap();
        let sealed = b.seal(Uuid::from_u128(1), &s).unwrap();
        assert_eq!(b.open(Uuid::from_u128(2), &sealed.ciphertext).unwrap_err(), SecretError::Decrypt);
    }

    #[test]
    fn two_seals_differ() {
        let b = boxed();
        let s = b.generate().unwrap();
        let c = Uuid::from_u128(1);
        assert_ne!(b.seal(c, &s).unwrap().ciphertext, b.seal(c, &s).unwrap().ciphertext);
    }

    #[test]
    fn another_key_does_not_open() {
        let c = Uuid::from_u128(1);
        let sealed = boxed().seal(c, &boxed().generate().unwrap()).unwrap();
        let other = SecretBox::from_bytes(&[8; 32]).unwrap();
        assert_ne!(other.key_id, boxed().key_id);
        assert_eq!(other.open(c, &sealed.ciphertext).unwrap_err(), SecretError::Decrypt);
    }

    #[test]
    fn changed_or_short_bytes_do_not_open() {
        let b = boxed();
        let c = Uuid::from_u128(1);
        let sealed = b.seal(c, &b.generate().unwrap()).unwrap().ciphertext;
        for i in [0, 12, sealed.len() - 1] {
            let mut bad = sealed.clone();
            bad[i] ^= 1;
            assert_eq!(b.open(c, &bad).unwrap_err(), SecretError::Decrypt, "byte {i}");
        }
        assert_eq!(b.open(c, &sealed[..20]).unwrap_err(), SecretError::Decrypt);
        assert_eq!(b.open(c, &[]).unwrap_err(), SecretError::Decrypt);
    }

    #[test]
    fn the_key_file_must_hold_32_bytes() {
        let dir = std::env::temp_dir().join(format!("secret-box-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        for len in [31usize, 33] {
            let path = dir.join(format!("key{len}"));
            std::fs::write(&path, vec![0x51u8; len]).unwrap();
            let err = format!("{:#}", SecretBox::from_key_file(&path).unwrap_err());
            let shown = path.display().to_string();
            assert!(err.contains(&shown), "{err}");
            // Remove the random path first. Only the fixed text is left to check for key bytes.
            let rest = err.replace(&shown, "");
            assert!(!rest.contains("51") && !rest.contains("UVFR"), "{err}");
        }
        let ok = dir.join("key32");
        std::fs::write(&ok, KEY).unwrap();
        assert!(SecretBox::from_key_file(&ok).is_ok());
        let missing = SecretBox::from_key_file(&dir.join("absent")).unwrap_err();
        assert!(format!("{missing:#}").contains("absent"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_display_form_has_the_whsec_prefix() {
        let d = display_secret(&WebhookSecret::new(vec![0xfb; 3]));
        assert_eq!(d, "whsec_+/v7");
    }

    #[test]
    fn debug_shows_only_the_key_id() {
        let b = boxed();
        assert_eq!(b.key_id.len(), 8);
        assert_eq!(format!("{b:?}"), format!("SecretBox {{ key_id: \"{}\", .. }}", b.key_id));
    }
}
