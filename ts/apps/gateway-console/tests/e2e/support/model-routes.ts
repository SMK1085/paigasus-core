// SPDX-License-Identifier: Apache-2.0
//
// SMA-986: the model route of the playground project. The REAL gateway sends a chat call only to a
// model of the caller's org, and it reads the vendor key from a sealed blob that IAM sends in
// `GetModelRoutes`. The fake IAM is not IAM, so this file does what IAM does: it seals the key to
// the gateway's public key, and answers `models.getModelRoutes` with one org model.
//
// The seal is RFC 9180 HPKE in base mode with DHKEM(X25519, HKDF-SHA256), HKDF-SHA256 and
// AES-256-GCM, the suite of `paigasus-model-seal`. The blob and the AAD copy
// rs/crates/libs/paigasus-model-seal/src/{blob.rs,aad.rs}. tests/unit/model-routes.test.ts checks
// the HPKE steps against the RFC 9180 test vector that the Rust crate also uses.
//
// The key pair is a throwaway test key that each run makes in memory. No key is in the repository.
import { createCipheriv, createHash, createHmac, createPrivateKey, createPublicKey, diffieHellman, generateKeyPairSync, type KeyObject } from 'node:crypto';
import type { FakeIamHandlers } from '@paigasus/console-core/testing';
import { ORG_ID, ORG_PRN } from './world';

/** The model name that the playground rows type. Its name is its vendor id, so the gateway does not rewrite the body. */
export const E2E_MODEL = 'gpt-e2e';
export const E2E_CREDENTIAL_ID = '0190a1e7-0000-7000-8000-0000000000c1';
export const E2E_MODEL_ID = '0190a1e7-0000-7000-8000-0000000000c2';

// An app may not import @paigasus/proto (the eslint boundary), so the two enum values are literals:
// `MODEL_PROVIDER_OPENAI = 2` and `MODEL_STATE_ACTIVE = 1` of contracts/proto/paigasus/iam/v1/models.proto.
const PROVIDER_OPENAI = 2;
const STATE_ACTIVE = 1;

const INFO = Buffer.from('paigasus/model-credential/v1');
const BLOB_VERSION = 1;
const KEM_SUITE = Buffer.from([0x4b, 0x45, 0x4d, 0x00, 0x20]); // "KEM" ‖ 0x0020
const HPKE_SUITE = Buffer.from([0x48, 0x50, 0x4b, 0x45, 0x00, 0x20, 0x00, 0x01, 0x00, 0x02]); // "HPKE" ‖ KEM ‖ KDF ‖ AEAD
const VERSION_LABEL = Buffer.from('HPKE-v1');
// The DER prefixes of an X25519 PKCS#8 private key and an SPKI public key (RFC 8410).
const PKCS8_PREFIX = Buffer.from('302e020100300506032b656e04220420', 'hex');
const SPKI_PREFIX = Buffer.from('302a300506032b656e032100', 'hex');

/** A raw X25519 key pair: 32 bytes each. */
export type RawKeyPair = { readonly privateKey: Buffer; readonly publicKey: Buffer };

function rawPrivate(key: KeyObject): Buffer {
  return key.export({ format: 'der', type: 'pkcs8' }).subarray(PKCS8_PREFIX.length);
}

function rawPublic(key: KeyObject): Buffer {
  return key.export({ format: 'der', type: 'spki' }).subarray(SPKI_PREFIX.length);
}

function privateKeyObject(raw: Buffer): KeyObject {
  return createPrivateKey({ key: Buffer.concat([PKCS8_PREFIX, raw]), format: 'der', type: 'pkcs8' });
}

function publicKeyObject(raw: Buffer): KeyObject {
  return createPublicKey({ key: Buffer.concat([SPKI_PREFIX, raw]), format: 'der', type: 'spki' });
}

/** A new throwaway X25519 key pair. */
export function makeKeyPair(): RawKeyPair {
  const { privateKey, publicKey } = generateKeyPairSync('x25519');
  return { privateKey: rawPrivate(privateKey), publicKey: rawPublic(publicKey) };
}

/** The public key of a raw private key. */
export function publicKeyOf(privateKey: Buffer): Buffer {
  return rawPublic(createPublicKey(privateKeyObject(privateKey)));
}

function extract(salt: Buffer, ikm: Buffer): Buffer {
  return createHmac('sha256', salt).update(ikm).digest();
}

function expand(prk: Buffer, info: Buffer, length: number): Buffer {
  const out: Buffer[] = [];
  let previous = Buffer.alloc(0);
  for (let i = 1; out.length * 32 < length; i += 1) {
    previous = createHmac('sha256', prk)
      .update(Buffer.concat([previous, info, Buffer.from([i])]))
      .digest();
    out.push(previous);
  }
  return Buffer.concat(out).subarray(0, length);
}

function labeledExtract(suite: Buffer, salt: Buffer, label: string, ikm: Buffer): Buffer {
  return extract(salt, Buffer.concat([VERSION_LABEL, suite, Buffer.from(label), ikm]));
}

function labeledExpand(suite: Buffer, prk: Buffer, label: string, info: Buffer, length: number): Buffer {
  const len = Buffer.alloc(2);
  len.writeUInt16BE(length);
  return expand(prk, Buffer.concat([len, VERSION_LABEL, suite, Buffer.from(label), info]), length);
}

