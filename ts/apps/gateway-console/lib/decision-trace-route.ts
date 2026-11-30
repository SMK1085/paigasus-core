// SPDX-License-Identifier: Apache-2.0
//
// POST /gateway/api/decision-trace as a FACTORY (SMA-802 spec § 5.9), like lib/chat-route.ts:
// app/api/decision-trace/route.ts only connects the real dependencies.
//
// Order: Origin (403), media type (415), session (401), body (413 / 400), then the gateway call.
// A 200 body is passed on as a stream. It is not parsed and not buffered: an export can be large.
// An error body is read with a small cap. A message with a registered reason (the limit messages
// of the gateway) reaches the page; a message with none is replaced by a generic text.
import 'server-only';
import { z } from 'zod';
import { ErrorReason, mapError, type PaigasusError } from '@paigasus/sdk/errors';
import { isUuid, sessionExpired } from '@paigasus/console-core';
import { fetchDecisionTrace } from './decision-trace-client';
import { CORRELATION_HEADER, errorResponse, localError, mediaTypeOf, originOf, readBounded, scrub, withCorrelation } from './route-checks';

export const NOT_AVAILABLE_MESSAGE = 'The decision trace export is not available on this gateway.';
/** Replaces an upstream error message that is not a Paigasus envelope. Never names a model provider. */
export const GATEWAY_REJECTED_MESSAGE = 'The gateway rejected the request.';
const BODY_CAP_BYTES = 4_096;
const ERROR_BODY_CAP_BYTES = 65_536;
/** The longest wait for the whole upstream error body. A stalled body must not hold the response. */
const ERROR_BODY_DEADLINE_MS = 5_000;

export type DecisionTraceRouteDeps = {
  readonly publicOrigin: () => Promise<string>;
  readonly session: () => Promise<{ readonly accessToken: string } | null>;
  readonly gatewayBaseUrl: () => string | null;
  readonly correlationId: () => Promise<string | null>;
  readonly fetchTrace: typeof fetchDecisionTrace;
};

const RFC3339_Z = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?Z$/;
const rfc3339Z = z.string().regex(RFC3339_Z);

const TraceBody = z.strictObject({
  org: z.string().refine(isUuid),
  since: rfc3339Z,
  until: rfc3339Z,
  principal: z.string().max(512).optional(),
  // The filter matches the key ID. A pasted secret (`pgs_sk_...`) must not reach a URL or the audit row.
  apiKey: z
    .string()
    .max(512)
    .transform((value) => value.trim())
    .refine((value) => !value.startsWith('pgs_sk_'))
    .optional(),
});

/** At most `max` bytes of the error body as text. A failed read gives an empty string. */
async function readErrorText(response: Response, max: number): Promise<string> {
  if (response.body === null) return '';
  const reader = response.body.getReader();
  const chunks: Uint8Array[] = [];
  let total = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const deadline = new Promise<{ done: true; value: undefined }>((resolve) => {
    timer = setTimeout(() => resolve({ done: true, value: undefined }), ERROR_BODY_DEADLINE_MS);
  });
  try {
    while (total < max) {
      const { done, value } = await Promise.race([reader.read(), deadline]);
      if (done) break;
      chunks.push(value);
      total += value.byteLength;
    }
  } catch {
    // keep what was read
  } finally {
    clearTimeout(timer);
    // Not awaited: a cancel on a stalled read must not block the response.
    void reader.cancel().catch(() => undefined);
  }
  const all = new Uint8Array(Math.min(total, max));
  let offset = 0;
  for (const chunk of chunks) {
    const part = chunk.subarray(0, Math.max(0, all.length - offset));
    all.set(part, offset);
    offset += part.byteLength;
  }
  return new TextDecoder().decode(all);
}

function statusOf(error: PaigasusError): number {
  if (error.transport.kind === 'http') return error.transport.status;
  if (error.transport.kind === 'transport' && error.transport.cause === 'timeout') return 504;
  return 502;
}

export function createDecisionTraceRoute(deps: DecisionTraceRouteDeps): (request: Request) => Promise<Response> {
  return async function decisionTraceRoute(request: Request): Promise<Response> {
    const correlationId = await deps.correlationId();
    const fail = (status: number, error: PaigasusError): Response => errorResponse(status, error, correlationId);

    const expected = originOf(await deps.publicOrigin());
    const origin = originOf(request.headers.get('origin'));
    if (origin === null || origin !== expected) return fail(403, localError(403, 'forbidden', 'The request did not come from this console.', correlationId));

    if (mediaTypeOf(request) !== 'application/json') {
      return fail(415, localError(415, 'invalid-input', 'The request body must be application/json.', correlationId, ErrorReason.UNSUPPORTED_CONTENT_TYPE, 'unsupported-content-type'));
    }

    const session = await deps.session();
    if (session === null) return fail(401, { ...sessionExpired(), correlationId });

    const read = await readBounded(request, BODY_CAP_BYTES);
    if (!read.ok) {
      return read.tooLarge
        ? fail(413, localError(413, 'invalid-input', 'The request body is too large.', correlationId, ErrorReason.REQUEST_TOO_LARGE, 'request-too-large'))
        : fail(400, localError(400, 'invalid-input', 'The request body could not be read.', correlationId, ErrorReason.INVALID_REQUEST_BODY, 'invalid-request-body'));
    }
    let json: unknown;
    try {
      json = JSON.parse(read.text);
    } catch {
      return fail(400, localError(400, 'invalid-input', 'The request body is not JSON.', correlationId, ErrorReason.INVALID_REQUEST_BODY, 'invalid-request-body'));
    }
    const parsed = TraceBody.safeParse(json);
    if (!parsed.success) {
      return fail(400, localError(400, 'invalid-input', 'The export request has the wrong shape.', correlationId, ErrorReason.INVALID_REQUEST_SCHEMA, 'invalid-request-schema'));
    }

    const baseUrl = deps.gatewayBaseUrl();
    if (baseUrl === null) return fail(502, localError(502, 'degraded', 'The gateway is not configured.', correlationId));

    let upstream: Response;
    try {
      upstream = await deps.fetchTrace(baseUrl, session.accessToken, parsed.data, correlationId, request.signal);
    } catch (cause) {
      const timedOut = cause instanceof DOMException && cause.name === 'TimeoutError';
      const error = mapError({ kind: 'transport', cause: timedOut ? 'timeout' : 'network', message: 'the gateway export request failed' });
      return fail(statusOf(error), withCorrelation(error, correlationId));
    }

    if (upstream.status === 200) {
      const headers = new Headers({ 'content-type': 'application/json', 'cache-control': 'no-store' });
      if (correlationId !== null) headers.set(CORRELATION_HEADER, correlationId);
      return new Response(upstream.body, { status: 200, headers });
    }
    if (upstream.status === 404) {
      await upstream.body?.cancel().catch(() => undefined);
      return fail(404, localError(404, 'disabled', NOT_AVAILABLE_MESSAGE, correlationId));
    }

    const text = await readErrorText(upstream, ERROR_BODY_CAP_BYTES);
    let body: unknown;
    try {
      body = JSON.parse(text);
    } catch {
      body = text;
    }
    const error = mapError({ kind: 'http', status: upstream.status, headers: upstream.headers, body });
    return fail(statusOf(error), withCorrelation(scrub(error, GATEWAY_REJECTED_MESSAGE), correlationId));
  };
}
