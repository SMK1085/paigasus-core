# Test fixtures

`hpke-x25519-sha256-aes256gcm.json` is one entry of the CFRG HPKE test vectors that RFC 9180 cites:
<https://raw.githubusercontent.com/cfrg/draft-irtf-cfrg-hpke/5f503c564da00b0687b3de75f1dfbdfc4079ad31/test-vectors.json>
(sha256 `61fc662f01996cd06d713dacf5e133167bd309a1f329442d53f1e21a47b3ede6`).
It is the entry with `mode == 0`, `kem_id == 32`, `kdf_id == 1` and `aead_id == 2`, with only its first
encryption. RFC 9180 Appendix A has no vector for this suite.
