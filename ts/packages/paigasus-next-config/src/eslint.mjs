// SPDX-License-Identifier: Apache-2.0
//
// Package-boundary rules for the ts workspace (Frontend Architecture Scoping § 6, SMA-502).
//
//   apps → app-shell → { ui, auth/client }
//   apps → { sdk, auth/server, next-config }
//   sdk  → proto
//   ui   → React only
//
// DELIBERATE DEVIATION: an app may import @paigasus/ui directly. The diagram shows layering, not
// exclusivity, and forcing every component through an app-shell re-export barrel buys no safety.
// The four rules below are the ones that carry real safety.
//
// EVERY GROUP CARRIES BOTH THE BARE AND THE `/**` FORM, WITH NEGATIONS DOUBLED TOO. An earlier
// revision of this comment claimed `*` does not cross `/`, so the bare form alone would miss a
// subpath — that claim is DISPROVEN. `no-restricted-imports` matches `patterns[].group` through
// the `ignore` package's gitignore-style semantics, which recurse into a matched prefix: '@paigasus/*'
// ALREADY matches '@paigasus/sdk/client' and '@paigasus/proto/gen/iam' on its own. Measured by
// dropping the `/**` variants from the ui and apps groups and re-running tests/boundaries.test.ts —
// every subpath row (including the SUBPATH-labelled ones) stayed green. The `/**` positives are
// kept anyway as belt-and-braces and to document intent, but they are not what makes subpaths get
// caught.
//
// What IS load-bearing is the doubled NEGATION. Also measured: dropping '!@paigasus/proto/**' from
// the sdk group's negation makes 'permits: sdk may import a proto SUBPATH' fail, i.e. it starts
// banning a legitimate import. Do not remove either negation form.
//
// Type imports are banned alongside value imports: an `import type` of @paigasus/sdk from
// @paigasus/ui still couples the packages. That is the core rule's default behaviour, which is
// why @typescript-eslint/no-restricted-imports (whose added feature here is `allowTypeImports`)
// is not used.
//
// Written as plain ESM rather than TypeScript: ts/eslint.config.js is loaded by ESLint's own
// resolver, and configuration data gains little from types (spec § 13 M5).
//
// A SECOND EXPORT, `sourceRules`, carries the custom rule `paigasus/no-js-relative-specifier`
// (SMA-511 spec § 7.2). It is not a boundaryRules block, on purpose: see its own doc comment.
// A THIRD EXPORT, `libraryRules`, keeps the chart library behind paigasus-ui/src/charts/ (SMA-1123),
// keeps the table library behind paigasus-ui/src/data-table/ (SMA-1133), and keeps the Table
// primitives of @paigasus/ui out of the apps (SMA-1138).
//
// The app-shell blocks are LIVE since SMA-510. They use the ALLOWLIST form, like the sdk block, and
// a second block carries the fixture's narrow exception. @paigasus/auth has its own scope (the
// `paigasus/boundaries/auth-*` and `paigasus/boundaries/app-middleware` blocks). Every scope is
// covered by the liveness assertions in tests/boundaries.test.ts, so a package that lands under a
// different directory name reds instead of silently disabling its rule.

import { join } from 'node:path';

/**
 * Package directories these rules expect, mapped to a status string. `'exists'` means the
 * directory is on disk today; anything else is the stated reason it is not, which the liveness
 * test requires so an inert rule cannot go unnoticed.
 *
 * @type {Record<string, string>}
 */
export const BOUNDARY_SCOPES = {
  'packages/paigasus-ui': 'exists',
  'packages/paigasus-sdk': 'exists',
  'packages/paigasus-app-shell': 'exists',
  // The second app-shell block's scope. The reverse liveness loop needs every block's scope here.
  'packages/paigasus-app-shell/tests/e2e/fixture': 'exists',
  'packages/paigasus-auth': 'exists',
  'packages/paigasus-discovery': 'exists',
  'packages/paigasus-console-core/src': 'exists',
  apps: 'exists',
};

