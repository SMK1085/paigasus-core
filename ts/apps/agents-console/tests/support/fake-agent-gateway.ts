// SPDX-License-Identifier: Apache-2.0
//
// A fake gateway with the external-agent route (SMA-1069): `POST /agents/{label}/ag-ui`, with the contract
// of spec SMA-1038 part 1, section 8, and `GET /v1/service-info`. The real route is SMA-1040. The unit,
// integration and end-to-end tests share this file, so it imports no `server-only` module.
//
// The checks of the gateway come first, in the order of section 8.2, and they do not depend on the script: the
// credential (401), then the org, the label and the right of the caller (one 404 for all), then the run
// input of section 8.3 (400). So a request that the real gateway refuses gets no scripted answer here.
//
// Compared with the code of the route and docs/ops/RUNBOOK-external-agents.md in #764 (f5023f53) and #768 (7da0f623).
//
// A test scripts the answer in steps. `hold` keeps the answer open until the test releases it, or until the
// client goes away. `closed` counts the requests that the client closed before the end.
import { createServer, type IncomingHttpHeaders, type ServerResponse } from 'node:http';
import type { Socket } from 'node:net';

export type GatewayStep = string | Uint8Array | { readonly hold: true } | { readonly drop: true };
export type GatewayAnswer =
  | { readonly kind: 'stream'; readonly steps: readonly GatewayStep[]; readonly headers?: Readonly<Record<string, string>> }
  | { readonly kind: 'error'; readonly status: number; readonly body: string; readonly headers?: Readonly<Record<string, string>> }
  /** No answer headers until a release. */
  | { readonly kind: 'silent' };

export type AgentCallRecord = { readonly method: string; readonly path: string; readonly headers: IncomingHttpHeaders; readonly body: unknown };

export type FakeAgentGateway = {
  readonly url: string;
  readonly runs: AgentCallRecord[];
  closed(): number;
  setAnswer(answer: GatewayAnswer | ((run: AgentCallRecord) => GatewayAnswer)): void;
  /** The right `InvokeAgent` of the caller. It is independent of the rights to read or to manage an agent. */
  setMayInvoke(mayInvoke: boolean): void;
  /** Lets every held answer go on. */
  release(): void;
  reset(): void;
  close(): Promise<void>;
};

export const sse = (...events: readonly unknown[]): string => events.map((event) => `data: ${JSON.stringify(event)}\n\n`).join('');

/** The error body of the gateway. The message holds a mark, so a test can prove that it stays on the server. */
export const RAW_GATEWAY_TEXT = 'raw-gateway-text';
export const gatewayError = (status: number, code: string): GatewayAnswer => ({
  kind: 'error',
  status,
  body: JSON.stringify({ error: { code, message: RAW_GATEWAY_TEXT, type: 'invalid_request_error', param: null } }),
});

export const STARTED = { type: 'RUN_STARTED', threadId: 't', runId: 'r' };
export const FINISHED = { type: 'RUN_FINISHED', threadId: 't', runId: 'r', outcome: { type: 'success' } };
/** One text, as an agent sends it, in one part for each delta. */
export const say = (messageId: string, ...deltas: readonly string[]): string =>
  sse({ type: 'TEXT_MESSAGE_START', messageId, role: 'assistant' }, ...deltas.map((delta) => ({ type: 'TEXT_MESSAGE_CONTENT', messageId, delta })), { type: 'TEXT_MESSAGE_END', messageId });
export const callTool = (toolCallId: string, toolCallName: string, args: string): string =>
  sse({ type: 'TOOL_CALL_START', toolCallId, toolCallName }, { type: 'TOOL_CALL_ARGS', toolCallId, delta: args }, { type: 'TOOL_CALL_END', toolCallId });
export const toolResult = (toolCallId: string, content: string): string => sse({ type: 'TOOL_CALL_RESULT', toolCallId, content });

export const DEFAULT_ANSWER: GatewayAnswer = { kind: 'stream', steps: [sse(STARTED), say('m1', 'Hel', 'lo.'), sse(FINISHED)] };

type InputMessage = { readonly id?: unknown; readonly role?: unknown; readonly toolCallId?: unknown; readonly toolCalls?: readonly { readonly id: string }[] };

/** Half of a surrogate pair in a text. The JSON reader of the gateway refuses it. */
function hasLoneSurrogate(body: unknown): boolean {
  if (typeof body === 'string') return /\p{Surrogate}/u.test(body);
  return typeof body === 'object' && body !== null && Object.values(body).some(hasLoneSurrogate);
}

