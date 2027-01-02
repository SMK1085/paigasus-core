// SPDX-License-Identifier: Apache-2.0
//
// The rules for a Server Action. The actions of the inbox (SMA-799), of the agent setup (SMA-1001) and of an external agent (SMA-1041, SMA-1073) are in EXPECTED. The negative
// cases at the bottom prove that the checker can fail.
//
//   - Every exported action gets its client through agentClientsForAction() (or iamClientsForAction()), so
//     a session read runs for EVERY action. The (console) layout does not guard an action: an action is a POST to the URL of
//     the page, and Next does not render the layout for it.
//   - No action uses an accessor that redirects to login (iamClients, agentClient, operatorClient,
//     approvalClient, externalAgentClient). The redirect of an action has no basePath, so the browser leaves the /agents zone.
//   - No action names mayI: a hidden button is cosmetic, and the service decides.
//
// EXPECTED is a strict-equality list. A new action is a review point: add it here. An action that needs
// a client of the agent host also needs a new accessor, and a new name in ACTION_CLIENTS.
import { readFileSync, readdirSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import ts from 'typescript';
import { describe, expect, it } from 'vitest';

const APP_DIR = fileURLToPath(new URL('../../app', import.meta.url));

const EXPECTED: Readonly<Record<string, readonly string[]>> = {
  '(console)/orgs/[org]/agents/actions.ts': ['bindInboxAction', 'createAgentAction', 'listBindableServiceAccountsAction'],
  '(console)/orgs/[org]/agents/external/access/actions.ts': ['grantAgentAccessAction', 'revokeAgentAccessAction', 'searchPeopleAction'],
  '(console)/orgs/[org]/agents/external/actions.ts': [
    'archiveExternalAgentAction',
    'clearExternalAgentCredentialAction',
    'registerExternalAgentAction',
    'setExternalAgentCredentialAction',
    'setExternalAgentEnabledAction',
    'setExternalAgentFrameworkAction',
    'updateExternalAgentAction',
  ],
  '(console)/orgs/[org]/inboxes/[inbox]/actions.ts': [
    'changeTimerAction',
    'decidePendingApprovalAction',
    'deleteMemoryFileAction',
    'eventProgressAction',
    'getMemoryFileAction',
    'listMemoryFilesAction',
    'listTimersAction',
    'putMemoryFileAction',
    'replayEventAction',
  ],
};

// A Server Action never navigates (SMA-630). redirect() and permanentRedirect() from
// an action carry no basePath and leave the zone. forbidden(), unauthorized() and notFound()
// replace the page, and the user loses the form. The check reads identifiers: a presentation
// STRING such as 'forbidden' is not one. It also matches a property NAME (`x.forbidden`), which no
// action uses.
const NAVIGATION_HELPERS = ['redirect', 'permanentRedirect', 'forbidden', 'unauthorized', 'notFound'] as const;

const ACTION_CLIENTS: readonly string[] = ['iamClientsForAction', 'agentClientsForAction'];

function findActionFiles(dir: string, prefix = ''): string[] {
  const found: string[] = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (entry.name === 'node_modules' || entry.name === '.next') continue;
    const relative = prefix === '' ? entry.name : `${prefix}/${entry.name}`;
    if (entry.isDirectory()) found.push(...findActionFiles(path.join(dir, entry.name), relative));
    else if (entry.name === 'actions.ts') found.push(relative);
  }
  return found.sort();
}

type Exported = { readonly name: string; readonly body: ts.Node | undefined };

function isExported(node: ts.Node): boolean {
  return ts.canHaveModifiers(node) && (ts.getModifiers(node) ?? []).some((modifier) => modifier.kind === ts.SyntaxKind.ExportKeyword);
}

function exportedValues(source: ts.SourceFile): Exported[] {
  const out: Exported[] = [];
  for (const statement of source.statements) {
    if (ts.isFunctionDeclaration(statement) && isExported(statement)) {
      out.push({ name: statement.name?.text ?? 'default', body: statement.body });
    } else if (ts.isVariableStatement(statement) && isExported(statement)) {
      for (const declaration of statement.declarationList.declarations) {
        const init = declaration.initializer;
        const body = init !== undefined && (ts.isArrowFunction(init) || ts.isFunctionExpression(init)) ? init.body : undefined;
        out.push({ name: declaration.name.getText(source), body });
      }
    } else if (ts.isExportAssignment(statement)) {
      out.push({ name: 'default', body: undefined });
    } else if (ts.isExportDeclaration(statement) && !statement.isTypeOnly) {
      // `export { x } from './y'` hides the body where this test cannot read it.
      out.push({ name: `re-export ${statement.getText(source)}`, body: undefined });
    }
  }
  return out;
}

