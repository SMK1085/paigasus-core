// SPDX-License-Identifier: Apache-2.0
//
// The key test BFF route (SMA-1019 spec § 5.3), driven through its factory with an injected gateway
// client. No Next server, no gateway.
import { describe, expect, it, vi } from 'vitest';
import { createCredentialTestRoute, type CredentialTestRouteDeps } from '../../lib/credential-test-route';

const ORIGIN = 'https://console.test';
const CORRELATION = '11111111-2222-4333-8444-555555555555';
const GOOD = { scopePrn: 'prn:pgs:iam:::organization/o', keyId: '0190a1f0-0000-7000-8000-000000000001' };

function setup(overrides: Partial<CredentialTestRouteDeps> = {}) {
  const test = vi.fn<CredentialTestRouteDeps['test']>(() => Promise.resolve({ ok: true, outcome: 'accepted', generation: '3' }));
  const session = vi.fn(overrides.session ?? (() => Promise.resolve({ accessToken: 'session-token' })));
  const route = createCredentialTestRoute({
    publicOrigin: () => Promise.resolve(ORIGIN),
    gatewayBaseUrl: () => 'http://gateway.test',
    correlationId: () => Promise.resolve(CORRELATION),
    test,
    ...overrides,
    session,
  });
  return { route, test, session };
}

function post(body: unknown, headers: Record<string, string> = {}): Request {
  return new Request(`${ORIGIN}/gateway/api/model-credential-test`, {
    method: 'POST',
    headers: { origin: ORIGIN, 'content-type': 'application/json', ...headers },
    body: typeof body === 'string' ? body : JSON.stringify(body),
  });
}

const noSession = { session: () => Promise.resolve(null) };

describe('the refusals, in order', () => {
  it.each([
    ['a foreign origin', post(GOOD, { origin: 'https://evil.test' })],
    ['no origin', new Request(`${ORIGIN}/x`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(GOOD) })],
    ['a foreign origin with a wrong media type', post('x=1', { origin: 'https://evil.test', 'content-type': 'text/plain' })],
  ])('refuses %s with 403, before the session', async (_label, request) => {
    const { route, test, session } = setup(noSession);
    const response = await route(request);
    expect(response.status).toBe(403);
    expect(response.headers.get('cache-control')).toBe('no-store');
    expect(session).not.toHaveBeenCalled();
    expect(test).not.toHaveBeenCalled();
  });

  it('refuses a body that is not JSON with 415, before the session', async () => {
    const { route, test, session } = setup(noSession);
    const response = await route(post('x=1', { 'content-type': 'application/x-www-form-urlencoded' }));
    expect(response.status).toBe(415);
    expect(session).not.toHaveBeenCalled();
    expect(test).not.toHaveBeenCalled();
  });

  it('answers 401 as JSON with no session, before it reads the body', async () => {
    const { route, test } = setup(noSession);
    const response = await route(post('{not json'));
    expect(response.status).toBe(401);
    expect(response.headers.get('cache-control')).toBe('no-store');
    expect(await response.json()).toMatchObject({ error: { presentation: 'relogin', correlationId: CORRELATION } });
    expect(test).not.toHaveBeenCalled();
  });

  it.each([
    [413, 'a body over the limit', { ...GOOD, keyId: 'k'.repeat(5_000) }],
    [400, 'text that is not JSON', '{not json'],
    [400, 'an unknown field', { ...GOOD, extra: 1 }],
    [400, 'a missing field', { scopePrn: GOOD.scopePrn }],
    [400, 'an empty scope', { ...GOOD, scopePrn: ' ' }],
    [400, 'null', null],
  ])('answers %s for %s', async (status, _label, body) => {
    const { route, test } = setup();
    const response = await route(post(body));
    expect(response.status).toBe(status);
    expect(response.headers.get('cache-control')).toBe('no-store');
    expect(test).not.toHaveBeenCalled();
  });
});

describe('the test', () => {
  it('calls the gateway client with the token and the signal of the request, and answers the state as it is', async () => {
    const { route, test } = setup();
    const request = post(GOOD);
    const response = await route(request);
    expect(response.status).toBe(200);
    expect(response.headers.get('cache-control')).toBe('no-store');
    expect(await response.json()).toEqual({ ok: true, outcome: 'accepted', generation: '3' });
    expect(test).toHaveBeenCalledExactlyOnceWith({
      baseUrl: 'http://gateway.test',
      bearer: 'session-token',
      scopePrn: GOOD.scopePrn,
      credentialId: GOOD.keyId,
      correlationId: CORRELATION,
      signal: request.signal,
    });
  });
});
