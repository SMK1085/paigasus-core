// SPDX-License-Identifier: Apache-2.0
//
// The shared rule for a write whose answer was lost (SMA-1001).
import { Code, ConnectError } from '@connectrpc/connect';
import { ErrorReason, mapError, type PaigasusError } from '@paigasus/sdk/errors';
import { describe, expect, it } from 'vitest';
import { resultUnknown } from '../../src/result-unknown';

const of = (code: Code): PaigasusError => mapError({ kind: 'grpc', error: new ConnectError('x', code) });

describe('resultUnknown', () => {
  it.each([Code.DeadlineExceeded, Code.Unavailable, Code.Canceled])('is true for a lost answer (%s)', (code) => {
    expect(resultUnknown(of(code))).toBe(true);
  });

  it.each([ErrorReason.INTERNAL, ErrorReason.STORE_UNAVAILABLE])('is true for the reason %s', (reason) => {
    expect(resultUnknown({ ...of(Code.Unavailable), reason })).toBe(true);
  });

  it.each([Code.PermissionDenied, Code.Unauthenticated, Code.Unimplemented])('is false for a refusal that the console can read (%s)', (code) => {
    expect(resultUnknown(of(code))).toBe(false);
  });

  it('is false for another reason of the service', () => {
    expect(resultUnknown({ ...of(Code.FailedPrecondition), reason: ErrorReason.LAST_ADMIN })).toBe(false);
  });
});
