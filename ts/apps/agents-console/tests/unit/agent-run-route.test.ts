// SPDX-License-Identifier: Apache-2.0
//
// The route of the call page (SMA-1069) through its factory, with the REAL gateway client and a fake
// gateway over HTTP. No Next server. tests/e2e/agent-call.spec.ts has the same route in the built server.
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { startAgentRun } from '../../lib/agent-run-client';
import { createAgentRunRoute, type AgentRunRouteDeps } from '../../lib/agent-run-route';
import { readBounded } from '../../lib/route-checks';
import { FINISHED, gatewayError, RAW_GATEWAY_TEXT, say, sse, STARTED, startFakeAgentGateway, type FakeAgentGateway, type GatewayAnswer } from '../support/fake-agent-gateway';

const ORIGIN = 'https://console.test';
const ORG = '0190a100-0000-7000-8000-0000000000e1';
const CORRELATION = '11111111-2222-4333-8444-555555555555';
const TOKEN = 'secret-access-token';
const USER = { id: 'u1', role: 'user', content: 'hi' } as const;
const GOOD = { org: ORG, agent: 'planner', threadId: 'thread-1', runId: 'run-1', messages: [USER] };

let gateway: FakeAgentGateway;
beforeAll(async () => {
  gateway = await startFakeAgentGateway({ org: ORG, label: 'planner' });
});
afterAll(() => gateway.close());
beforeEach(() => gateway.reset());
afterEach(() => vi.restoreAllMocks());

function setup(overrides: Partial<AgentRunRouteDeps> = {}) {
  const session = vi.fn(overrides.session ?? (() => Promise.resolve({ accessToken: TOKEN })));
  const route = createAgentRunRoute({
    publicOrigin: () => Promise.resolve(ORIGIN),
    gatewayBaseUrl: () => gateway.url,
    correlationId: () => Promise.resolve(CORRELATION),
    startRun: startAgentRun,
    maxBodyBytes: 2_000,
    ...overrides,
    session,
  });
  return { route, session };
}

type PostOptions = { readonly headers?: Record<string, string>; readonly origin?: string | null; readonly signal?: AbortSignal };
function post(body: unknown, { headers = {}, origin = ORIGIN, signal }: PostOptions = {}): Request {
  return new Request(`${ORIGIN}/agents/api/agent-run`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...(origin === null ? {} : { origin }), ...headers },
    body: typeof body === 'string' ? body : JSON.stringify(body),
    ...(signal === undefined ? {} : { signal }),
  });
}

/** Checks an error answer: the status, the code, `no-store`, and that it holds the three fields only. */
async function expectFailure(response: Response, status: number, code: string): Promise<{ presentation: string }> {
  expect(response.status).toBe(status);
  expect(response.headers.get('cache-control')).toBe('no-store');
  expect(response.headers.get('paigasus-correlation-id')).toBe(CORRELATION);
  const text = await response.text();
  for (const secret of [TOKEN, new URL(gateway.url).host, RAW_GATEWAY_TEXT]) expect(text).not.toContain(secret);
  const body = JSON.parse(text) as { error: { presentation: string } };
  expect(body).toEqual({ error: { code, presentation: expect.any(String) as string, correlationId: CORRELATION } });
  return body.error;
}

