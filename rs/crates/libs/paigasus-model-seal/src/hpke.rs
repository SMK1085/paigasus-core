// SPDX-License-Identifier: Apache-2.0

//! A thin, safe wrapper over the `aws-lc-sys` HPKE functions (RFC 9180).
//!
//! The suite is fixed: base mode, KEM `0x0020` DHKEM(X25519, HKDF-SHA256), KDF `0x0001`
//! HKDF-SHA256, AEAD `0x0002` AES-256-GCM. Each context and each key lives in a guard that frees
//! it on every path, the error path included. `EVP_HPKE_CTX_free` and `EVP_HPKE_KEY_free` clean up
//! the key material before they release the memory.

use aws_lc_sys as sys;
use zeroize::Zeroizing;

/// The length of `enc`, the encapsulated key of X25519.
pub(crate) const ENC_LEN: usize = 32;

/// The length of an X25519 private or public key.
const KEY_LEN: usize = 32;

/// An HPKE failure. It carries no data, so it can never hold key bytes or plaintext.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HpkeError {
    /// A context or a key could not be made, or the sender setup failed.
    Setup,
    /// The encryption failed.
    Seal,
    /// The recipient setup or the decryption failed: a wrong key, a changed `enc`, `info`, AAD or
    /// ciphertext.
    Open,
}

/// Owns one `EVP_HPKE_CTX` and frees it on drop.
struct Ctx(*mut sys::EVP_HPKE_CTX);

impl Ctx {
    fn new() -> Result<Self, HpkeError> {
        // SAFETY: `EVP_HPKE_CTX_new` takes no argument. It returns a new context or NULL.
        let ptr = unsafe { sys::EVP_HPKE_CTX_new() };
        if ptr.is_null() { Err(HpkeError::Setup) } else { Ok(Self(ptr)) }
    }
}

impl Drop for Ctx {
    fn drop(&mut self) {
        // SAFETY: `self.0` came from `EVP_HPKE_CTX_new`, is not NULL, and is freed only here, once.
        // `EVP_HPKE_CTX_free` cleans up the context (any setup state) before it releases it.
        unsafe { sys::EVP_HPKE_CTX_free(self.0) }
    }
}

/// Owns one `EVP_HPKE_KEY` and frees it on drop.
struct Key(*mut sys::EVP_HPKE_KEY);

impl Key {
    /// Makes a key from an X25519 private key.
    fn from_private(sk: &[u8; KEY_LEN]) -> Result<Self, HpkeError> {
        // SAFETY: `EVP_HPKE_KEY_new` takes no argument. It returns a new, zeroed key or NULL.
        let ptr = unsafe { sys::EVP_HPKE_KEY_new() };
        if ptr.is_null() {
            return Err(HpkeError::Setup);
        }
        // The guard frees the key also when the init below fails, which the API allows.
        let key = Self(ptr);
        // SAFETY: `key.0` is a valid key from `EVP_HPKE_KEY_new`. The KEM pointer is a static from
        // aws-lc. `sk` is valid for `KEY_LEN` bytes, and the call reads at most that length.
        let rc = unsafe { sys::EVP_HPKE_KEY_init(key.0, sys::EVP_hpke_x25519_hkdf_sha256(), sk.as_ptr(), sk.len()) };
        if rc != 1 {
            return Err(HpkeError::Setup);
        }
        Ok(key)
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: `self.0` came from `EVP_HPKE_KEY_new`, is not NULL, and is freed only here, once.
        // `EVP_HPKE_KEY_free` cleans up the private key before it releases the memory.
        unsafe { sys::EVP_HPKE_KEY_free(self.0) }
    }
}

/// Seals `pt` to `recipient_pk` with a new random ephemeral key. Returns `(enc, ciphertext)`.
pub(crate) fn seal_base(recipient_pk: &[u8; 32], info: &[u8], aad: &[u8], pt: &[u8]) -> Result<([u8; 32], Vec<u8>), HpkeError> {
    seal_inner(recipient_pk, info, aad, pt, None)
}