/** The rule of section 8.3 that a run input breaks, or `null`. */
function inputProblem(body: unknown): string | null {
  if (hasLoneSurrogate(body)) return 'not valid JSON';
  if (typeof body !== 'object' || body === null || Array.isArray(body)) return 'not an object';
  const input = body as Readonly<Record<string, unknown>>;
  if ('resume' in input) return 'resume';
  for (const key of ['threadId', 'runId']) {
    const value = input[key];
    if (typeof value !== 'string' || value === '' || Buffer.byteLength(value) > 256) return key;
  }
  if (!Array.isArray(input['messages'])) return 'messages';
  const messages = input['messages'] as readonly InputMessage[];
  const called = new Set<string>();
  const open = new Set<string>();
  const ids = messages.map((message) => message.id);
  for (const message of messages) {
    if (!['user', 'assistant', 'tool', 'activity', 'reasoning'].includes(String(message.role))) return `role ${String(message.role)}`;
    for (const { id } of message.toolCalls ?? []) {
      if (id === '' || called.has(id)) return `tool call id ${id}`;
      called.add(id);
      open.add(id);
    }
    if (message.role !== 'tool') continue;
    if (typeof message.toolCallId !== 'string' || !called.has(message.toolCallId)) return 'a result before its call';
    if (ids.filter((id) => id === message.id).length > 1) return 'a repeated id of a tool message';
    open.delete(message.toolCallId);
  }
  return open.size > 0 ? 'a tool call with no result' : null;
}

export async function startFakeAgentGateway({ org, label }: { readonly org: string; readonly label: string }): Promise<FakeAgentGateway> {
  let mayInvoke = true;
  let answer: GatewayAnswer | ((run: AgentCallRecord) => GatewayAnswer) = DEFAULT_ANSWER;
  let closed = 0;
  const runs: AgentCallRecord[] = [];
  const held = new Set<() => void>();
  const sockets = new Set<Socket>();

  const hold = (res: ServerResponse): Promise<void> =>
    new Promise((resolve) => {
      const go = (): void => {
        held.delete(go);
        res.off('close', go);
        resolve();
      };
      held.add(go);
      res.once('close', go);
    });

  function refusal(run: AgentCallRecord): GatewayAnswer | null {
    if (run.method !== 'POST' || !/^\/agents\/[^/]+\/ag-ui$/.test(run.path)) return { kind: 'error', status: 404, body: '' };
    if (!/^Bearer \S+$/.test(run.headers.authorization ?? '')) return gatewayError(401, 'missing-authorization');
    if (run.headers['paigasus-org'] !== org || run.path !== `/agents/${label}/ag-ui` || !mayInvoke) return gatewayError(404, 'agent-not-found');
    const problem = inputProblem(run.body);
    return problem === null ? null : gatewayError(400, 'agent-input-refused');
  }

  async function serve(run: AgentCallRecord, res: ServerResponse): Promise<void> {
    const next = refusal(run) ?? (typeof answer === 'function' ? answer(run) : answer);
    if (next.kind === 'error') {
      res.writeHead(next.status, { 'content-type': 'application/json', ...next.headers });
      res.end(next.body);
      return;
    }
    if (next.kind === 'silent') {
      await hold(res);
      res.destroy();
      return;
    }
    res.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-store', ...next.headers });
    res.flushHeaders();
    for (const step of next.steps) {
      if (res.destroyed) return;
      if (typeof step === 'string' || step instanceof Uint8Array) res.write(step);
      else if ('hold' in step) await hold(res);
      else {
        res.destroy();
        return;
      }
    }
    // The gateway ends a run that the agent did not end. `drop` is a break between the console and the gateway.
    const written = next.steps.filter((step) => typeof step === 'string').join('');
    const bytes = next.steps.some((step) => step instanceof Uint8Array);
    if (!bytes && !/"type":"RUN_(FINISHED|ERROR)"/.test(written)) res.write(sse({ type: 'RUN_ERROR', message: RAW_GATEWAY_TEXT, code: 'agent-unavailable' }));
    res.end();
  }

  const server = createServer((req, res) => {
    const chunks: Buffer[] = [];
    req.on('data', (chunk: Buffer) => chunks.push(chunk));
    req.on('end', () => {
      const path = req.url ?? '/';
      if (req.method === 'GET' && path === '/v1/service-info') {
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ service: 'gateway', version: '0.0.0-fake', capabilities: ['gateway.chat.stream'] }));
        return;
      }
      const text = Buffer.concat(chunks).toString('utf8');
      const run: AgentCallRecord = { method: req.method ?? '', path, headers: req.headers, body: text === '' ? null : (JSON.parse(text) as unknown) };
      runs.push(run);
      res.once('close', () => {
        if (!res.writableFinished) closed += 1;
      });
      void serve(run, res);
    });
  });
  server.on('connection', (socket) => {
    sockets.add(socket);
    socket.once('close', () => sockets.delete(socket));
  });
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  const address = server.address();
  if (address === null || typeof address === 'string') throw new Error('fake agent gateway: could not read the port');
  const release = (): void => {
    for (const go of [...held]) go();
  };

  return {
    url: `http://127.0.0.1:${String(address.port)}`,
    runs,
    closed: () => closed,
    setAnswer: (next) => {
      answer = next;
    },
    setMayInvoke: (next) => {
      mayInvoke = next;
    },
    release,
    reset: () => {
      release();
      runs.length = 0;
      closed = 0;
      answer = DEFAULT_ANSWER;
      mayInvoke = true;
    },
    close: async () => {
      release();
      for (const socket of sockets) socket.destroy();
      await new Promise<void>((resolve) => server.close(() => resolve()));
    },
  };
}