describe('the checks before the gateway call, in order', () => {
  it.each([null, 'https://evil.test', 'http://console.test', 'https://console.test:8443', 'https://console.test.evil.test', 'null'])(
    'answers 403 for the Origin %s, and reads no session',
    async (origin) => {
      const { route, session } = setup();
      await expectFailure(await route(post(GOOD, { origin })), 403, 'wrong-origin');
      expect(session).not.toHaveBeenCalled();
      expect(gateway.runs).toEqual([]);
    },
  );

  it('answers 415 for a form post, and reads no session', async () => {
    const { route, session } = setup();
    await expectFailure(await route(post(GOOD, { headers: { 'content-type': 'text/plain' } })), 415, 'content-type');
    expect(session).not.toHaveBeenCalled();
  });

  it('answers 401 with no session, before it reads the body', async () => {
    const { route } = setup({ session: () => Promise.resolve(null) });
    const request = post('x'.repeat(5_000));
    expect((await expectFailure(await route(request), 401, 'session-ended')).presentation).toBe('relogin');
    expect(request.bodyUsed).toBe(false);
    expect(gateway.runs).toEqual([]);
  });

  it('answers 413 for a body over the limit', async () => {
    await expectFailure(await setup().route(post({ ...GOOD, messages: [{ ...USER, content: 'x'.repeat(3_000) }] })), 413, 'too-large');
    expect(gateway.runs).toEqual([]);
  });

  it.each<[string, unknown]>([
    ['no JSON', '{'],
    ['an org that is no UUID', { ...GOOD, org: 'acme' }],
    ['a label with a path', { ...GOOD, agent: '../v1/chat' }],
    ['a reserved label', { ...GOOD, agent: 'MCP' }],
    ['no messages', { ...GOOD, messages: [] }],
    ['a system message', { ...GOOD, messages: [{ ...USER, role: 'system' }] }],
    ['a developer message', { ...GOOD, messages: [{ ...USER, role: 'developer' }] }],
    ['tools', { ...GOOD, tools: [] }],
    ['state', { ...GOOD, state: {} }],
    ['resume', { ...GOOD, resume: [] }],
    ['forwardedProps', { ...GOOD, forwardedProps: {} }],
    ['an unknown field in a message', { ...GOOD, messages: [{ ...USER, metadata: {} }] }],
    ['an empty thread id', { ...GOOD, threadId: '' }],
  ])('answers 400 for %s', async (_name, body) => {
    await expectFailure(await setup().route(post(body)), 400, 'invalid-request');
    expect(gateway.runs).toEqual([]);
  });

  it('answers 502 with no gateway entry', async () => {
    await expectFailure(await setup({ gatewayBaseUrl: () => null }).route(post(GOOD)), 502, 'no-gateway');
  });
});

