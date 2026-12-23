// SPDX-License-Identifier: Apache-2.0
//
// POST /gateway/api/model-credential-test as a FACTORY (SMA-1019 spec § 5.3), like
// lib/decision-trace-route.ts: app/api/model-credential-test/route.ts only connects the real
// dependencies. It is a route and not a Server Action: Next runs the actions of a tab one at a time,
// so a test of 25 s would hold back each save.
//
// Order: Origin (403), media type (415), session (401), body (413 / 400), then the gateway call.
// The answer of a call is a KeyTestState: the browser gets no token, no URL and no text of the
// gateway or the vendor.
import 'server-only';
import { ErrorReason, type PaigasusError } from '@paigasus/sdk/errors';
import { sessionExpired } from '@paigasus/console-core';
import { testKeyInput } from '../app/(console)/models/key-commands';
import type { testCredential } from './credential-test-client';
import { CORRELATION_HEADER, errorResponse, localError, mediaTypeOf, originOf, readBounded } from './route-checks';

const BODY_CAP_BYTES = 4_096;

export type CredentialTestRouteDeps = {
  readonly publicOrigin: () => Promise<string>;
  readonly session: () => Promise<{ readonly accessToken: string } | null>;
  readonly gatewayBaseUrl: () => string | null;
  readonly correlationId: () => Promise<string | null>;
  readonly test: typeof testCredential;
};

export function createCredentialTestRoute(deps: CredentialTestRouteDeps): (request: Request) => Promise<Response> {
  return async function credentialTestRoute(request: Request): Promise<Response> {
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
    const parsed = testKeyInput.safeParse(json);
    if (!parsed.success) {
      return fail(400, localError(400, 'invalid-input', 'The key test request has the wrong shape.', correlationId, ErrorReason.INVALID_REQUEST_SCHEMA, 'invalid-request-schema'));
    }

    // The signal of the request ends the call to the gateway when the browser leaves.
    const state = await deps.test({
      baseUrl: deps.gatewayBaseUrl(),
      bearer: session.accessToken,
      scopePrn: parsed.data.scopePrn,
      credentialId: parsed.data.keyId,
      correlationId,
      signal: request.signal,
    });
    const headers = new Headers({ 'cache-control': 'no-store' });
    if (correlationId !== null) headers.set(CORRELATION_HEADER, correlationId);
    return Response.json(state, { headers });
  };
}