/**
 * Walks the action's OWN body only. A call inside a nested, uninvoked function scope (a helper
 * declared but never called) must NOT count — see the negative control below.
 */
function callsActionClients(node: ts.Node): boolean {
  let found = false;
  const visit = (child: ts.Node): void => {
    if (found) return;
    if (ts.isCallExpression(child) && ts.isIdentifier(child.expression) && ACTION_CLIENTS.includes(child.expression.text)) {
      found = true;
      return;
    }
    if (ts.isFunctionLike(child)) return; // stop at a nested function scope; do not descend into it
    ts.forEachChild(child, visit);
  };
  visit(node);
  return found;
}

/** True when any identifier in the tree is `name`: an import, a call, a reference. Comments are not nodes. */
function namesIdentifier(node: ts.Node, name: string): boolean {
  let found = false;
  const visit = (child: ts.Node): void => {
    if (found) return;
    if (ts.isIdentifier(child) && child.text === name) {
      found = true;
      return;
    }
    ts.forEachChild(child, visit);
  };
  visit(node);
  return found;
}

function checkActionsSource(file: string, text: string): { names: string[]; violations: string[] } {
  const source = ts.createSourceFile(file, text, ts.ScriptTarget.ES2022, true, ts.ScriptKind.TS);
  const violations: string[] = [];
  const [first] = source.statements;
  if (first === undefined || !ts.isExpressionStatement(first) || !ts.isStringLiteral(first.expression) || first.expression.text !== 'use server') {
    violations.push(`${file}: the first statement is not 'use server'`);
  }
  const values = exportedValues(source);
  for (const value of values) {
    if (value.body === undefined) violations.push(`${file}: export ${value.name} is not a function whose body this test can read`);
    else if (!callsActionClients(value.body)) violations.push(`${file}: export ${value.name} does not call an action client accessor`);
  }
  // createIamClients? covers both @paigasus/console-core's iam-clients.ts' createIamClients and the SDK's createIamClient.
  if (/\b(?:iamClientsForToken|createIamClients?|createAgentServiceClient|createOperatorServiceClient|createAgentsClient|createExternalAgentServiceClient)\b/.test(text))
    violations.push(`${file}: builds a client without a session`);
  // The PAGE accessors. Each one redirects, and the redirect of an action leaves the zone.
  for (const accessor of ['iamClients', 'agentClient', 'operatorClient', 'approvalClient', 'externalAgentClient']) {
    if (namesIdentifier(source, accessor)) violations.push(`${file}: uses the redirecting ${accessor}()`);
  }
  if (namesIdentifier(source, 'mayI')) violations.push(`${file}: consults mayI()`);
  for (const helper of NAVIGATION_HELPERS) {
    if (namesIdentifier(source, helper)) violations.push(`${file}: names the navigation helper ${helper}()`);
  }
  return { names: values.map((value) => value.name).sort(), violations };
}

// The call page (SMA-1069) has no action: a Server Action cannot give a stream that a Stop button ends. Its
// route handler is the one other way to a write in this zone, so it has the same strict list and the same
// rules. proxy.ts lists it as public, so the handler must read the session itself.
const ROUTE_HANDLERS: readonly string[] = ['api/agent-run/route.ts', 'auth/[...auth]/route.ts', 'healthz/route.ts', 'readyz/route.ts'];

