// SPDX-License-Identifier: Apache-2.0
//
// The model routes that the REAL gateway reads (SMA-986, SMA-1019). The gateway sends a chat call
// only to a model of the caller's organization, and it reads the vendor key from a sealed blob that
// IAM sends. The fake IAM is not IAM, so this file does what IAM does: it reads the vendor keys,
// models and grants of the model world (@paigasus/console-core/testing's modelWorldHandlers), it
// resolves the models of one caller scope, and it seals each active key to the gateway's public key.
//
// The gateway reads the routes of a chat call with `GetScopeModelRoutes` (SMA-1014). Its test of a
// stored vendor key (SMA-995) reads the key with `GetRouteCredential` (SMA-1014).
//
// The seal is RFC 9180 HPKE in base mode with DHKEM(X25519, HKDF-SHA256), HKDF-SHA256 and
// AES-256-GCM, the suite of `paigasus-model-seal`. The blob and the AAD copy
// rs/crates/libs/paigasus-model-seal/src/{blob.rs,aad.rs}. The gateway refuses a blob with another
// AAD. tests/unit/model-routes.test.ts checks the HPKE steps against the RFC 9180 test vector that
// the Rust crate also uses, and the AAD bytes of each level. tests/e2e/playground-models.spec.ts has
// the real gateway open a key of each level.
//
// The key pair is a throwaway test key that each run makes in memory. No key is in the repository.
// This file imports no other support file: world.ts imports it.
import { createCipheriv, createHash, createHmac, createPrivateKey, createPublicKey, diffieHellman, generateKeyPairSync, type KeyObject } from 'node:crypto';
import { Code, ConnectError } from '@connectrpc/connect';
import type { FakeIamHandlers, FakeIamMethod } from '@paigasus/console-core/testing';
import { ModelProvider, ModelState, type ModelApiSupport } from '@paigasus/sdk/iam/types';

/** The model name that the playground rows type. Its name is its vendor id, so the gateway does not rewrite the body. */
export const E2E_MODEL = 'gpt-e2e';
export const E2E_CREDENTIAL_ID = '0190a1e7-0000-7000-8000-0000000000c1';
export const E2E_CREDENTIAL_NAME = 'e2e-openai';
export const E2E_MODEL_ID = '0190a1e7-0000-7000-8000-0000000000c2';
/** The vendor key of the seeded credential. The mock records it; a user token must never appear there. */
export const GATEWAY_OPENAI_KEY = 'sk-e2e-openai-key';

/** `ModelProvider::as_str` of paigasus-iam-core: the text in the AAD. */
const PROVIDER_TEXT: Readonly<Partial<Record<ModelProvider, string>>> = {
  [ModelProvider.ANTHROPIC]: 'anthropic',
  [ModelProvider.OPENAI]: 'openai',
  [ModelProvider.OPENAI_COMPATIBLE]: 'openai_compatible',
};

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

/** The owner of a credential (aad.rs `ScopeRef`). */
export type AadScope = { readonly kind: 'organization' } | { readonly kind: 'team' | 'project'; readonly id: string };

export type CredentialAadFields = {
  readonly org: string;
  readonly scope: AadScope;
  readonly credentialId: string;
  readonly generation: bigint;
  /** `anthropic`, `openai` or `openai_compatible`. */
  readonly provider: string;
  /** The STORED base URL, or '' for none. */
  readonly baseUrl: string;
};

/**
 * The AAD of a credential (aad.rs `CredentialAad::encode`). Each field has a u32 big-endian length:
 * org, scope, credential id, generation, provider, base URL. The scope is one tag byte (0 org, 1
 * team, 2 project), then the id of a team or a project.
 */
export function credentialAad(fields: CredentialAadFields): Buffer {
  const scope = fields.scope.kind === 'organization' ? Buffer.from([0]) : Buffer.concat([Buffer.from([fields.scope.kind === 'team' ? 1 : 2]), uuidBytes(fields.scope.id)]);
  const generation = Buffer.alloc(8);
  generation.writeBigInt64BE(fields.generation);
  return Buffer.concat([field(uuidBytes(fields.org)), field(scope), field(uuidBytes(fields.credentialId)), field(generation), field(Buffer.from(fields.provider)), field(Buffer.from(fields.baseUrl))]);
}