describe('the call to the gateway', () => {
  it('sends the known fields only, the bearer, the org and the correlation id, and relays the stream', async () => {
    const messages = [
      USER,
      { id: 'a', role: 'assistant', toolCalls: [{ id: 't', type: 'function', function: { name: 'x', arguments: '{}' } }] },
      { id: 'r', role: 'tool', toolCallId: 't', content: 'c', error: 'e' },
    ];
    const response = await setup().route(post({ ...GOOD, messages }));
    expect(response.status).toBe(200);
    expect(Object.fromEntries(response.headers)).toEqual({
      'content-type': 'text/event-stream',
      'cache-control': 'no-cache, no-transform',
      'x-accel-buffering': 'no',
      'paigasus-correlation-id': CORRELATION,
    });
    expect(await response.text()).toBe(sse(STARTED) + say('m1', 'Hel', 'lo.') + sse(FINISHED));
    expect(gateway.runs).toHaveLength(1);
    const [run] = gateway.runs;
    expect(run).toMatchObject({
      method: 'POST',
      path: '/agents/planner/ag-ui',
      headers: { authorization: `Bearer ${TOKEN}`, 'paigasus-org': ORG, 'paigasus-correlation-id': CORRELATION, accept: 'text/event-stream' },
    });
    expect(run?.headers).not.toHaveProperty('cookie');
    expect(run?.body).toEqual({ threadId: 'thread-1', runId: 'run-1', messages });
  });

  it('passes the names of the dropped fields, and drops a value with other characters', async () => {
    const answer = (value: string): GatewayAnswer => ({ kind: 'stream', steps: [sse(FINISHED)], headers: { 'paigasus-agent-dropped-fields': value } });
    gateway.setAnswer(answer('protocolVersion,+2'));
    expect((await setup().route(post(GOOD))).headers.get('paigasus-agent-dropped-fields')).toBe('protocolVersion,+2');
    gateway.setAnswer(answer('<b>x</b>'));
    expect((await setup().route(post(GOOD))).headers.has('paigasus-agent-dropped-fields')).toBe(false);
  });

  it.each<[GatewayAnswer, number, string]>([
    [gatewayError(404, 'agent-not-found'), 404, 'agent-not-found'],
    [{ kind: 'error', status: 404, body: '' }, 404, 'agents-off'],
    [gatewayError(401, 'invalid-token'), 401, 'session-ended'],
    [gatewayError(403, 'insufficient-permissions'), 403, 'forbidden'],
    [gatewayError(400, 'agent-input-refused'), 400, 'input-refused'],
    [gatewayError(413, 'request-too-large'), 413, 'too-large'],
    [gatewayError(429, 'rate-limited'), 429, 'rate-limited'],
    [gatewayError(502, 'agent-credential-refused'), 502, 'credential-refused'],
    [gatewayError(502, 'agent-credential-unavailable'), 502, 'credential-unavailable'],
    [gatewayError(502, 'agent-unavailable'), 502, 'agent-unavailable'],
    [gatewayError(503, 'agent-registry-unavailable'), 503, 'registry-unavailable'],
    [{ kind: 'error', status: 500, body: `<html>${RAW_GATEWAY_TEXT}</html>` }, 500, 'no-stream'],
    [{ kind: 'error', status: 500, body: RAW_GATEWAY_TEXT.repeat(10_000) }, 500, 'no-stream'],
    // A proxy between the console and the gateway. The agent can have the message.
    [{ kind: 'error', status: 502, body: '' }, 502, 'no-stream'],
    [{ kind: 'error', status: 503, body: 'upstream connect error' }, 503, 'no-stream'],
    [{ kind: 'error', status: 504, body: '{"error":"timeout"}' }, 504, 'no-stream'],
    [gatewayError(503, `new-${RAW_GATEWAY_TEXT}`), 503, 'no-stream'],
    // The gateway gives these codes only before its call to the agent, so the person can try again.
    [gatewayError(503, 'iam-unavailable'), 503, 'other'],
    [gatewayError(500, 'internal'), 500, 'other'],
    [gatewayError(500, 'missing-scope'), 500, 'other'],
    [{ kind: 'error', status: 403, body: '<html>' }, 403, 'forbidden'],
    [{ kind: 'error', status: 400, body: '<html>' }, 400, 'other'],
    [gatewayError(418, `new-${RAW_GATEWAY_TEXT}`), 418, 'other'],
    [{ kind: 'error', status: 200, body: `{"x":"${RAW_GATEWAY_TEXT}"}` }, 502, 'no-stream'],
    [{ kind: 'error', status: 307, body: '', headers: { location: 'http://127.0.0.1:1/' } }, 502, 'gateway-unreachable'],
  ])('answers for %j with a code of the console and no text of the gateway', async (answer, status, code) => {
    gateway.setAnswer(answer);
    await expectFailure(await setup().route(post(GOOD)), status, code);
  });

  it('gives the same 404 for a caller with no InvokeAgent, an unknown label and a different org, as the gateway does', async () => {
    gateway.setMayInvoke(false);
    await expectFailure(await setup().route(post(GOOD)), 404, 'agent-not-found');
    gateway.setMayInvoke(true);
    await expectFailure(await setup().route(post({ ...GOOD, agent: 'unknown' })), 404, 'agent-not-found');
    await expectFailure(await setup().route(post({ ...GOOD, org: ORG.replace(/1$/, '2') })), 404, 'agent-not-found');
  });

  it('passes a long id of a message and of a tool call, because the gateway limits only the thread id and the run id', async () => {
    const long = 'i'.repeat(400);
    const messages = [
      { ...USER, id: `u${long}` },
      { id: `a${long}`, role: 'assistant', toolCalls: [{ id: long, type: 'function', function: { name: 'x', arguments: '{}' } }] },
      { id: `r${long}`, role: 'tool', toolCallId: long, content: 'c' },
    ];
    expect((await setup({ maxBodyBytes: 10_000 }).route(post({ ...GOOD, messages }))).status).toBe(200);
    expect(gateway.runs[0]?.body).toMatchObject({ messages });
    await expectFailure(await setup().route(post({ ...GOOD, threadId: 't'.repeat(257) })), 400, 'invalid-request');
  });

  it.each([300, 304])('gives 502 for the status %i of the gateway, which is no error and no stream', async (status) => {
    const startRun: AgentRunRouteDeps['startRun'] = (request) => startAgentRun({ ...request, fetch: () => Promise.resolve(new Response(null, { status })) });
    await expectFailure(await setup({ startRun }).route(post(GOOD)), 502, 'no-stream');
  });

  it('gives input-refused for a history that the gateway refuses', async () => {
    const call = { id: 'a', role: 'assistant', toolCalls: [{ id: 't', type: 'function', function: { name: 'x', arguments: '{}' } }] };
    await expectFailure(await setup().route(post({ ...GOOD, messages: [USER, call] })), 400, 'input-refused');
  });

  it('gives forbidden for a 403', async () => {
    gateway.setAnswer(gatewayError(403, 'insufficient-permissions'));
    expect((await expectFailure(await setup().route(post(GOOD)), 403, 'forbidden')).presentation).toBe('forbidden');
  });

  it('answers 502 when the gateway is not there, and 504 when it does not answer in time', async () => {
    await expectFailure(await setup({ gatewayBaseUrl: () => 'http://127.0.0.1:1' }).route(post(GOOD)), 502, 'gateway-unreachable');
    gateway.setAnswer({ kind: 'silent' });
    await expectFailure(await setup({ startRun: (request) => startAgentRun({ ...request, headerTimeoutMs: 50 }) }).route(post(GOOD)), 504, 'timeout');
    await vi.waitFor(() => expect(gateway.closed()).toBe(1));
  });
});