const restrict = (patterns) => ({ 'no-restricted-imports': ['error', { patterns }] });

/**
 * The @paigasus/* allowlist for @paigasus/app-shell (SMA-510 spec § 9.1).
 *
 * THE PARENT NEGATION IS LOAD-BEARING (measured, SMA-510). `no-restricted-imports` matches with
 * gitignore semantics, and gitignore cannot re-include a path whose PARENT is excluded. So
 * `'!@paigasus/auth/client'` alone does nothing: `@paigasus/*` already excluded `@paigasus/auth`.
 * The working form negates the parent, bans its children again, then re-includes the one child.
 */
const APP_SHELL_ALLOWLIST = [
  '@paigasus/*',
  '@paigasus/*/**',
  '!@paigasus/ui',
  '!@paigasus/auth',
  '@paigasus/auth/*',
  '!@paigasus/auth/client',
  '!@paigasus/discovery',
  '@paigasus/discovery/*',
  '!@paigasus/discovery/types',
  '!@paigasus/discovery/client',
];

const APP_SHELL_MESSAGE =
  '@paigasus/app-shell is client-reachable. Within @paigasus/*, it may import only @paigasus/ui, @paigasus/auth/client, @paigasus/discovery/types and @paigasus/discovery/client (SMA-510 spec § 9.1; § 6 rule 3).';

/**
 * The parent negations above also un-ban the BARE roots `@paigasus/auth` and `@paigasus/discovery`.
 * Neither package has a root export, but the rule must still say no, so `paths` (exact names) bans
 * them again. Measured: every allowed specifier stays allowed.
 */
const APP_SHELL_BARE_ROOTS = [
  { name: '@paigasus/auth', message: `${APP_SHELL_MESSAGE} @paigasus/auth has no root export.` },
  { name: '@paigasus/discovery', message: `${APP_SHELL_MESSAGE} @paigasus/discovery has no root export.` },
];

/**
 * The apps' @paigasus/proto ban. Two blocks carry it: `paigasus/boundaries/apps` and
 * `paigasus/boundaries/app-middleware`. The second REPLACES the first's `no-restricted-imports`
 * options for middleware/proxy files, so it must restate this group or the ban is lost there.
 */
const APP_PROTO_BAN = {
  group: ['@paigasus/proto', '@paigasus/proto/**'],
  message: 'Apps reach the contract through @paigasus/sdk, never @paigasus/proto directly (§ 6).',
};

/**
 * The boundary blocks, as an ESLint flat-config array.
 *
 * The `@type` annotation is load-bearing for the consumer, not decoration: `tests/boundaries.test.ts`
 * is TypeScript with `noUncheckedIndexedAccess` and the typed-ESLint `no-unsafe-*` rules on, and an
 * unannotated export from a `.mjs` gives it loosely-inferred types that trip those rules. Fix the
 * typing here rather than adding an eslint-disable in the one test that proves these rules are wired.
 *
 * Annotated with ESLint's OWN exported config type rather than a hand-rolled shape: a
 * `rules: Record<string, unknown>` approximation is not assignable to ESLint's real
 * `rules?: Partial<RulesConfig>` (`unknown` is not a `RuleConfig`), which is exactly what
 * `paigasus-next-config-ts:typecheck` caught. Consumers get ESLint's real typings this way — a
 * hand-rolled shape can diverge from them again on any future ESLint upgrade.
 *
 * @type {import('eslint').Linter.Config[]}
 */