/// As `seal_base`, but with a fixed ephemeral private key `sk_e`. Only for the test vector.
#[cfg(test)]
pub(crate) fn seal_base_with_seed(recipient_pk: &[u8; 32], info: &[u8], aad: &[u8], pt: &[u8], sk_e: &[u8; 32]) -> Result<([u8; 32], Vec<u8>), HpkeError> {
    seal_inner(recipient_pk, info, aad, pt, Some(sk_e))
}

fn seal_inner(recipient_pk: &[u8; KEY_LEN], info: &[u8], aad: &[u8], pt: &[u8], seed: Option<&[u8; KEY_LEN]>) -> Result<([u8; ENC_LEN], Vec<u8>), HpkeError> {
    let ctx = Ctx::new()?;
    let mut enc = [0u8; ENC_LEN];
    let mut enc_len = 0usize;
    let rc = match seed {
        // SAFETY: `ctx.0` is a valid context. `enc` is writable for `enc.len()` bytes and the call
        // writes at most `max_enc` = that length. `enc_len` is a valid out pointer. The suite
        // pointers are statics from aws-lc. `recipient_pk` and `info` are readable for the lengths
        // given.
        None => unsafe {
            sys::EVP_HPKE_CTX_setup_sender(
                ctx.0,
                enc.as_mut_ptr(),
                &mut enc_len,
                enc.len(),
                sys::EVP_hpke_x25519_hkdf_sha256(),
                sys::EVP_hpke_hkdf_sha256(),
                sys::EVP_hpke_aes_256_gcm(),
                recipient_pk.as_ptr(),
                recipient_pk.len(),
                info.as_ptr(),
                info.len(),
            )
        },
        // SAFETY: as above. `seed` is readable for `seed.len()` bytes; for X25519 it is the
        // sender's ephemeral private key (`hpke.h`).
        Some(seed) => unsafe {
            sys::EVP_HPKE_CTX_setup_sender_with_seed_for_testing(
                ctx.0,
                enc.as_mut_ptr(),
                &mut enc_len,
                enc.len(),
                sys::EVP_hpke_x25519_hkdf_sha256(),
                sys::EVP_hpke_hkdf_sha256(),
                sys::EVP_hpke_aes_256_gcm(),
                recipient_pk.as_ptr(),
                recipient_pk.len(),
                info.as_ptr(),
                info.len(),
                seed.as_ptr(),
                seed.len(),
            )
        },
    };
    if rc != 1 || enc_len != ENC_LEN {
        return Err(HpkeError::Setup);
    }

    // SAFETY: `ctx.0` is a context set up as a sender above. The call only reads it.
    let overhead = unsafe { sys::EVP_HPKE_CTX_max_overhead(ctx.0) };
    let max_out = pt.len().checked_add(overhead).ok_or(HpkeError::Seal)?;
    let mut out = vec![0u8; max_out];
    let mut out_len = 0usize;
    // SAFETY: `ctx.0` is a sender context. `out` is writable for `out.len()` bytes and the call
    // writes at most `max_out_len` = that length. `pt` and `aad` are readable for the lengths given.
    let rc = unsafe { sys::EVP_HPKE_CTX_seal(ctx.0, out.as_mut_ptr(), &mut out_len, out.len(), pt.as_ptr(), pt.len(), aad.as_ptr(), aad.len()) };
    if rc != 1 || out_len > out.len() {
        return Err(HpkeError::Seal);
    }
    out.truncate(out_len);
    Ok((enc, out))
}

