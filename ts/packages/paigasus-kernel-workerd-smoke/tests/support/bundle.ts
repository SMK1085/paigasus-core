// SPDX-License-Identifier: Apache-2.0
import { fileURLToPath } from 'node:url';
import { build } from 'vite';

export const wasmCrateDir = fileURLToPath(new URL('../../../../../rs/crates/bindings/paigasus-wasm/', import.meta.url));

/** The module name under which the Worker imports the binary. The test gives Miniflare the same name. */
export const WASM_MODULE_NAME = 'paigasus_wasm_bg.wasm';

/** Bundle tests/worker/worker.ts with the given export conditions. The `.wasm` import stays external. */
export async function bundleWorker(conditions: readonly string[]): Promise<{ code: string; moduleIds: string[] }> {
  const result = await build({
    configFile: false,
    logLevel: 'warn',
    root: fileURLToPath(new URL('../../', import.meta.url)),
    resolve: {
      conditions: [...conditions],
      // @paigasus/wasm points at the crate directory, because pnpm does not refresh its installed
      // `file:` copy after a rebuild (SMA-420).
      alias: [
        { find: /^@paigasus\/wasm\/(.*)$/, replacement: `${wasmCrateDir}$1` },
        { find: /^@paigasus\/wasm$/, replacement: `${wasmCrateDir}paigasus_wasm.js` },
      ],
    },
    plugins: [
      {
        name: 'paigasus-external-wasm',
        enforce: 'pre',
        resolveId(id) {
          return id.endsWith('.wasm') ? { id: `./${WASM_MODULE_NAME}`, external: true } : null;
        },
      },
    ],
    build: {
      write: false,
      minify: false,
      target: 'esnext',
      lib: { entry: fileURLToPath(new URL('../worker/worker.ts', import.meta.url)), formats: ['es'], fileName: 'worker' },
    },
  });

  const outputs = Array.isArray(result) ? result : [result];
  const entries = outputs.flatMap((bundle) => ('output' in bundle ? bundle.output : [])).filter((item) => item.type === 'chunk' && item.isEntry);
  const [entry, ...others] = entries;
  if (entry?.type !== 'chunk' || others.length > 0) {
    throw new Error(`expected one entry chunk, got ${entries.length}`);
  }
  return { code: entry.code, moduleIds: entry.moduleIds };
}