/** The blob of `secret` for `recipientPublicKey`: version ‖ key id ‖ enc ‖ ciphertext (blob.rs). */
export function sealBlob(recipientPublicKey: Buffer, aad: Buffer, secret: string): Buffer {
  const context = setupBase(recipientPublicKey, INFO);
  const keyId = createHash('sha256').update(recipientPublicKey).digest().subarray(0, 8);
  return Buffer.concat([Buffer.from([BLOB_VERSION]), keyId, context.enc, sealFirst(context, aad, Buffer.from(secret, 'utf8'))]);
}

/** The tenancy of the one organization of a world. */
export type RouteNodes = {
  readonly orgPrn: string;
  readonly teams: readonly { readonly prn: string; readonly archived?: boolean }[];
  readonly projects: readonly { readonly prn: string; readonly teamPrn: string; readonly archived?: boolean }[];
};

type Timestamp = { readonly seconds: bigint; readonly nanos: number };
type ListedCredential = {
  readonly id: string;
  readonly scopePrn: string;
  readonly provider: ModelProvider;
  readonly baseUrl?: string;
  readonly state: ModelState;
  readonly generation: bigint;
};
type ListedModel = {
  readonly id: string;
  readonly scopePrn: string;
  readonly name: string;
  readonly vendorModel: string;
  readonly credentialId: string;
  readonly state: ModelState;
  readonly prices: Readonly<Record<string, string>>;
  readonly createdAt: Timestamp;
  readonly maxOutputTokens: number;
  readonly contextWindowTokens: number;
  /** The value that applies: the list of the world gives it, as `GetScopeModelRoutes` of IAM does. */
  readonly apiSupport: ModelApiSupport;
  readonly askStreamUsage: boolean;
};
type ListedGrant = { readonly modelId: string };

const idOf = (prn: string): string => prn.slice(prn.lastIndexOf('/') + 1);

function aadScope(prn: string): AadScope {
  if (prn.includes(':team/')) return { kind: 'team', id: idOf(prn) };
  if (prn.includes(':project/')) return { kind: 'project', id: idOf(prn) };
  return { kind: 'organization' };
}

/**
 * The model route handlers over a model world.
 *
 * `models.getScopeModelRoutes` gives what IAM gives for one caller scope: the models of
 * `resolve()` (paigasus-iam-core), sorted by name, and only the credentials that these models use.
 * A disabled model or credential stays in the answer. The answer has no grants and no project
 * parents. A scope that is not live gives an empty answer.
 *
 * `models.getRouteCredential` is the read of the key test: the credential with this id that the
 * scope itself owns. An unknown id, another owner and a scope that is not live give NOT_FOUND.
 *
 * Each answer has a sealed key for each ACTIVE credential only. No handler checks the caller: IAM
 * permits these calls only to the service identity of the gateway. A request for another
 * organization is refused. `world` must be the handlers that modelWorldHandlers() returned, not
 * ones that a test replaced: a test that denies a person's read must not change what the gateway
 * reads.
 */
