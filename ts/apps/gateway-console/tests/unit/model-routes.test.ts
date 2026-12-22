// SPDX-License-Identifier: Apache-2.0
//
// SMA-986: the e2e seal (tests/e2e/support/model-routes.ts) must produce what the gateway opens.
// The HPKE steps are checked against the RFC 9180 test vector that paigasus-model-seal also uses
// (A.1-style base mode, DHKEM(X25519, HKDF-SHA256), HKDF-SHA256, AES-256-GCM).
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { makeKeyPair, orgCredentialAad, publicKeyOf, sealBlob, sealFirst, setupBase } from '../e2e/support/model-routes';

type Vector = {
  info: string;
  skRm: string;
  pkRm: string;
  skEm: string;
  enc: string;
  shared_secret: string;
  key: string;
  base_nonce: string;
  encryptions: { aad: string; pt: string; ct: string }[];
};

const VECTOR_FILE = fileURLToPath(new URL('../../../../../rs/crates/libs/paigasus-model-seal/tests/fixtures/hpke-x25519-sha256-aes256gcm.json', import.meta.url));
const hex = (s: string): Buffer => Buffer.from(s, 'hex');

describe('the e2e model credential seal', () => {
  const vector = JSON.parse(readFileSync(VECTOR_FILE, 'utf8')) as Vector;

  it('derives the RFC 9180 key schedule of the test vector', () => {
    const context = setupBase(hex(vector.pkRm), hex(vector.info), hex(vector.skEm));
    expect(context.enc.toString('hex')).toBe(vector.enc);
    expect(context.sharedSecret.toString('hex')).toBe(vector.shared_secret);
    expect(context.key.toString('hex')).toBe(vector.key);
    expect(context.baseNonce.toString('hex')).toBe(vector.base_nonce);
  });

  it('seals the first message of the test vector', () => {
    const context = setupBase(hex(vector.pkRm), hex(vector.info), hex(vector.skEm));
    const first = vector.encryptions[0];
    if (first === undefined) throw new Error('the vector has no encryption');
    expect(sealFirst(context, hex(first.aad), hex(first.pt)).toString('hex')).toBe(first.ct);
  });

  it('derives the public key of a raw private key', () => {
    expect(publicKeyOf(hex(vector.skRm)).toString('hex')).toBe(vector.pkRm);
  });

  it('writes the blob as version, key id, enc and ciphertext', () => {
    const { publicKey } = makeKeyPair();
    const aad = orgCredentialAad('0190a100-0000-7000-8000-0000000000e1', '0190a1e7-0000-7000-8000-0000000000c1', 1n, 'openai', '');
    const blob = sealBlob(publicKey, aad, 'sk-e2e');
    expect(blob[0]).toBe(1);
    expect(blob.subarray(1, 9)).toEqual(createHash('sha256').update(publicKey).digest().subarray(0, 8));
    expect(blob.length).toBe(1 + 8 + 32 + 'sk-e2e'.length + 16);
  });

  it('encodes the AAD of an org credential with length-prefixed fields', () => {
    const aad = orgCredentialAad('00000000-0000-0000-0000-000000000001', '00000000-0000-0000-0000-000000000002', 1n, 'openai', '');
    // 6 length prefixes, 16 + 1 + 16 + 8 + 6 + 0 bytes of fields.
    expect(aad.length).toBe(6 * 4 + 16 + 1 + 16 + 8 + 6);
    expect(aad.subarray(0, 4).readUInt32BE()).toBe(16);
    expect(aad.subarray(20, 25)).toEqual(Buffer.from([0, 0, 0, 1, 0]));
  });
});
