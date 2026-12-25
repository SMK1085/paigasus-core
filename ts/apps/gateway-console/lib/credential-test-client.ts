// SPDX-License-Identifier: Apache-2.0
//
// The console's client for `POST /v1/model-credentials/test` of the gateway (SMA-1019 spec § 4.2,
// § 5.3). It lives here and not in @paigasus/sdk: only this console calls it. The request holds two
// identifiers and never a key.
//
// NOTHING OF THE ANSWER PASSES THROUGH but these: for a test that ran, the outcome and the generation;
// for one that did not run, the reason code that this build knows and the correlation id. `failed`
// also keeps the presentation and the transport, which the console derives from the HTTP status. The
// message and the param of an error, and `vendor_status`, stop here. This module logs nothing.
import 'server-only';
import { mapError, type PaigasusError, type TransportCause } from '@paigasus/sdk/errors';
import { neverReachedIam } from '@paigasus/console-core';
import { keyTestOutcome, type KeyTestState } from '../app/(console)/models/key-test';

/** The gateway can need 10 s for the vendor and 5 s for the load. The limit covers the head and the body. */
export const CREDENTIAL_TEST_TIMEOUT_MS = 25_000;

export type CredentialTestRequest = {
  readonly baseUrl: string | null;
  readonly bearer: string;
  readonly scopePrn: string;
  readonly credentialId: string;
  readonly correlationId: string | null;
  /** Ends the call early, for example when the browser leaves. */
  readonly signal?: AbortSignal;
  readonly fetch?: typeof fetch;
};

const MESSAGE = 'The key test failed.';

/** Built from named fields: a field that PaigasusError gets later does not pass by itself. */
function failed(error: PaigasusError, correlationId: string | null): Exclude<KeyTestState, null> {
  const safe: PaigasusError = {
    presentation: error.presentation,
    domain: null,
    reason: error.reason,
    rawReason: null,
    rawDomain: null,
    message: MESSAGE,
    correlationId: error.correlationId ?? correlationId,
    requestId: null,
    retryable: null,
    metadata: {},
    transport: error.transport,
  };
  return { ok: false, error: safe };
}

/** An answer that this console cannot read. */
function unreadable(status: number, correlationId: string | null): Exclude<KeyTestState, null> {
  return failed(neverReachedIam({ presentation: 'generic', message: MESSAGE, transport: { kind: 'http', status } }), correlationId);
}

export async function testCredential(request: CredentialTestRequest): Promise<Exclude<KeyTestState, null>> {
  const { baseUrl, correlationId } = request;
  if (baseUrl === null) return failed(neverReachedIam({ presentation: 'degraded', message: MESSAGE, transport: { kind: 'http', status: 502 } }), correlationId);

  const headers: Record<string, string> = { authorization: `Bearer ${request.bearer}`, 'content-type': 'application/json', accept: 'application/json' };
  if (correlationId !== null) headers['paigasus-correlation-id'] = correlationId;

  const timeout = new AbortController();
  const timer = setTimeout(() => timeout.abort(new DOMException('The gateway did not answer in time.', 'TimeoutError')), CREDENTIAL_TEST_TIMEOUT_MS);
  const lost = (): Exclude<KeyTestState, null> => {
    const cause: TransportCause = timeout.signal.aborted ? 'timeout' : 'network';
    return failed(mapError({ kind: 'transport', cause, message: MESSAGE }), correlationId);
  };
  try {
    let response: Response;
    let text: string;
    try {
      response = await (request.fetch ?? fetch)(`${baseUrl.replace(/\/+$/, '')}/v1/model-credentials/test`, {
        method: 'POST',
        headers,
        body: JSON.stringify({ scope_prn: request.scopePrn, credential_id: request.credentialId }),
        // The bearer token never follows a redirect.
        redirect: 'error',
        cache: 'no-store',
        signal: request.signal === undefined ? timeout.signal : AbortSignal.any([request.signal, timeout.signal]),
      });
      text = await response.text();
    } catch {
      return lost();
    }

    let body: unknown;
    try {
      body = JSON.parse(text);
    } catch {
      return unreadable(response.status, response.headers.get('paigasus-correlation-id') ?? correlationId);
    }
    if (!response.ok) return failed(mapError({ kind: 'http', status: response.status, headers: response.headers, body }), correlationId);
    const { outcome, generation } = (typeof body === 'object' && body !== null ? body : {}) as { outcome?: unknown; generation?: unknown };
    if (typeof outcome !== 'string') return unreadable(response.status, correlationId);
    // A generation that is not a safe integer is dropped. The page then cannot hide an old result.
    const tested = typeof generation === 'number' && Number.isSafeInteger(generation) && generation >= 0 ? String(generation) : null;
    return { ok: true, outcome: keyTestOutcome(outcome), generation: tested };
  } finally {
    clearTimeout(timer);
  }
}
