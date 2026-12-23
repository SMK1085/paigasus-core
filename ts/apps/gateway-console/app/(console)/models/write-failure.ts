// SPDX-License-Identifier: Apache-2.0
//
// The failure that a command of the Models tab returns (SMA-1019 spec § 5.3). The key commands and
// the model commands share it. Each error that leaves a command goes through `failed`, which drops
// the message of the error and each metadata entry but `field` and `models`: an answer that repeats
// the request cannot reach the browser.
import 'server-only';
import { neverReachedIam, resultUnknown } from '@paigasus/console-core';
import type { ErrorReason, PaigasusError } from '@paigasus/sdk/errors/types';
import type { WriteFailure } from './view';

export function failed(error: PaigasusError, unknownResult = false): WriteFailure {
  const { field, models } = error.metadata;
  const safe: PaigasusError = {
    ...error,
    message: 'The request failed.',
    metadata: { ...(field !== undefined && { field }), ...(models !== undefined && { models }) },
  };
  return unknownResult ? { ok: false, error: safe, unknownResult: true } : { ok: false, error: safe };
}

/** The failure of a WRITE: the answer can be lost after IAM did the change. */
export const writeFailed = (error: PaigasusError): WriteFailure => failed(error, resultUnknown(error));

/** An answer that the console itself gives, with the reason that IAM would give. It made no write. */
export function refused(reason: ErrorReason, presentation: PaigasusError['presentation'], metadata: Record<string, string> = {}): WriteFailure {
  const error = neverReachedIam({ presentation, message: 'The request failed.', transport: { kind: 'http', status: 409 } });
  return { ok: false, error: { ...error, reason, metadata } };
}