export const boundaryRules = [
  {
    name: 'paigasus/boundaries/ui',
    files: ['packages/paigasus-ui/**/*.{ts,tsx,mts,cts,js,jsx,mjs,cjs}'],
    rules: restrict([
      {
        group: ['next', 'next/*', 'next/**'],
        message:
          '@paigasus/ui is plain React and must not import next/* — it has to test in jsdom with no Next runtime and stay usable from the docs app (§ 6 rule 1). Inject navigation instead of reaching for next/link.',
      },
      {
        group: ['@paigasus/*', '@paigasus/*/**'],
        message: '@paigasus/ui depends on React only. Nothing in the workspace may be imported here (§ 6 rule 1).',
      },
    ]),
  },
  {
    name: 'paigasus/boundaries/sdk',
    files: ['packages/paigasus-sdk/**/*.{ts,tsx,mts,cts,js,jsx,mjs,cjs}'],
    rules: restrict([
      {
        group: ['@paigasus/*', '@paigasus/*/**', '!@paigasus/proto', '!@paigasus/proto/**'],
        message: '@paigasus/sdk depends on @paigasus/proto only (§ 6: sdk → proto).',
      },
      {
        group: ['react', 'react-dom', 'react-dom/*', 'next', 'next/*', 'next/**'],
        message: '@paigasus/sdk is server-only. It attaches bearer tokens, so it must never be reachable from a client bundle (§ 6 rule 2).',
      },
    ]),
  },
  {
    name: 'paigasus/boundaries/app-shell',
    files: ['packages/paigasus-app-shell/**/*.{ts,tsx,mts,cts,js,jsx,mjs,cjs}'],
    rules: {
      'no-restricted-imports': ['error', { paths: APP_SHELL_BARE_ROOTS, patterns: [{ group: APP_SHELL_ALLOWLIST, message: APP_SHELL_MESSAGE }] }],
    },
  },
  {
    // The fixture's one exception (spec § 9.1): its next.config.ts imports the next-config ROOT, and
    // its pages import the package by its OWN name (Spec issue 4a). A later flat-config block
    // REPLACES the rule's options for a file, it does not merge them, so this block restates the
    // whole allowlist and adds the two roots. Their subpaths stay banned.
    name: 'paigasus/boundaries/app-shell-fixture',
    files: ['packages/paigasus-app-shell/tests/e2e/fixture/**/*.{ts,tsx,mts,cts,js,jsx,mjs,cjs}'],
    rules: {
      'no-restricted-imports': [
        'error',
        {
          paths: APP_SHELL_BARE_ROOTS,
          patterns: [
            {
              group: [...APP_SHELL_ALLOWLIST, '!@paigasus/next-config', '@paigasus/next-config/*', '!@paigasus/app-shell', '@paigasus/app-shell/*'],
              message: `${APP_SHELL_MESSAGE} The fixture may also import the @paigasus/next-config root and @paigasus/app-shell itself, and no subpath of either.`,
            },
          ],
        },
      ],
    },
  },
  {
    name: 'paigasus/boundaries/discovery',
    files: ['packages/paigasus-discovery/**/*.{ts,tsx,mts,cts,js,jsx,mjs,cjs}'],
    rules: restrict([
      {
        group: ['next', 'next/*', 'next/**'],
        message: '@paigasus/discovery must not import from `next`. Next primitives are INJECTED — `waitUntil` takes `after` as a parameter — so the package tests without a Next runtime (§ 8.1).',
      },
      {
        group: ['@paigasus/sdk', '@paigasus/sdk/**'],
        message:
          '@paigasus/discovery must not depend on @paigasus/sdk: its `Presentation` union cannot express a DegradedReason, and a transitive edge would give @paigasus/app-shell a path to the sdk that `paigasus/boundaries/app-shell` bans (spec F8, § 2.1).',
      },
    ]),
  },
  {
    name: 'paigasus/boundaries/console-core',
    // The ONE package allowed to import both @paigasus/auth and @paigasus/sdk. It exists because
    // @paigasus/auth must not import @paigasus/sdk (ports/principal-resolver.ts) and the sdk block
    // above bans every @paigasus/* but proto — so only an app could depend on both, until now.
    //
    // @paigasus/proto stays BANNED in src/: the provisioning call reaches ServiceInfoService through
    // the sdk's re-export (SMA-511 § 7.3). The testing/ subpath is the one exception — its fake IAM
    // needs ErrorInfoSchema, which only @paigasus/proto exports.
    files: ['packages/paigasus-console-core/src/**/*.{ts,tsx,mts,cts,js,jsx,mjs,cjs}'],
    rules: restrict([
      {
        group: ['@paigasus/proto', '@paigasus/proto/**'],
        message: '@paigasus/console-core reaches proto through @paigasus/sdk, never directly (§ 5.5). The testing/ subpath is the exception.',
      },
      {
        group: ['react-dom', 'react-dom/*'],
        message: '@paigasus/console-core is server-only composition. React components belong in the app or in @paigasus/ui (§ 5.2).',
      },
      {
        // SMA-512 PR 2, task 3: `unstable_rethrow` is the one named export ALLOWED from
        // `next/navigation`. It is not a React component and it never triggers Next's
        // control-flow signals (redirect/notFound/forbidden/unauthorized) — it only detects and
        // re-throws one a caller already threw, which is exactly callIam's (src/errors.ts) job:
        // rethrow everything that is not a ConnectError, unchanged. Every other export — the
        // hooks, and the functions that DO trigger a signal — stays banned, so a future export
        // added to next/navigation is banned by default, not admitted by omission.
        group: ['next/navigation'],
        allowImportNames: ['unstable_rethrow'],
        message:
          '@paigasus/console-core is server-only composition. React components and Next’s render-time navigation helpers belong in the app or in @paigasus/ui (§ 5.2); unstable_rethrow is the one exception.',
      },
    ]),
  },
  {
    name: 'paigasus/boundaries/apps',
    files: ['apps/**/*.{ts,tsx,mts,cts,js,jsx,mjs,cjs}'],
    // SMA-511 spec § 7.4. An app's in-process fake IAM builds a google.rpc.ErrorInfo detail, and only
    // @paigasus/proto exports ErrorInfoSchema. Only the test doubles live under tests/support/, so
    // the exemption is that directory and nothing wider — tests/boundaries.test.ts proves an app
    // test outside it is still denied.
    ignores: ['apps/*/tests/support/**'],
    rules: restrict([APP_PROTO_BAN]),
  },
  {
    name: 'paigasus/boundaries/auth-client',
    // `files[0]` MUST begin `packages/paigasus-auth/**` — the liveness test derives its scope key
    // by cutting at the first `/**`, and a narrower first entry (e.g. one scoped to `src/client`)
    // would derive a key the reverse loop can never pair with a real package name.
    files: ['packages/paigasus-auth/**/client.ts', 'packages/paigasus-auth/**/client.tsx', 'packages/paigasus-auth/src/client/**/*.{ts,tsx,mts,cts,js,jsx,mjs,cjs}'],
    rules: restrict([
      {
        group: [
          'openid-client',
          'redis',
          'server-only',
          'node:*',
          'crypto',
          'fs',
          'net',
          'tls',
          'http',
          'https',
          'stream',
          'buffer',
          './adapters/**',
          './core/**',
          './ports/**',
          './http/**',
          './next/**',
          './runtime',
          './runtime.js',
          './config',
          './config.js',
          '../adapters/**',
          '../core/**',
          '../ports/**',
          '../http/**',
          '../next/**',
        ],
        message:
          '@paigasus/auth/client is React-only and must never reach the server surface — it would put a token in a browser bundle (AC 5). Import the shared vocabulary from ./session-view only.',
      },
    ]),
  },
  {
    name: 'paigasus/boundaries/auth-middleware',
    files: ['packages/paigasus-auth/**/middleware.ts'],
    rules: restrict([
      {
        group: [
          'openid-client',
          'redis',
          './adapters/**',
          './core/single-flight',
          './core/single-flight.js',
          './core/session',
          './core/session.js',
          './ports/session-store',
          './ports/session-store.js',
          './next/**',
          // NOT './http/**' — src/middleware.ts legitimately imports './http/cookies' (it wrote
          // './http/cookies.js' until SMA-511; extensionless since) for the cookie-presence check
          // ADR-0017 decision 7 actually authorizes. What must stay banned is the composition-root
          // surface, './http/routes' (both spellings are listed), which pulls in the full
          // session-resolution machinery (openid-client, the store) that middleware must never reach.
          './http/routes',
          './http/routes.js',
          './runtime',
          './runtime.js',
          './config',
          './config.js',
          '../adapters/**',
          '../ports/**',
          '../http/routes',
          '../http/routes.js',
        ],
        message: 'Next middleware does cookie-presence checks only (ADR-0017 decision 7; CVE-2025-29927 was a middleware auth bypass). Resolve the session in a server component or route handler.',
      },
    ]),
  },
  {
    // Mirrors `paigasus/boundaries/auth-client` in reverse: that rule stops the client surface
    // reaching the server surface (AC 5); this one stops the server composition root reaching
    // back into the client-only module, which would be the same coupling from the other side and
    // a path for `react` to leak into node-only code.
    name: 'paigasus/boundaries/auth-server',
    files: ['packages/paigasus-auth/**/server.ts'],
    rules: restrict([
      {
        group: ['./client', './client.js'],
        message: '@paigasus/auth/server is the server composition root and must never reach the client-only surface (the reverse of AC 5).',
      },
    ]),
  },
  {
    name: 'paigasus/boundaries/app-middleware',
    // 'apps/**/…' rather than 'apps/*/…': the latter derives the scope key
    // 'apps/*/{middleware,proxy}.{…}' (a file glob, not a directory), which the liveness test's
    // `existsSync` check can never resolve. This form derives 'apps' instead — the SAME key the
    // `paigasus/boundaries/apps` block above already owns in BOUNDARY_SCOPES — so it needs no scope
    // entry of its own.
    //
    // `proxy` since SMA-511 (spec § 7.4): Next 16.3.4 deprecates `middleware.ts` in favour of
    // `proxy.ts`. This block REPLACES the apps block's options for these files, so it restates
    // APP_PROTO_BAN as its second group.
    files: ['apps/**/{middleware,proxy}.{ts,js,mts,cts,mjs,cjs}'],
    rules: restrict([
      {
        group: ['@paigasus/auth/server', '@paigasus/auth/server/**', '@paigasus/sdk', '@paigasus/sdk/**', '@paigasus/console-core', '@paigasus/console-core/**'],
        message:
          "An app's proxy (middleware) must import @paigasus/auth/middleware, never /server, the sdk or @paigasus/console-core. `server-only` is a NO-OP in the middleware layer, so nothing else stops a token-bearing module being bundled there.",
      },
      APP_PROTO_BAN,
    ]),
  },
];

