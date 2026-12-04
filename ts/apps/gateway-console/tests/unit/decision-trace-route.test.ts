// SPDX-License-Identifier: Apache-2.0
//
// The decision trace BFF route (SMA-802 spec § 5.9), driven through its factory with an injected
// gateway client. No Next server, no gateway.
import { describe, expect, it, vi } from 'vitest';
import { NOT_AVAILABLE_MESSAGE, createDecisionTraceRoute, type DecisionTraceRouteDeps } from '../../lib/decision-trace-route';

const ORIGIN = 'https://console.test';
const ORG = '0190a100-0000-7000-8000-0000000000e1';
const CORRELATION = '11111111-2222-4333-8444-555555555555';
const SINCE = '2026-11-01T00:00:00Z';
const UNTIL = '2026-11-02T00:00:00.500Z';
const GOOD = { org: ORG, since: SINCE, until: UNTIL };

function envelope(status: number, code: string, message: string, extra: Record<string, string> = {}): Response {
  return new Response(JSON.stringify({ error: { message, type: 'invalid_request_error', param: null, code } }), {
    status,
    headers: { 'content-type': 'application/json', ...extra },
  });
}

function setup(upstream: () => Response | Promise<Response>, overrides: Partial<DecisionTraceRouteDeps> = {}) {
  // eslint-disable-next-line @typescript-eslint/no-unused-vars -- the stub's signature must match `DecisionTraceRouteDeps['fetchTrace']`, but the fixed answer ignores the arguments.
  const fetchTrace = vi.fn((_base: string, _bearer: string, _query: unknown, _correlation: string | null, _signal: AbortSignal): Promise<Response> => Promise.resolve(upstream()));
  const session = vi.fn(overrides.session ?? (() => Promise.resolve({ accessToken: 'session-token' })));
  const route = createDecisionTraceRoute({
    publicOrigin: () => Promise.resolve(ORIGIN),
    gatewayBaseUrl: () => 'http://gateway.test',
    correlationId: () => Promise.resolve(CORRELATION),
    ...overrides,
    session,
    fetchTrace,
  });
  return { route, fetchTrace, session };
}

function post(body: unknown, headers: Record<string, string> = {}): Request {
  return new Request('https://console.test/gateway/api/decision-trace', {
    method: 'POST',
    headers: { origin: ORIGIN, 'content-type': 'application/json', ...headers },
    body: typeof body === 'string' ? body : JSON.stringify(body),
  });
}

async function errorOf(response: Response): Promise<{ message: string; correlationId: string | null; reason: unknown }> {
  const json = (await response.json()) as { error: { message: string; correlationId: string | null; reason: unknown } };
  return json.error;
}

