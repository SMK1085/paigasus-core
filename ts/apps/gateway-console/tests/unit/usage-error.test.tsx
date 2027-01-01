// SPDX-License-Identifier: Apache-2.0
//
// The words for a report that failed (SMA-1159). Each typed answer of the gateway gets its own text.
// No text repeats a message of the gateway.
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { Code, ConnectError } from '@connectrpc/connect';
import { usageError } from '@paigasus/console-core/testing';
import { mapError } from '@paigasus/sdk/errors';
import { UsageSectionError } from '../../app/(console)/usage/usage-error';

vi.mock('next/navigation', () => ({ usePathname: () => '/orgs' }));

const gatewayError = (code: Code, reason: string, retryable?: boolean): ConnectError => usageError(code, reason, 'SECRET-TEXT', retryable);

async function text(error: ConnectError): Promise<string> {
  return renderToStaticMarkup(await UsageSectionError({ error: mapError({ kind: 'grpc', error }), title: 'Usage is not available' }));
}

describe('UsageSectionError', () => {
  it.each([
    ['rate-limited', gatewayError(Code.ResourceExhausted, 'rate-limited'), 'Too many usage requests at the same time. Try again in a moment.'],
    ['iam-unavailable', gatewayError(Code.Unavailable, 'iam-unavailable'), 'The permission check did not answer. Try again in a moment.'],
    ['a store that is not available', gatewayError(Code.Unavailable, 'store-unavailable'), 'The gateway or its usage store did not answer. Try again in a moment.'],
    ['a query that took too long', gatewayError(Code.Unavailable, 'store-unavailable', false), 'The usage query took too long. Use a shorter time range.'],
    ['a deadline of the client', new ConnectError('SECRET-TEXT', Code.DeadlineExceeded), 'The usage query did not answer in time. Try again, or use a shorter time range.'],
    ['a cancel', new ConnectError('SECRET-TEXT', Code.Canceled), 'The usage query did not answer in time. Try again, or use a shorter time range.'],
    ['an internal error', gatewayError(Code.Internal, 'internal'), 'The request failed. Try again.'],
  ])('says the text for %s', async (_name, error, expected) => {
    const html = await text(error);
    expect(html).toContain(expected);
    expect(html).not.toContain('SECRET-TEXT');
  });
});
