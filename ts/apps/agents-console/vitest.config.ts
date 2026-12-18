// SPDX-License-Identifier: Apache-2.0
import { fileURLToPath } from 'node:url';
import { defineConfig } from 'vitest/config';

// `lib/*` opens with `import 'server-only'`, which throws under every condition except
// `react-server`, and that condition breaks next/navigation. So `server-only` is ALIASED to an
// empty stub, as in every @paigasus/* package with a server entry.
//
// The condition list is ADDITIVE, not only ['node']. Without `import` and `default`, the
// source-exports `.ts` resolution of the @paigasus/* packages breaks. vitest 5 resolves the
// imports of a node test through `ssr.resolve.conditions`, so both blocks carry the list
// (ts/CLAUDE.md, SMA-502).
const conditions = ['node', 'import', 'default'];

const serverOnlyStub = fileURLToPath(new URL('./tests/support/server-only-stub.ts', import.meta.url));

// The real module throws outside a Next request scope. The double lets a test set the request
// headers and cookies. tests/support/setup.ts resets it before every test.
const nextHeadersDouble = fileURLToPath(new URL('./tests/support/next-headers.ts', import.meta.url));

// vite:oxc loads the NEAREST tsconfig.json for every file it transforms. The tsconfig.json of this
// app extends '@paigasus/next-config/tsconfig-app' through a pnpm symlink, which the resolver of oxc
// cannot follow. The preset also sets `jsx: preserve`, which Node cannot run. `tsconfig: false`
// stops the lookup, and the JSX runtime is stated here (measured in SMA-511). The OxcOptions type of
// Vite omits `tsconfig`, but the plugin passes every key to transformSync, so a non-literal object
// carries it.
const oxc = { tsconfig: false, jsx: { runtime: 'automatic', importSource: 'react' } } as const;

export default defineConfig({
  oxc,
  test: {
    environment: 'node',
    include: ['tests/**/*.test.ts', 'tests/**/*.test.tsx'],
    // Playwright runs the browser tier.
    exclude: ['tests/e2e/**', '**/node_modules/**'],
    setupFiles: ['./tests/support/setup.ts'],
    env: {
      // Without it forbidden() throws E488 (next/dist/client/components/forbidden.js).
      __NEXT_EXPERIMENTAL_AUTH_INTERRUPTS: 'true',
      // The two values that next.config.ts compiles into a real build. getRuntimeConfig() fails
      // closed without them.
      PAIGASUS_COMPILED_ZONE: 'agents',
      PAIGASUS_COMPILED_BASE_PATH: '/agents',
    },
    // A standalone-runtime case starts a real Next standalone server. The default 5 s is not enough.
    testTimeout: 120_000,
    hookTimeout: 120_000,
  },
  resolve: { conditions, alias: { 'server-only': serverOnlyStub, 'next/headers': nextHeadersDouble } },
  ssr: { resolve: { conditions } },
});
