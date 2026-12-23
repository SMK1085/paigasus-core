// SPDX-License-Identifier: Apache-2.0
//
// SMA-986: the e2e seal (tests/e2e/support/model-routes.ts) must produce what the gateway opens.
// The HPKE steps are checked against the RFC 9180 test vector that paigasus-model-seal also uses
// (A.1-style base mode, DHKEM(X25519, HKDF-SHA256), HKDF-SHA256, AES-256-GCM).
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { makeKeyPair, credentialAad, publicKeyOf, sealBlob, sealFirst, setupBase } from '../e2e/support/model-routes';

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
    const aad = credentialAad({
      org: '0190a100-0000-7000-8000-0000000000e1',
      scope: { kind: 'organization' },
      credentialId: '0190a1e7-0000-7000-8000-0000000000c1',
      generation: 1n,
      provider: 'openai',
      baseUrl: '',
    });
    const blob = sealBlob(publicKey, aad, 'sk-e2e');
    expect(blob[0]).toBe(1);
    expect(blob.subarray(1, 9)).toEqual(createHash('sha256').update(publicKey).digest().subarray(0, 8));
    expect(blob.length).toBe(1 + 8 + 32 + 'sk-e2e'.length + 16);
  });

  // The byte layout of aad.rs `CredentialAad::encode`, written out field by field: a u32 big-endian
  // length, then the bytes, for org, scope, credential id, generation, provider and base URL.
  const FIELDS = {
    org: '00000000-0000-0000-0000-000000000001',
    credentialId: '00000000-0000-0000-0000-000000000002',
    generation: 3n,
    provider: 'openai_compatible',
    baseUrl: 'https://llm.example.com/',
  };
  const ORG = '00000010' + '00000000000000000000000000000001';
  const TAIL =
    '00000010' +
    '00000000000000000000000000000002' +
    '00000008' +
    '0000000000000003' +
    '00000011' +
    Buffer.from('openai_compatible').toString('hex') +
    '00000018' +
    Buffer.from('https://llm.example.com/').toString('hex');
  const NODE_ID = '00000000-0000-0000-0000-000000000009';
  const NODE_HEX = '00000000000000000000000000000009';

  it.each([
    ['organization', { kind: 'organization' } as const, '00000001' + '00'],
    ['team', { kind: 'team', id: NODE_ID } as const, '00000011' + '01' + NODE_HEX],
    ['project', { kind: 'project', id: NODE_ID } as const, '00000011' + '02' + NODE_HEX],
  ])('encodes the AAD of a credential of a %s as aad.rs does', (_level, scope, scopeHex) => {
    expect(credentialAad({ ...FIELDS, scope }).toString('hex')).toBe(ORG + scopeHex + TAIL);
  });

  it('encodes no base URL as an empty field', () => {
    expect(
      credentialAad({ ...FIELDS, scope: { kind: 'organization' }, baseUrl: '' })
        .subarray(-4)
        .toString('hex'),
    ).toBe('00000000');
  });
});
