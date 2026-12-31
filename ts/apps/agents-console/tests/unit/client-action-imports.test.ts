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
// The source tests read the sources. The chunk test reads the build that the Moon `test` task makes first.
//
// The same source walk makes sure that no client module reaches a module that imports `server-only`.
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

type Module = {
  readonly client: boolean;
  readonly server: boolean;
  readonly valueImports: readonly string[];
  /** The source text of each `import()` argument that is not a literal. */
  readonly opaqueImports: readonly string[];
};

/** Resolves a relative or `@/` specifier to a source file, or null for a package or a missing file. */
function resolve(from: string, specifier: string): string | null {
  // `@/*` is the alias of `tsconfig.json` for the app root.
  const alias = specifier.startsWith('@/');
  if (!alias && !specifier.startsWith('.')) return null;
  const base = alias ? path.join(APP_ROOT, specifier.slice(2)) : path.resolve(path.dirname(from), specifier);
  for (const candidate of [base, ...EXTENSIONS.map((ext) => base + ext), ...EXTENSIONS.map((ext) => path.join(base, `index${ext}`))]) {
    if (existsSync(candidate) && EXTENSIONS.includes(path.extname(candidate))) return candidate;
  }
  return null;
}

/** The directive prologue: the string statements before the first other statement. */
function directivePrologue(source: ts.SourceFile): Set<string> {
  const found = new Set<string>();
  for (const statement of source.statements) {
    if (!ts.isExpressionStatement(statement) || !ts.isStringLiteral(statement.expression)) break;
    found.add(statement.expression.text);
  }
  return found;
}

/**
 * The `import()` calls at any depth: the fixed specifiers, and the source text of each argument that is
 * not a literal. A `typeof import('…')` type is not a call.
 */
function dynamicImports(node: ts.Node): { literal: string[]; opaque: string[] } {
  const literal: string[] = [];
  const opaque: string[] = [];
  const visit = (current: ts.Node): void => {
    if (ts.isCallExpression(current) && current.expression.kind === ts.SyntaxKind.ImportKeyword) {
      // A second argument holds the import options. A template literal with no `${…}` is a fixed text.
      const [argument] = current.arguments;
      if (argument !== undefined && ts.isStringLiteralLike(argument)) literal.push(argument.text);
      else opaque.push(argument?.getText() ?? '');
    }
    ts.forEachChild(current, visit);
  };
  visit(node);
  return { literal, opaque };
}

/** The directive, the imports and re-exports that are not type-only, and the dynamic imports. */
export function readModule(file: string, text: string): Module {
  const source = ts.createSourceFile(file, text, ts.ScriptTarget.Latest, true, file.endsWith('.tsx') ? ts.ScriptKind.TSX : ts.ScriptKind.TS);
  const directives = directivePrologue(source);
  const client = directives.has('use client');
  const server = directives.has('use server');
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
  const dynamic = dynamicImports(source);
  valueImports.push(...dynamic.literal);
  return { client, server, valueImports, opaqueImports: dynamic.opaque };
}

/** Every source module of the app, read from `SOURCE_DIRS`. */
function appModules(): Map<string, Module> {
  const modules = new Map<string, Module>();
  for (const dir of SOURCE_DIRS) for (const file of sourceFiles(path.join(APP_ROOT, dir))) modules.set(file, readModule(file, readFileSync(file, 'utf8')));
  return modules;
}

/** Each `import()` with a specifier that is not a literal. The guard cannot follow it, so it must not pass. */
export function unreadableImports(modules: ReadonlyMap<string, Module>): string[] {
  return [...modules].flatMap(([file, module]) => module.opaqueImports.map((text) => `${path.relative(APP_ROOT, file)}: import(${text}) has a specifier that is not a literal`)).sort();
}