export function modelRouteHandlers(world: FakeIamHandlers & { readonly secrets: ReadonlyMap<string, string> }, nodes: RouteNodes, gatewayPublicKey: Buffer): FakeIamHandlers {
  // The world's handlers are synchronous and take no context.
  const call = <T>(method: FakeIamMethod, request: unknown): T => (world[method] as unknown as (request: unknown) => T)(request);
  const orgId = idOf(nodes.orgPrn);
  const liveTeams = () => nodes.teams.filter((team) => team.archived !== true);
  const liveProjects = () => nodes.projects.filter((project) => project.archived !== true && liveTeams().some((team) => team.prn === project.teamPrn));
  const credentialsOf = (scopePrn: string): ListedCredential[] => call<{ credentials: ListedCredential[] }>('models.listModelCredentials', { scopePrn }).credentials;
  const modelsOf = (scopePrn: string): ListedModel[] => call<{ models: ListedModel[] }>('models.listModels', { scopePrn }).models;

  /** The credential as a route answer holds it, with a sealed key when it is active. */
  const routeCredential = (credential: ListedCredential) => {
    const route = {
      id: credential.id,
      scopePrn: credential.scopePrn,
      provider: credential.provider,
      ...(credential.baseUrl !== undefined && { baseUrl: credential.baseUrl }),
      state: credential.state,
      generation: credential.generation,
    };
    if (credential.state !== ModelState.ACTIVE) return route;
    const secret = world.secrets.get(credential.id);
    const provider = PROVIDER_TEXT[credential.provider];
    if (secret === undefined || provider === undefined) throw new Error(`the model world has no key or no provider for the credential ${credential.id}`);
    const aad = credentialAad({
      org: orgId,
      scope: aadScope(credential.scopePrn),
      credentialId: credential.id,
      generation: credential.generation,
      provider,
      baseUrl: credential.baseUrl ?? '',
    });
    return { ...route, source: { case: 'sealed' as const, value: { blob: sealBlob(gatewayPublicKey, aad, secret) } } };
  };

  /**
   * The levels of a caller scope, the lowest level first: each level is an owner scope and whether
   * the caller needs a grant for its models. A scope that is not live has no level.
   */
  const levelsOf = (scopePrn: string): readonly { readonly ownerPrn: string; readonly granted: boolean }[] => {
    const org = { ownerPrn: nodes.orgPrn, granted: true };
    if (scopePrn === nodes.orgPrn) return [{ ownerPrn: nodes.orgPrn, granted: false }];
    if (liveTeams().some((team) => team.prn === scopePrn)) return [org, { ownerPrn: scopePrn, granted: false }];
    const project = liveProjects().find((candidate) => candidate.prn === scopePrn);
    if (project === undefined) return [];
    return [org, { ownerPrn: project.teamPrn, granted: true }, { ownerPrn: scopePrn, granted: false }];
  };

  return {
    'models.getScopeModelRoutes': (request) => {
      const { scopePrn } = request as { readonly scopePrn: string };
      if (scopePrn !== nodes.orgPrn && !scopePrn.startsWith(`prn:pgs:iam::${orgId}:`)) throw new ConnectError('resource not found', Code.NotFound);
      const levels = levelsOf(scopePrn);
      // An organization caller receives no grant.
      const grants = scopePrn === nodes.orgPrn || levels.length === 0 ? [] : call<{ grants: ListedGrant[] }>('models.listModelGrants', { subject: { case: 'granteePrn', value: scopePrn } }).grants;
      const granted = new Set(grants.map((grant) => grant.modelId));
      const credentials = new Map(levels.flatMap((level) => credentialsOf(level.ownerPrn)).map((credential) => [credential.id, credential]));
      const byName = new Map<string, ListedModel>();
      for (const level of levels) {
        for (const model of modelsOf(level.ownerPrn)) {
          if (level.granted && !granted.has(model.id)) continue;
          // A model with no credential of its own scope is left out, and it still hides its name.
          if (credentials.get(model.credentialId)?.scopePrn === model.scopePrn) byName.set(model.name, model);
          else byName.delete(model.name);
        }
      }
      const models = [...byName.values()].sort((a, b) => (a.name < b.name ? -1 : 1));
      const used = [...new Set(models.map((model) => model.credentialId))].sort();

      return {
        credentials: used.flatMap((id) => {
          const credential = credentials.get(id);
          return credential === undefined ? [] : [routeCredential(credential)];
        }),
        models: models.map((model) => ({
          id: model.id,
          scopePrn: model.scopePrn,
          name: model.name,
          vendorModel: model.vendorModel,
          credentialId: model.credentialId,
          state: model.state,
          prices: model.prices,
          createdAt: model.createdAt,
          maxOutputTokens: model.maxOutputTokens,
          contextWindowTokens: model.contextWindowTokens,
          apiSupport: model.apiSupport,
          askStreamUsage: model.askStreamUsage,
        })),
      };
    },
    'models.getRouteCredential': (request) => {
      const { scopePrn, credentialId } = request as { readonly scopePrn: string; readonly credentialId: string };
      // A scope that is not live has no level.
      const credential = levelsOf(scopePrn).length === 0 ? undefined : credentialsOf(scopePrn).find((candidate) => candidate.id === credentialId && candidate.scopePrn === scopePrn);
      if (credential === undefined) throw new ConnectError('resource not found', Code.NotFound);
      return { credential: routeCredential(credential) };
    },
  };
}