function checkCallRoute(text: string): string[] {
  const source = ts.createSourceFile('route.ts', text, ts.ScriptTarget.ES2022, true, ts.ScriptKind.TS);
  const violations: string[] = [];
  const names = exportedValues(source)
    .map((value) => value.name)
    .sort();
  if (names.join() !== 'POST,dynamic') violations.push(`exports ${names.join()}`);
  if (!/session: \(\) => optionalSession\(\)/.test(text)) violations.push('does not read the session');
  if (!/publicOrigin: async \(\) => \(await authRuntime\(\)\)\.publicOrigin/.test(text)) violations.push('does not check the Origin of the console');
  // Each one redirects or replaces the page, and a `fetch` cannot use that.
  for (const name of [...NAVIGATION_HELPERS, 'currentSession', 'currentPrincipal', 'iamClients', 'agentClient', 'externalAgentClient', 'mayI']) {
    if (namesIdentifier(source, name)) violations.push(`names ${name}()`);
  }
  return violations;
}

describe('the route handler of the call page', () => {
  const read = (): string => readFileSync(path.join(APP_DIR, 'api/agent-run/route.ts'), 'utf8');

  it('is the only route handler next to the login and the probes', () => {
    const find = (dir: string, prefix = ''): string[] =>
      readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
        const relative = prefix === '' ? entry.name : `${prefix}/${entry.name}`;
        if (entry.isDirectory()) return find(path.join(dir, entry.name), relative);
        return /^route\.tsx?$/.test(entry.name) ? [relative] : [];
      });
    expect(find(APP_DIR).sort()).toEqual([...ROUTE_HANDLERS].sort());
  });

  it('has only POST, and gives the factory the session and the public origin', () => {
    expect(checkCallRoute(read())).toEqual([]);
  });

  it.each([
    ['a GET', (text: string) => `${text}\nexport async function GET(): Promise<Response> { return new Response(); }`, 'exports GET,POST,dynamic'],
    ['no session', (text: string) => text.replace('session: () => optionalSession()', 'session: () => Promise.resolve({ accessToken: "x" })'), 'does not read the session'],
    ['a redirecting session', (text: string) => text.replaceAll('optionalSession', 'currentSession'), 'names currentSession()'],
  ])('the checker fails on %s (negative control)', (_name, change, expected) => {
    expect(checkCallRoute(change(read()))).toContain(expected);
  });
});

