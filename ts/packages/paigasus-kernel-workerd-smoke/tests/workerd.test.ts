// SPDX-License-Identifier: Apache-2.0
// SMA-432: the `workerd` entry of @paigasus/kernel, on the real workerd binary.
import { readFileSync, readdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { Miniflare } from 'miniflare';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { bundleWorker, wasmCrateDir, WASM_MODULE_NAME } from './support/bundle';
import type { Corpora, ReplayRequest, ReplayResponse } from './worker/protocol';

const WORKERD_CONDITIONS = ['workerd', 'worker', 'browser', 'module', 'import', 'default'];
// The date does not move with a workerd bump. Move it only for a reason.
const COMPATIBILITY_DATE = '2026-10-01';
const vectorsDir = fileURLToPath(new URL('../../../../rs/crates/libs/paigasus-kernel-parity/vectors/', import.meta.url));

function corpus<K extends keyof Corpora>(name: K): Corpora[K] {
  return JSON.parse(readFileSync(`${vectorsDir}${name}.json`, 'utf8')) as Corpora[K];
}

const corpora: Corpora = {
  sum: corpus('sum'),
  uuid7: corpus('uuid7'),
  prn_canonical: corpus('prn_canonical'),
  prn_cedar: corpus('prn_cedar'),
  prn_fields: corpus('prn_fields'),
  prn_parse: corpus('prn_parse'),
};
const names = Object.keys(corpora) as (keyof Corpora)[];
const fullRequest: ReplayRequest = { ...corpora, bad_rand_hex: [{ rand_hex: 'zz', error: 'bad-rand-hex' }] };
const emptyRequest: ReplayRequest = { sum: [], uuid7: [], prn_canonical: [], prn_cedar: [], prn_fields: [], prn_parse: [], bad_rand_hex: [] };

function first<T>(rows: readonly T[]): T {
  const row = rows[0];
  if (row === undefined) throw new Error('the corpus is empty');
  return row;
}

const ORG_PRN = 'prn:pgs:iam:::organization/0190a1e5-0000-7000-8000-000000000000';
const NO_FIELDS = { service: '', region: '', org: '', resource_type: '', resource_id: '' };

const instances: Miniflare[] = [];

async function startWorker(date: string): Promise<Miniflare> {
  const { code } = await bundleWorker(WORKERD_CONDITIONS);
  const worker = new Miniflare({
    port: 0,
    // No `cf.json` download, so no network use and no `.mf` directory.
    cf: false,
    workers: [
      {
        config: {
          name: 'smoke',
          compatibilityDate: date,
          manifest: {
            mainModule: 'worker.js',
            modules: {
              'worker.js': { type: 'esm', contents: code },
              [WASM_MODULE_NAME]: { type: 'wasm', contents: new Uint8Array(readFileSync(`${wasmCrateDir}paigasus_wasm_bg.wasm`)) },
            },
          },
        },
      },
    ],
  });
  instances.push(worker);
  return worker;
}

async function replay(worker: Miniflare, request: ReplayRequest): Promise<ReplayResponse> {
  const response = await worker.dispatchFetch('http://localhost/', { method: 'POST', body: JSON.stringify(request) });
  const text = await response.text();
  expect(response.status, text).toBe(200);
  return JSON.parse(text) as ReplayResponse;
}

afterAll(async () => {
  await Promise.all(instances.map((instance) => instance.dispose()));
});

const WORKERD_ONLY = ['paigasus-kernel/src/workerd.ts', 'paigasus-wasm/workerd-entry.js'];
const DEFAULT_ONLY = ['paigasus-kernel/src/wasm.ts', 'paigasus-wasm/paigasus_wasm.js'];

async function expectModules(conditions: readonly string[], present: string[], absent: string[]): Promise<void> {
  const { moduleIds } = await bundleWorker(conditions);
  const has = (suffix: string): boolean => moduleIds.some((id) => id.endsWith(suffix));
  expect(present.filter((suffix) => !has(suffix))).toEqual([]);
  expect(absent.filter(has)).toEqual([]);
}

describe('the bundle', () => {
  it('bundles the workerd entry', async () => {
    await expectModules(WORKERD_CONDITIONS, WORKERD_ONLY, DEFAULT_ONLY);
  });

  it('keeps the default entry without the condition', async () => {
    const withoutWorkerd = WORKERD_CONDITIONS.filter((condition) => condition !== 'workerd');
    await expectModules(withoutWorkerd, DEFAULT_ONLY, WORKERD_ONLY);
  });
});

describe('the corpora', () => {
  it('knows every corpus', () => {
    expect(readdirSync(vectorsDir).sort()).toEqual(names.map((name) => `${name}.json`).sort());
    for (const name of names) expect(corpora[name].length, name).toBeGreaterThan(0);
  });
});

describe('on workerd', () => {
  let worker: Miniflare;
  beforeAll(async () => {
    worker = await startWorker(COMPATIBILITY_DATE);
  });

  it.each(['2024-01-01', COMPATIBILITY_DATE])('replays every corpus on workerd (%s)', async (date) => {
    const response = await replay(date === COMPATIBILITY_DATE ? worker : await startWorker(date), fullRequest);
    expect(response.mismatches).toEqual([]);
    for (const name of names) expect(response.checked[name], name).toBe(corpora[name].length);
    expect(response.checked.bad_rand_hex).toBe(1);
    expect(response.mint).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
  });

  // One wrong row for each comparison of the Worker. A branch that compares nothing loses its label.
  it('reports each wrong row', async () => {
    const response = await replay(worker, {
      sum: [{ a: 1, b: 1, expected: 3 }],
      uuid7: [{ ...first(corpora.uuid7), expected_uuid: 'x' }],
      prn_canonical: [
        { input: ORG_PRN, error_kind: '', canonical: 'x' },
        { input: 'nonsense', error_kind: 'x', canonical: null },
      ],
      prn_cedar: [{ prn: ORG_PRN, entity_type: 'x', entity_id: 'x' }],
      prn_fields: [{ ...first(corpora.prn_fields), service: 'gateway' }],
      prn_parse: [
        { ...first(corpora.prn_parse), service: 'x' },
        { input: 'nonsense', error_kind: 'x', ...NO_FIELDS },
        // One wrong field per row. prn_fields.parse uses the same five-field comparison.
        { ...first(corpora.prn_parse), region: 'x' },
        { ...first(corpora.prn_parse), org: 'x' },
        { ...first(corpora.prn_parse), resource_type: 'x' },
        { ...first(corpora.prn_parse), resource_id: 'x' },
      ],
      bad_rand_hex: [{ rand_hex: 'zz', error: 'x' }],
    });
    expect(response.mismatches).toEqual([
      'sum#0',
      'uuid7#0',
      'prn_canonical.canonicalize#0',
      'prn_canonical.parse#1',
      'prn_canonical.error#1',
      'prn_cedar.type#0',
      'prn_cedar.id#0',
      'prn_fields.parse#0',
      'prn_fields.build#0',
      'prn_parse.ok#0',
      'prn_parse.error#1',
      'prn_parse.ok#2',
      'prn_parse.ok#3',
      'prn_parse.ok#4',
      'prn_parse.ok#5',
      'bad_rand_hex#0',
    ]);
  });

  it('survives memory growth, non-ASCII input and earlier errors', async () => {
    const hostile = await replay(worker, {
      ...emptyRequest,
      prn_parse: [
        // 2 MiB makes the wasm memory grow.
        { input: 'x'.repeat(2 * 1024 * 1024), error_kind: '', ...NO_FIELDS },
        { input: 'prn:pgs:iam:::user/ü€😀', error_kind: '', ...NO_FIELDS },
      ],
    });
    // The Worker compared both rows and did not crash.
    expect(hostile.mismatches).toEqual(['prn_parse.ok#0', 'prn_parse.ok#1']);

    const after = await replay(worker, fullRequest);
    expect(after.mismatches).toEqual([]);
  });
});