/** `starts`, and each module of `modules` that they reach through value imports. */
function reachedModules(modules: ReadonlyMap<string, Module>, starts: readonly string[], resolveImport: (from: string, specifier: string) => string | null): Set<string> {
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

  it('no source file has an import() that the guard cannot read', () => {
    expect(unreadableImports(appModules())).toEqual([]);
  });

  it('no client module reaches a module that imports server-only', () => {
    const modules = appModules();
    const clients = [...modules].filter(([, module]) => module.client).map(([file]) => file);
    // An empty list would make the check below pass for nothing.
    expect(clients.length).toBeGreaterThan(0);
    const findings = clients.filter((file) => [...reachedModules(modules, [file], resolve)].some((entry) => modules.get(entry)?.valueImports.includes('server-only') === true));
    expect(findings.map((file) => path.relative(APP_ROOT, file))).toEqual([]);
    // These shared parts are plain modules: a server page and a client definition both import them.
    for (const name of ['time.tsx', 'run-parts.tsx', 'external-agent-state.tsx']) expect(modules.get(path.join(APP_ROOT, 'app/_components', name))?.client, name).toBe(false);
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
    const client = (imports: string[]): Module => ({ client: true, server: false, valueImports: imports, opaqueImports: [] });
    const plain = (imports: string[]): Module => ({ client: false, server: false, valueImports: imports, opaqueImports: [] });
    const actions: Module = { client: false, server: true, valueImports: [], opaqueImports: [] };

    it('follows the `@/` alias', () => {
      expect(resolve(path.join(APP_ROOT, 'app/x.ts'), '@/lib/page-token')).toBe(path.join(APP_ROOT, 'lib/page-token.ts'));
    });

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

    it('finds a direct dynamic import in a client module', () => {
      const modules = new Map([
        ['/x/button.ts', readModule('/x/button.ts', "'use client';\nexport const load = () => import('./actions');")],
        ['/x/actions.ts', actions],
      ]);
      expect(clientActionImports(modules, resolveFake)).toHaveLength(1);
    });

    it('finds a dynamic import in a plain module that a client module imports', () => {
      const modules = new Map([
        ['/x/panel.ts', client(['./calls'])],
        ['/x/calls.ts', readModule('/x/calls.ts', "export async function call() { const { a } = await import('./actions'); return a(); }")],
        ['/x/actions.ts', actions],
      ]);
      expect(clientActionImports(modules, resolveFake)).toHaveLength(1);
    });

    it('does not read an import type query as a dependency', () => {
      expect(readModule('a.ts', "'use client';\nexport type T = typeof import('./actions');").valueImports).toEqual([]);
    });

    it('reads a directive that another directive comes before', () => {
      expect(readModule('a.ts', "'use strict';\n'use client';\nexport const a = 1;").client).toBe(true);
      expect(readModule('a.ts', "'use strict';\n'use server';\nexport async function a() {}").server).toBe(true);
    });

    it('does not read a string after the directive prologue as a directive', () => {
      const read = readModule('a.ts', "export const a = 1;\n'use client';\n'use server';");
      expect([read.client, read.server]).toEqual([false, false]);
    });

    it.each([
      ['a template literal', 'export const load = () => import(`./actions`);'],
      ['two arguments', "export const load = () => import('./actions', { with: { type: 'js' } });"],
    ])('finds a dynamic import with %s', (_form, text) => {
      expect(readModule('a.ts', text).valueImports).toEqual(['./actions']);
    });

    it.each([
      ['a template literal with a value', 'export const load = (name: string) => import(`./${name}`);', '`./${name}`'],
      ['an identifier', 'export const load = (name: string) => import(name);', 'name'],
      ['a concatenation', "export const load = (name: string) => import('./' + name);", "'./' + name"],
    ])('reports a dynamic import with %s', (_form, text, specifier) => {
      const file = path.join(APP_ROOT, 'app/x.ts');
      const modules = new Map([[file, readModule(file, text)]]);
      expect(unreadableImports(modules)).toEqual([`app/x.ts: import(${specifier}) has a specifier that is not a literal`]);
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
