// SPDX-License-Identifier: Apache-2.0
//
// Why the console gave no answer stream for a call (SMA-1069). CLIENT-SAFE: the server route writes it,
// and the call page reads it. It is the WHOLE body of an error answer. It holds no text and no code that
// this file does not list, so nothing of a gateway answer gets to the browser through it.
import type { Presentation } from '@paigasus/sdk/errors/types';

export const CALL_FAILURE_CODES = [
  'wrong-origin',
  'content-type',
  'session-ended',
  'too-large',
  'invalid-request',
  'no-gateway',
  'agent-not-found',
  'forbidden',
  'agents-off',
  'input-refused',
  'registry-unavailable',
  'credential-refused',
  'credential-unavailable',
  'agent-unavailable',
  'rate-limited',
  'timeout',
  'gateway-unreachable',
  'no-stream',
  /** The browser got no answer of the console, or a proxy answered in its place. The page makes this code itself. */
  'lost',
  /** No own text: the page uses the words of the presentation. */
  'other',
] as const;
export type CallFailureCode = (typeof CALL_FAILURE_CODES)[number];
/** The agent can have the message although the call failed. For each other code, the call ended before the agent took it. */
export const MAY_HAVE_MESSAGE: ReadonlySet<CallFailureCode> = new Set<CallFailureCode>(['agent-unavailable', 'timeout', 'gateway-unreachable', 'no-stream', 'lost']);
export type CallFailure = { readonly code: CallFailureCode; readonly presentation: Presentation; readonly correlationId: string | null };

const PRESENTATIONS: Readonly<Record<Presentation, true>> = {
  relogin: true,
  forbidden: true,
  'not-found': true,
  degraded: true,
  'rate-limited': true,
  'quota-exhausted': true,
  'invalid-input': true,
  conflict: true,
  disabled: true,
  generic: true,
};

/**
 * The failure in an answer that is no stream. The console always sends a code of the list. An answer with no
 * such code is of something else, for example of a proxy that lost the console. The agent can then have the
 * message, so the failure is `lost`. For a 4xx the request did not get through, so it is `other`.
 */
export function readCallFailure(body: unknown, correlationId: string | null, status: number): CallFailure {
  const error = (typeof body === 'object' && body !== null ? (body as { error?: unknown }).error : null) ?? {};
  const { code, presentation, correlationId: id } = error as { code?: unknown; presentation?: unknown; correlationId?: unknown };
  const known = CALL_FAILURE_CODES.find((item) => item === code);
  return {
    code: known ?? (status >= 400 && status < 500 ? 'other' : 'lost'),
    presentation: typeof presentation === 'string' && Object.hasOwn(PRESENTATIONS, presentation) ? (presentation as Presentation) : 'generic',
    correlationId: typeof id === 'string' ? id : correlationId,
  };
}