describe('every Server Action gets its client through iamClientsForAction()', () => {
  const files = findActionFiles(APP_DIR);

  it('finds exactly the expected actions.ts files and exports', () => {
    expect(files).toEqual(Object.keys(EXPECTED).sort());
    for (const file of files) {
      expect(checkActionsSource(file, readFileSync(path.join(APP_DIR, file), 'utf8')).names).toEqual([...(EXPECTED[file] ?? [])].sort());
    }
  });

  it('reports no violation in any actions.ts', () => {
    const violations = files.flatMap((file) => checkActionsSource(file, readFileSync(path.join(APP_DIR, file), 'utf8')).violations);
    expect(violations).toEqual([]);
  });

  describe('the checker fails on each broken shape (negative controls)', () => {
    const header = "'use server';\nimport { iamClientsForAction } from '../lib/console';\n";
    it.each([
      ['a function without the call', `${header}export async function a() { return 1; }`, 'does not call an action client accessor'],
      ['an arrow without the call', `${header}export const a = async () => 1;`, 'does not call an action client accessor'],
      // The only call sits inside a nested, uninvoked function scope. The walk must not descend into it.
      ['a call hidden in an uninvoked nested function', `${header}export async function a() { function unused() { iamClientsForAction(); } return 1; }`, 'does not call an action client accessor'],
      ['a re-export', `${header}export { a } from './other';`, 'is not a function whose body this test can read'],
      ['a default export of a value', `${header}export default iamClientsForAction;`, 'is not a function whose body this test can read'],
      ['a missing directive', 'export async function a() { await iamClientsForAction(); }', "the first statement is not 'use server'"],
      [
        'a session-less client',
        `${header}import { iamClientsForToken } from '../lib/console';\nexport async function a() { await iamClientsForAction(); iamClientsForToken('t'); }`,
        'without a session',
      ],
      // No import line: the check reads the text, so the call `createIamClients(` alone must trip it.
      ['a session-less client builder', `${header}export async function a() { await iamClientsForAction(); createIamClients({ baseUrl: 'x', token: 't' }); }`, 'without a session'],
      [
        'a session-less client of the agent host',
        `${header}export async function a() { await iamClientsForAction(); createAgentServiceClient({ baseUrl: 'x' }, { bearer: 't' }); }`,
        'without a session',
      ],
      [
        'the redirecting page accessor of the agent host',
        `${header}import { agentClient } from '../lib/agents';\nexport async function a() { await iamClientsForAction(); await agentClient(); }`,
        'redirecting agentClient()',
      ],
      [
        'the redirecting page accessor of the operator service',
        `${header}import { operatorClient } from '../lib/agents';\nexport async function a() { await iamClientsForAction(); await operatorClient(); }`,
        'redirecting operatorClient()',
      ],
      [
        'the redirecting page accessor of the approval service',
        `${header}import { approvalClient } from '../lib/agents';\nexport async function a() { await iamClientsForAction(); await approvalClient(); }`,
        'redirecting approvalClient()',
      ],
      [
        'a session-less client of the operator service',
        `${header}export async function a() { await iamClientsForAction(); createOperatorServiceClient({ baseUrl: 'x' }, { bearer: 't' }); }`,
        'without a session',
      ],
      [
        'a session-less client of the approval service',
        `${header}export async function a() { await iamClientsForAction(); createAgentsClient({ baseUrl: 'x' }, { bearer: 't' }); }`,
        'without a session',
      ],
      [
        'the redirecting page accessor of the external agents',
        `${header}import { externalAgentClient } from '../lib/agents';\nexport async function a() { await iamClientsForAction(); await externalAgentClient(); }`,
        'redirecting externalAgentClient()',
      ],
      [
        'a session-less client of the external agents',
        `${header}export async function a() { await iamClientsForAction(); createExternalAgentServiceClient({ baseUrl: 'x' }, { bearer: 't' }); }`,
        'without a session',
      ],
      [
        'the redirecting page accessor of IAM',
        `${header}import { iamClients } from '../lib/console';\nexport async function a() { await iamClientsForAction(); await iamClients(); }`,
        'redirecting iamClients()',
      ],
      [
        'an action that consults mayI',
        `${header}import { mayI } from '../lib/console';\nexport async function a() { await iamClientsForAction(); const may = await mayI(); return may; }`,
        'consults mayI()',
      ],
      [
        'an action that redirects',
        `${header}import { redirect } from 'next/navigation';\nexport async function a() { await iamClientsForAction(); redirect('/orgs'); }`,
        'navigation helper redirect()',
      ],
      [
        'an action that renders the 403 view',
        `${header}import { forbidden } from 'next/navigation';\nexport async function a() { await iamClientsForAction(); forbidden(); }`,
        'navigation helper forbidden()',
      ],
      [
        'an action that renders the 404 view',
        `${header}import { notFound } from 'next/navigation';\nexport async function a() { await iamClientsForAction(); notFound(); }`,
        'navigation helper notFound()',
      ],
      [
        'an action that redirects permanently',
        `${header}import { permanentRedirect } from 'next/navigation';\nexport async function a() { await iamClientsForAction(); permanentRedirect('/orgs'); }`,
        'navigation helper permanentRedirect()',
      ],
      [
        'an action that renders the 401 view',
        `${header}import { unauthorized } from 'next/navigation';\nexport async function a() { await iamClientsForAction(); unauthorized(); }`,
        'navigation helper unauthorized()',
      ],
    ])('%s', (_label, source, message) => {
      expect(checkActionsSource('probe.ts', source).violations.join('\n')).toContain(message);
    });

    it('accepts an action that gets its clients from agentClientsForAction()', () => {
      const agents = "'use server';\nimport { agentClientsForAction } from '../lib/agents';\n";
      expect(checkActionsSource('probe.ts', `${agents}export async function a() { const c = await agentClientsForAction(); return c.kind; }`).violations).toEqual([]);
    });

    it('accepts a correct action, and a comment that names mayI()', () => {
      expect(
        checkActionsSource('probe.ts', `${header}// No action consults mayI().\nexport async function a(_p: unknown, f: FormData) { const c = await iamClientsForAction(); return c; }`).violations,
      ).toEqual([]);
    });

    it('accepts a presentation string and a comment that name forbidden', () => {
      expect(
        checkActionsSource(
          'probe.ts',
          `${header}// Never call forbidden() here.\nexport async function a() { const c = await iamClientsForAction(); return c.ok ? 'fine' : c.error.presentation === 'forbidden'; }`,
        ).violations,
      ).toEqual([]);
    });
  });
});