/**
 * `paigasus/no-js-relative-specifier` (SMA-511 spec § 7.2).
 *
 * MEASURED (SMA-510): Turbopack in Next 16.3.4 does not resolve a `.js` relative specifier to a
 * `.ts` file. A package whose src/ writes `from './x.js'` therefore breaks `next build` in every
 * zone that compiles it, and vitest, tsc and ESLint all accept the specifier. This rule reports an
 * import declaration, an `export … from` and an `import()` with a string literal, whose specifier
 * starts with `./` or `../` and ends in `.js`. Bare package specifiers are not reported.
 *
 * @type {import('eslint').Rule.RuleModule}
 */
export const noJsRelativeSpecifier = {
  meta: {
    type: 'problem',
    docs: {
      description: 'Disallow a relative module specifier that ends in .js (Turbopack does not resolve it to a .ts file)',
    },
    schema: [],
    messages: {
      jsSpecifier:
        "Relative specifier '{{specifier}}' ends in .js. Turbopack (Next 16.3.4) does not resolve a .js relative specifier to a .ts file, so every Next zone that compiles this file fails to build. Remove the extension (SMA-511 spec § 7.2).",
    },
  },
  create(context) {
    const check = (source) => {
      if (source === null || source === undefined || source.type !== 'Literal' || typeof source.value !== 'string') return;
      const specifier = source.value;
      if (/^\.\.?\//.test(specifier) && specifier.endsWith('.js')) {
        context.report({ node: source, messageId: 'jsSpecifier', data: { specifier } });
      }
    };
    return {
      ImportDeclaration: (node) => check(node.source),
      ExportNamedDeclaration: (node) => check(node.source),
      ExportAllDeclaration: (node) => check(node.source),
      ImportExpression: (node) => check(node.source),
    };
  },
};

