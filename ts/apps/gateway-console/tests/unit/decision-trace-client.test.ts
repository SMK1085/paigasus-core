// SPDX-License-Identifier: Apache-2.0
//
// The real decision trace client (SMA-802 spec § 5.9), with the global `fetch` stubbed. The route
// tests inject a fake client, so this file is the only test of the URL, the headers and the timer.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { DECISION_TRACE_HEADER_TIMEOUT_MS, fetchDecisionTrace } from '../../lib/decision-trace-client';

const ORG = '0190a100-0000-7000-8000-0000000000e1';
const CORRELATION = '11111111-2222-4333-8444-555555555555';

type Call = { url: string; init: RequestInit };

function stubFetch(answer: (call: Call) => Promise<Response>): Call[] {
  const calls: Call[] = [];
  vi.stubGlobal(
    'fetch',
    vi.fn((url: string, init: RequestInit) => {
      const call = { url, init };
      calls.push(call);
      return answer(call);
    }),
  );
  return calls;
}

/** A fetch that never answers and rejects with the signal's reason when the signal aborts. */
function hangingUntilAbort({ init }: Call): Promise<Response> {
  const signal = init.signal as AbortSignal;
  return new Promise<Response>((_resolve, reject) => {
    // fetch rejects with the signal's reason, whatever its type (a DOMException here).
    // eslint-disable-next-line @typescript-eslint/prefer-promise-reject-errors -- mirrors fetch's own abort behaviour.
    signal.addEventListener('abort', () => reject(signal.reason));
  });
}

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe('the request', () => {
  it('sends GET to /v1/decisions/trace with the bearer, the org and the correlation id', async () => {
    const calls = stubFetch(() => Promise.resolve(new Response('{}')));
    await fetchDecisionTrace('http://gateway.test', 'session-token', { org: ORG, since: '2026-11-01T00:00:00Z', until: '2026-11-02T00:00:00Z' }, CORRELATION, new AbortController().signal);
    const call = calls[0];
    expect(call?.init.method).toBe('GET');
    const url = new URL(call?.url ?? '');
    expect(url.origin + url.pathname).toBe('http://gateway.test/v1/decisions/trace');
    expect(url.searchParams.get('since')).toBe('2026-11-01T00:00:00Z');
    expect(url.searchParams.get('until')).toBe('2026-11-02T00:00:00Z');
    expect(url.searchParams.has('principal')).toBe(false);
    expect(url.searchParams.has('api_key')).toBe(false);
    expect(url.searchParams.has('org')).toBe(false);
    const headers = call?.init.headers as Record<string, string>;
    expect(headers['authorization']).toBe('Bearer session-token');
    expect(headers['paigasus-org']).toBe(ORG);
    expect(headers['paigasus-correlation-id']).toBe(CORRELATION);
  });

  it('sends no correlation header when there is no id, and drops a trailing slash of the base', async () => {
    const calls = stubFetch(() => Promise.resolve(new Response('{}')));
    await fetchDecisionTrace('http://gateway.test/', 'tok', { org: ORG, since: 'a', until: 'b' }, null, new AbortController().signal);
    expect(calls[0]?.url.startsWith('http://gateway.test/v1/decisions/trace?')).toBe(true);
    expect(Object.keys(calls[0]?.init.headers as Record<string, string>)).not.toContain('paigasus-correlation-id');
  });

  it('names the optional filters principal and api_key, and encodes every value', async () => {
    const calls = stubFetch(() => Promise.resolve(new Response('{}')));
    await fetchDecisionTrace(
      'http://gateway.test',
      'tok',
      { org: ORG, since: '2026-11-01T00:00:00+02:00', until: '2026-11-02T00:00:00.500Z', principal: 'a&b=c d', apiKey: 'k+1/2?#' },
      null,
      new AbortController().signal,
    );
    const raw = calls[0]?.url ?? '';
    // The raw query holds the encoded forms, not the plain characters.
    expect(raw).toContain('since=2026-11-01T00%3A00%3A00%2B02%3A00');
    expect(raw).toContain('principal=a%26b%3Dc%20d');
    expect(raw).toContain('&api_key=k%2B1%2F2%3F%23');
    const url = new URL(raw);
    expect(url.searchParams.get('since')).toBe('2026-11-01T00:00:00+02:00');
    expect(url.searchParams.get('principal')).toBe('a&b=c d');
    expect(url.searchParams.get('api_key')).toBe('k+1/2?#');
    expect([...url.searchParams.keys()].sort()).toEqual(['api_key', 'principal', 'since', 'until']);
  });
});

describe('the header timeout', () => {
  it('is 75 seconds and aborts a gateway that sends no head', async () => {
    expect(DECISION_TRACE_HEADER_TIMEOUT_MS).toBe(75_000);
    stubFetch(hangingUntilAbort);
    const result = fetchDecisionTrace('http://gateway.test', 'tok', { org: ORG, since: 'a', until: 'b' }, null, new AbortController().signal);
    const outcome = result.then(
      () => 'resolved',
      (error: unknown) => (error instanceof DOMException ? error.name : 'other'),
    );
    await vi.advanceTimersByTimeAsync(74_999);
    await vi.advanceTimersByTimeAsync(1);
    expect(await outcome).toBe('TimeoutError');
  });

  it('does not abort at 74.999 seconds', async () => {
    const calls = stubFetch(hangingUntilAbort);
    const result = fetchDecisionTrace('http://gateway.test', 'tok', { org: ORG, since: 'a', until: 'b' }, null, new AbortController().signal);
    result.catch(() => undefined);
    await vi.advanceTimersByTimeAsync(74_999);
    expect((calls[0]?.init.signal as AbortSignal).aborted).toBe(false);
    await vi.advanceTimersByTimeAsync(1);
    expect((calls[0]?.init.signal as AbortSignal).aborted).toBe(true);
  });

  it('does not abort the body when the head arrived in time', async () => {
    const calls = stubFetch(() => Promise.resolve(new Response('{"lines":1}')));
    const response = await fetchDecisionTrace('http://gateway.test', 'tok', { org: ORG, since: 'a', until: 'b' }, null, new AbortController().signal);
    await vi.advanceTimersByTimeAsync(DECISION_TRACE_HEADER_TIMEOUT_MS * 2);
    expect((calls[0]?.init.signal as AbortSignal).aborted).toBe(false);
    expect(await response.text()).toBe('{"lines":1}');
  });

  it('still aborts when the caller signal aborts', async () => {
    const calls = stubFetch(hangingUntilAbort);
    const caller = new AbortController();
    const result = fetchDecisionTrace('http://gateway.test', 'tok', { org: ORG, since: 'a', until: 'b' }, null, caller.signal);
    result.catch(() => undefined);
    caller.abort(new Error('browser left'));
    expect((calls[0]?.init.signal as AbortSignal).aborted).toBe(true);
    await expect(result).rejects.toThrow('browser left');
  });
});
