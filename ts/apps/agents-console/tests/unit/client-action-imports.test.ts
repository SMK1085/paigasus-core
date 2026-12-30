// SPDX-License-Identifier: Apache-2.0
//
// No client module imports a Server Action (SMA-976). Next salts each action id with an encryption key
// that is random for each build. An action that a client module imports puts its id into a browser
// chunk, so each build gets other chunk names. The staged-tree parity check of the images workflow
// compares two builds and then fails (docs/ops/RUNBOOK-containers.md section 6).
//
// The rule: a server component imports the action and passes it to the client component as a prop.
// The id then goes into the RSC answer of each request, not into a static chunk. A clause-level `import type` of
// an actions module is safe: TypeScript removes it.
//
// Test 1 reads the sources. Test 2 reads the build that the Moon `test` task makes first.
import { existsSync, readFileSync, readdirSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import ts from 'typescript';
import { describe, expect, it } from 'vitest';

const APP_ROOT = fileURLToPath(new URL('../..', import.meta.url));
const SOURCE_DIRS = ['app', 'lib'];
const EXTENSIONS = ['.ts', '.tsx'];

function sourceFiles(dir: string): string[] {
  const found: string[] = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) found.push(...sourceFiles(full));
    else if (EXTENSIONS.includes(path.extname(entry.name)) && !entry.name.endsWith('.d.ts')) found.push(full);
  }
  return found;
}

type Module = { readonly client: boolean; readonly server: boolean; readonly valueImports: readonly string[] };

/** Resolves a relative specifier to a source file, or null for a package or a missing file. */
function resolve(from: string, specifier: string): string | null {
  if (!specifier.startsWith('.')) return null;
  const base = path.resolve(path.dirname(from), specifier);
  for (const candidate of [base, ...EXTENSIONS.map((ext) => base + ext), ...EXTENSIONS.map((ext) => path.join(base, `index${ext}`))]) {
    if (existsSync(candidate) && EXTENSIONS.includes(path.extname(candidate))) return candidate;
  }
  return null;
}

/** The directive and the imports and re-exports that are not type-only. */
export function readModule(file: string, text: string): Module {
  const source = ts.createSourceFile(file, text, ts.ScriptTarget.Latest, true, file.endsWith('.tsx') ? ts.ScriptKind.TSX : ts.ScriptKind.TS);
  const first = source.statements[0];
  const directive = first !== undefined && ts.isExpressionStatement(first) && ts.isStringLiteral(first.expression) ? first.expression.text : null;
  const client = directive === 'use client';
  const server = directive === 'use server';
  const valueImports: string[] = [];
  for (const statement of source.statements) {
    if (ts.isImportDeclaration(statement) && ts.isStringLiteral(statement.moduleSpecifier)) {
      const clause = statement.importClause;
      // Only a clause-level `import type` is erased. Under verbatimModuleSyntax `import { type A }` stays
      // as `import {}`, so the module still loads in the client graph.
      const typeOnly = clause !== undefined && clause.isTypeOnly;
      if (!typeOnly) valueImports.push(statement.moduleSpecifier.text);
    } else if (ts.isExportDeclaration(statement) && statement.moduleSpecifier !== undefined && ts.isStringLiteral(statement.moduleSpecifier) && !statement.isTypeOnly) {
      valueImports.push(statement.moduleSpecifier.text);
    }
  }
  return { client, server, valueImports };
}

/** Every source module of the app, read from `SOURCE_DIRS`. */
export function appModules(): Map<string, Module> {
  const modules = new Map<string, Module>();
  for (const dir of SOURCE_DIRS) for (const file of sourceFiles(path.join(APP_ROOT, dir))) modules.set(file, readModule(file, readFileSync(file, 'utf8')));
  return modules;
}

/** `starts`, and each module of `modules` that they reach through value imports. */
export function reachedModules(modules: ReadonlyMap<string, Module>, starts: readonly string[], resolveImport: (from: string, specifier: string) => string | null): Set<string> {
  const reached = new Set<string>();
  const queue = [...starts];
  while (queue.length > 0) {
    const file = queue.pop() as string;
    if (reached.has(file)) continue;
    reached.add(file);
    for (const specifier of modules.get(file)?.valueImports ?? []) {
      const target = resolveImport(file, specifier);
      if (target !== null && modules.has(target)) queue.push(target);
    }
  }
  return reached;
}

/** Each module that a client module reaches through value imports, with an action import it makes. */
export function clientActionImports(modules: ReadonlyMap<string, Module>, resolveImport: (from: string, specifier: string) => string | null): string[] {
  const clients = [...modules].filter(([, module]) => module.client).map(([file]) => file);
  const reached = reachedModules(modules, clients, resolveImport);
  const findings: string[] = [];
  for (const file of [...reached].sort()) {
    for (const specifier of modules.get(file)?.valueImports ?? []) {
      const target = resolveImport(file, specifier);
      if (target !== null && modules.get(target)?.server === true) findings.push(`${path.relative(APP_ROOT, file)} imports ${specifier}`);
    }
  }
  return findings;
}

function chunkFiles(dir: string): string[] {
  const found: string[] = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) found.push(...chunkFiles(full));
    else if (entry.name.endsWith('.js')) found.push(full);
  }
  return found;
}

/** The ids of the Server Actions of a build, from its server reference manifest. */
function actionIds(manifestFile: string): string[] {
  const manifest = JSON.parse(readFileSync(manifestFile, 'utf8')) as { node?: Record<string, unknown>; edge?: Record<string, unknown> };
  return [...Object.keys(manifest.node ?? {}), ...Object.keys(manifest.edge ?? {})];
}

