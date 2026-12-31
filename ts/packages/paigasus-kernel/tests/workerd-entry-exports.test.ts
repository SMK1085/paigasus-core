// SPDX-License-Identifier: Apache-2.0
// SMA-432: static guard for the hand-written `workerd-entry.js` of @paigasus/wasm. `tsc` cannot see
// a wrong export list, because `workerd-entry.d.ts` re-exports the generated declarations. A missing
// `__wbindgen_start()` call changes no value at runtime (SMA-432 spec §4), so only this test holds it.
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

function stripComments(source: string): string {
  return source.replace(/\/\*[\s\S]*?\*\/|\/\/.*$/gm, '');
}

function exportedNames(source: string): string[] {
  const lists = [...source.matchAll(/export\s*\{([^}]*)\}\s*from\s*(['"])\.\/paigasus_wasm_bg\.js\2/g)];
  const [list, ...rest] = lists;
  if (list?.[1] === undefined || rest.length > 0) {
    throw new Error(`expected exactly one export list from paigasus_wasm_bg.js, found ${String(lists.length)}`);
  }
  return list[1]
    .split(',')
    .map((name) => name.trim())
    .filter((name) => name !== '')
    .sort();
}

function crateSource(file: string): string {
  return stripComments(readFileSync(new URL(`../../../../rs/crates/bindings/paigasus-wasm/${file}`, import.meta.url), 'utf8'));
}

describe('workerd-entry.js', () => {
  const entry = crateSource('workerd-entry.js');
  const generated = crateSource('paigasus_wasm.js');

  it('exports exactly the generated names', () => {
    expect(exportedNames(entry)).toEqual(exportedNames(generated));
    expect(exportedNames(entry).length).toBeGreaterThan(0);
  });

  it('initializes the glue one time, in order', () => {
    const calls = [...entry.matchAll(/(__wbg_set_wasm|__wbindgen_start)\s*\(/g)].map((m) => m[1]);
    expect(calls).toEqual(['__wbg_set_wasm', '__wbindgen_start']);
  });

  it('does not count a call inside a comment', () => {
    expect(stripComments('// a.__wbindgen_start();\n/* b.__wbg_set_wasm(x) */')).not.toMatch(/__wb/);
  });
});
