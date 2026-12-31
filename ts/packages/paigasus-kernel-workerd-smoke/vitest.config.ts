// SPDX-License-Identifier: Apache-2.0
import { defineConfig } from 'vitest/config';

// No alias here (A13). The bindings are aliased in tests/support/bundle.ts, which builds the Worker.
export default defineConfig({
  test: {
    environment: 'node',
    include: ['tests/**/*.test.ts'],
    // A test builds a bundle and starts workerd.
    testTimeout: 60_000,
    hookTimeout: 60_000,
  },
});
