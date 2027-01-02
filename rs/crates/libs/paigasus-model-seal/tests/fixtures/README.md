# Test fixtures

`hpke-x25519-sha256-aes256gcm.json` is one entry of the CFRG HPKE test vectors that RFC 9180 cites:
<https://raw.githubusercontent.com/cfrg/draft-irtf-cfrg-hpke/5f503c564da00b0687b3de75f1dfbdfc4079ad31/test-vectors.json>
(sha256 `61fc662f01996cd06d713dacf5e133167bd309a1f329442d53f1e21a47b3ede6`).
It is the entry with `mode == 0`, `kem_id == 32`, `kdf_id == 1` and `aead_id == 2`, with only its first
encryption. RFC 9180 Appendix A has no vector for this suite.

`model-credential-v1.hex` is one sealed model credential blob, in hex on one line. It was made before
the crate got its second seal context (SMA-1045). It proves that blobs that exist still open. It is
sealed to the RFC 7748 section 6.1 public key of Alice, with the AAD and the test secret of
`../seal_open.rs`. Do not make it again with newer code.

`usage-export-v1.hex` is one sealed usage export secret, in hex on one line. It was made with the
first `seal_usage_export` (SMA-1179). It proves that a stored blob still opens. It is sealed to the
same public key, with `export_aad()` and the test secret of `../seal_open.rs`. Do not make it again
with newer code.
