// SPDX-License-Identifier: Apache-2.0
//
// SMA-742 spec § 7. SMA-742 removed the six single-field PRN accessors. `prnParse` is the one PRN
// read path. This test proves that no consumer can import any of the six, through both kernel
// entries and through both raw binding packages. It asks the TypeScript language service, as an
// editor does, so it proves what a caller sees, not what a file contains. A second test proves
// that the napi binary itself exports none of the six at run time.
//
// The probe files exist only in the language-service host. They sit INSIDE this package, so
// package self-reference (`name` + `exports`) resolves `@paigasus/kernel`: ts/node_modules has no
// copy of this package. The two raw binding packages resolve through this package's
// node_modules. The compiler options are written here, not read from a tsconfig, so this test
// needs no tsconfig in the Moon task inputs.
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import * as napi from '@paigasus/node-bindings';
import ts from 'typescript';
import { describe, expect, it } from 'vitest';

const KERNEL_ROOT = fileURLToPath(new URL('..', import.meta.url));
const REMOVED = ['prnErrorKind', 'prnService', 'prnRegion', 'prnOrg', 'prnResourceType', 'prnResourceId'] as const;
/** TypeScript diagnostic 2305: "Module '{0}' has no exported member '{1}'." */
const NO_EXPORTED_MEMBER = 2305;
/** TypeScript diagnostic 2307: "Cannot find module '{0}' or its corresponding type declarations." */
const MODULE_NOT_FOUND = 2307;
/** A cold language service can go past vitest's 5 s default in CI (SMA-725 spec § 6.1). */
const TIMEOUT = 30_000;

const MODULES = [
  { specifier: '@paigasus/kernel', present: 'prnParse', probe: 'tests/__probe_kernel_wasm__.ts' },
  { specifier: '@paigasus/kernel/napi', present: 'prnParse', probe: 'tests/__probe_kernel_napi__.ts' },
  { specifier: '@paigasus/node-bindings', present: 'prnParseFields', probe: 'tests/__probe_raw_napi__.ts' },
  { specifier: '@paigasus/wasm', present: 'prnParseFields', probe: 'tests/__probe_raw_wasm__.ts' },
] as const;

const OPTIONS: ts.CompilerOptions = {
  module: ts.ModuleKind.ESNext,
  moduleResolution: ts.ModuleResolutionKind.Bundler,
  target: ts.ScriptTarget.ES2022,
  strict: true,
  noEmit: true,
  skipLibCheck: true,
};

/** Import statements only: one per removed name, then the present name. */
function probeSource(specifier: string, present: string): string {
  return [...REMOVED, present].map((name) => `import { ${name} } from '${specifier}';`).join('\n') + '\n';
}

const files = new Map<string, string>(MODULES.map((m) => [path.join(KERNEL_ROOT, m.probe), probeSource(m.specifier, m.present)]));

const host: ts.LanguageServiceHost = {
  getScriptFileNames: () => [...files.keys()],
  getScriptVersion: () => '1',
  getScriptSnapshot: (fileName) => {
    const text = files.get(fileName) ?? ts.sys.readFile(fileName);
    return text === undefined ? undefined : ts.ScriptSnapshot.fromString(text);
  },
  getCurrentDirectory: () => KERNEL_ROOT,
  getCompilationSettings: () => OPTIONS,
  getDefaultLibFileName: (options) => ts.getDefaultLibFilePath(options),
  fileExists: (fileName) => files.has(fileName) || ts.sys.fileExists(fileName),
  readFile: (fileName) => files.get(fileName) ?? ts.sys.readFile(fileName),
  readDirectory: (...args) => ts.sys.readDirectory(...args),
  directoryExists: (dir) => ts.sys.directoryExists(dir),
  getDirectories: (dir) => ts.sys.getDirectories(dir),
  realpath: (p) => (ts.sys.realpath ? ts.sys.realpath(p) : p),
};

const service = ts.createLanguageService(host, ts.createDocumentRegistry());

describe.each(MODULES)('the removed accessors through $specifier', ({ probe, present }) => {
  const probePath = path.join(KERNEL_ROOT, probe);
  const probeText = files.get(probePath) ?? '';

  it(
    'rejects each removed name with exactly one TS2305 at its specifier, and resolves the present name',
    () => {
      const diagnostics = service.getSemanticDiagnostics(probePath);
      const shown = diagnostics.map((d) => `${d.code}@${d.start}: ${ts.flattenDiagnosticMessageText(d.messageText, '\n')}`);
      const starts = diagnostics
        .filter((d) => d.code === NO_EXPORTED_MEMBER)
        .map((d) => d.start)
        .sort((a, b) => (a ?? 0) - (b ?? 0));
      const expected = REMOVED.map((name) => probeText.indexOf(`{ ${name} }`) + 2).sort((a, b) => a - b);
      expect(starts, shown.join('\n')).toEqual(expected);
      const presentStart = probeText.indexOf(`{ ${present} }`) + 2;
      expect(
        diagnostics.filter((d) => d.start === presentStart).map((d) => d.code),
        shown.join('\n'),
      ).toEqual([]);
      expect(
        diagnostics.filter((d) => d.code === MODULE_NOT_FOUND).map((d) => d.code),
        shown.join('\n'),
      ).toEqual([]);
    },
    TIMEOUT,
  );
});

describe('the napi binary', () => {
  it('the napi binary exports none of the six, as a named export or on default', () => {
    for (const name of REMOVED) {
      expect(Object.keys(napi), name).not.toContain(name);
      expect(Object.keys((napi as { default?: object }).default ?? {}), name).not.toContain(name);
    }
    expect(typeof napi.prnParseFields).toBe('function');
  });
});