describe('the local checks, in order', () => {
  it('refuses a foreign origin with 403 and never calls the gateway', async () => {
    const { route, fetchTrace, session } = setup(() => new Response('{}'));
    const response = await route(post(GOOD, { origin: 'https://evil.test' }));
    expect(response.status).toBe(403);
    expect(fetchTrace).not.toHaveBeenCalled();
    expect(session).not.toHaveBeenCalled();
  });

  it('refuses a request with no origin with 403', async () => {
    const { route } = setup(() => new Response('{}'));
    const request = new Request('https://console.test/x', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(GOOD) });
    expect((await route(request)).status).toBe(403);
  });

  it('refuses a non-JSON body with 415, before the session check', async () => {
    const { route, fetchTrace, session } = setup(() => new Response('{}'));
    const response = await route(post('x=1', { 'content-type': 'application/x-www-form-urlencoded' }));
    expect(response.status).toBe(415);
    expect(session).not.toHaveBeenCalled();
    expect(fetchTrace).not.toHaveBeenCalled();
  });

  it('answers 401 without a session', async () => {
    const { route, fetchTrace } = setup(() => new Response('{}'), { session: () => Promise.resolve(null) });
    const response = await route(post(GOOD));
    expect(response.status).toBe(401);
    expect((await errorOf(response)).correlationId).toBe(CORRELATION);
    expect(fetchTrace).not.toHaveBeenCalled();
  });

  it('refuses a body larger than 4 KiB with 413', async () => {
    const { route, fetchTrace } = setup(() => new Response('{}'));
    const response = await route(post({ ...GOOD, principal: 'p'.repeat(5_000) }));
    expect(response.status).toBe(413);
    expect(fetchTrace).not.toHaveBeenCalled();
  });

  it('refuses a body that is not JSON with 400', async () => {
    const { route } = setup(() => new Response('{}'));
    expect((await route(post('{nope'))).status).toBe(400);
  });

  it.each([
    ['a time without Z', { ...GOOD, since: '2026-11-01T00:00:00+01:00' }],
    ['a time without a zone', { ...GOOD, until: '2026-11-02T00:00:00' }],
    ['a date only', { ...GOOD, since: '2026-11-01' }],
    ['a bad org', { ...GOOD, org: 'not-a-uuid' }],
    ['an unknown key', { ...GOOD, extra: 1 }],
    ['a missing until', { org: ORG, since: SINCE }],
    ['a principal over 512 characters', { ...GOOD, principal: 'p'.repeat(513) }],
    ['an API key secret in the key ID field', { ...GOOD, apiKey: 'pgs_sk_abc123_topsecretvalue' }],
  ])('refuses %s with 400 and never calls the gateway', async (_name, body) => {
    const { route, fetchTrace } = setup(() => new Response('{}'));
    const response = await route(post(body));
    expect(response.status).toBe(400);
    expect(fetchTrace).not.toHaveBeenCalled();
  });

  it('answers 502 when no gateway address is configured', async () => {
    const { route, fetchTrace } = setup(() => new Response('{}'), { gatewayBaseUrl: () => null });
    expect((await route(post(GOOD))).status).toBe(502);
    expect(fetchTrace).not.toHaveBeenCalled();
  });
});

describe('the gateway call', () => {
  it('sends the session bearer, the org and the correlation id', async () => {
    const { route, fetchTrace } = setup(() => new Response('{}', { status: 200 }));
    await route(post(GOOD));
    expect(fetchTrace).toHaveBeenCalledWith('http://gateway.test', 'session-token', { org: ORG, since: SINCE, until: UNTIL }, CORRELATION, expect.any(AbortSignal));
  });

  it('forwards the optional principal and api key', async () => {
    const { route, fetchTrace } = setup(() => new Response('{}', { status: 200 }));
    await route(post({ ...GOOD, principal: 'user-1', apiKey: 'key-1' }));
    expect(fetchTrace).toHaveBeenCalledWith('http://gateway.test', 'session-token', { ...GOOD, principal: 'user-1', apiKey: 'key-1' }, CORRELATION, expect.any(AbortSignal));
  });

  it('passes a 200 body through as the same stream, with no-store', async () => {
    const upstream = new Response(
      new ReadableStream<Uint8Array>({
        start: (c) => {
          c.enqueue(new TextEncoder().encode('{"lines":1}'));
          c.close();
        },
      }),
      {
        status: 200,
        headers: { 'content-type': 'application/json' },
      },
    );
    const upstreamBody = upstream.body;
    const { route } = setup(() => upstream);
    const response = await route(post(GOOD));
    expect(response.status).toBe(200);
    expect(response.headers.get('cache-control')).toBe('no-store');
    expect(response.headers.get('content-type')).toBe('application/json');
    expect(response.headers.get('paigasus-correlation-id')).toBe(CORRELATION);
    // The body is not read in the route: the upstream stream is locked only when a reader takes it.
    expect(upstreamBody?.locked).toBe(false);
    expect(await response.text()).toBe('{"lines":1}');
  });

  it('keeps the gateway message of a registered reason', async () => {
    const message = 'The range is longer than 30 days. Choose a shorter range.';
    const { route } = setup(() => envelope(400, 'decision-range-invalid', message));
    const response = await route(post(GOOD));
    expect(response.status).toBe(400);
    expect((await errorOf(response)).message).toBe(message);
  });

  it('keeps the gateway message of a rate limit and its status', async () => {
    const message = 'Another export is running. Try again in a few seconds.';
    const { route } = setup(() => envelope(429, 'rate-limited', message, { 'retry-after': '10' }));
    const response = await route(post(GOOD));
    expect(response.status).toBe(429);
    expect((await errorOf(response)).message).toBe(message);
  });

  it('keeps the message of an insufficient-permissions answer', async () => {
    const message = 'The caller is not permitted to perform this action.';
    const { route } = setup(() => envelope(403, 'insufficient-permissions', message));
    const response = await route(post(GOOD));
    expect(response.status).toBe(403);
    expect((await errorOf(response)).message).toBe(message);
  });

  it('maps a gateway 404 to the not-available message', async () => {
    const { route } = setup(() => new Response('not found', { status: 404 }));
    const response = await route(post(GOOD));
    expect(response.status).toBe(404);
    expect((await errorOf(response)).message).toBe(NOT_AVAILABLE_MESSAGE);
  });

  it('a_non_json_gateway_error_is_scrubbed', async () => {
    const html = '<html><body>Bad Gateway: secret-internal-host.corp</body></html>';
    const { route } = setup(() => new Response(html, { status: 502, headers: { 'content-type': 'text/html' } }));
    const response = await route(post(GOOD));
    expect(response.status).toBe(502);
    const error = await errorOf(response);
    expect(error.message).toBe('The gateway rejected the request.');
    expect(error.message).not.toContain('model provider');
    expect(JSON.stringify(error)).not.toContain('secret-internal-host');
    expect(error.correlationId).toBe(CORRELATION);
  });

  it('scrubs a non-JSON error of another status class and keeps that class', async () => {
    const { route } = setup(() => new Response('plain failure', { status: 503 }));
    const response = await route(post(GOOD));
    expect(response.status).toBe(503);
    expect((await errorOf(response)).message).toBe('The gateway rejected the request.');
  });

  it('answers 502, not a throw, when the gateway cannot be reached', async () => {
    const { route } = setup(() => {
      throw new TypeError('fetch failed');
    });
    const response = await route(post(GOOD));
    expect(response.status).toBe(502);
  });

  it('answers 504 when the header timeout fires', async () => {
    const { route, fetchTrace } = setup(() => new Response('{}'));
    fetchTrace.mockRejectedValueOnce(new DOMException('timed out', 'TimeoutError'));
    expect((await route(post(GOOD))).status).toBe(504);
  });
});

