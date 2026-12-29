// SPDX-License-Identifier: Apache-2.0
//
// The refresh rule of the Tools panel (SMA-917, SMA-1111).
import { Code, ConnectError } from '@connectrpc/connect';
import { mapError, type PaigasusError } from '@paigasus/sdk/errors';
import { describe, expect, it } from 'vitest';
import { refreshesAfterToolGrant } from '../../src/tool-grant-refresh';

const of = (code: Code): PaigasusError => mapError({ kind: 'grpc', error: new ConnectError('x', code) });

describe('refreshesAfterToolGrant', () => {
  it('is true after a success', () => {
    expect(refreshesAfterToolGrant({ ok: true })).toBe(true);
  });

  it.each([Code.PermissionDenied, Code.Aborted, Code.Unavailable])('is true after an IAM answer (%s)', (code) => {
    expect(refreshesAfterToolGrant({ ok: false, error: of(code) })).toBe(true);
  });

  it('is false for relogin', () => {
    const error = of(Code.Unauthenticated);
    expect(error.presentation).toBe('relogin');
    expect(refreshesAfterToolGrant({ ok: false, error })).toBe(false);
  });
});
