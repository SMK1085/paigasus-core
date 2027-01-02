// SPDX-License-Identifier: Apache-2.0
//
// Every call to an RPC of the agent host goes through callAgents (lib/agents.ts). It logs the event
// `agents.call_failed` with no path and no text of an agent. callIam logs the request path, and a
// bare call has no log line at all. So no page, loader or lib file may call such a method outside
// the arrow function that it gives to callAgents.
//
// The check reads the TypeScript syntax tree. A method name is the name of an RPC of AgentService,
// OperatorService, ApprovalService or ExternalAgentService, in camelCase. A negative control runs the checker on a source
// text for each broken shape.
import { readdirSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import ts from 'typescript';
import { describe, expect, it } from 'vitest';

const APP_DIR = fileURLToPath(new URL('../..', import.meta.url));

// The RPCs that this app calls. A new RPC of the host is a review point: add its name here.
const HOST_METHODS: ReadonlySet<string> = new Set([
  'listAgents',
  'getAgent',
  'getAgentOptions',
  'createAgent',
  'createInbox',
  'listInboxes',
  'listOperatedInboxes',
  'getOperatedInbox',
  'listInboxEvents',
  'getInboxEvent',
  'listRuns',
  'replayInboxEvent',
  'getApproval',
  'decideApproval',
  'listPendingApprovals',
  'decidePendingApproval',
  'listMemoryFiles',
  'getMemoryFile',
  'putMemoryFile',
  'deleteMemoryFile',
  'listTimers',
  'pauseTimer',
  'resumeTimer',
  'cancelTimer',
  'registerExternalAgent',
  'getExternalAgent',
  'listExternalAgents',
  'updateExternalAgent',
  'setExternalAgentEnabled',
  'archiveExternalAgent',
  'setDeclaredFramework',
]);

function sourceFiles(dir: string): string[] {
  const found: string[] = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (entry.name === 'node_modules' || entry.name === '.next') continue;
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) found.push(...sourceFiles(full));
    else if (/\.tsx?$/.test(entry.name)) found.push(full);
  }
  return found.sort();
}

/** The calls of a host RPC that are not inside an arrow function that is an argument of `callAgents(...)`. */
function bareHostCalls(file: string, text: string): string[] {
  const source = ts.createSourceFile(file, text, ts.ScriptTarget.ES2022, true, ts.ScriptKind.TSX);
  const found: string[] = [];
  // The call must run INSIDE the deferred callback of callAgents: a function that is an argument of
  // callAgents, with the call below it. `callAgents('X', client.getX({}))` runs the RPC before callAgents.
  const insideCallAgents = (node: ts.Node): boolean => {
    let deferred = false;
    for (let parent = node.parent; parent !== undefined; parent = parent.parent) {
      if (ts.isArrowFunction(parent) || ts.isFunctionExpression(parent)) deferred = true;
      if (
        deferred &&
        ts.isCallExpression(parent) &&
        ts.isIdentifier(parent.expression) &&
        parent.expression.text === 'callAgents' &&
        parent.arguments.some((argument) => (ts.isArrowFunction(argument) || ts.isFunctionExpression(argument)) && argument.pos <= node.pos && node.end <= argument.end)
      )
        return true;
    }
    return false;
  };
  const visit = (node: ts.Node): void => {
    if (ts.isCallExpression(node) && ts.isPropertyAccessExpression(node.expression) && HOST_METHODS.has(node.expression.name.text) && !insideCallAgents(node)) {
      found.push(`${file}: calls ${node.expression.name.text} outside callAgents`);
    }
    ts.forEachChild(node, visit);
  };
  visit(source);
  return found;
}

/** The files that name `callIam` and a host RPC in one call: callIam must not carry agent data. */
function callIamWithHostMethod(file: string, text: string): string[] {
  const source = ts.createSourceFile(file, text, ts.ScriptTarget.ES2022, true, ts.ScriptKind.TSX);
  const found: string[] = [];
  const visit = (node: ts.Node): void => {
    if (ts.isCallExpression(node) && ts.isIdentifier(node.expression) && node.expression.text === 'callIam') {
      const inner = (child: ts.Node): void => {
        if (ts.isCallExpression(child) && ts.isPropertyAccessExpression(child.expression) && HOST_METHODS.has(child.expression.name.text))
          found.push(`${file}: callIam carries ${child.expression.name.text}`);
        ts.forEachChild(child, inner);
      };
      ts.forEachChild(node, inner);
    }
    ts.forEachChild(node, visit);
  };
  visit(source);
  return found;
}

const CHECKED = [...sourceFiles(path.join(APP_DIR, 'app')), ...sourceFiles(path.join(APP_DIR, 'lib'))].filter((file) => !file.endsWith('lib/agents.ts'));

// A loader of a list page calls no RPC itself: it calls a loader of `../load`, which this check reads.
const DELEGATING: readonly string[] = ['app/(console)/orgs/[org]/agents/load.ts', 'app/(console)/orgs/[org]/inboxes/load.ts'];

describe('calls to the agent host', () => {
  it('has files to check', () => {
    expect(CHECKED.length).toBeGreaterThan(30);
  });

  it('every call of a host RPC is inside callAgents', () => {
    expect(CHECKED.flatMap((file) => bareHostCalls(path.relative(APP_DIR, file), readFileSync(file, 'utf8')))).toEqual([]);
  });

  it('callIam carries no call of a host RPC', () => {
    expect(CHECKED.flatMap((file) => callIamWithHostMethod(path.relative(APP_DIR, file), readFileSync(file, 'utf8')))).toEqual([]);
  });

  it('the loaders do call the host: the check sees them', () => {
    const delegating = DELEGATING.map((file) => path.join(APP_DIR, file));
    for (const file of delegating) {
      const text = readFileSync(file, 'utf8');
      expect(text).toContain("from '../load'");
      expect(text).not.toContain('agentClient(');
      expect(text).not.toContain('operatorClient(');
    }
    const loaders = CHECKED.filter((file) => (file.endsWith('load.ts') || file.endsWith('operated-inbox.ts')) && !delegating.includes(file));
    expect(loaders.length).toBeGreaterThanOrEqual(5);
    for (const file of loaders) expect(readFileSync(file, 'utf8')).toContain('callAgents(');
  });

  describe('negative controls', () => {
    it('flags a bare call', () => {
      expect(bareHostCalls('x.ts', `const r = await client.listOperatedInboxes({});`)).toHaveLength(1);
    });
    it('flags a call that only sits beside callAgents', () => {
      expect(bareHostCalls('x.ts', `const p = client.getInboxEvent({});\nawait callAgents('GetInboxEvent', () => p);`)).toHaveLength(1);
    });
    it('flags a call that runs eagerly as an argument of callAgents', () => {
      expect(bareHostCalls('x.ts', `await callAgents('GetInboxEvent', client.getInboxEvent({}));`)).toHaveLength(1);
    });
    it('flags a call in an arrow that callAgents does not receive', () => {
      expect(bareHostCalls('x.ts', `const f = () => client.listRuns({});\nawait callAgents('ListRuns', f);`)).toHaveLength(1);
    });
    it('flags a call inside callIam', () => {
      expect(callIamWithHostMethod('x.ts', `await callIam(() => client.listRuns({}));`)).toHaveLength(1);
    });
    it('accepts a call inside the arrow of callAgents', () => {
      expect(bareHostCalls('x.ts', `await callAgents('ListRuns', () => client.listRuns({ pageSize: 1 }));`)).toEqual([]);
    });
  });
});