/** The chunks whose text holds one of the ids. It does not depend on how the minifier writes the call. */
export function chunksWithIds(chunks: ReadonlyMap<string, string>, ids: readonly string[]): string[] {
  return [...chunks].filter(([, text]) => ids.some((id) => text.includes(id))).map(([name]) => name);
}

describe('client modules and Server Actions (SMA-976)', () => {
  it('no module that a client module reaches imports an actions module as a value', () => {
    expect(clientActionImports(appModules(), resolve)).toEqual([]);
  });

  it.each(['time.tsx', 'run-parts.tsx', 'external-agent-state.tsx'])('the shared part %s is a plain module, and it reaches no action and no server-only module', (name) => {
    const modules = appModules();
    const file = path.join(APP_ROOT, 'app/_components', name);
    expect(modules.get(file)?.client).toBe(false);
    const reached = [...reachedModules(modules, [file], resolve)].map((entry) => modules.get(entry));
    expect(reached.some((module) => module?.server === true)).toBe(false);
    expect(reached.some((module) => module?.valueImports.includes('server-only') === true)).toBe(false);
  });

  it.each(['agent', 'external-agent', 'inbox', 'attention', 'run', 'event'])('the definition of the %s table is a client module, and it reaches no action and no server-only module', (name) => {
    const modules = appModules();
    const file = path.join(APP_ROOT, 'app/_components', `${name}-table-definition.tsx`);
    expect(modules.get(file)?.client).toBe(true);
    const reached = [...reachedModules(modules, [file], resolve)].map((entry) => modules.get(entry));
    expect(reached.some((module) => module?.server === true)).toBe(false);
    expect(reached.some((module) => module?.valueImports.includes('server-only') === true)).toBe(false);
  });

  it('no chunk of the build holds the id of a Server Action', () => {
    const next = path.join(APP_ROOT, '.next');
    const chunks = path.join(next, 'static', 'chunks');
    const manifest = path.join(next, 'server', 'server-reference-manifest.json');
    expect(existsSync(chunks) && existsSync(manifest), `no build at ${next}: run 'moon run agents-console-ts:build' first`).toBe(true);
    const ids = actionIds(manifest);
    // The app has actions. An empty list would make the check below pass for nothing.
    expect(ids.length).toBeGreaterThan(0);
    const texts = new Map(chunkFiles(chunks).map((file) => [path.relative(chunks, file), readFileSync(file, 'utf8')]));
    expect(chunksWithIds(texts, ids)).toEqual([]);
  });

  describe('the checker can fail', () => {
    const resolveFake = (_from: string, specifier: string): string | null => (specifier.startsWith('./') ? `/x/${specifier.slice(2)}.ts` : null);
    const client = (imports: string[]): Module => ({ client: true, server: false, valueImports: imports });
    const plain = (imports: string[]): Module => ({ client: false, server: false, valueImports: imports });
    const actions: Module = { client: false, server: true, valueImports: [] };

    it('finds a direct import in a client module', () => {
      const modules = new Map([
        ['/x/button.ts', client(['./actions'])],
        ['/x/actions.ts', actions],
      ]);
      expect(clientActionImports(modules, resolveFake)).toHaveLength(1);
    });

    it('finds an import in a plain module that a client module imports', () => {
      const modules = new Map([
        ['/x/panel.ts', client(['./calls'])],
        ['/x/calls.ts', plain(['./actions'])],
        ['/x/actions.ts', actions],
      ]);
      expect(clientActionImports(modules, resolveFake)).toHaveLength(1);
    });

    it('accepts an import in a server module', () => {
      const modules = new Map([
        ['/x/page.ts', plain(['./actions', './button'])],
        ['/x/button.ts', client([])],
        ['/x/actions.ts', actions],
      ]);
      expect(clientActionImports(modules, resolveFake)).toEqual([]);
    });

    it('reads only a clause-level type import as safe', () => {
      expect(readModule('a.ts', "'use client';\nimport type { A } from './actions';").valueImports).toEqual([]);
      expect(readModule('a.ts', "import { type A } from './actions';").valueImports).toEqual(['./actions']);
      expect(readModule('a.ts', "import { type A, b } from './actions';").valueImports).toEqual(['./actions']);
      expect(readModule('a.ts', "'use client';\nimport { b } from './actions';").client).toBe(true);
    });

    it('finds an action module by its directive, not by its name', () => {
      const modules = new Map([
        ['/x/panel.ts', client(['./memory'])],
        ['/x/memory.ts', actions],
      ]);
      expect(clientActionImports(modules, resolveFake)).toHaveLength(1);
      expect(readModule('a.ts', "// note\n'use server';\nexport async function a() {}").server).toBe(true);
    });

    it('finds a chunk that holds an id, in any form of the call', () => {
      const chunks = new Map([
        ['a.js', '(0,o.createServerReference)("604013c0732e9b64ccd5e4f4aced434f3dc40b2968",o.callServer)'],
        ['b.js', 'x=r("604013c0732e9b64ccd5e4f4aced434f3dc40b2968")'],
        ['c.js', 'function createServerReference(id,callServer){}'],
      ]);
      expect(chunksWithIds(chunks, ['604013c0732e9b64ccd5e4f4aced434f3dc40b2968'])).toEqual(['a.js', 'b.js']);
    });
  });
});