/**
 * `paigasus/no-chart-library-import` (SMA-1123, ADR-0037).
 *
 * The chart library has one owner: ts/packages/paigasus-ui/src/charts/. A console uses a wrapper
 * from `@paigasus/ui`, so that all charts have the same colours, formats and data table. This rule
 * reports an import declaration, an `export … from`, an `import()` and an `import()` type of
 * `@tanstack/charts`, of its subpaths and of `@tanstack/react-charts`.
 *
 * @type {import('eslint').Rule.RuleModule}
 */
export const noChartLibraryImport = {
  meta: {
    type: 'problem',
    docs: {
      description: 'Disallow an import of the chart library outside the chart layer of @paigasus/ui',
    },
    schema: [],
    messages: {
      chartLibrary: "Do not import '{{specifier}}' here. Only packages/paigasus-ui/src/charts/ imports the chart library. Use a chart of @paigasus/ui (SMA-1123, ADR-0037).",
    },
  },
  create(context) {
    const check = (source) => {
      if (source === null || source === undefined) return;
      // A template literal with no expression is a constant text too.
      const specifier = source.type === 'TemplateLiteral' && source.expressions.length === 0 ? source.quasis[0].value.cooked : source.value;
      if (typeof specifier === 'string' && /^@tanstack\/(charts|react-charts)(\/|$)/.test(specifier)) {
        context.report({ node: source, messageId: 'chartLibrary', data: { specifier } });
      }
    };
    return {
      ImportDeclaration: (node) => check(node.source),
      ExportNamedDeclaration: (node) => check(node.source),
      ExportAllDeclaration: (node) => check(node.source),
      ImportExpression: (node) => check(node.source),
      // `type C = import('x').C`. The parser gives the text in `source`.
      TSImportType: (node) => check(node.source),
    };
  },
};

