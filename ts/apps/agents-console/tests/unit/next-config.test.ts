// SPDX-License-Identifier: Apache-2.0
//
// next.config.ts. The memory actions have a path and a file content as arguments. `next dev` prints the
// arguments of each Server Action unless `logging.serverFunctions` is false.
import { describe, expect, it } from 'vitest';
import config from '../../next.config';

describe('next.config', () => {
  it('does not log the arguments of a Server Function', () => {
    expect(config.logging).toEqual({ serverFunctions: false });
  });
});