/// Opens `ct` with the recipient private key `recipient_sk`. The plaintext is zeroized on drop.
pub(crate) fn open_base(recipient_sk: &[u8; 32], enc: &[u8; 32], info: &[u8], aad: &[u8], ct: &[u8]) -> Result<Zeroizing<Vec<u8>>, HpkeError> {
    let key = Key::from_private(recipient_sk)?;
    let ctx = Ctx::new()?;
    // SAFETY: `ctx.0` and `key.0` are valid and initialized. The suite pointers are statics from
    // aws-lc. `enc` and `info` are readable for the lengths given.
    let rc = unsafe {
        sys::EVP_HPKE_CTX_setup_recipient(
            ctx.0,
            key.0,
            sys::EVP_hpke_hkdf_sha256(),
            sys::EVP_hpke_aes_256_gcm(),
            enc.as_ptr(),
            enc.len(),
            info.as_ptr(),
            info.len(),
        )
    };
    if rc != 1 {
        // A low-order `enc` (an all-zero shared secret) fails here. It is attacker input.
        return Err(HpkeError::Open);
    }
    // The plaintext is never longer than the ciphertext. The buffer is zeroized on drop, on the
    // error path too.
    let mut out = Zeroizing::new(vec![0u8; ct.len()]);
    let mut out_len = 0usize;
    // SAFETY: `ctx.0` is a recipient context. `out` is writable for `out.len()` bytes and the call
    // writes at most `max_out_len` = that length. `ct` and `aad` are readable for the lengths given.
    let rc = unsafe { sys::EVP_HPKE_CTX_open(ctx.0, out.as_mut_ptr(), &mut out_len, out.len(), ct.as_ptr(), ct.len(), aad.as_ptr(), aad.len()) };
    if rc != 1 || out_len > out.len() {
        return Err(HpkeError::Open);
    }
    out.truncate(out_len);
    Ok(out)
}

