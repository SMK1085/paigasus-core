// SPDX-License-Identifier: Apache-2.0
import { fileURLToPath } from 'node:url';
import { defineConfig, type Plugin } from 'vitest/config';
import wasm from 'vite-plugin-wasm';

// Resolve each binding to a fresh build artifact (NOT pnpm's frozen `file:` store copy, which a
// rebuild doesn't refresh — SMA-420 store-copy staleness). The napi .node is aliased to the crate
// dir (where `napi build` rewrites it). The wasm glue is aliased to the test task's OWN scratch
// out-dir (`.wasmpack-test-out`): the `paigasus-kernel-ts:test` Moon task builds wasm there rather
// than copying into the crate dir, so it doesn't race the concurrent `build` task's crate-dir copy
// (SMA-427 CI). See ts/packages/paigasus-kernel/moon.yml.
const nodeBindingDir = fileURLToPath(new URL('../../../rs/crates/bindings/paigasus-node-bindings/index.js', import.meta.url));
const wasmBindingDir = fileURLToPath(new URL('../../../rs/crates/bindings/paigasus-wasm/.wasmpack-test-out/paigasus_wasm.js', import.meta.url));

// The browser project resolves @paigasus/kernel through the package's own exports map, which since
// SMA-634 points `.` at the wasm binding under every condition (since SMA-432, `workerd` selects
// src/workerd.ts and every other condition selects src/wasm.ts) — so no alias is needed for the
// kernel itself. @paigasus/wasm under it is still aliased to this task's fresh scratch glue, because pnpm
// does not refresh its `file:` copy after a rebuild (SMA-420, SMA-427 M4).
//
// The additive condition list stays: dropping module/import/default breaks source-exports `.ts`
// resolution for every @paigasus/* package (SMA-427 M4, CLAUDE.md).

export default defineConfig({
  test: {
    projects: [
      {
        // node/napi path (unchanged behavior): default conditions, .node external, crate-dir alias.
        test: {
          name: 'node',
          environment: 'node',
          include: [
            'tests/sum.test.ts',
            'tests/uuid7.test.ts',
            'tests/prn-canonical.test.ts',
            'tests/prn-fields.test.ts',
            'tests/cedar.test.ts',
            'tests/prn-parse-adapter.test.ts',
            'tests/prn-parse.test.ts',
            'tests/committed-wasm.test.ts',
            'tests/committed-napi-glue.test.ts',
            'tests/optimize-wasm.test.ts',
            'tests/removed-accessors.test.ts',
            'tests/workerd-entry-exports.test.ts',
          ],
          server: { deps: { external: [/\.node$/] } },
        },
        resolve: { alias: { '@paigasus/node-bindings': nodeBindingDir } },
      },
      {
        // browser/wasm path: `browser` + the additive module-resolution defaults (NOT a bare
        // ['browser'] — that drops module/import and breaks source-exports `.ts` resolution —
        // SMA-427 M4), vite-plugin-wasm to instantiate the bundler-target `.wasm`, and the
        // @paigasus/wasm crate-dir alias for fresh glue. @paigasus/kernel itself needs no alias
        // here since SMA-634 — see the package-level comment above.
        //
        // vite-plugin-top-level-await is intentionally NOT used: the plan paired it with
        // vite-plugin-wasm, but (a) the `--target bundler` glue is synchronous — `import * as wasm`
        // + a sync `__wbindgen_start()`, NO top-level await — so it is unnecessary here, and (b)
        // vite-plugin-top-level-await@1.6.0 hard-`require("rollup")`s at load, while vitest 4.1.9
        // pulls Vite 8 (rolldown, no classic `rollup`), so importing it crashes config load
        // (`Cannot find module 'rollup'`). vite-plugin-wasm alone instantiates the glue and both
        // round-trip tests pass. If a future kernel fn forces async wasm init, revisit with a
        // rolldown-compatible TLA shim (SMA-427).
        // vite-plugin-wasm's factory is typed `() => any`; cast to vite's `Plugin` (re-exported by
        // vitest/config — `vite` itself isn't a direct dep here) so the typed-ESLint
        // no-unsafe-assignment rule passes without a disable.
        plugins: [wasm() as Plugin],
        test: {
          name: 'browser',
          environment: 'node',
          include: [
            'tests/sum.wasm.test.ts',
            'tests/uuid7.wasm.test.ts',
            'tests/prn-canonical.wasm.test.ts',
            'tests/prn-fields.wasm.test.ts',
            'tests/cedar.wasm.test.ts',
            'tests/prn-parse.wasm.test.ts',
          ],
        },
        resolve: {
          conditions: ['browser', 'module', 'import', 'default'],
          alias: { '@paigasus/wasm': wasmBindingDir },
        },
      },
    ],
  },
});