/** The table library: the two packages and each of their subpaths. */
const TABLE_LIBRARY = /^@tanstack\/(react-table|table-core)(\/|$)/;

/**
 * `paigasus/no-table-library-import` (SMA-1133, ADR-0038).
 *
 * Only the table layer of @paigasus/ui imports the table library, so the library stays behind one
 * surface. This rule reports an import declaration, an `export … from`, an `import()` and an
 * `import('…')` type that name `@tanstack/react-table` or `@tanstack/table-core`. A template
 * literal with no expression counts as a text.
 *
 * @type {import('eslint').Rule.RuleModule}
 */
export const noTableLibraryImport = {
  meta: {
    type: 'problem',
    docs: {
      description: 'Disallow an import of the table library outside the table layer of @paigasus/ui',
    },
    schema: [],
    messages: {
      tableLibrary: "Do not import '{{specifier}}' here. Only packages/paigasus-ui/src/data-table/ imports the table library. Use DataTable of @paigasus/ui/data-table (SMA-1133, ADR-0038).",
    },
  },
  create(context) {
    const textOf = (node) => {
      if (node?.type === 'Literal') return typeof node.value === 'string' ? node.value : undefined;
      if (node?.type === 'TemplateLiteral' && node.expressions.length === 0) return node.quasis[0]?.value.cooked;
      return undefined;
    };
    const check = (source) => {
      const specifier = textOf(source);
      if (specifier !== undefined && TABLE_LIBRARY.test(specifier)) {
        context.report({ node: source, messageId: 'tableLibrary', data: { specifier } });
      }
    };
    return {
      ImportDeclaration: (node) => check(node.source),
      ExportNamedDeclaration: (node) => check(node.source),
      ExportAllDeclaration: (node) => check(node.source),
      ImportExpression: (node) => check(node.source),
      // `type C = import('x').C`. The parser gives the text in `source`.
      TSImportType: (node) => check(node.source),
    };
  },
};

