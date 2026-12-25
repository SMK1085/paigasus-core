// SPDX-License-Identifier: Apache-2.0
//
// SMA-986: the e2e seal (tests/e2e/support/model-routes.ts) must produce what the gateway opens.
// SMA-1014: the fake scope routes of that file must follow `resolve()` of IAM for a team and a
// project. The e2e rows use only a little of those branches.
// The HPKE steps are checked against the RFC 9180 test vector that paigasus-model-seal also uses
// (A.1-style base mode, DHKEM(X25519, HKDF-SHA256), HKDF-SHA256, AES-256-GCM).
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { modelWorldHandlers, type FakeIamHandlers } from '@paigasus/console-core/testing';
import { ModelApiSupport, ModelProvider } from '@paigasus/sdk/iam/types';
import { describe, expect, it } from 'vitest';
import { makeKeyPair, credentialAad, modelRouteHandlers, publicKeyOf, sealBlob, sealFirst, setupBase } from '../e2e/support/model-routes';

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

describe('the fake scope model routes', () => {
  const id = (n: number): string => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
  const ORG_ID = id(1);
  const orgPrn = `prn:pgs:iam:::organization/${ORG_ID}`;
  const teamPrn = `prn:pgs:iam::${ORG_ID}:team/${id(2)}`;
  const projectPrn = `prn:pgs:iam::${ORG_ID}:project/${id(3)}`;
  const nodes = { orgPrn, teams: [{ prn: teamPrn }], projects: [{ prn: projectPrn, teamPrn }] };
  // Each credential: its id and its owner. The last one is the one that a test can hide.
  const [ORG_KEY, TEAM_KEY, PROJECT_KEY, LOST_KEY] = [id(11), id(12), id(13), id(14)];
  const credential = (credentialId: string, scopePrn: string, name: string) => ({ id: credentialId, scopePrn, name, provider: ModelProvider.OPENAI });
  const model = (n: number, scopePrn: string, name: string, credentialId: string) => ({ id: id(n), scopePrn, name, credentialId, vendorModel: name });

  const world = modelWorldHandlers({
    nodes,
    credentials: [credential(ORG_KEY, orgPrn, 'org'), credential(TEAM_KEY, teamPrn, 'team'), credential(PROJECT_KEY, projectPrn, 'project'), credential(LOST_KEY, projectPrn, 'lost')],
    models: [
      model(21, orgPrn, 'shared', ORG_KEY),
      model(22, orgPrn, 'ungranted', ORG_KEY),
      model(23, orgPrn, 'lost', ORG_KEY),
      model(24, orgPrn, 'team-name', ORG_KEY),
      model(31, teamPrn, 'team-name', TEAM_KEY),
      model(32, teamPrn, 'team-granted', TEAM_KEY),
      model(33, teamPrn, 'team-only', TEAM_KEY),
      model(41, projectPrn, 'shared', PROJECT_KEY),
      model(42, projectPrn, 'lost', LOST_KEY),
    ],
    grants: [
      { modelId: id(21), granteePrn: teamPrn },
      { modelId: id(21), granteePrn: projectPrn },
      { modelId: id(23), granteePrn: projectPrn },
      { modelId: id(24), granteePrn: teamPrn },
      { modelId: id(32), granteePrn: projectPrn },
    ],
  });

  type Routes = { models: { id: string; name: string }[]; credentials: { id: string }[] };
  const routesOf = (from: FakeIamHandlers & { readonly secrets: ReadonlyMap<string, string> }, scopePrn: string) => {
    const handlers = modelRouteHandlers(from, nodes, makeKeyPair().publicKey);
    const answer = (handlers['models.getScopeModelRoutes'] as unknown as (request: unknown) => Routes)({ scopePrn });
    return { models: answer.models.map((m) => [m.name, m.id]), credentials: answer.credentials.map((c) => c.id) };
  };

  // SMA-1030: the gateway reads the value that applies from each route model.
  it('gives each route model the supported OpenAI API', () => {
    const own = modelWorldHandlers({
      nodes,
      credentials: [credential(ORG_KEY, orgPrn, 'org')],
      models: [{ ...model(51, orgPrn, 'only-responses', ORG_KEY), apiSupport: ModelApiSupport.RESPONSES }, model(52, orgPrn, 'unset', ORG_KEY)],
    });
    const handlers = modelRouteHandlers(own, nodes, makeKeyPair().publicKey);
    const answer = (handlers['models.getScopeModelRoutes'] as unknown as (request: unknown) => { models: { apiSupport: ModelApiSupport }[] })({ scopePrn: orgPrn });
    expect(answer.models.map((m) => m.apiSupport)).toEqual([ModelApiSupport.RESPONSES, ModelApiSupport.BOTH]);
  });

  it('gives a team the org models that are granted to it, and its own models', () => {
    expect(routesOf(world, teamPrn)).toEqual({
      models: [
        ['shared', id(21)],
        ['team-granted', id(32)],
        // The team model hides the org model of the same name.
        ['team-name', id(31)],
        ['team-only', id(33)],
      ],
      credentials: [ORG_KEY, TEAM_KEY],
    });
  });

  it('gives a project the granted org and team models, and its own models', () => {
    // `team-only` and `team-name` have no grant to the project: the grant to the team does not count.
    expect(routesOf(world, projectPrn)).toEqual({
      models: [
        ['lost', id(42)],
        ['shared', id(41)],
        ['team-granted', id(32)],
      ],
      credentials: [TEAM_KEY, PROJECT_KEY, LOST_KEY],
    });
  });

  it('leaves out a model with no credential of its scope, and the model still hides its name', () => {
    // The world does not let a model lose its credential, so the list of the scope hides it here.
    const list = world['models.listModelCredentials'] as unknown as (request: unknown) => { credentials: { id: string }[] };
    const broken: typeof world = {
      ...world,
      'models.listModelCredentials': (request: unknown) => ({ credentials: list(request).credentials.filter((c) => c.id !== LOST_KEY) }),
    };
    // The org model `lost` is granted to the project, and it does not come back.
    expect(routesOf(broken, projectPrn)).toEqual({
      models: [
        ['shared', id(41)],
        ['team-granted', id(32)],
      ],
      credentials: [TEAM_KEY, PROJECT_KEY],
    });
  });
});