/// The X25519 public key of the private key `sk`.
pub(crate) fn public_key_of(sk: &[u8; 32]) -> Result<[u8; 32], HpkeError> {
    let key = Key::from_private(sk)?;
    let mut pk = [0u8; KEY_LEN];
    let mut pk_len = 0usize;
    // SAFETY: `key.0` is an initialized key. `pk` is writable for `pk.len()` bytes and the call
    // writes at most `max_out` = that length. `pk_len` is a valid out pointer.
    let rc = unsafe { sys::EVP_HPKE_KEY_public_key(key.0, pk.as_mut_ptr(), &mut pk_len, pk.len()) };
    if rc != 1 || pk_len != KEY_LEN {
        return Err(HpkeError::Setup);
    }
    Ok(pk)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Vector {
        info: Vec<u8>,
        sk_rm: [u8; 32],
        pk_rm: [u8; 32],
        sk_em: [u8; 32],
        enc: [u8; 32],
        aad: Vec<u8>,
        pt: Vec<u8>,
        ct: Vec<u8>,
    }

    fn unhex(s: &str) -> Vec<u8> {
        assert!(s.len().is_multiple_of(2), "odd hex length");
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex")).collect()
    }

    fn arr(s: &str) -> [u8; 32] {
        unhex(s).try_into().expect("32 bytes")
    }

    fn vector() -> Vector {
        let v: serde_json::Value = serde_json::from_str(include_str!("../tests/fixtures/hpke-x25519-sha256-aes256gcm.json")).expect("fixture json");
        assert_eq!(v["mode"], 0);
        assert_eq!(v["kem_id"], 32);
        assert_eq!(v["kdf_id"], 1);
        assert_eq!(v["aead_id"], 2);
        let s = |k: &str| v[k].as_str().expect("hex string").to_owned();
        let e = &v["encryptions"][0];
        let es = |k: &str| e[k].as_str().expect("hex string").to_owned();
        Vector {
            info: unhex(&s("info")),
            sk_rm: arr(&s("skRm")),
            pk_rm: arr(&s("pkRm")),
            sk_em: arr(&s("skEm")),
            enc: arr(&s("enc")),
            aad: unhex(&es("aad")),
            pt: unhex(&es("pt")),
            ct: unhex(&es("ct")),
        }
    }

    #[test]
    fn the_fixture_holds_the_values_of_the_brief() {
        let v = vector();
        assert_eq!(v.enc, arr("6c93e09869df3402d7bf231bf540fadd35cd56be14f97178f0954db94b7fc256"));
        assert_eq!(v.ct, unhex("e5d84cd531cfb583096e7cfa9641bd3079cf3a91cda813c52deb5f512be9931980a41de125a925cdad859d5b7a"));
        assert_eq!(v.pt, b"Beauty is truth, truth beauty");
    }

    #[test]
    fn the_cfrg_vector_seals_to_the_expected_enc_and_ct() {
        let v = vector();
        let (enc, ct) = seal_base_with_seed(&v.pk_rm, &v.info, &v.aad, &v.pt, &v.sk_em).expect("seal");
        assert_eq!(enc, v.enc);
        assert_eq!(ct, v.ct);
    }

    #[test]
    fn the_cfrg_vector_opens_to_the_plaintext() {
        let v = vector();
        let pt = open_base(&v.sk_rm, &v.enc, &v.info, &v.aad, &v.ct).expect("open");
        assert_eq!(pt.as_slice(), v.pt.as_slice());
    }

    #[test]
    fn public_key_of_sk_rm_is_pk_rm() {
        let v = vector();
        assert_eq!(public_key_of(&v.sk_rm).expect("public key"), v.pk_rm);
    }

    #[test]
    fn a_flipped_ciphertext_bit_does_not_open() {
        let v = vector();
        for i in [0, v.ct.len() / 2, v.ct.len() - 1] {
            let mut ct = v.ct.clone();
            ct[i] ^= 0x01;
            assert_eq!(open_base(&v.sk_rm, &v.enc, &v.info, &v.aad, &ct).err(), Some(HpkeError::Open), "byte {i}");
        }
    }

    #[test]
    fn a_changed_aad_info_or_enc_does_not_open() {
        let v = vector();
        let mut aad = v.aad.clone();
        aad[0] ^= 0x01;
        assert_eq!(open_base(&v.sk_rm, &v.enc, &v.info, &aad, &v.ct).err(), Some(HpkeError::Open));
        let mut info = v.info.clone();
        info[0] ^= 0x01;
        assert_eq!(open_base(&v.sk_rm, &v.enc, &info, &v.aad, &v.ct).err(), Some(HpkeError::Open));
        let mut enc = v.enc;
        enc[3] ^= 0x01;
        assert_eq!(open_base(&v.sk_rm, &enc, &v.info, &v.aad, &v.ct).err(), Some(HpkeError::Open));
    }

    #[test]
    fn a_low_order_enc_does_not_open() {
        // The all-zero X25519 point gives an all-zero shared secret, which HPKE refuses.
        let v = vector();
        assert_eq!(open_base(&v.sk_rm, &[0u8; ENC_LEN], &v.info, &v.aad, &v.ct).err(), Some(HpkeError::Open));
    }

    #[test]
    fn a_wrong_recipient_key_does_not_open() {
        let v = vector();
        // Not byte 0 bit 0: X25519 clamps the low 3 bits of byte 0, so that flip gives the same key.
        let mut sk = v.sk_rm;
        sk[1] ^= 0x01;
        assert_eq!(open_base(&sk, &v.enc, &v.info, &v.aad, &v.ct).err(), Some(HpkeError::Open));
        assert_eq!(open_base(&[7u8; 32], &v.enc, &v.info, &v.aad, &v.ct).err(), Some(HpkeError::Open));
    }

    #[test]
    fn a_too_short_ciphertext_does_not_open() {
        let v = vector();
        for len in [0, 1, 15, 16] {
            assert_eq!(open_base(&v.sk_rm, &v.enc, &v.info, &v.aad, &v.ct[..len]).err(), Some(HpkeError::Open), "len {len}");
        }
    }

    #[test]
    fn seal_then_open_round_trips_with_a_random_ephemeral_key() {
        let v = vector();
        let pt = b"sk-test-0123456789";
        let (enc1, ct1) = seal_base(&v.pk_rm, b"info", b"aad", pt).expect("seal 1");
        let (enc2, ct2) = seal_base(&v.pk_rm, b"info", b"aad", pt).expect("seal 2");
        assert_ne!(enc1, enc2, "two seals must use two ephemeral keys");
        assert_ne!(ct1, ct2);
        assert_eq!(ct1.len(), pt.len() + 16);
        assert_eq!(open_base(&v.sk_rm, &enc1, b"info", b"aad", &ct1).expect("open 1").as_slice(), pt);
        assert_eq!(open_base(&v.sk_rm, &enc2, b"info", b"aad", &ct2).expect("open 2").as_slice(), pt);
    }

    #[test]
    fn an_empty_plaintext_round_trips() {
        let v = vector();
        let (enc, ct) = seal_base(&v.pk_rm, b"", b"", b"").expect("seal");
        assert_eq!(ct.len(), 16);
        assert!(open_base(&v.sk_rm, &enc, b"", b"", &ct).expect("open").is_empty());
    }
}
