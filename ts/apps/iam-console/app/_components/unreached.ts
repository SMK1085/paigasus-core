// SPDX-License-Identifier: Apache-2.0
//
// The error for a Server Action whose promise rejected: a network drop or a server fault. No answer came
// back, so the console does not know if IAM did the change. A confirm dialog shows it, and stays open.
import type { PaigasusError } from '@paigasus/sdk/errors/types';

export const UNKNOWN_RESULT_TEXT = 'No answer came back from the server, so the result is unknown. Reload the page to see the current state.';

/** The text to show in place of the general text of a `generic` error, or undefined for any other error. */
export function unknownResultMessage(error: PaigasusError | null): string | undefined {
  return error !== null && error.transport.kind === 'transport' && error.message === UNKNOWN_RESULT_TEXT ? UNKNOWN_RESULT_TEXT : undefined;
}

/** A client-built error. It never reached IAM, so it has no correlation id. */
export function unreachedError(message: string = UNKNOWN_RESULT_TEXT): PaigasusError {
  return {
    presentation: 'generic',
    domain: null,
    reason: null,
    rawReason: null,
    rawDomain: null,
    message,
    correlationId: null,
    requestId: null,
    retryable: null,
    metadata: {},
    transport: { kind: 'transport', cause: 'network' },
  };
}
