// SPDX-License-Identifier: Apache-2.0
//
// The fake IdP with signed access tokens (SMA-1159). The e2e rows with a real IAM need a token that
// IAM can verify, and more than one person.
import { Agent, get } from 'node:https';
import { afterEach, describe, expect, it } from 'vitest';
import { createLocalJWKSet, jwtVerify, type JSONWebKeySet } from 'jose';
import { startFakeIdp, type FakeIdp } from '../../testing/fake-idp';
import { testTls } from '../../testing/tls';

const AUDIENCE = 'paigasus-e2e';
let idp: FakeIdp | null = null;

afterEach(async () => {
  await idp?.close();
  idp = null;
});

function jwks(issuer: string, ca: string): Promise<JSONWebKeySet> {
  return new Promise((resolve, reject) => {
    get(`${issuer}/jwks`, { agent: new Agent({ ca }) }, (res) => {
      let text = '';
      res.on('data', (chunk: Buffer) => (text += chunk.toString('utf8')));
      res.on('end', () => resolve(JSON.parse(text) as JSONWebKeySet));
    }).on('error', reject);
  });
}

describe('startFakeIdp with an access token audience', () => {
  it('signs an access token for a person that the caller names', async () => {
    const tls = testTls();
    idp = await startFakeIdp({ cert: tls, accessTokenAudience: AUDIENCE });
    const token = await idp.accessTokenFor({ subject: 'bob', email: 'bob@example.test' });
    const { payload, protectedHeader } = await jwtVerify(token, createLocalJWKSet(await jwks(idp.issuer, tls.cert)), { issuer: idp.issuer, audience: AUDIENCE });
    expect([payload.sub, payload['email'], payload['email_verified'], protectedHeader.typ]).toEqual(['bob', 'bob@example.test', true, 'at+jwt']);
    expect((payload.exp ?? 0) - (payload.iat ?? 0)).toBe(3600);
  });

  it('refuses accessTokenFor with no audience: its access tokens are opaque', async () => {
    idp = await startFakeIdp({ cert: testTls() });
    await expect(idp.accessTokenFor({ subject: 'bob', email: 'bob@example.test' })).rejects.toThrow('accessTokenAudience');
  });
});
