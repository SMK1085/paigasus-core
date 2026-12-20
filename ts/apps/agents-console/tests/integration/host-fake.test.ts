// SPDX-License-Identifier: Apache-2.0
//
// The fake host of the tests behaves as the real host in the points that the tests rely on.
import { Code, ConnectError } from '@connectrpc/connect';
import { describe, expect, it } from 'vitest';
import { pageOf } from './host-fake';

describe('pageOf', () => {
  const rows = Array.from({ length: 150 }, (_, i) => i);

  it('refuses a page size over 100 with invalid-pagination, and does not cap it', () => {
    let thrown: unknown;
    try {
      pageOf(rows, 'x', [], { pageSize: 101, pageToken: '' });
    } catch (error) {
      thrown = error;
    }
    expect(thrown).toBeInstanceOf(ConnectError);
    expect((thrown as ConnectError).code).toBe(Code.InvalidArgument);
  });

  it('gives 100 rows for a page size of 100, and 50 for no page size', () => {
    expect(pageOf(rows, 'x', [], { pageSize: 100, pageToken: '' }).items).toHaveLength(100);
    expect(pageOf(rows, 'x', [], { pageSize: 0, pageToken: '' }).items).toHaveLength(50);
  });
});
