// SPDX-License-Identifier: Apache-2.0
//
// The client of this console for `POST /agents/{label}/ag-ui` of the gateway (SMA-1069, spec SMA-1038
// part 1, section 8). It lives here and not in @paigasus/sdk: only this console calls the route, and the
// HTTP surface of the SDK is the chat route only.
//
// NOTHING OF AN ERROR ANSWER PASSES THROUGH but a code that agent-call-failure.ts lists, the
// presentation and the correlation id. This module logs nothing.
import 'server-only';
import { mapError, type PaigasusError } from '@paigasus/sdk/errors';
import type { CallFailure, CallFailureCode } from '../app/_components/agent-call-failure';
import type { HistoryMessage } from '../app/_components/agent-call-model';
import { mediaTypeOf, readBounded } from './route-checks';

/**
 * The time until the answer headers. The gateway needs at most 5 s to connect and 30 s for the first
 * byte (spec 8.5), and its calls to IAM and to the agent host come before that. After the headers, the
 * gateway limits the stream.
 */
export const RUN_HEADER_TIMEOUT_MS = 50_000;
const ERROR_BODY_MAX_BYTES = 64 * 1024;
const DROPPED_FIELDS_HEADER = 'paigasus-agent-dropped-fields';

export type AgentRunRequest = {
  readonly baseUrl: string;
  readonly bearer: string;
  readonly orgId: string;
  readonly label: string;
  readonly threadId: string;
  readonly runId: string;
  readonly messages: readonly HistoryMessage[];
  readonly correlationId: string | null;
  /** Closes the request to the gateway, before and after the answer headers. */
  readonly signal: AbortSignal;
  readonly headerTimeoutMs?: number;
  readonly fetch?: typeof fetch;
};

export type AgentRunResult =
  { readonly kind: 'stream'; readonly body: ReadableStream<Uint8Array>; readonly droppedFields: string | null } | { readonly kind: 'failure'; readonly status: number; readonly failure: CallFailure };

/**
 * The reason codes of the route (spec 8.8). They are texts here, not ErrorReason values: `mapError` keeps
 * each code in `rawReason`, also a code that its registry does not know.
 */
const REASONS: ReadonlyMap<string, CallFailureCode> = new Map<string, CallFailureCode>([
  ['agent-not-found', 'agent-not-found'],
  ['agent-registry-unavailable', 'registry-unavailable'],
  ['agent-input-refused', 'input-refused'],
  ['request-too-large', 'too-large'],
  ['agent-credential-refused', 'credential-refused'],
  ['agent-credential-unavailable', 'credential-unavailable'],
  ['agent-unavailable', 'agent-unavailable'],
]);

function codeOf(status: number, error: PaigasusError): CallFailureCode {
  const known = error.rawReason === null ? undefined : REASONS.get(error.rawReason);
  if (known !== undefined) return known;
  if (status === 401) return 'session-ended';
  // Without `[agents] enabled`, the gateway does not have the route: a 404 with no code.
  if (status === 404 && error.rawReason === null) return 'agents-off';
  if (status === 403) return 'forbidden';
  if (status === 413) return 'too-large';
  if (error.presentation === 'rate-limited') return 'rate-limited';
  // Each 5xx of the gateway has a code of the error registry. One with no such code is of something else, for
  // example of a proxy that lost the gateway. The agent can have the message, and the text of this code says so.
  if (status >= 500 && error.reason === null) return 'no-stream';
  return 'other';
}

/** The gateway writes clean names. The console checks it again, because the value goes into a header. */
function droppedFieldsOf(headers: Headers): string | null {
  const value = headers.get(DROPPED_FIELDS_HEADER);
  return value !== null && /^[A-Za-z0-9_.,+ -]{1,1024}$/.test(value) ? value : null;
}

function parsed(text: string): unknown {
  try {
    return JSON.parse(text);
  } catch {
    return null;
  }
}

export async function startAgentRun(request: AgentRunRequest): Promise<AgentRunResult> {
  const { correlationId, orgId, label, threadId, runId, messages } = request;
  const fail = (status: number, code: CallFailureCode, presentation: CallFailure['presentation']): AgentRunResult => ({ kind: 'failure', status, failure: { code, presentation, correlationId } });

  const timeout = new AbortController();
  const timer = setTimeout(() => timeout.abort(), request.headerTimeoutMs ?? RUN_HEADER_TIMEOUT_MS);
  try {
    const response = await (request.fetch ?? fetch)(`${request.baseUrl.replace(/\/+$/, '')}/agents/${encodeURIComponent(label)}/ag-ui`, {
      method: 'POST',
      headers: {
        authorization: `Bearer ${request.bearer}`,
        'content-type': 'application/json',
        accept: 'text/event-stream',
        // The org is always there: a grant on one agent does not name an org to the gateway.
        'paigasus-org': orgId,
        ...(correlationId === null ? {} : { 'paigasus-correlation-id': correlationId }),
      },
      body: JSON.stringify({ threadId, runId, messages }),
      // The bearer token never follows a redirect.
      redirect: 'error',
      cache: 'no-store',
      signal: AbortSignal.any([request.signal, timeout.signal]),
    });
    // An answer that is no error and no stream, for example 304. Such a status cannot go to the browser.
    if (!response.ok && (response.status < 400 || response.status > 599)) {
      void response.body?.cancel().catch(() => undefined);
      return fail(502, 'no-stream', 'degraded');
    }
    if (!response.ok) {
      const body = await readBounded(response, ERROR_BODY_MAX_BYTES);
      const error = mapError({ kind: 'http', status: response.status, headers: response.headers, body: body.ok ? parsed(body.text) : null });
      return fail(response.status, codeOf(response.status, error), error.presentation);
    }
    if (response.body === null || mediaTypeOf(response.headers) !== 'text/event-stream') {
      await response.body?.cancel();
      return fail(502, 'no-stream', 'degraded');
    }
    return { kind: 'stream', body: response.body, droppedFields: droppedFieldsOf(response.headers) };
  } catch {
    return timeout.signal.aborted ? fail(504, 'timeout', 'degraded') : fail(502, 'gateway-unreachable', 'degraded');
  } finally {
    clearTimeout(timer);
  }
}