/** The HPKE base-mode context of one seal: the encapsulated key, the AEAD key and the base nonce. */
export type SealContext = { readonly enc: Buffer; readonly sharedSecret: Buffer; readonly key: Buffer; readonly baseNonce: Buffer };

/** RFC 9180 SetupBaseS with a given ephemeral private key (a test vector) or a new one. */
export function setupBase(recipientPublicKey: Buffer, info: Buffer, ephemeralPrivateKey?: Buffer): SealContext {
  const skE = ephemeralPrivateKey === undefined ? generateKeyPairSync('x25519').privateKey : privateKeyObject(ephemeralPrivateKey);
  const enc = rawPublic(createPublicKey(skE));
  const dh = diffieHellman({ privateKey: skE, publicKey: publicKeyObject(recipientPublicKey) });
  const eaePrk = labeledExtract(KEM_SUITE, Buffer.alloc(0), 'eae_prk', dh);
  const sharedSecret = labeledExpand(KEM_SUITE, eaePrk, 'shared_secret', Buffer.concat([enc, recipientPublicKey]), 32);
  const pskIdHash = labeledExtract(HPKE_SUITE, Buffer.alloc(0), 'psk_id_hash', Buffer.alloc(0));
  const infoHash = labeledExtract(HPKE_SUITE, Buffer.alloc(0), 'info_hash', info);
  const context = Buffer.concat([Buffer.from([0]), pskIdHash, infoHash]);
  const secret = labeledExtract(HPKE_SUITE, sharedSecret, 'secret', Buffer.alloc(0));
  return {
    enc,
    sharedSecret,
    key: labeledExpand(HPKE_SUITE, secret, 'key', context, 32),
    baseNonce: labeledExpand(HPKE_SUITE, secret, 'base_nonce', context, 12),
  };
}

/** AES-256-GCM of the first message of a context (sequence number 0): the ciphertext and the tag. */
export function sealFirst(context: SealContext, aad: Buffer, plaintext: Buffer): Buffer {
  const cipher = createCipheriv('aes-256-gcm', context.key, context.baseNonce);
  cipher.setAAD(aad);
  return Buffer.concat([cipher.update(plaintext), cipher.final(), cipher.getAuthTag()]);
}

function uuidBytes(uuid: string): Buffer {
  return Buffer.from(uuid.replaceAll('-', ''), 'hex');
}

function field(bytes: Buffer): Buffer {
  const len = Buffer.alloc(4);
  len.writeUInt32BE(bytes.length);
  return Buffer.concat([len, bytes]);
}

/** The AAD of an ORG-owned credential (aad.rs `CredentialAad::encode`): org, scope, id, generation, provider, base URL. */
export function orgCredentialAad(org: string, credentialId: string, generation: bigint, provider: string, baseUrl: string): Buffer {
  const gen = Buffer.alloc(8);
  gen.writeBigInt64BE(generation);
  return Buffer.concat([field(uuidBytes(org)), field(Buffer.from([0])), field(uuidBytes(credentialId)), field(gen), field(Buffer.from(provider)), field(Buffer.from(baseUrl))]);
}

/** The blob of `secret` for `recipientPublicKey`: version ‖ key id ‖ enc ‖ ciphertext (blob.rs). */
export function sealBlob(recipientPublicKey: Buffer, aad: Buffer, secret: string): Buffer {
  const context = setupBase(recipientPublicKey, INFO);
  const keyId = createHash('sha256').update(recipientPublicKey).digest().subarray(0, 8);
  return Buffer.concat([Buffer.from([BLOB_VERSION]), keyId, context.enc, sealFirst(context, aad, Buffer.from(secret, 'utf8'))]);
}

/**
 * The `models.getModelRoutes` handler: one org model `E2E_MODEL` with an `openai` credential that
 * holds `vendorKey`. The credential has no base URL, so the gateway uses its operator default
 * `upstream.openai.base_url` (the mock), and the AAD holds an empty base URL.
 */
export function modelRouteHandlers(gatewayPublicKey: Buffer, vendorKey: string): FakeIamHandlers {
  const generation = 1n;
  const blob = sealBlob(gatewayPublicKey, orgCredentialAad(ORG_ID, E2E_CREDENTIAL_ID, generation, 'openai', ''), vendorKey);
  return {
    'models.getModelRoutes': () => ({
      credentials: [{ id: E2E_CREDENTIAL_ID, scopePrn: ORG_PRN, provider: PROVIDER_OPENAI, state: STATE_ACTIVE, generation, source: { case: 'sealed', value: { blob } } }],
      models: [
        {
          id: E2E_MODEL_ID,
          scopePrn: ORG_PRN,
          name: E2E_MODEL,
          vendorModel: E2E_MODEL,
          credentialId: E2E_CREDENTIAL_ID,
          state: STATE_ACTIVE,
          createdAt: { seconds: 1_788_000_000n, nanos: 0 },
          maxOutputTokens: 4096,
          contextWindowTokens: 128_000,
        },
      ],
      grants: [],
      projectParents: [],
    }),
  };
}
