// SPDX-License-Identifier: Apache-2.0
//
// next.config.ts. The add and replace actions of the vendor keys have a clear key as an argument.
// `next dev` prints the arguments of each Server Action unless `logging.serverFunctions` is false.
import { describe, expect, it } from 'vitest';
import config from '../../next.config';

describe('next.config', () => {
  it('does not log the arguments of a Server Function', () => {
    expect(config.logging).toEqual({ serverFunctions: false });
  });
});
