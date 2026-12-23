// SPDX-License-Identifier: Apache-2.0
//
// The key test (SMA-1019 spec § 4.2, § 5.3): the client of the gateway with an injected fetch, and
// the words of a test that did not run.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { organizationPrn } from '@paigasus/console-core';
import { ErrorReason, type PaigasusError } from '@paigasus/sdk/errors/types';
import { KEY_TEST_COPY, keyTestErrorMessage, type KeyTestState } from '../../app/(console)/models/key-test';
import { CREDENTIAL_TEST_TIMEOUT_MS, testCredential } from '../../lib/credential-test-client';
import { IDS } from './support';

const ORG = organizationPrn(IDS.orgA);
const KEY_ID = '0190a1f0-0000-7000-8000-000000000001';
const CORRELATION = '11111111-2222-4333-8444-555555555555';

type Call = { url: string; init: RequestInit };

function fakeFetch(answer: (call: Call) => Response | Promise<Response>) {
  const calls: Call[] = [];
  const fetch = vi.fn((url: string | URL | Request, init?: RequestInit) => {
    const call = { url: url as string, init: init ?? {} };
    calls.push(call);
    return Promise.resolve(answer(call));
  });
  return { calls, fetch };
}

const json = (status: number, body: unknown, headers: Record<string, string> = {}): Response => Response.json(body, { status, headers });

const run = (fetch: typeof globalThis.fetch, baseUrl: string | null = 'http://gateway.test/') =>
  testCredential({ baseUrl, bearer: 'session-token', scopePrn: ORG, credentialId: KEY_ID, correlationId: CORRELATION, fetch });

function errorOf(state: KeyTestState): PaigasusError {
  if (state === null || state.ok) throw new Error('expected a failure');
  return state.error;
}

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe('the request', () => {
  it('posts the two identifiers with the bearer, and follows no redirect', async () => {
    const { calls, fetch } = fakeFetch(() => json(200, { outcome: 'accepted', vendor_status: 200, generation: 3 }));
    expect(await run(fetch)).toEqual({ ok: true, outcome: 'accepted', generation: '3' });
    expect(calls).toHaveLength(1);
    expect(calls[0]?.url).toBe('http://gateway.test/v1/model-credentials/test');
    expect(calls[0]?.init.method).toBe('POST');
    expect(calls[0]?.init.redirect).toBe('error');
    expect(calls[0]?.init.cache).toBe('no-store');
    expect(calls[0]?.init.body).toBe(JSON.stringify({ scope_prn: ORG, credential_id: KEY_ID }));
    expect(calls[0]?.init.headers).toEqual({
      authorization: 'Bearer session-token',
      'content-type': 'application/json',
      accept: 'application/json',
      'paigasus-correlation-id': CORRELATION,
    });
  });

  it('makes no call with no gateway in the configuration', async () => {
    const { calls, fetch } = fakeFetch(() => json(200, { outcome: 'accepted' }));
    const state = await run(fetch, null);
    expect(errorOf(state).presentation).toBe('degraded');
    expect(calls).toEqual([]);
  });

  it('has a limit of 25 s that covers the body, and then says that the test did not run', async () => {
    expect(CREDENTIAL_TEST_TIMEOUT_MS).toBe(25_000);
    vi.useFakeTimers();
    for (const hang of ['head', 'body'] as const) {
      let signal: AbortSignal | undefined;
      const aborted = (s: AbortSignal) => new Promise<never>((_resolve, reject) => s.addEventListener('abort', () => reject(s.reason as Error)));
      const { fetch } = fakeFetch(({ init }) => {
        signal = init.signal as AbortSignal;
        if (hang === 'head') return aborted(signal);
        const s = signal;
        return new Response(new ReadableStream({ start: (controller) => void s.addEventListener('abort', () => controller.error(s.reason)) }), { status: 200 });
      });
      const result = run(fetch);
      await vi.advanceTimersByTimeAsync(24_999);
      expect(signal?.aborted).toBe(false);
      await vi.advanceTimersByTimeAsync(1);
      const error = errorOf(await result);
      expect(error.transport).toEqual({ kind: 'transport', cause: 'timeout' });
      expect(keyTestErrorMessage(error)).toBe('The test did not run. Try again.');
    }
  });

  it('ends the call when the signal of the caller aborts', async () => {
    const caller = new AbortController();
    const { fetch } = fakeFetch(
      ({ init }) =>
        new Promise<Response>((_resolve, reject) => {
          init.signal?.addEventListener('abort', () => reject(new Error('aborted')));
        }),
    );
    const result = testCredential({ baseUrl: 'http://gateway.test', bearer: 't', scopePrn: ORG, credentialId: KEY_ID, correlationId: null, signal: caller.signal, fetch });
    caller.abort();
    expect(errorOf(await result).transport).toEqual({ kind: 'transport', cause: 'network' });
  });

  it('gives a network failure for a rejected fetch', async () => {
    const error = errorOf(await run(() => Promise.reject(new TypeError('unexpected redirect to http://SECRET.example'))));
    expect(error.transport).toEqual({ kind: 'transport', cause: 'network' });
    expect(JSON.stringify(error)).not.toContain('SECRET');
  });
});

