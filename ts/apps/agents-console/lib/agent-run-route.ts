// SPDX-License-Identifier: Apache-2.0
//
// The route handler of the call page, as a FACTORY (SMA-1069). app/api/agent-run/route.ts only connects
// the real dependencies, and the unit tests call this factory with doubles. The pattern is createChatRoute
// of gateway-console.
//
// Order: Origin (403), content type (415), session (401), body size (413), body form (400), then the call
// to the gateway. With the Origin check, the media-type check and the SameSite=Lax cookie, a form post of
// another site has three separate controls against it.
//
// The gateway decides if the person may call the agent. This route asks IAM nothing.
//
// The answer stream passes unchanged, chunk by chunk. When the stream of the gateway breaks, the answer
// just ends: the page sees that no terminal event came. A closed browser connection cancels the stream,
// and the cancel closes the request to the gateway. `request.signal` does the same before the headers.
import 'server-only';
import { z } from 'zod';
import { isUuid } from '@paigasus/console-core';
import type { CallFailure, CallFailureCode } from '../app/_components/agent-call-failure';
import type { HistoryMessage } from '../app/_components/agent-call-model';
import type { AgentRunRequest, AgentRunResult } from './agent-run-client';
import { mediaTypeOf, originOf, readBounded } from './route-checks';

/** The default of `[agents] max_request_bytes` of the gateway. The gateway enforces its own limit too. */
export const AGENT_RUN_MAX_BODY_BYTES = 4 * 1024 * 1024;

const CORRELATION_HEADER = 'paigasus-correlation-id';

export type AgentRunRouteDeps = {
  readonly publicOrigin: () => Promise<string>;
  readonly session: () => Promise<{ readonly accessToken: string } | null>;
  readonly gatewayBaseUrl: () => string | null;
  readonly correlationId: () => Promise<string | null>;
  readonly startRun: (request: AgentRunRequest) => Promise<AgentRunResult>;
  readonly maxBodyBytes: number;
};

/** The label becomes a path segment of the gateway. These are the rules of the agent host for a label. */
const RESERVED_LABELS: readonly string[] = ['mcp', 'inbox-run', 'approvals'];
const Label = z
  .string()
  .regex(/^[A-Za-z0-9_-]{1,64}$/)
  .refine((label) => !RESERVED_LABELS.includes(label.toLowerCase()));

/** The gateway limits only these two ids. An agent makes the other ids, so only the body size limits them. */
const RunScopeId = z.string().min(1).max(256);
const Id = z.string().min(1);
const ToolCall = z.strictObject({ id: Id, type: z.literal('function'), function: z.strictObject({ name: z.string(), arguments: z.string() }) });
/** The three roles that the page sends. `system` and `developer` are not in the list. */
const Message = z.discriminatedUnion('role', [
  z.strictObject({ id: Id, role: z.literal('user'), content: z.string() }),
  z.strictObject({ id: Id, role: z.literal('assistant'), content: z.string().exactOptional(), toolCalls: z.array(ToolCall).min(1).exactOptional() }),
  z.strictObject({ id: Id, role: z.literal('tool'), toolCallId: Id, content: z.string(), error: z.string().exactOptional() }),
]);
const Body = z.strictObject({ org: z.string().refine(isUuid), agent: Label, threadId: RunScopeId, runId: RunScopeId, messages: z.array(Message).min(1) });

export function createAgentRunRoute(deps: AgentRunRouteDeps): (request: Request) => Promise<Response> {
  return async function agentRunRoute(request: Request): Promise<Response> {
    const correlationId = await deps.correlationId();
    const answer = (status: number, error: CallFailure): Response => {
      const headers = new Headers({ 'cache-control': 'no-store' });
      if (correlationId !== null) headers.set(CORRELATION_HEADER, correlationId);
      return Response.json({ error }, { status, headers });
    };
    const refuse = (status: number, code: CallFailureCode, presentation: CallFailure['presentation']): Response => answer(status, { code, presentation, correlationId });

    const origin = originOf(request.headers.get('origin'));
    if (origin === null || origin !== originOf(await deps.publicOrigin())) return refuse(403, 'wrong-origin', 'forbidden');
    if (mediaTypeOf(request.headers) !== 'application/json') return refuse(415, 'content-type', 'invalid-input');

    const session = await deps.session();
    if (session === null) return refuse(401, 'session-ended', 'relogin');

    const read = await readBounded(request, deps.maxBodyBytes);
    if (!read.ok) return read.tooLarge ? refuse(413, 'too-large', 'invalid-input') : refuse(400, 'invalid-request', 'invalid-input');
    let json: unknown;
    try {
      json = JSON.parse(read.text);
    } catch {
      return refuse(400, 'invalid-request', 'invalid-input');
    }
    const body = Body.safeParse(json);
    if (!body.success) return refuse(400, 'invalid-request', 'invalid-input');

    const baseUrl = deps.gatewayBaseUrl();
    if (baseUrl === null) return refuse(502, 'no-gateway', 'degraded');

    const { org, agent, threadId, runId } = body.data;
    const messages: readonly HistoryMessage[] = body.data.messages;
    const result = await deps.startRun({ baseUrl, bearer: session.accessToken, orgId: org.toLowerCase(), label: agent, threadId, runId, messages, correlationId, signal: request.signal });
    if (result.kind === 'failure') return answer(result.status, result.failure);

    const headers = new Headers({ 'content-type': 'text/event-stream', 'cache-control': 'no-cache, no-transform', 'x-accel-buffering': 'no' });
    if (correlationId !== null) headers.set(CORRELATION_HEADER, correlationId);
    if (result.droppedFields !== null) headers.set('paigasus-agent-dropped-fields', result.droppedFields);
    return new Response(relay(result.body), { status: 200, headers });
  };
}

function relay(source: ReadableStream<Uint8Array>): ReadableStream<Uint8Array> {
  const reader = source.getReader();
  let cancelled = false;
  return new ReadableStream<Uint8Array>({
    async pull(controller) {
      const read = await reader.read().catch(() => null);
      // The cancel can come while the read waits. The controller then accepts nothing.
      if (cancelled) return;
      if (read === null || read.done) controller.close();
      else controller.enqueue(read.value);
    },
    cancel(reason) {
      cancelled = true;
      return reader.cancel(reason);
    },
  });
}
