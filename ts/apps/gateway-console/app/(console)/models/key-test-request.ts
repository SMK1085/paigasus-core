// SPDX-License-Identifier: Apache-2.0
//
// The browser's call to the key test route (SMA-1019 spec § 5.3). CLIENT-SAFE. It does not trust the
// JSON of the answer: it builds each result again from checked values, and each other shape is "the
// test did not run". It never rejects.
import type { ErrorReason, PaigasusError, Presentation } from '@paigasus/sdk/errors/types';
import { PRESENTATION_COPY } from '../../_components/error-copy';
import { keyTestOutcome, type KeyTestState } from './key-test';

/** The route under the zone's basePath: a browser fetch does not add the basePath. */
export const KEY_TEST_PATH = '/gateway/api/model-credential-test';

/** A little over the 25 s of the server, so that a lost connection does not leave a test running. */
export const KEY_TEST_REQUEST_TIMEOUT_MS = 30_000;

type Answer = Exclude<KeyTestState, null>;

function failed(presentation: Presentation, reason: ErrorReason | null = null, correlationId: string | null = null): Answer {
  return {
    ok: false,
    error: {
      presentation,
      domain: null,
      reason,
      rawReason: null,
      rawDomain: null,
      message: 'The key test failed.',
      correlationId,
      requestId: null,
      retryable: null,
      metadata: {},
      transport: { kind: 'transport', cause: 'network' },
    },
  };
}

const isRecord = (value: unknown): value is Record<string, unknown> => typeof value === 'object' && value !== null;

function answerOf(body: unknown): Answer {
  if (!isRecord(body)) return failed('generic');
  if (body['ok'] === true && typeof body['outcome'] === 'string') {
    const generation = body['generation'];
    return { ok: true, outcome: keyTestOutcome(body['outcome']), generation: typeof generation === 'string' && /^\d+$/.test(generation) ? generation : null };
  }
  const error = body['ok'] === false ? body['error'] : undefined;
  if (!isRecord(error)) return failed('generic');
  const { presentation, reason, correlationId } = error as Partial<PaigasusError>;
  return failed(
    typeof presentation === 'string' && Object.hasOwn(PRESENTATION_COPY, presentation) ? presentation : 'generic',
    typeof reason === 'number' ? reason : null,
    typeof correlationId === 'string' ? correlationId : null,
  );
}

export async function requestKeyTest(input: { readonly scopePrn: string; readonly keyId: string }, signal: AbortSignal): Promise<Answer> {
  const limit = new AbortController();
  const timer = setTimeout(() => limit.abort(), KEY_TEST_REQUEST_TIMEOUT_MS);
  try {
    const response = await fetch(KEY_TEST_PATH, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ scopePrn: input.scopePrn, keyId: input.keyId }),
      signal: AbortSignal.any([signal, limit.signal]),
    });
    // The route answers 401 only when the session ended. A refusal of the gateway is in a 200 body.
    if (response.status === 401) return failed('relogin', null, response.headers.get('paigasus-correlation-id'));
    if (!response.ok) return failed('generic', null, response.headers.get('paigasus-correlation-id'));
    return answerOf(await response.json());
  } catch {
    return failed('generic');
  } finally {
    clearTimeout(timer);
  }
}
