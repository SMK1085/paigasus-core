// SPDX-License-Identifier: Apache-2.0
//
// The browser's call to the key test route (SMA-1019 spec § 5.3). It does not trust the JSON.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ErrorReason } from '@paigasus/sdk/errors/types';
import { keyTestErrorMessage, type KeyTestState } from '../../app/(console)/models/key-test';
import { KEY_TEST_PATH, KEY_TEST_REQUEST_TIMEOUT_MS, requestKeyTest } from '../../app/(console)/models/key-test-request';

const INPUT = { scopePrn: 'prn:pgs:iam:::organization/o', keyId: 'k-1' };
const DEFAULT = 'The test did not run. Try again.';

function answer(response: () => Response | Promise<Response>) {
  const fetch = vi.fn<(url: string, init: RequestInit) => Promise<Response>>(() => Promise.resolve(response()));
  vi.stubGlobal('fetch', fetch);
  return fetch;
}

const run = () => requestKeyTest(INPUT, new AbortController().signal);

function errorOf(state: KeyTestState) {
  if (state === null || state.ok) throw new Error('expected a failure');
  return state.error;
}

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe('requestKeyTest', () => {
  it('posts the two identifiers to the route under the base path', async () => {
    const fetch = answer(() => Response.json({ ok: true, outcome: 'accepted', generation: '3' }));
    expect(await run()).toEqual({ ok: true, outcome: 'accepted', generation: '3' });
    expect(KEY_TEST_PATH).toBe('/gateway/api/model-credential-test');
    expect(fetch.mock.calls[0]?.[0]).toBe(KEY_TEST_PATH);
    expect(fetch.mock.calls[0]?.[1]).toMatchObject({ method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(INPUT) });
  });

  it.each(['toString', '__proto__', 'new_one'])('gives unknown for the outcome "%s"', async (outcome) => {
    answer(() => Response.json({ ok: true, outcome, generation: '1' }));
    expect(await run()).toEqual({ ok: true, outcome: 'unknown', generation: '1' });
  });

  it.each([undefined, 3, '1.5', '-1', 'x', ''])('drops a generation that is no decimal string (%j)', async (generation) => {
    answer(() => Response.json({ ok: true, outcome: 'accepted', generation }));
    expect(await run()).toEqual({ ok: true, outcome: 'accepted', generation: null });
  });

  it('keeps the reason and the correlation id of a failure, and nothing else', async () => {
    answer(() =>
      Response.json({
        ok: false,
        error: { presentation: 'rate-limited', reason: ErrorReason.RATE_LIMITED, correlationId: 'c-1', message: 'SECRET', metadata: { field: 'SECRET' }, rawReason: 'SECRET' },
      }),
    );
    const error = errorOf(await run());
    expect(error).toMatchObject({ presentation: 'rate-limited', reason: ErrorReason.RATE_LIMITED, correlationId: 'c-1' });
    expect(JSON.stringify(error)).not.toContain('SECRET');
  });

  it.each([null, [], 'text', {}, { ok: true }, { ok: true, outcome: 7 }, { ok: false }, { ok: false, error: null }, { ok: false, error: { presentation: 'toString' } }, { ok: 'yes' }])(
    'gives the default text for the shape %j',
    async (body) => {
      answer(() => Response.json(body));
      expect(keyTestErrorMessage(errorOf(await run()))).toBe(DEFAULT);
    },
  );

  it.each([200, 403, 500])('gives the default text for a body that is not JSON (%s)', async (status) => {
    answer(() => new Response('<html>', { status }));
    expect(keyTestErrorMessage(errorOf(await run()))).toBe(DEFAULT);
  });

  it('asks for a new sign-in on 401', async () => {
    answer(() => Response.json({ error: {} }, { status: 401, headers: { 'paigasus-correlation-id': 'c-9' } }));
    expect(errorOf(await run())).toMatchObject({ presentation: 'relogin', correlationId: 'c-9' });
  });

  it('gives the default text for a lost connection', async () => {
    vi.stubGlobal('fetch', () => Promise.reject(new TypeError('gone')));
    expect(keyTestErrorMessage(errorOf(await run()))).toBe(DEFAULT);
  });

  it.each(['limit', 'caller'] as const)('ends the call on the %s signal', async (which) => {
    vi.useFakeTimers();
    expect(KEY_TEST_REQUEST_TIMEOUT_MS).toBe(30_000);
    let signal: AbortSignal | undefined;
    vi.stubGlobal(
      'fetch',
      (_url: string, init: RequestInit) =>
        new Promise<Response>((_resolve, reject) => {
          signal = init.signal as AbortSignal;
          signal.addEventListener('abort', () => reject(new Error('aborted')));
        }),
    );
    const caller = new AbortController();
    const result = requestKeyTest(INPUT, caller.signal);
    await vi.advanceTimersByTimeAsync(29_999);
    expect(signal?.aborted).toBe(false);
    if (which === 'limit') await vi.advanceTimersByTimeAsync(1);
    else caller.abort();
    expect(keyTestErrorMessage(errorOf(await result))).toBe(DEFAULT);
  });
});