/**
 * The exported components of paigasus-ui/src/components/table.tsx.
 * tests/no-table-primitive-import.test.ts compares this list with that file.
 *
 * @type {readonly string[]}
 */
export const TABLE_PRIMITIVES = ['Table', 'TableHeader', 'TableBody', 'TableRow', 'TableHead', 'TableCell'];

/**
 * `paigasus/no-table-primitive-import` (SMA-1138).
 *
 * An app uses `DataTable` of `@paigasus/ui/data-table`, so all tables have the same behaviour. This
 * rule reports an import, a re-export and an `import('…')` type that name a `Table` primitive of the
 * root of `@paigasus/ui`. It also reports an import or a re-export of the whole root, because the
 * root holds the primitives.
 *
 * It has three known limits. It does not examine `require()`. It does not examine a dynamic
 * `import()`. It does not report a raw `<table>` element.
 *
 * @type {import('eslint').Rule.RuleModule}
 */
export const noTablePrimitiveImport = {
  meta: {
    type: 'problem',
    docs: {
      description: 'Disallow an import of the Table primitives of @paigasus/ui in an app',
    },
    schema: [],
    messages: {
      tablePrimitive: "Do not import '{{name}}' of @paigasus/ui here. Use DataTable of @paigasus/ui/data-table for a table (SMA-1138).",
      wholeRoot: 'Do not import or export the whole root of @paigasus/ui here. It holds the Table primitives. Name each import, and use DataTable of @paigasus/ui/data-table for a table (SMA-1138).',
    },
  },
  create(context) {
    const isRoot = (source) => source?.value === '@paigasus/ui';
    // A name is an identifier, or a string literal as in `import { 'Table' as T }`.
    const check = (node) => {
      const name = node.type === 'Literal' ? node.value : node.name;
      if (TABLE_PRIMITIVES.includes(name)) context.report({ node, messageId: 'tablePrimitive', data: { name } });
    };
    const reportWholeRoot = (node) => context.report({ node, messageId: 'wholeRoot' });
    return {
      ImportDeclaration(node) {
        if (!isRoot(node.source)) return;
        for (const specifier of node.specifiers) {
          if (specifier.type === 'ImportNamespaceSpecifier') reportWholeRoot(specifier);
          else if (specifier.type === 'ImportSpecifier') check(specifier.imported);
        }
      },
      ExportNamedDeclaration(node) {
        // `local` is the name in the source module.
        if (isRoot(node.source)) for (const specifier of node.specifiers) check(specifier.local);
      },
      ExportAllDeclaration(node) {
        if (isRoot(node.source)) reportWholeRoot(node);
      },
      // `type T = import('x').A.B`. The first name of the qualifier is the export of the module.
      TSImportType(node) {
        if (!isRoot(node.source)) return;
        let first = node.qualifier;
        while (first?.type === 'TSQualifiedName') first = first.left;
        if (first) check(first);
      },
    };
  },
};

/** @type {import('eslint').ESLint.Plugin} */
const paigasusPlugin = {
  meta: { name: '@paigasus/next-config/eslint' },
  rules: {
    'no-js-relative-specifier': noJsRelativeSpecifier,
    'no-chart-library-import': noChartLibraryImport,
    'no-table-library-import': noTableLibraryImport,
    'no-table-primitive-import': noTablePrimitiveImport,
  },
};