describe('the answer', () => {
  it.each(Object.keys(KEY_TEST_COPY).filter((key) => key !== 'unknown'))('keeps the outcome %s and drops the vendor status', async (outcome) => {
    const { fetch } = fakeFetch(() => json(200, { outcome, vendor_status: 418, generation: 1 }));
    expect(await run(fetch)).toEqual({ ok: true, outcome, generation: '1' });
  });

  it.each(['brand_new', 'toString', '__proto__', 'constructor', ''])('gives unknown for the outcome "%s"', async (outcome) => {
    const { fetch } = fakeFetch(() => json(200, { outcome, generation: 1 }));
    expect(await run(fetch)).toEqual({ ok: true, outcome: 'unknown', generation: '1' });
  });

  // A generation that is not a safe integer gives an answer with no generation: the page then shows it.
  it.each([undefined, null, '3', 1.5, -1, 2 ** 60])('gives no generation for %j', async (generation) => {
    const { fetch } = fakeFetch(() => json(200, { outcome: 'accepted', generation }));
    expect(await run(fetch)).toEqual({ ok: true, outcome: 'accepted', generation: null });
  });

  it.each([{}, null, { outcome: 7 }, []])('gives a generic failure for a 200 body with no outcome (%j)', async (body) => {
    const { fetch } = fakeFetch(() => json(200, body));
    expect(errorOf(await run(fetch)).presentation).toBe('generic');
  });

  it.each([200, 502])('gives a generic failure for a body that is not JSON (%s)', async (status) => {
    const { fetch } = fakeFetch(() => new Response('<html>SECRET</html>', { status }));
    const error = errorOf(await run(fetch));
    expect(error.presentation).toBe('generic');
    expect(JSON.stringify(error)).not.toContain('SECRET');
  });

  it.each([
    [404, 'model-credential-test-not-found', ErrorReason.MODEL_CREDENTIAL_TEST_NOT_FOUND],
    [403, 'model-credential-disabled', ErrorReason.MODEL_CREDENTIAL_DISABLED],
    [403, 'insufficient-permissions', ErrorReason.INSUFFICIENT_PERMISSIONS],
    [403, 'model-credential-test-caller-unsupported', ErrorReason.MODEL_CREDENTIAL_TEST_CALLER_UNSUPPORTED],
    [503, 'model-registry-unavailable', ErrorReason.MODEL_REGISTRY_UNAVAILABLE],
    [429, 'rate-limited', ErrorReason.RATE_LIMITED],
    [503, 'iam-unavailable', ErrorReason.IAM_UNAVAILABLE],
  ])('reads the error envelope (%s %s), without the message of the gateway', async (status, code, reason) => {
    const { fetch } = fakeFetch(() => json(status, { error: { message: 'SECRET text', type: 't', param: 'SECRET', code } }, { 'retry-after': '10' }));
    const error = errorOf(await run(fetch));
    expect(error.reason).toBe(reason);
    expect(error.correlationId).toBe(CORRELATION);
    expect(JSON.stringify(error)).not.toContain('SECRET');
  });
});

describe('the error of a test that did not run', () => {
  it('holds the reason, the correlation id, the presentation and the status, and nothing else of the answer', async () => {
    const headers = { 'paigasus-request-id': 'SECRET-request', 'paigasus-retryable': 'true' };
    const { fetch } = fakeFetch(() => json(403, { error: { message: 'SECRET text', type: 'SECRET', param: 'SECRET', code: 'insufficient-permissions' } }, headers));
    expect(errorOf(await run(fetch))).toEqual({
      presentation: 'forbidden',
      domain: null,
      reason: ErrorReason.INSUFFICIENT_PERMISSIONS,
      rawReason: null,
      rawDomain: null,
      message: 'The key test failed.',
      correlationId: CORRELATION,
      requestId: null,
      retryable: null,
      metadata: {},
      transport: { kind: 'http', status: 403 },
    });
  });

  it('drops a reason code that this build does not know', async () => {
    const { fetch } = fakeFetch(() => json(502, { error: { message: 'x', code: 'SECRET-code' } }));
    const error = errorOf(await run(fetch));
    expect(error.reason).toBeNull();
    expect(JSON.stringify(error)).not.toContain('SECRET');
  });
});

describe('the words of a test that did not run', () => {
  const WITH_OWN_TEXT = [
    'MODEL_CREDENTIAL_TEST_NOT_FOUND',
    'MODEL_CREDENTIAL_TEST_CALLER_UNSUPPORTED',
    'MODEL_CREDENTIAL_DISABLED',
    'MODEL_REGISTRY_UNAVAILABLE',
    'RATE_LIMITED',
    'INSUFFICIENT_PERMISSIONS',
    'IAM_UNAVAILABLE',
  ] as const;
  const message = (reason: ErrorReason | null): string => keyTestErrorMessage({ reason } as PaigasusError);
  const DEFAULT = 'The test did not run. Try again.';

  it('has its own text for each code, with no general IAM text', () => {
    const texts = WITH_OWN_TEXT.map((name) => message(ErrorReason[name]));
    for (const text of texts) {
      expect(text).not.toBe(DEFAULT);
      expect(text.startsWith('The test did not run. ')).toBe(true);
      expect(text).toContain('gateway');
    }
    expect(new Set(texts).size).toBe(WITH_OWN_TEXT.length);
  });

  it('has the default text for every other error', () => {
    expect(message(null)).toBe(DEFAULT);
    expect(message(ErrorReason.MODEL_CREDENTIAL_NOT_FOUND)).toBe(DEFAULT);
  });
});