describe('readBounded', () => {
  it('cancels a body whose declared size is too large, and does not read it', async () => {
    const cancel = vi.fn();
    const body = new ReadableStream<Uint8Array>({ cancel });
    expect(await readBounded({ headers: new Headers({ 'content-length': '11' }), body }, 10)).toEqual({ ok: false, tooLarge: true });
    expect(cancel).toHaveBeenCalledOnce();
  });
});

describe('the stream', () => {
  const open: GatewayAnswer = { kind: 'stream', steps: [say('m', 'first'), { hold: true }, say('m2', 'second'), sse(FINISHED)] };

  it('passes each part at once, while the gateway holds the rest', async () => {
    gateway.setAnswer(open);
    const reader = (await setup().route(post(GOOD))).body?.getReader();
    // A chunk of the network can end inside an event. A relay that buffers gives nothing here, and the test times out.
    let start = '';
    while (!start.includes('first')) start += new TextDecoder().decode((await reader?.read())?.value);
    gateway.release();
    let rest = '';
    for (;;) {
      const read = await reader?.read();
      if (read === undefined || read.done) break;
      rest += new TextDecoder().decode(read.value);
    }
    expect(rest).toContain('RUN_FINISHED');
  });

  it('closes the request to the gateway when the browser cancels the answer', async () => {
    gateway.setAnswer(open);
    const reader = (await setup().route(post(GOOD))).body?.getReader();
    await reader?.read();
    expect(gateway.closed()).toBe(0);
    await reader?.cancel();
    await vi.waitFor(() => expect(gateway.closed()).toBe(1));
  });

  it('closes the request to the gateway when the browser goes away before the answer headers', async () => {
    gateway.setAnswer({ kind: 'silent' });
    const controller = new AbortController();
    const answer = setup().route(post(GOOD, { signal: controller.signal }));
    await vi.waitFor(() => expect(gateway.runs).toHaveLength(1));
    controller.abort();
    await answer;
    await vi.waitFor(() => expect(gateway.closed()).toBe(1));
  });

  it('just ends when the stream of the gateway breaks', async () => {
    gateway.setAnswer({ kind: 'stream', steps: [say('m', 'first'), { hold: true }, { drop: true }] });
    const response = await setup().route(post(GOOD));
    const text = response.text();
    await vi.waitFor(() => expect(gateway.runs).toHaveLength(1));
    gateway.release();
    expect(await text).toBe(say('m', 'first'));
  });

  it('writes nothing to the console output', async () => {
    const spies = (['log', 'info', 'warn', 'error', 'debug'] as const).map((level) => vi.spyOn(console, level).mockImplementation(() => undefined));
    const write = vi.spyOn(process.stdout, 'write');
    gateway.setAnswer(gatewayError(502, 'agent-unavailable'));
    await setup().route(post(GOOD));
    for (const spy of spies) expect(spy).not.toHaveBeenCalled();
    expect(JSON.stringify(write.mock.calls)).not.toContain(TOKEN);
  });
});