/**
 * Source-hygiene blocks, as an ESLint flat-config array. `ts/eslint.config.js` spreads it next to
 * `boundaryRules`, and `tests/boundaries.test.ts` pins that spread.
 *
 * WHY NOT INSIDE `boundaryRules`. The liveness test there derives a `BOUNDARY_SCOPES` key from every
 * block's `files[0]`; `packages/*` is not a package directory, so the reverse loop would fail.
 *
 * WHY A CUSTOM RULE. A second `no-restricted-imports` block that matches the same files REPLACES
 * the first one's options in flat config. It would switch off the sdk, auth-* and discovery
 * boundary blocks for every file under packages/*\/src, with no error anywhere.
 *
 * Scope: package sources only. Test files are excluded (vitest resolves `.js` to `.ts`). Apps are
 * excluded, because `next build` itself fails on such a specifier in app code. Generated proto code
 * is excluded by the workspace's global `**\/generated/**` ignore; a proto test holds it instead.
 *
 * @type {import('eslint').Linter.Config[]}
 */
export const sourceRules = [
  {
    name: 'paigasus/source/no-js-relative-specifier',
    files: ['packages/*/src/**/*.{ts,tsx,mts,cts}'],
    ignores: ['**/*.test.*', '**/tests/**'],
    plugins: { paigasus: paigasusPlugin },
    rules: { 'paigasus/no-js-relative-specifier': 'error' },
  },
];

/**
 * Blocks that keep code behind the one layer that wraps it, as an ESLint flat-config array
 * (SMA-1123, SMA-1133, SMA-1138). `ts/eslint.config.js` spreads it, and `tests/boundaries.test.ts`
 * pins that spread.
 *
 * It is not inside `boundaryRules` or `sourceRules`: its scope includes tests. There is one block for
 * each third-party library. Its scope is the apps and the packages, and it ignores the one directory
 * that wraps the library. One more block is for the `Table` primitives of @paigasus/ui. Its scope is
 * the apps, and it ignores no directory.
 *
 * WHY A CUSTOM RULE. See `sourceRules`: a second `no-restricted-imports` block that matches the
 * same files REPLACES the options of the boundary blocks.
 *
 * @type {import('eslint').Linter.Config[]}
 */
export const libraryRules = [
  {
    name: 'paigasus/library/no-chart-library-import',
    files: ['{apps,packages}/**/*.{ts,tsx,mts,cts,js,jsx,mjs,cjs}'],
    ignores: ['packages/paigasus-ui/src/charts/**'],
    plugins: { paigasus: paigasusPlugin },
    rules: { 'paigasus/no-chart-library-import': 'error' },
  },
  {
    name: 'paigasus/library/no-table-library-import',
    files: ['{apps,packages}/**/*.{ts,tsx,mts,cts,js,jsx,mjs,cjs}'],
    ignores: ['packages/paigasus-ui/src/data-table/**'],
    plugins: { paigasus: paigasusPlugin },
    rules: { 'paigasus/no-table-library-import': 'error' },
  },
  {
    name: 'paigasus/library/no-table-primitive-import',
    files: ['apps/**/*.{ts,tsx,mts,cts,js,jsx,mjs,cjs}'],
    plugins: { paigasus: paigasusPlugin },
    rules: { 'paigasus/no-table-primitive-import': 'error' },
  },
];

/**
 * One Next.js flat-config block per app (SMA-512).
 *
 * `settings.next.rootDir` must be PER APP so `no-html-link-for-pages` resolves each App Router at
 * its own apps/<name>/app/ rather than searching the cwd. The caller supplies `appsDir` as an
 * absolute path, which keeps the result cwd-independent.
 *
 * `appNames` is a PARAMETER rather than a readdir inside this function, so the tests are pure. An
 * inline derivation could only be tested by creating a directory under ts/apps/, and an empty one
 * there trips ci/next-env/run.sh's liveness assertion.
 *
 * @param {{ appsDir: string, appNames: string[], plugin: { configs: { recommended: { rules: Record<string, unknown> } } } }} params
 */
export function nextAppRules({ appsDir, appNames, plugin }) {
  return appNames.map((app) => ({
    files: [`apps/${app}/**/*.{ts,tsx}`],
    settings: { next: { rootDir: join(appsDir, app) } },
    plugins: { '@next/next': plugin },
    rules: { ...plugin.configs.recommended.rules },
  }));
}

export default boundaryRules;