describe('the API key field and the upstream error read', () => {
  it('refuses an API key secret with leading spaces with 400 and never calls the gateway', async () => {
    const { route, fetchTrace } = setup(() => new Response('{}'));
    const response = await route(post({ ...GOOD, apiKey: '  pgs_sk_x' }));
    expect(response.status).toBe(400);
    expect(fetchTrace).not.toHaveBeenCalled();
  });

  it('sends the key ID trimmed', async () => {
    const { route, fetchTrace } = setup(() => new Response('{}', { status: 200 }));
    await route(post({ ...GOOD, apiKey: '  key-1 ' }));
    expect(fetchTrace).toHaveBeenCalledWith('http://gateway.test', 'session-token', { ...GOOD, apiKey: 'key-1' }, CORRELATION, expect.any(AbortSignal));
  });

  it('answers the generic message after 5 seconds when the upstream error body never ends', async () => {
    vi.useFakeTimers();
    try {
      const stalled = new Response(
        new ReadableStream<Uint8Array>({
          start: (controller) => controller.enqueue(new TextEncoder().encode('{"error":')),
          // pull is never satisfied: the second read waits for ever.
          pull: () => new Promise<void>(() => undefined),
        }),
        { status: 502, headers: { 'content-type': 'application/json' } },
      );
      const { route } = setup(() => stalled);
      let settled = false;
      const pending = route(post(GOOD)).then((response) => {
        settled = true;
        return response;
      });
      await vi.advanceTimersByTimeAsync(4_900);
      expect(settled).toBe(false);
      await vi.advanceTimersByTimeAsync(200);
      const response = await pending;
      expect(response.status).toBe(502);
      expect((await errorOf(response)).message).toBe('The gateway rejected the request.');
    } finally {
      vi.useRealTimers();
    }
  });
});
